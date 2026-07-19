//! Terminal user interface for Bustra.

mod controller_editor;
mod send_editor;

use std::{collections::VecDeque, io, time::Duration};

use bustra_core::{
    CanFrame, CanId, ChannelCapabilities, ChannelConstraint, ControllerConfig, ControllerSnapshot,
    Direction, FrameStatistics,
};
use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction as LayoutDirection, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols,
    text::{Line, Span},
    widgets::{
        Axis, Block, Borders, Chart, Clear, Dataset, GraphType, Paragraph, Row, Table, TableState,
        Tabs, Wrap,
    },
};
use tokio::sync::mpsc;

use controller_editor::{ControllerAction, ControllerEditor, ControllerKeyResult};
pub use send_editor::{
    PeriodicSendRequest, SendMessageConfig, SendMode, SendRequest, SendTaskState,
    SendTaskStatusView,
};
use send_editor::{SendAction, SendEditor, SendKeyResult};

const TRACE_CAPACITY: usize = 2_000;
const ERROR_LOG_CAPACITY: usize = 100;
const TRACE_TAB: usize = 0;
const MESSAGES_TAB: usize = 1;
const SIGNALS_TAB: usize = 2;
const PLOTS_TAB: usize = 3;
const SEND_TAB: usize = 4;
const CONTROLLER_TAB: usize = 5;
const TABS: [&str; 6] = [
    "Trace",
    "Messages",
    "Signals",
    "Plots",
    "Send",
    "Controller",
];

fn help_text(tab: usize) -> String {
    let view = TABS.get(tab).copied().unwrap_or("Unknown");
    let commands = match tab {
        TRACE_TAB => "  /            Edit search\n  Space        Pause/resume Trace presentation",
        MESSAGES_TAB | SIGNALS_TAB => "  Up / Down    Select row",
        PLOTS_TAB => {
            "  Up / Down    Select signal\n  + / -        Change time window\n  a            Toggle autoscale/include-zero"
        }
        SEND_TAB => {
            "  Left/Right   Focus Messages/Properties\n  Up/Down      Select row/property\n  n / c        Add/clone message\n  Delete / x   Delete message\n  Enter / e    Edit property\n  Space        Toggle property\n  s            Send selected once\n  p            Start/stop periodic"
        }
        CONTROLLER_TAB => {
            "  Up / Down    Select property\n  Enter / e    Edit value\n  Space        Toggle boolean\n  a            Preview/apply\n  r / x        Refresh/discard draft"
        }
        _ => "  No view-specific commands",
    };
    format!(
        "Global\n  q / Ctrl-C  Quit\n  Tab          Next view\n  Shift-Tab    Previous view\n  [ / ]        Previous/next channel\n  ?            Toggle help\n  !            View error log\n  Esc          Close popup\n\n{view} view\n{commands}"
    )
}

pub(crate) fn selected_row_style() -> Style {
    Style::default().fg(Color::White).bg(Color::DarkGray)
}

fn editing_style() -> Style {
    selected_row_style().add_modifier(Modifier::BOLD)
}

fn table_selection(index: usize, length: usize) -> Option<usize> {
    if length == 0 {
        None
    } else {
        Some(index.min(length - 1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlotConfig {
    pub history_samples: usize,
    pub window: Duration,
    pub autoscale: bool,
}

impl Default for PlotConfig {
    fn default() -> Self {
        Self {
            history_samples: 2_000,
            window: Duration::from_secs(10),
            autoscale: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DecodedMessageView {
    pub name: String,
    pub signals: Vec<DecodedSignalView>,
}

#[derive(Debug, Clone)]
pub struct DecodedSignalView {
    pub name: String,
    pub value: String,
    pub numeric_value: f64,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelView {
    pub capabilities: ChannelCapabilities,
    pub local_echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiChannelConfig {
    pub name: String,
    pub send_messages: Vec<SendMessageConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendFailureView {
    pub entry_id: Option<u64>,
    pub error: Option<String>,
    pub constraints: Vec<ChannelConstraint>,
}

#[derive(Debug)]
pub enum RuntimeEvent {
    Frame {
        frame: CanFrame,
        decoded: Option<DecodedMessageView>,
    },
    DecodeError {
        channel: String,
        error: String,
    },
    ChannelStatus {
        channel: String,
        view: ChannelView,
        controller: ControllerSnapshot,
    },
    ControllerProject {
        channel: String,
        config: ControllerConfig,
        applied_at_start: bool,
    },
    Status {
        dropped_events: u64,
        recording: bool,
    },
    Error(String),
    ChannelError {
        channel: String,
        error: String,
    },
    SendError {
        channel: String,
        failure: SendFailureView,
    },
    SendSucceeded {
        channel: String,
        entry_id: u64,
    },
    SendTaskStatus {
        channel: String,
        status: SendTaskStatusView,
    },
    ControllerApplied {
        channel: String,
        view: Option<ChannelView>,
        snapshot: ControllerSnapshot,
        changes: usize,
        warnings: Vec<String>,
    },
    ControllerError {
        channel: String,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum UserCommand {
    Send {
        channel: String,
        request: SendRequest,
    },
    PeriodicStart {
        channel: String,
        request: PeriodicSendRequest,
    },
    PeriodicStop {
        channel: String,
        entry_id: u64,
    },
    ControllerRefresh {
        channel: String,
    },
    ControllerApply {
        channel: String,
        config: ControllerConfig,
    },
    Quit,
}

#[derive(Debug, Clone)]
struct TraceEntry {
    frame: CanFrame,
    decoded: Option<DecodedMessageView>,
}

#[derive(Debug, Clone)]
struct SignalSeries {
    interface: String,
    id: CanId,
    message: String,
    signal: String,
    unit: String,
    samples: VecDeque<(i64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ErrorLogEntry {
    sequence: u64,
    source: &'static str,
    message: String,
}

impl SignalSeries {
    fn label(&self) -> String {
        format!("{}:{}.{}", self.interface, self.message, self.signal)
    }

    fn latest(&self) -> Option<f64> {
        self.samples.back().map(|(_, value)| *value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Editor {
    Search,
}

#[derive(Debug, Clone)]
struct LatestDecoded {
    interface: String,
    id: CanId,
    message: DecodedMessageView,
}

struct TuiChannelState {
    name: String,
    view: Option<ChannelView>,
    last_send_error: Option<String>,
    send_editor: SendEditor,
    controller_editor: ControllerEditor,
}

impl TuiChannelState {
    fn new(config: TuiChannelConfig) -> Self {
        Self {
            name: config.name,
            view: None,
            last_send_error: None,
            send_editor: SendEditor::new(config.send_messages),
            controller_editor: ControllerEditor::default(),
        }
    }
}

struct App {
    tab: usize,
    trace: VecDeque<TraceEntry>,
    paused_trace: Option<Vec<TraceEntry>>,
    statistics: FrameStatistics,
    latest_decoded: Vec<LatestDecoded>,
    signal_series: Vec<SignalSeries>,
    selected_message: usize,
    selected_signal_row: usize,
    selected_signal: usize,
    plot_config: PlotConfig,
    editor: Option<Editor>,
    search: String,
    show_help: bool,
    show_error_log: bool,
    rx: u64,
    tx: u64,
    dropped_events: u64,
    recording: bool,
    footer_animation: u8,
    error_sequence: u64,
    error_log: VecDeque<ErrorLogEntry>,
    channels: Vec<TuiChannelState>,
    active_channel: usize,
}

impl Default for App {
    fn default() -> Self {
        Self::with_config(PlotConfig::default(), Vec::new())
    }
}

impl App {
    #[cfg(test)]
    fn with_plot_config(plot_config: PlotConfig) -> Self {
        Self::with_config(plot_config, Vec::new())
    }

    fn with_config(plot_config: PlotConfig, send_messages: Vec<SendMessageConfig>) -> Self {
        Self::with_channels(
            plot_config,
            vec![TuiChannelConfig {
                name: "default".to_owned(),
                send_messages,
            }],
        )
    }

    fn with_channels(plot_config: PlotConfig, channels: Vec<TuiChannelConfig>) -> Self {
        let channels = if channels.is_empty() {
            vec![TuiChannelConfig {
                name: "default".to_owned(),
                send_messages: Vec::new(),
            }]
        } else {
            channels
        };
        Self {
            tab: 0,
            trace: VecDeque::with_capacity(TRACE_CAPACITY),
            paused_trace: None,
            statistics: FrameStatistics::default(),
            latest_decoded: Vec::new(),
            signal_series: Vec::new(),
            selected_message: 0,
            selected_signal_row: 0,
            selected_signal: 0,
            plot_config,
            editor: None,
            search: String::new(),
            show_help: false,
            show_error_log: false,
            rx: 0,
            tx: 0,
            dropped_events: 0,
            recording: false,
            footer_animation: 0,
            error_sequence: 0,
            error_log: VecDeque::with_capacity(ERROR_LOG_CAPACITY),
            channels: channels.into_iter().map(TuiChannelState::new).collect(),
            active_channel: 0,
        }
    }

    fn apply_runtime_event(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::Frame { frame, decoded } => self.push_frame(frame, decoded),
            RuntimeEvent::DecodeError { channel, error } => {
                self.record_channel_error("DBC", &channel, error);
            }
            RuntimeEvent::ChannelStatus {
                channel,
                view,
                controller,
            } => {
                let index = self.ensure_channel(&channel);
                let state = &mut self.channels[index];
                state.view = Some(view);
                state.controller_editor.set_snapshot(controller);
            }
            RuntimeEvent::ControllerProject {
                channel,
                config,
                applied_at_start,
            } => {
                let index = self.ensure_channel(&channel);
                self.channels[index]
                    .controller_editor
                    .set_project_draft(config, applied_at_start);
            }
            RuntimeEvent::Status {
                dropped_events,
                recording,
            } => {
                if dropped_events > self.dropped_events {
                    let delta = dropped_events - self.dropped_events;
                    self.record_error(
                        "TUI",
                        format!(
                            "dropped {delta} UI event(s); {dropped_events} total (TUI event queue)"
                        ),
                    );
                }
                self.dropped_events = dropped_events;
                self.recording = recording;
            }
            RuntimeEvent::Error(error) => self.record_error("Runtime", error),
            RuntimeEvent::ChannelError { channel, error } => {
                self.record_channel_error("Runtime", &channel, error);
            }
            RuntimeEvent::SendError { channel, failure } => {
                let index = self.ensure_channel(&channel);
                let error = format_send_failure(&failure, self.channels[index].view.as_ref());
                let state = &mut self.channels[index];
                state
                    .send_editor
                    .operation_error(failure.entry_id, error.clone());
                state.last_send_error = Some(error.clone());
                self.record_channel_error("Send", &channel, error);
            }
            RuntimeEvent::SendSucceeded { channel, entry_id } => {
                let index = self.ensure_channel(&channel);
                let state = &mut self.channels[index];
                state.send_editor.sent_once(entry_id);
                state.last_send_error = None;
            }
            RuntimeEvent::SendTaskStatus { channel, status } => {
                let index = self.ensure_channel(&channel);
                if let Some(error) = &status.error {
                    self.channels[index].last_send_error = Some(error.clone());
                    self.record_channel_error("Send", &channel, error.clone());
                }
                self.channels[index].send_editor.apply_task_status(status);
            }
            RuntimeEvent::ControllerApplied {
                channel,
                view,
                snapshot,
                changes,
                warnings,
            } => {
                let index = self.ensure_channel(&channel);
                let state = &mut self.channels[index];
                if let Some(view) = view {
                    state.view = Some(view);
                }
                state
                    .controller_editor
                    .applied(snapshot, changes, &warnings);
            }
            RuntimeEvent::ControllerError { channel, error } => {
                let index = self.ensure_channel(&channel);
                self.channels[index]
                    .controller_editor
                    .operation_error(error.clone());
                self.record_channel_error("Controller", &channel, error);
            }
        }
    }

    fn ensure_channel(&mut self, name: &str) -> usize {
        if let Some(index) = self
            .channels
            .iter()
            .position(|channel| channel.name == name)
        {
            return index;
        }
        if self.channels.len() == 1
            && self.channels[0].name == "default"
            && self.channels[0].view.is_none()
        {
            self.channels[0].name = name.to_owned();
            return 0;
        }
        self.channels.push(TuiChannelState::new(TuiChannelConfig {
            name: name.to_owned(),
            send_messages: Vec::new(),
        }));
        self.channels.len() - 1
    }

    fn active_channel_state(&self) -> &TuiChannelState {
        &self.channels[self.active_channel.min(self.channels.len() - 1)]
    }

    fn record_channel_error(&mut self, source: &'static str, channel: &str, message: String) {
        self.record_error(source, format!("[{channel}] {message}"));
    }

    fn record_error(&mut self, source: &'static str, message: String) {
        self.error_sequence = self.error_sequence.saturating_add(1);
        if self.error_log.len() == ERROR_LOG_CAPACITY {
            self.error_log.pop_front();
        }
        self.error_log.push_back(ErrorLogEntry {
            sequence: self.error_sequence,
            source,
            message,
        });
    }

    fn advance_footer_animation(&mut self) {
        self.footer_animation = (self.footer_animation + 1) % 4;
    }

    fn push_frame(&mut self, frame: CanFrame, decoded: Option<DecodedMessageView>) {
        self.statistics.update(&frame);
        match frame.direction {
            Direction::Rx => self.rx += 1,
            Direction::Tx => {
                self.tx += 1;
                for channel in &mut self.channels {
                    if channel
                        .view
                        .as_ref()
                        .is_some_and(|view| view.capabilities.interface == frame.interface)
                    {
                        channel.last_send_error = None;
                    }
                }
            }
        }
        if let Some(message) = &decoded {
            self.update_signal_series(&frame.interface, frame.timestamp_ns, frame.id, message);
            if let Some(current) = self
                .latest_decoded
                .iter_mut()
                .find(|current| current.interface == frame.interface && current.id == frame.id)
            {
                current.message = message.clone();
            } else {
                self.latest_decoded.push(LatestDecoded {
                    interface: frame.interface.clone(),
                    id: frame.id,
                    message: message.clone(),
                });
                self.latest_decoded.sort_by(|left, right| {
                    (&left.interface, left.id).cmp(&(&right.interface, right.id))
                });
            }
            self.selected_signal_row = self
                .selected_signal_row
                .min(self.signal_row_count().saturating_sub(1));
        }
        if self.trace.len() == TRACE_CAPACITY {
            self.trace.pop_front();
        }
        self.trace.push_back(TraceEntry { frame, decoded });
    }

    fn update_signal_series(
        &mut self,
        interface: &str,
        timestamp_ns: i64,
        id: CanId,
        message: &DecodedMessageView,
    ) {
        for signal in &message.signals {
            if !signal.numeric_value.is_finite() {
                continue;
            }
            let index = self
                .signal_series
                .iter()
                .position(|series| {
                    series.interface == interface
                        && series.id == id
                        && series.message == message.name
                        && series.signal == signal.name
                })
                .unwrap_or_else(|| {
                    self.signal_series.push(SignalSeries {
                        interface: interface.to_owned(),
                        id,
                        message: message.name.clone(),
                        signal: signal.name.clone(),
                        unit: signal.unit.clone(),
                        samples: VecDeque::with_capacity(self.plot_config.history_samples),
                    });
                    self.signal_series.len() - 1
                });
            let series = &mut self.signal_series[index];
            if series.samples.len() == self.plot_config.history_samples {
                series.samples.pop_front();
            }
            series
                .samples
                .push_back((timestamp_ns, signal.numeric_value));
        }
        self.signal_series.sort_by_key(SignalSeries::label);
        self.selected_signal = self
            .selected_signal
            .min(self.signal_series.len().saturating_sub(1));
    }

    fn signal_row_count(&self) -> usize {
        self.latest_decoded
            .iter()
            .map(|current| current.message.signals.len())
            .sum()
    }

    fn handle_key(&mut self, key: KeyEvent) -> Option<UserCommand> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(UserCommand::Quit);
        }
        if self.show_error_log {
            if key.code == KeyCode::Char('q') {
                return Some(UserCommand::Quit);
            }
            if matches!(key.code, KeyCode::Char('!') | KeyCode::Esc | KeyCode::Enter) {
                self.show_error_log = false;
            }
            return None;
        }
        if let Some(editor) = self.editor {
            return self.handle_editor_key(editor, key.code);
        }
        if self.tab == CONTROLLER_TAB
            && self
                .active_channel_state()
                .controller_editor
                .is_text_editing()
        {
            return self.handle_controller_key(key.code);
        }
        if self.tab == SEND_TAB && self.active_channel_state().send_editor.is_text_editing() {
            return self.handle_send_key(key.code);
        }
        if key.code == KeyCode::Char('q') {
            return Some(UserCommand::Quit);
        }
        if key.code == KeyCode::Char('!') {
            self.show_help = false;
            self.show_error_log = true;
            return None;
        }
        if self.tab == CONTROLLER_TAB && self.active_channel_state().controller_editor.has_modal() {
            return self.handle_controller_key(key.code);
        }
        if self.tab == SEND_TAB && self.active_channel_state().send_editor.has_modal() {
            return self.handle_send_key(key.code);
        }
        match key.code {
            KeyCode::Tab => {
                self.tab = (self.tab + 1) % TABS.len();
                None
            }
            KeyCode::BackTab => {
                self.tab = (self.tab + TABS.len() - 1) % TABS.len();
                None
            }
            KeyCode::Char('[') => {
                self.active_channel =
                    (self.active_channel + self.channels.len() - 1) % self.channels.len();
                None
            }
            KeyCode::Char(']') => {
                self.active_channel = (self.active_channel + 1) % self.channels.len();
                None
            }
            KeyCode::Char('?') => {
                self.show_help = !self.show_help;
                self.show_error_log = false;
                None
            }
            KeyCode::Esc => {
                self.show_help = false;
                None
            }
            key if self.tab == CONTROLLER_TAB => self.handle_controller_key(key),
            key if self.tab == SEND_TAB => self.handle_send_key(key),
            KeyCode::Char(' ') => {
                if self.paused_trace.is_some() {
                    self.paused_trace = None;
                } else {
                    self.paused_trace = Some(self.trace.iter().cloned().collect());
                }
                None
            }
            KeyCode::Char('/') if self.tab == TRACE_TAB => {
                self.editor = Some(Editor::Search);
                None
            }
            KeyCode::Up => {
                match self.tab {
                    MESSAGES_TAB => {
                        self.selected_message = self.selected_message.saturating_sub(1);
                    }
                    SIGNALS_TAB => {
                        self.selected_signal_row = self.selected_signal_row.saturating_sub(1);
                    }
                    PLOTS_TAB => {
                        self.selected_signal = self.selected_signal.saturating_sub(1);
                    }
                    _ => {}
                }
                None
            }
            KeyCode::Down => {
                match self.tab {
                    MESSAGES_TAB => {
                        self.selected_message = self
                            .selected_message
                            .saturating_add(1)
                            .min(self.statistics.snapshot().len().saturating_sub(1));
                    }
                    SIGNALS_TAB => {
                        self.selected_signal_row = self
                            .selected_signal_row
                            .saturating_add(1)
                            .min(self.signal_row_count().saturating_sub(1));
                    }
                    PLOTS_TAB => {
                        self.selected_signal = self
                            .selected_signal
                            .saturating_add(1)
                            .min(self.signal_series.len().saturating_sub(1));
                    }
                    _ => {}
                }
                None
            }
            KeyCode::Char('+') | KeyCode::Char('=') if self.tab == PLOTS_TAB => {
                self.plot_config.window = self
                    .plot_config
                    .window
                    .saturating_add(Duration::from_secs(1));
                None
            }
            KeyCode::Char('-') if self.tab == PLOTS_TAB => {
                self.plot_config.window = self
                    .plot_config
                    .window
                    .saturating_sub(Duration::from_secs(1))
                    .max(Duration::from_secs(1));
                None
            }
            KeyCode::Char('a') if self.tab == PLOTS_TAB => {
                self.plot_config.autoscale = !self.plot_config.autoscale;
                None
            }
            _ => None,
        }
    }

    fn handle_controller_key(&mut self, key: KeyCode) -> Option<UserCommand> {
        let index = self.active_channel;
        let channel = self.channels[index].name.clone();
        let (result, error) = {
            let editor = &mut self.channels[index].controller_editor;
            let result = editor.handle_key(key);
            (result, editor.take_local_error())
        };
        if let Some(error) = error {
            self.record_channel_error("Controller", &channel, error);
        }
        controller_command(channel, result)
    }

    fn handle_send_key(&mut self, key: KeyCode) -> Option<UserCommand> {
        let index = self.active_channel;
        let channel = self.channels[index].name.clone();
        let (result, error) = {
            let state = &mut self.channels[index];
            let result = state.send_editor.handle_key(key, state.view.as_ref());
            (result, state.send_editor.take_local_error())
        };
        if let Some(error) = error {
            self.record_channel_error("Send", &channel, error);
        }
        send_command(channel, result)
    }

    fn handle_editor_key(&mut self, editor: Editor, key: KeyCode) -> Option<UserCommand> {
        match key {
            KeyCode::Esc | KeyCode::Enter => self.editor = None,
            KeyCode::Backspace => {
                self.editor_value_mut(editor).pop();
            }
            KeyCode::Char(character) => self.editor_value_mut(editor).push(character),
            _ => {}
        }
        None
    }

    fn editor_value_mut(&mut self, editor: Editor) -> &mut String {
        match editor {
            Editor::Search => &mut self.search,
        }
    }

    fn render(&self, frame: &mut Frame<'_>) {
        let layout = Layout::default()
            .direction(LayoutDirection::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(4),
                Constraint::Length(2),
            ])
            .split(frame.area());
        let titles = TABS.iter().map(|title| Line::from(*title));
        let active = self.active_channel_state();
        let interface = active
            .view
            .as_ref()
            .map_or("connecting", |view| view.capabilities.interface.as_str());
        let title = format!(
            " Bustra | Channel {} ({}/{}) interface={} ",
            active.name,
            self.active_channel + 1,
            self.channels.len(),
            interface
        );
        frame.render_widget(
            Tabs::new(titles)
                .select(self.tab)
                .block(Block::default().borders(Borders::ALL).title(title))
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
            layout[0],
        );

        match self.tab {
            TRACE_TAB => self.render_trace(frame, layout[1]),
            MESSAGES_TAB => self.render_messages(frame, layout[1]),
            SIGNALS_TAB => self.render_signals(frame, layout[1]),
            PLOTS_TAB => self.render_plots(frame, layout[1]),
            SEND_TAB => self.render_send(frame, layout[1]),
            CONTROLLER_TAB => self
                .active_channel_state()
                .controller_editor
                .render(frame, layout[1]),
            _ => self.render_trace(frame, layout[1]),
        }
        frame.render_widget(Paragraph::new(self.footer_line()), layout[2]);
        if self.show_help {
            self.render_help(frame);
        }
        if self.show_error_log {
            self.render_error_log(frame);
        }
    }

    fn footer_line(&self) -> Line<'static> {
        let mode = self.editor.map_or_else(
            || {
                if self.paused_trace.is_some() {
                    "PAUSED".to_owned()
                } else {
                    "LIVE".to_owned()
                }
            },
            |editor| format!("EDIT {editor:?}"),
        );
        let normal = Style::default().fg(Color::DarkGray);
        let mut spans = vec![Span::styled(
            format!(
                " {mode} | Rx {} Tx {} | ? help  ! errors  q quit",
                self.rx, self.tx
            ),
            normal,
        )];
        if self.dropped_events > 0 {
            let color = if self.footer_animation.is_multiple_of(2) {
                Color::Red
            } else {
                Color::Yellow
            };
            spans.push(Span::styled(
                format!(" | DROPPED {} (!)", self.dropped_events),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
        }
        if self.recording {
            spans.push(Span::styled(
                format!(
                    " | Recording{}",
                    ".".repeat(usize::from(self.footer_animation))
                ),
                Style::default().fg(Color::Cyan),
            ));
        }
        Line::from(spans)
    }

    fn render_trace(&self, frame: &mut Frame<'_>, area: Rect) {
        let entries: Vec<&TraceEntry> = self.paused_trace.as_ref().map_or_else(
            || self.trace.iter().collect(),
            |snapshot| snapshot.iter().collect(),
        );
        let query = self.search.to_ascii_lowercase();
        let maximum = area.height.saturating_sub(3) as usize;
        let rows: Vec<Row<'static>> = entries
            .into_iter()
            .filter(|entry| query.is_empty() || searchable_entry(entry).contains(&query))
            .rev()
            .take(maximum)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|entry| {
                Row::new(vec![
                    entry.frame.timestamp_ns.to_string(),
                    entry.frame.interface.clone(),
                    direction_text(entry.frame.direction).to_owned(),
                    entry.frame.id.to_string(),
                    entry.frame.dlc.to_string(),
                    hex_data(&entry.frame.data),
                    entry
                        .decoded
                        .as_ref()
                        .map_or_else(String::new, |message| message.name.clone()),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(19),
                Constraint::Length(10),
                Constraint::Length(3),
                Constraint::Length(9),
                Constraint::Length(3),
                Constraint::Min(12),
                Constraint::Length(16),
            ],
        )
        .header(
            Row::new([
                "Timestamp(ns)",
                "Interface",
                "Dir",
                "ID",
                "Len",
                "Data",
                "DBC",
            ])
            .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Line::from(vec![
                    Span::raw(" Trace search="),
                    Span::styled(
                        if self.search.is_empty() {
                            "<empty>"
                        } else {
                            &self.search
                        },
                        if self.editor == Some(Editor::Search) {
                            editing_style()
                        } else {
                            Style::default()
                        },
                    ),
                    Span::raw(" "),
                ])),
        );
        frame.render_widget(table, area);
    }

    fn render_messages(&self, frame: &mut Frame<'_>, area: Rect) {
        let snapshot = self.statistics.snapshot();
        let row_count = snapshot.len();
        let rows = snapshot.into_iter().map(|(key, stats)| {
            Row::new(vec![
                key.interface,
                direction_text(key.direction).to_owned(),
                key.id.to_string(),
                if key.is_fd { "FD" } else { "CAN" }.to_owned(),
                stats.count.to_string(),
                stats.last_period_ns.map_or_else(
                    || "-".to_owned(),
                    |value| format!("{:.3}", value as f64 / 1e6),
                ),
                stats
                    .frequency_hz()
                    .map_or_else(|| "-".to_owned(), |value| format!("{value:.2}")),
                stats
                    .period_jitter_ns
                    .map_or_else(|| "-".to_owned(), |value| format!("{:.3}", value / 1e6)),
                hex_data(&stats.last_changed_bit_mask),
                hex_data(&stats.last_data),
            ])
        });
        let table = Table::new(
            rows,
            [
                Constraint::Length(10),
                Constraint::Length(3),
                Constraint::Length(9),
                Constraint::Length(4),
                Constraint::Length(10),
                Constraint::Length(10),
                Constraint::Length(10),
                Constraint::Length(10),
                Constraint::Length(14),
                Constraint::Min(12),
            ],
        )
        .header(Row::new([
            "Interface",
            "Dir",
            "ID",
            "Type",
            "Count",
            "Period ms",
            "Hz",
            "Jitter ms",
            "Changed",
            "Last data",
        ]))
        .row_highlight_style(selected_row_style())
        .highlight_symbol("> ")
        .block(Block::default().borders(Borders::ALL).title(" Messages "));
        let mut state =
            TableState::default().with_selected(table_selection(self.selected_message, row_count));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn render_signals(&self, frame: &mut Frame<'_>, area: Rect) {
        let items = self
            .latest_decoded
            .iter()
            .flat_map(|current| {
                current.message.signals.iter().map(move |signal| {
                    Row::new(vec![
                        current.interface.clone(),
                        current.id.to_string(),
                        current.message.name.clone(),
                        signal.name.clone(),
                        signal.value.clone(),
                        signal.unit.clone(),
                    ])
                })
            })
            .collect::<Vec<_>>();
        let row_count = items.len();
        let table = Table::new(
            items,
            [
                Constraint::Length(10),
                Constraint::Length(9),
                Constraint::Length(18),
                Constraint::Length(20),
                Constraint::Length(16),
                Constraint::Min(8),
            ],
        )
        .header(Row::new([
            "Interface",
            "ID",
            "Message",
            "Signal",
            "Value",
            "Unit",
        ]))
        .row_highlight_style(selected_row_style())
        .highlight_symbol("> ")
        .block(Block::default().borders(Borders::ALL).title(" Signals "));
        let mut state = TableState::default()
            .with_selected(table_selection(self.selected_signal_row, row_count));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn render_plots(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.signal_series.is_empty() {
            frame.render_widget(
                Paragraph::new("No numeric DBC signals received yet.").block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Signal plots "),
                ),
                area,
            );
            return;
        }
        let areas = Layout::default()
            .direction(LayoutDirection::Horizontal)
            .constraints([Constraint::Length(54), Constraint::Min(30)])
            .split(area);
        let rows = self.signal_series.iter().map(|series| {
            Row::new(vec![
                series.interface.clone(),
                series.id.to_string(),
                format!("{}.{}", series.message, series.signal),
                series
                    .latest()
                    .map_or_else(|| "-".to_owned(), |value| format!("{value:.3}")),
                series.unit.clone(),
            ])
        });
        let table = Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Length(9),
                Constraint::Min(11),
                Constraint::Length(10),
                Constraint::Length(6),
            ],
        )
        .header(Row::new(["Interface", "ID", "Signal", "Latest", "Unit"]))
        .row_highlight_style(selected_row_style())
        .highlight_symbol("> ")
        .block(Block::default().borders(Borders::ALL).title(" Signals "));
        let mut state = TableState::default().with_selected(Some(self.selected_signal));
        frame.render_stateful_widget(table, areas[0], &mut state);

        let series = &self.signal_series[self.selected_signal];
        let Some((latest_timestamp, _)) = series.samples.back() else {
            return;
        };
        let window_ns = i64::try_from(self.plot_config.window.as_nanos()).unwrap_or(i64::MAX);
        let first_timestamp = latest_timestamp.saturating_sub(window_ns);
        let points = series
            .samples
            .iter()
            .filter(|(timestamp, _)| *timestamp >= first_timestamp)
            .map(|(timestamp, value)| {
                (
                    (*timestamp - *latest_timestamp) as f64 / 1_000_000_000.0,
                    *value,
                )
            })
            .collect::<Vec<_>>();
        let (minimum, maximum, average) = signal_summary(&points);
        let (y_minimum, y_maximum) = plot_bounds(minimum, maximum, self.plot_config.autoscale);
        let window_seconds = self.plot_config.window.as_secs_f64();
        let title = format!(
            " {} [{}] samples={} min={minimum:.3} avg={average:.3} max={maximum:.3} ",
            series.label(),
            series.unit,
            points.len()
        );
        let chart = Chart::new(vec![
            Dataset::default()
                .name(series.label())
                .marker(symbols::Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(Color::Cyan))
                .data(&points),
        ])
        .block(Block::default().borders(Borders::ALL).title(title))
        .x_axis(
            Axis::default()
                .title("seconds")
                .bounds([-window_seconds, 0.0])
                .labels([
                    format!("-{window_seconds:.0}"),
                    format!("-{:.0}", window_seconds / 2.0),
                    "0".to_owned(),
                ]),
        )
        .y_axis(
            Axis::default()
                .title(series.unit.clone())
                .bounds([y_minimum, y_maximum])
                .labels([
                    format!("{y_minimum:.2}"),
                    format!("{:.2}", (y_minimum + y_maximum) / 2.0),
                    format!("{y_maximum:.2}"),
                ]),
        );
        frame.render_widget(chart, areas[1]);
    }

    fn render_send(&self, frame: &mut Frame<'_>, area: Rect) {
        let state = self.active_channel_state();
        state.send_editor.render(frame, area, state.view.as_ref());
    }

    fn render_help(&self, frame: &mut Frame<'_>) {
        let area = centered_rect(68, 76, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(help_text(self.tab))
                .alignment(Alignment::Left)
                .block(Block::default().borders(Borders::ALL).title(" Help ")),
            area,
        );
    }

    fn render_error_log(&self, frame: &mut Frame<'_>) {
        let area = centered_rect(86, 78, frame.area());
        frame.render_widget(Clear, area);
        let visible_entries = usize::from(area.height.saturating_sub(5));
        let skip = self.error_log.len().saturating_sub(visible_entries);
        let mut lines = self
            .error_log
            .iter()
            .skip(skip)
            .map(|entry| {
                Line::from(format!(
                    "#{:04} [{}] {}",
                    entry.sequence, entry.source, entry.message
                ))
            })
            .collect::<Vec<_>>();
        if lines.is_empty() {
            lines.push(Line::from("No errors recorded."));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("!/Enter/Esc close"));
        frame.render_widget(
            Paragraph::new(lines)
                .block(Block::default().borders(Borders::ALL).title(" Error Log "))
                .wrap(Wrap { trim: false }),
            area,
        );
    }
}

fn controller_command(channel: String, result: ControllerKeyResult) -> Option<UserCommand> {
    match result {
        ControllerKeyResult::Ignored | ControllerKeyResult::Handled => None,
        ControllerKeyResult::Action(ControllerAction::Refresh) => {
            Some(UserCommand::ControllerRefresh { channel })
        }
        ControllerKeyResult::Action(ControllerAction::Apply(config)) => {
            Some(UserCommand::ControllerApply { channel, config })
        }
    }
}

fn send_command(channel: String, result: SendKeyResult) -> Option<UserCommand> {
    match result {
        SendKeyResult::Ignored | SendKeyResult::Handled => None,
        SendKeyResult::Action(SendAction::Send(request)) => {
            Some(UserCommand::Send { channel, request })
        }
        SendKeyResult::Action(SendAction::Start(request)) => {
            Some(UserCommand::PeriodicStart { channel, request })
        }
        SendKeyResult::Action(SendAction::Stop(entry_id)) => {
            Some(UserCommand::PeriodicStop { channel, entry_id })
        }
    }
}

fn format_send_failure(failure: &SendFailureView, channel: Option<&ChannelView>) -> String {
    let constraints = channel.map_or_else(Vec::new, |channel| {
        failure
            .constraints
            .iter()
            .map(|constraint| format_channel_constraint(*constraint, &channel.capabilities))
            .collect::<Vec<_>>()
    });
    match (&failure.error, constraints.is_empty()) {
        (Some(error), true) => format!("send failed: {error}"),
        (Some(error), false) => {
            format!(
                "send failed: {error}; diagnosis: {}",
                constraints.join("; ")
            )
        }
        (None, false) => format!("send blocked: {}", constraints.join("; ")),
        (None, true) => "send failed for an unknown reason".to_owned(),
    }
}

fn format_channel_constraint(
    constraint: ChannelConstraint,
    capabilities: &ChannelCapabilities,
) -> String {
    match constraint {
        ChannelConstraint::CanFdUnsupported => {
            let driver = capabilities.driver.as_deref().unwrap_or("unknown driver");
            format!(
                "interface `{}` ({driver}) reports Classical CAN only; CAN FD is not supported",
                capabilities.interface
            )
        }
        ChannelConstraint::ClassicalSocket => format!(
            "interface `{}` supports CAN FD, but the TUI opened a Classical socket; set `channel.fd: true` and restart the TUI",
            capabilities.interface
        ),
        ChannelConstraint::FdModeDisabled => format!(
            "interface `{}` supports CAN FD, but controller FD mode is disabled; apply an FD controller configuration before restarting the TUI",
            capabilities.interface
        ),
        ChannelConstraint::LinkDown => format!(
            "interface `{}` is DOWN; apply the project controller settings or bring the link up",
            capabilities.interface
        ),
        ChannelConstraint::BusOff => {
            "controller is BUS-OFF; check bitrate, wiring and termination, then restart it"
                .to_owned()
        }
    }
}

const fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

const fn on_off(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}

pub async fn run(
    events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
) -> io::Result<()> {
    run_with_config(events, commands, PlotConfig::default()).await
}

pub async fn run_with_config(
    events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
) -> io::Result<()> {
    run_with_send_config(events, commands, plot_config, Vec::new()).await
}

pub async fn run_with_send_config(
    events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
    send_messages: Vec<SendMessageConfig>,
) -> io::Result<()> {
    run_with_channels(
        events,
        commands,
        plot_config,
        vec![TuiChannelConfig {
            name: "default".to_owned(),
            send_messages,
        }],
    )
    .await
}

pub async fn run_with_channels(
    mut events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
    channels: Vec<TuiChannelConfig>,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = run_loop(&mut terminal, &mut events, &commands, plot_config, channels).await;
    ratatui::try_restore()?;
    result
}

async fn run_loop(
    terminal: &mut ratatui::DefaultTerminal,
    events: &mut mpsc::Receiver<RuntimeEvent>,
    commands: &mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
    channels: Vec<TuiChannelConfig>,
) -> io::Result<()> {
    let mut app = App::with_channels(plot_config, channels);
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut footer_tick = tokio::time::interval(Duration::from_millis(250));
    footer_tick.tick().await;
    loop {
        terminal.draw(|frame| app.render(frame))?;
        tokio::select! {
            _ = tick.tick() => {}
            _ = footer_tick.tick() => app.advance_footer_animation(),
            event = input.next() => {
                match event {
                    Some(Ok(Event::Key(key))) => {
                        if let Some(command) = app.handle_key(key) {
                            let quit = command == UserCommand::Quit;
                            if commands.send(command).await.is_err() || quit {
                                return Ok(());
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(error),
                    None => return Ok(()),
                }
            }
            event = events.recv() => {
                match event {
                    Some(event) => app.apply_runtime_event(event),
                    None => return Ok(()),
                }
            }
        }
    }
}

fn direction_text(direction: Direction) -> &'static str {
    match direction {
        Direction::Rx => "RX",
        Direction::Tx => "TX",
    }
}

fn hex_data(data: &[u8]) -> String {
    data.iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn searchable_entry(entry: &TraceEntry) -> String {
    format!(
        "{} {} {} {} {}",
        entry.frame.interface,
        direction_text(entry.frame.direction),
        entry.frame.id,
        hex_data(&entry.frame.data),
        entry
            .decoded
            .as_ref()
            .map_or("", |message| message.name.as_str())
    )
    .to_ascii_lowercase()
}

fn signal_summary(points: &[(f64, f64)]) -> (f64, f64, f64) {
    let mut minimum = f64::INFINITY;
    let mut maximum = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for (_, value) in points {
        minimum = minimum.min(*value);
        maximum = maximum.max(*value);
        sum += value;
    }
    let count = points.len().max(1) as f64;
    (minimum, maximum, sum / count)
}

fn plot_bounds(mut minimum: f64, mut maximum: f64, autoscale: bool) -> (f64, f64) {
    if !autoscale {
        minimum = minimum.min(0.0);
        maximum = maximum.max(0.0);
    }
    let span = maximum - minimum;
    let padding = if span.abs() < f64::EPSILON {
        minimum.abs().mul_add(0.05, 1.0)
    } else {
        span * 0.05
    };
    (minimum - padding, maximum + padding)
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(LayoutDirection::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(LayoutDirection::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use bustra_core::{CanId, ControllerState, Direction, ErrorCounters};
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn test_frame(timestamp: i64) -> CanFrame {
        test_frame_with_id(timestamp, 0x123)
    }

    fn test_frame_with_id(timestamp: i64, id: u16) -> CanFrame {
        test_frame_on("vcan0", timestamp, id)
    }

    fn test_frame_on(interface: &str, timestamp: i64, id: u16) -> CanFrame {
        CanFrame::data(
            timestamp,
            interface,
            Direction::Rx,
            CanId::Standard(id),
            vec![1, 2],
            false,
        )
        .unwrap()
    }

    fn test_message(name: &str, signals: &[(&str, f64)]) -> DecodedMessageView {
        DecodedMessageView {
            name: name.to_owned(),
            signals: signals
                .iter()
                .map(|(name, value)| DecodedSignalView {
                    name: (*name).to_owned(),
                    value: value.to_string(),
                    numeric_value: *value,
                    unit: "unit".to_owned(),
                })
                .collect(),
        }
    }

    fn rendered(app: &App) -> (String, usize) {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let text = buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        let highlighted = buffer
            .content
            .iter()
            .filter(|cell| cell.bg == Color::DarkGray)
            .count();
        (text, highlighted)
    }

    fn footer_text(app: &App) -> String {
        app.footer_line()
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_channel(can_fd_capable: bool, fd_socket: bool, fd_mode_enabled: bool) -> ChannelView {
        test_channel_on("vcan0", can_fd_capable, fd_socket, fd_mode_enabled)
    }

    fn test_channel_on(
        interface: &str,
        can_fd_capable: bool,
        fd_socket: bool,
        fd_mode_enabled: bool,
    ) -> ChannelView {
        ChannelView {
            capabilities: ChannelCapabilities {
                interface: interface.to_owned(),
                driver: None,
                is_virtual: true,
                link_up: true,
                controller_state: ControllerState::ErrorActive,
                fd_socket,
                can_fd_capable,
                fd_mode_enabled,
            },
            local_echo: true,
        }
    }

    fn app_with_channel(tab: usize, view: ChannelView) -> App {
        let mut app = App {
            tab,
            ..App::default()
        };
        app.channels[0].view = Some(view);
        app
    }

    fn channel_status(view: ChannelView, controller: ControllerSnapshot) -> RuntimeEvent {
        RuntimeEvent::ChannelStatus {
            channel: "default".to_owned(),
            view,
            controller,
        }
    }

    fn test_controller() -> ControllerSnapshot {
        ControllerSnapshot {
            interface: "vcan0".to_owned(),
            index: 1,
            driver: Some("vcan".to_owned()),
            parent_bus: None,
            parent_device: None,
            is_virtual: true,
            is_up: true,
            mtu: Some(72),
            state: ControllerState::ErrorActive,
            clock_hz: None,
            restart_ms: None,
            bit_timing: None,
            bit_timing_limits: None,
            data_bit_timing: None,
            data_bit_timing_limits: None,
            error_counters: None,
            termination_ohms: None,
            can_fd_capable: true,
            modes: Vec::new(),
        }
    }

    #[test]
    fn pause_freezes_trace_but_keeps_statistics_current() {
        let mut app = App::default();
        app.push_frame(test_frame(1), None);
        app.handle_key(key(KeyCode::Char(' ')));
        app.push_frame(test_frame(2), None);
        assert_eq!(app.paused_trace.as_ref().unwrap().len(), 1);
        assert_eq!(app.trace.len(), 2);
        assert_eq!(app.statistics.snapshot()[0].1.count, 2);
    }

    #[test]
    fn help_contains_only_global_and_current_view_commands() {
        for (tab, current) in TABS.iter().enumerate() {
            let help = help_text(tab);
            assert!(help.contains("Global"));
            assert!(help.contains(&format!("{current} view")));
            for other in TABS.iter().filter(|title| *title != current) {
                assert!(!help.contains(&format!("{other} view")));
            }
        }

        assert!(help_text(0).contains("Edit search"));
        assert!(!help_text(0).contains("Send selected once"));
        assert!(help_text(4).contains("Send selected once"));
        assert!(!help_text(4).contains("Edit search"));
        assert!(help_text(MESSAGES_TAB).contains("Select row"));
        assert!(help_text(SIGNALS_TAB).contains("Select row"));
        assert!(help_text(CONTROLLER_TAB).contains("Preview/apply"));
        assert!(help_text(TRACE_TAB).contains("View error log"));
        assert!(help_text(TRACE_TAB).contains("Previous/next channel"));
        assert_eq!(TABS.len(), 6);
        assert!(!TABS.contains(&"Status"));
    }

    #[test]
    fn footer_keeps_live_counters_and_removes_tab_hint() {
        let app = App::default();
        let footer = footer_text(&app);

        assert!(footer.contains("LIVE"));
        assert!(footer.contains("Rx 0 Tx 0"));
        assert!(footer.contains("! errors"));
        assert!(!footer.contains("Tab view"));
        assert!(!footer.contains("Recording"));
    }

    #[test]
    fn recording_footer_cycles_zero_to_three_dots() {
        let mut app = App {
            recording: true,
            ..App::default()
        };

        for expected in ["Recording", "Recording.", "Recording..", "Recording..."] {
            assert!(footer_text(&app).ends_with(expected));
            app.advance_footer_animation();
        }
        assert!(footer_text(&app).ends_with("Recording"));
    }

    #[test]
    fn dropped_footer_alert_changes_color_with_animation() {
        let mut app = App {
            dropped_events: 7,
            ..App::default()
        };

        let line = app.footer_line();
        let alert = line
            .spans
            .iter()
            .find(|span| span.content.contains("DROPPED"))
            .unwrap();
        assert!(alert.content.contains("7 (!)"));
        assert_eq!(alert.style.fg, Some(Color::Red));

        app.advance_footer_animation();
        let line = app.footer_line();
        let alert = line
            .spans
            .iter()
            .find(|span| span.content.contains("DROPPED"))
            .unwrap();
        assert_eq!(alert.style.fg, Some(Color::Yellow));
    }

    #[test]
    fn error_log_collects_sources_and_toggles_globally() {
        let mut app = App::default();
        app.apply_runtime_event(RuntimeEvent::DecodeError {
            channel: "default".to_owned(),
            error: "short DBC frame".to_owned(),
        });
        app.apply_runtime_event(RuntimeEvent::Error("receive failed".to_owned()));
        app.apply_runtime_event(RuntimeEvent::Status {
            dropped_events: 3,
            recording: true,
        });

        assert_eq!(app.error_log.len(), 3);
        assert_eq!(app.error_log[0].source, "DBC");
        assert_eq!(app.error_log[1].source, "Runtime");
        assert!(app.error_log[2].message.contains("3 total"));

        app.handle_key(key(KeyCode::Char('!')));
        assert!(app.show_error_log);
        let rendered = rendered(&app).0;
        assert!(rendered.contains("Error Log"));
        assert!(rendered.contains("short DBC frame"));
        assert!(rendered.contains("receive failed"));
        app.handle_key(key(KeyCode::Char('!')));
        assert!(!app.show_error_log);
    }

    #[test]
    fn text_editors_receive_q_and_bang_before_global_shortcuts() {
        let mut trace = App::default();
        trace.handle_key(key(KeyCode::Char('/')));
        assert_eq!(trace.handle_key(key(KeyCode::Char('q'))), None);
        assert_eq!(trace.handle_key(key(KeyCode::Char('!'))), None);
        assert_eq!(trace.search, "q!");
        assert!(!trace.show_error_log);
        assert_eq!(
            trace.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(UserCommand::Quit)
        );

        let mut send = App {
            tab: SEND_TAB,
            ..App::default()
        };
        send.handle_key(key(KeyCode::Right));
        send.handle_key(key(KeyCode::Enter));
        assert_eq!(send.handle_key(key(KeyCode::Char('q'))), None);
        assert_eq!(send.handle_key(key(KeyCode::Char('!'))), None);
        assert!(!send.show_error_log);
        assert!(rendered(&send).0.contains("Frame 1q!"));
    }

    #[test]
    fn q_and_bang_remain_global_outside_text_editing() {
        let mut app = App::default();
        assert_eq!(
            app.handle_key(key(KeyCode::Char('q'))),
            Some(UserCommand::Quit)
        );

        let mut app = App::default();
        assert_eq!(app.handle_key(key(KeyCode::Char('!'))), None);
        assert!(app.show_error_log);
    }

    #[test]
    fn local_send_and_controller_errors_are_retained_in_error_log() {
        let mut send = app_with_channel(SEND_TAB, test_channel(false, false, false));
        select_send_fd(&mut send);
        assert_eq!(send.error_log.len(), 1);
        assert_eq!(send.error_log[0].source, "Send");
        assert!(send.error_log[0].message.contains("Classical CAN"));
        send.handle_key(key(KeyCode::Enter));
        send.handle_key(key(KeyCode::Char('!')));
        let send_log = rendered(&send).0;
        assert!(send_log.contains("[Send]"));
        assert!(send_log.contains("Classical CAN"));

        let mut controller = App {
            tab: CONTROLLER_TAB,
            ..App::default()
        };
        controller.handle_key(key(KeyCode::Enter));
        assert_eq!(controller.error_log.len(), 1);
        assert_eq!(controller.error_log[0].source, "Controller");
        assert!(
            controller.error_log[0]
                .message
                .contains("snapshot is unavailable")
        );
        controller.handle_key(key(KeyCode::Enter));
        controller.handle_key(key(KeyCode::Char('!')));
        let controller_log = rendered(&controller).0;
        assert!(controller_log.contains("[Controller]"));
        assert!(controller_log.contains("snapshot is unavailable"));
    }

    #[test]
    fn error_log_is_bounded_and_dropped_updates_are_not_duplicated() {
        let mut app = App::default();
        app.apply_runtime_event(RuntimeEvent::Status {
            dropped_events: 2,
            recording: false,
        });
        app.apply_runtime_event(RuntimeEvent::Status {
            dropped_events: 2,
            recording: false,
        });
        assert_eq!(app.error_log.len(), 1);

        for index in 0..ERROR_LOG_CAPACITY + 5 {
            app.record_error("Test", format!("failure {index}"));
        }
        assert_eq!(app.error_log.len(), ERROR_LOG_CAPACITY);
        assert_eq!(app.error_log.front().unwrap().sequence, 7);
        assert_eq!(app.error_log.back().unwrap().sequence, 106);
    }

    #[test]
    fn table_navigation_keeps_page_selections_independent_and_bounded() {
        let mut empty = App::default();
        for tab in [MESSAGES_TAB, SIGNALS_TAB, PLOTS_TAB] {
            empty.tab = tab;
            empty.handle_key(key(KeyCode::Down));
        }
        assert_eq!(empty.selected_message, 0);
        assert_eq!(empty.selected_signal_row, 0);
        assert_eq!(empty.selected_signal, 0);

        let mut app = App::default();
        app.push_frame(
            test_frame_with_id(1, 0x123),
            Some(test_message("First", &[("One", 1.0), ("Two", 2.0)])),
        );
        app.push_frame(
            test_frame_with_id(2, 0x124),
            Some(test_message("Second", &[("Three", 3.0)])),
        );

        app.tab = MESSAGES_TAB;
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_message, 1);
        assert_eq!(app.selected_signal_row, 0);
        assert_eq!(app.selected_signal, 0);

        app.tab = SIGNALS_TAB;
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_message, 1);
        assert_eq!(app.selected_signal_row, 2);
        assert_eq!(app.selected_signal, 0);

        app.tab = PLOTS_TAB;
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_message, 1);
        assert_eq!(app.selected_signal_row, 2);
        assert_eq!(app.selected_signal, 2);

        app.tab = TRACE_TAB;
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.selected_message, 1);
        assert_eq!(app.selected_signal_row, 2);
        assert_eq!(app.selected_signal, 2);
    }

    #[test]
    fn tables_use_controller_style_for_the_selected_row() {
        let mut app = App::default();
        app.push_frame(
            test_frame_with_id(1, 0x123),
            Some(test_message("First", &[("One", 1.0), ("Two", 2.0)])),
        );
        app.push_frame(
            test_frame_with_id(2, 0x124),
            Some(test_message("Second", &[("Three", 3.0)])),
        );

        for tab in [MESSAGES_TAB, SIGNALS_TAB, PLOTS_TAB] {
            app.tab = tab;
            app.handle_key(key(KeyCode::Down));
            let (text, highlighted) = rendered(&app);
            assert!(text.contains('>'), "tab {tab} has no selection marker");
            assert!(highlighted > 0, "tab {tab} has no highlighted cells");
        }
    }

    #[test]
    fn signal_row_selection_clamps_when_decoded_rows_shrink() {
        let mut app = App::default();
        app.push_frame(
            test_frame(1),
            Some(test_message("Engine", &[("One", 1.0), ("Two", 2.0)])),
        );
        app.tab = SIGNALS_TAB;
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_signal_row, 1);

        app.push_frame(test_frame(2), Some(test_message("Engine", &[("One", 1.5)])));

        assert_eq!(app.selected_signal_row, 0);
    }

    #[test]
    fn trace_and_send_highlight_active_editors_and_rows() {
        let mut app = App::default();
        app.handle_key(key(KeyCode::Char('/')));
        assert!(rendered(&app).1 > 0);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(rendered(&app).1, 0);

        app.tab = SEND_TAB;
        let (text, highlighted) = rendered(&app);
        assert!(text.contains("Messages [ACTIVE]"));
        assert!(highlighted > 0);
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Enter));
        assert!(rendered(&app).0.contains("Edit name"));
        app.handle_key(key(KeyCode::Esc));
    }

    #[test]
    fn controller_space_edits_link_instead_of_pausing_trace() {
        let mut app = App {
            tab: CONTROLLER_TAB,
            ..App::default()
        };
        app.apply_runtime_event(channel_status(
            test_channel(true, true, true),
            test_controller(),
        ));

        assert_eq!(app.handle_key(key(KeyCode::Char(' '))), None);
        assert!(app.paused_trace.is_none());
        assert_eq!(app.handle_key(key(KeyCode::Char('a'))), None);
        assert_eq!(
            app.handle_key(key(KeyCode::Char('y'))),
            Some(UserCommand::ControllerApply {
                channel: "default".to_owned(),
                config: ControllerConfig {
                    up: Some(false),
                    ..ControllerConfig::default()
                },
            })
        );
    }

    #[test]
    fn channel_event_exposes_actual_send_target() {
        let mut app = App::default();
        app.apply_runtime_event(channel_status(
            test_channel(true, false, true),
            test_controller(),
        ));
        let channel = app.channels[0].view.as_ref().unwrap();
        assert_eq!(channel.capabilities.interface, "vcan0");
        assert!(!channel.capabilities.fd_socket);
        assert!(channel.local_echo);
    }

    #[test]
    fn channel_status_updates_send_and_controller_from_one_snapshot() {
        let mut app = App::default();
        let mut controller = test_controller();
        controller.state = ControllerState::ErrorPassive;
        controller.error_counters = Some(ErrorCounters { tx: 128, rx: 0 });
        let mut channel = test_channel(false, false, false);
        channel.capabilities.controller_state = controller.state;

        app.apply_runtime_event(channel_status(channel, controller));

        app.tab = SEND_TAB;
        assert!(rendered(&app).0.contains("controller=error-passive"));
        app.tab = CONTROLLER_TAB;
        let controller_text = rendered(&app).0;
        assert!(controller_text.contains("error-passive"));
        assert!(controller_text.contains("128"));
    }

    #[test]
    fn switches_active_channel_and_routes_commands_to_it() {
        let mut app = App::with_channels(
            PlotConfig::default(),
            vec![
                TuiChannelConfig {
                    name: "powertrain".to_owned(),
                    send_messages: Vec::new(),
                },
                TuiChannelConfig {
                    name: "chassis".to_owned(),
                    send_messages: Vec::new(),
                },
            ],
        );
        app.channels[0].view = Some(test_channel_on("can0", true, true, true));
        app.channels[1].view = Some(test_channel_on("can1", true, true, true));
        app.tab = SEND_TAB;

        let first = rendered(&app).0;
        assert!(first.contains("Channel powertrain (1/2) interface=can0"));
        assert!(matches!(
            app.handle_key(key(KeyCode::Char('s'))),
            Some(UserCommand::Send { channel, .. }) if channel == "powertrain"
        ));

        app.handle_key(key(KeyCode::Char(']')));
        let second = rendered(&app).0;
        assert!(second.contains("Channel chassis (2/2) interface=can1"));
        assert!(matches!(
            app.handle_key(key(KeyCode::Char('s'))),
            Some(UserCommand::Send { channel, .. }) if channel == "chassis"
        ));

        app.handle_key(key(KeyCode::Char('[')));
        assert_eq!(app.active_channel, 0);
    }

    #[test]
    fn keeps_send_and_controller_state_isolated_per_channel() {
        let mut app = App::with_channels(
            PlotConfig::default(),
            vec![
                TuiChannelConfig {
                    name: "classic".to_owned(),
                    send_messages: Vec::new(),
                },
                TuiChannelConfig {
                    name: "fd".to_owned(),
                    send_messages: Vec::new(),
                },
            ],
        );
        let mut classic_controller = test_controller();
        classic_controller.interface = "can0".to_owned();
        let mut fd_controller = test_controller();
        fd_controller.interface = "can1".to_owned();
        app.apply_runtime_event(RuntimeEvent::ChannelStatus {
            channel: "classic".to_owned(),
            view: test_channel_on("can0", false, false, false),
            controller: classic_controller,
        });
        app.apply_runtime_event(RuntimeEvent::ChannelStatus {
            channel: "fd".to_owned(),
            view: test_channel_on("can1", true, true, true),
            controller: fd_controller,
        });

        app.tab = SEND_TAB;
        select_send_fd(&mut app);
        assert_eq!(app.error_log.len(), 1);
        assert!(app.error_log[0].message.starts_with("[classic]"));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Char(']')));
        select_send_fd(&mut app);
        assert!(rendered(&app).0.contains("FD+BRS") || rendered(&app).0.contains("can_fd"));
        assert_eq!(app.error_log.len(), 1);

        app.tab = CONTROLLER_TAB;
        assert!(rendered(&app).0.contains("can1"));
        app.handle_key(key(KeyCode::Char('[')));
        assert!(rendered(&app).0.contains("can0"));
    }

    #[test]
    fn separates_identical_decoded_ids_and_signals_by_interface() {
        let mut app = App::default();
        app.push_frame(
            test_frame_on("can0", 1, 0x123),
            Some(test_message("Engine", &[("Speed", 10.0)])),
        );
        app.push_frame(
            test_frame_on("can1", 2, 0x123),
            Some(test_message("Engine", &[("Speed", 20.0)])),
        );

        assert_eq!(app.latest_decoded.len(), 2);
        assert_eq!(app.signal_series.len(), 2);
        assert_eq!(app.statistics.snapshot().len(), 2);

        app.tab = SIGNALS_TAB;
        let signals = rendered(&app).0;
        assert!(signals.contains("can0"));
        assert!(signals.contains("can1"));

        app.tab = PLOTS_TAB;
        let plots = rendered(&app).0;
        assert!(plots.contains("can0"), "{plots}");
        assert!(plots.contains("can1"), "{plots}");
    }

    #[test]
    fn edits_and_emits_a_send_request() {
        let mut app = app_with_channel(SEND_TAB, test_channel(true, true, true));
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Enter));
        for _ in 0..3 {
            app.handle_key(key(KeyCode::Down));
        }
        app.handle_key(key(KeyCode::Char(' ')));
        let command = app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(
            command,
            Some(UserCommand::Send {
                channel: "default".to_owned(),
                request: SendRequest {
                    entry_id: 1,
                    id: "0x124".to_owned(),
                    data: String::new(),
                    is_fd: true,
                    bit_rate_switch: false,
                },
            })
        );
    }

    #[test]
    fn rejects_fd_on_a_classical_only_controller() {
        let mut app = app_with_channel(
            SEND_TAB,
            ChannelView {
                capabilities: ChannelCapabilities {
                    interface: "can0".to_owned(),
                    driver: Some("peak_usb".to_owned()),
                    is_virtual: false,
                    link_up: true,
                    controller_state: ControllerState::ErrorActive,
                    fd_socket: false,
                    can_fd_capable: false,
                    fd_mode_enabled: false,
                },
                local_echo: true,
            },
        );

        select_send_fd(&mut app);

        let text = rendered(&app).0;
        assert!(text.contains("reports Classical CAN"));
        assert!(text.contains("Send error"));
    }

    #[test]
    fn rejects_fd_when_the_socket_is_classical() {
        let mut app = app_with_channel(SEND_TAB, test_channel(true, false, true));

        select_send_fd(&mut app);

        let text = rendered(&app).0;
        assert!(text.contains("supports CAN FD"));
        assert!(text.contains("Send error"));
    }

    #[test]
    fn rejects_fd_when_controller_fd_mode_is_disabled() {
        let mut app = app_with_channel(SEND_TAB, test_channel(true, true, false));

        select_send_fd(&mut app);

        assert!(rendered(&app).0.contains("FD mode is disabled"));
    }

    #[test]
    fn toggles_fd_when_controller_and_socket_are_ready() {
        let mut app = app_with_channel(SEND_TAB, test_channel(true, true, true));

        select_send_fd(&mut app);
        let text = rendered(&app).0;
        assert!(text.contains("can_fd"));
        assert!(text.contains("yes"));

        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(rendered(&app).0.contains("FD+BRS"));

        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(rendered(&app).0.contains("Classic"));
    }

    #[test]
    fn presents_structured_send_constraints_and_raw_errors() {
        let mut channel = test_channel(true, true, true);
        channel.capabilities.interface = "can0".to_owned();
        channel.capabilities.link_up = false;
        let mut app = app_with_channel(TRACE_TAB, channel);

        app.apply_runtime_event(RuntimeEvent::SendError {
            channel: "default".to_owned(),
            failure: SendFailureView {
                entry_id: Some(1),
                error: Some("Network is down (os error 100)".to_owned()),
                constraints: vec![ChannelConstraint::LinkDown],
            },
        });

        let error = app.channels[0].last_send_error.as_deref().unwrap();
        assert!(error.contains("Network is down (os error 100)"));
        assert!(error.contains("interface `can0` is DOWN"));
    }

    fn select_send_fd(app: &mut App) {
        app.handle_key(key(KeyCode::Right));
        for _ in 0..4 {
            app.handle_key(key(KeyCode::Down));
        }
        app.handle_key(key(KeyCode::Char(' ')));
    }

    #[test]
    fn renders_every_tab_on_a_small_terminal() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::default();
        app.push_frame(
            test_frame(1),
            Some(DecodedMessageView {
                name: "EngineData".to_owned(),
                signals: vec![DecodedSignalView {
                    name: "Speed".to_owned(),
                    value: "12.3".to_owned(),
                    numeric_value: 12.3,
                    unit: "km/h".to_owned(),
                }],
            }),
        );
        for tab in 0..TABS.len() {
            app.tab = tab;
            terminal.draw(|frame| app.render(frame)).unwrap();
        }
    }

    #[test]
    fn retains_bounded_numeric_signal_history() {
        let mut app = App::with_plot_config(PlotConfig {
            history_samples: 2,
            window: Duration::from_secs(5),
            autoscale: true,
        });
        for (timestamp, value) in [(1, 1.0), (2, 2.0), (3, 3.0)] {
            app.push_frame(
                test_frame(timestamp),
                Some(DecodedMessageView {
                    name: "EngineData".to_owned(),
                    signals: vec![DecodedSignalView {
                        name: "Speed".to_owned(),
                        value: value.to_string(),
                        numeric_value: value,
                        unit: "km/h".to_owned(),
                    }],
                }),
            );
        }
        assert_eq!(app.signal_series.len(), 1);
        assert_eq!(
            app.signal_series[0]
                .samples
                .iter()
                .map(|(_, value)| *value)
                .collect::<Vec<_>>(),
            [2.0, 3.0]
        );
    }
}
