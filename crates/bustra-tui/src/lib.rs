//! Terminal user interface for Bustra.

use std::{collections::VecDeque, io, time::Duration};

use bustra_core::{CanFrame, CanId, Direction, FrameStatistics};
use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction as LayoutDirection, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols,
    text::{Line, Span},
    widgets::{
        Axis, Block, Borders, Chart, Clear, Dataset, GraphType, Paragraph, Row, Table, Tabs, Wrap,
    },
};
use tokio::sync::mpsc;

const TRACE_CAPACITY: usize = 2_000;
const TABS: [&str; 6] = ["Trace", "Messages", "Signals", "Plots", "Send", "Status"];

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

#[derive(Debug)]
pub enum RuntimeEvent {
    Frame {
        frame: CanFrame,
        decoded: Option<DecodedMessageView>,
    },
    DecodeError(String),
    Channel {
        interface: String,
        fd_socket: bool,
        local_echo: bool,
    },
    Status {
        dropped_events: u64,
        recording: bool,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    pub id: String,
    pub data: String,
    pub is_fd: bool,
    pub bit_rate_switch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserCommand {
    Send(SendRequest),
    Quit,
}

#[derive(Debug, Clone)]
struct TraceEntry {
    frame: CanFrame,
    decoded: Option<DecodedMessageView>,
}

#[derive(Debug, Clone)]
struct SignalSeries {
    id: CanId,
    message: String,
    signal: String,
    unit: String,
    samples: VecDeque<(i64, f64)>,
}

impl SignalSeries {
    fn label(&self) -> String {
        format!("{}.{}", self.message, self.signal)
    }

    fn latest(&self) -> Option<f64> {
        self.samples.back().map(|(_, value)| *value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Editor {
    Search,
    SendId,
    SendData,
}

struct App {
    tab: usize,
    trace: VecDeque<TraceEntry>,
    paused_trace: Option<Vec<TraceEntry>>,
    statistics: FrameStatistics,
    latest_decoded: Vec<(CanId, DecodedMessageView)>,
    signal_series: Vec<SignalSeries>,
    selected_message: usize,
    selected_signal: usize,
    plot_config: PlotConfig,
    editor: Option<Editor>,
    search: String,
    send_id: String,
    send_data: String,
    send_fd: bool,
    send_brs: bool,
    show_help: bool,
    rx: u64,
    tx: u64,
    decode_errors: u64,
    dropped_events: u64,
    recording: bool,
    last_error: Option<String>,
    target_interface: Option<String>,
    fd_socket: bool,
    local_echo: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::with_plot_config(PlotConfig::default())
    }
}

impl App {
    fn with_plot_config(plot_config: PlotConfig) -> Self {
        Self {
            tab: 0,
            trace: VecDeque::with_capacity(TRACE_CAPACITY),
            paused_trace: None,
            statistics: FrameStatistics::default(),
            latest_decoded: Vec::new(),
            signal_series: Vec::new(),
            selected_message: 0,
            selected_signal: 0,
            plot_config,
            editor: None,
            search: String::new(),
            send_id: "0x123".to_owned(),
            send_data: String::new(),
            send_fd: false,
            send_brs: false,
            show_help: false,
            rx: 0,
            tx: 0,
            decode_errors: 0,
            dropped_events: 0,
            recording: false,
            last_error: None,
            target_interface: None,
            fd_socket: false,
            local_echo: true,
        }
    }

    fn apply_runtime_event(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::Frame { frame, decoded } => self.push_frame(frame, decoded),
            RuntimeEvent::DecodeError(error) => {
                self.decode_errors += 1;
                self.last_error = Some(error);
            }
            RuntimeEvent::Channel {
                interface,
                fd_socket,
                local_echo,
            } => {
                self.target_interface = Some(interface);
                self.fd_socket = fd_socket;
                self.local_echo = local_echo;
            }
            RuntimeEvent::Status {
                dropped_events,
                recording,
            } => {
                self.dropped_events = dropped_events;
                self.recording = recording;
            }
            RuntimeEvent::Error(error) => self.last_error = Some(error),
        }
    }

    fn push_frame(&mut self, frame: CanFrame, decoded: Option<DecodedMessageView>) {
        self.statistics.update(&frame);
        match frame.direction {
            Direction::Rx => self.rx += 1,
            Direction::Tx => self.tx += 1,
        }
        if let Some(message) = &decoded {
            self.update_signal_series(frame.timestamp_ns, frame.id, message);
            if let Some((_, current)) = self
                .latest_decoded
                .iter_mut()
                .find(|(id, _)| *id == frame.id)
            {
                *current = message.clone();
            } else {
                self.latest_decoded.push((frame.id, message.clone()));
                self.latest_decoded.sort_by_key(|(id, _)| *id);
            }
        }
        if self.trace.len() == TRACE_CAPACITY {
            self.trace.pop_front();
        }
        self.trace.push_back(TraceEntry { frame, decoded });
    }

    fn update_signal_series(&mut self, timestamp_ns: i64, id: CanId, message: &DecodedMessageView) {
        for signal in &message.signals {
            if !signal.numeric_value.is_finite() {
                continue;
            }
            let index = self
                .signal_series
                .iter()
                .position(|series| {
                    series.id == id
                        && series.message == message.name
                        && series.signal == signal.name
                })
                .unwrap_or_else(|| {
                    self.signal_series.push(SignalSeries {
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

    fn handle_key(&mut self, key: KeyEvent) -> Option<UserCommand> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(UserCommand::Quit);
        }
        if let Some(editor) = self.editor {
            return self.handle_editor_key(editor, key.code);
        }
        match key.code {
            KeyCode::Char('q') => Some(UserCommand::Quit),
            KeyCode::Tab => {
                self.tab = (self.tab + 1) % TABS.len();
                None
            }
            KeyCode::BackTab => {
                self.tab = (self.tab + TABS.len() - 1) % TABS.len();
                None
            }
            KeyCode::Char(' ') => {
                if self.paused_trace.is_some() {
                    self.paused_trace = None;
                } else {
                    self.paused_trace = Some(self.trace.iter().cloned().collect());
                }
                None
            }
            KeyCode::Char('/') => {
                self.editor = Some(Editor::Search);
                None
            }
            KeyCode::Char('?') => {
                self.show_help = !self.show_help;
                None
            }
            KeyCode::Esc => {
                self.show_help = false;
                None
            }
            KeyCode::Up => {
                if self.tab == 3 {
                    self.selected_signal = self.selected_signal.saturating_sub(1);
                } else {
                    self.selected_message = self.selected_message.saturating_sub(1);
                }
                None
            }
            KeyCode::Down => {
                if self.tab == 3 {
                    self.selected_signal = self
                        .selected_signal
                        .saturating_add(1)
                        .min(self.signal_series.len().saturating_sub(1));
                } else {
                    self.selected_message = self
                        .selected_message
                        .saturating_add(1)
                        .min(self.latest_decoded.len().saturating_sub(1));
                }
                None
            }
            KeyCode::Char('+') | KeyCode::Char('=') if self.tab == 3 => {
                self.plot_config.window = self
                    .plot_config
                    .window
                    .saturating_add(Duration::from_secs(1));
                None
            }
            KeyCode::Char('-') if self.tab == 3 => {
                self.plot_config.window = self
                    .plot_config
                    .window
                    .saturating_sub(Duration::from_secs(1))
                    .max(Duration::from_secs(1));
                None
            }
            KeyCode::Char('a') if self.tab == 3 => {
                self.plot_config.autoscale = !self.plot_config.autoscale;
                None
            }
            KeyCode::Char('i') if self.tab == 4 => {
                self.editor = Some(Editor::SendId);
                None
            }
            KeyCode::Char('d') if self.tab == 4 => {
                self.editor = Some(Editor::SendData);
                None
            }
            KeyCode::Char('f') if self.tab == 4 => {
                self.send_fd = !self.send_fd;
                if !self.send_fd {
                    self.send_brs = false;
                }
                None
            }
            KeyCode::Char('b') if self.tab == 4 && self.send_fd => {
                self.send_brs = !self.send_brs;
                None
            }
            KeyCode::Char('s') if self.tab == 4 => Some(UserCommand::Send(SendRequest {
                id: self.send_id.clone(),
                data: self.send_data.clone(),
                is_fd: self.send_fd,
                bit_rate_switch: self.send_brs,
            })),
            _ => None,
        }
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
            Editor::SendId => &mut self.send_id,
            Editor::SendData => &mut self.send_data,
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
        frame.render_widget(
            Tabs::new(titles)
                .select(self.tab)
                .block(Block::default().borders(Borders::ALL).title(" Bustra "))
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
            layout[0],
        );

        match self.tab {
            0 => self.render_trace(frame, layout[1]),
            1 => self.render_messages(frame, layout[1]),
            2 => self.render_signals(frame, layout[1]),
            3 => self.render_plots(frame, layout[1]),
            4 => self.render_send(frame, layout[1]),
            _ => self.render_status(frame, layout[1]),
        }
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
        let footer = format!(
            " {mode} | Rx {} Tx {} | / search  Space pause  Tab view  ? help  q quit ",
            self.rx, self.tx
        );
        frame.render_widget(
            Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
            layout[2],
        );
        if self.show_help {
            self.render_help(frame);
        }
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
                .title(format!(" Trace search={} ", self.search)),
        );
        frame.render_widget(table, area);
    }

    fn render_messages(&self, frame: &mut Frame<'_>, area: Rect) {
        let rows = self.statistics.snapshot().into_iter().map(|(key, stats)| {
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
        .block(Block::default().borders(Borders::ALL).title(" Messages "));
        frame.render_widget(table, area);
    }

    fn render_signals(&self, frame: &mut Frame<'_>, area: Rect) {
        let items = self.latest_decoded.iter().flat_map(|(id, message)| {
            message.signals.iter().map(move |signal| {
                Row::new(vec![
                    id.to_string(),
                    message.name.clone(),
                    signal.name.clone(),
                    signal.value.clone(),
                    signal.unit.clone(),
                ])
            })
        });
        let table = Table::new(
            items,
            [
                Constraint::Length(9),
                Constraint::Length(20),
                Constraint::Length(24),
                Constraint::Length(18),
                Constraint::Min(8),
            ],
        )
        .header(Row::new(["ID", "Message", "Signal", "Value", "Unit"]))
        .block(Block::default().borders(Borders::ALL).title(" Signals "));
        frame.render_widget(table, area);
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
            .constraints([Constraint::Length(38), Constraint::Min(30)])
            .split(area);
        let rows = self
            .signal_series
            .iter()
            .enumerate()
            .map(|(index, series)| {
                let style = if index == self.selected_signal {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Row::new(vec![
                    series.id.to_string(),
                    series.label(),
                    series
                        .latest()
                        .map_or_else(|| "-".to_owned(), |value| format!("{value:.3}")),
                    series.unit.clone(),
                ])
                .style(style)
            });
        frame.render_widget(
            Table::new(
                rows,
                [
                    Constraint::Length(9),
                    Constraint::Min(14),
                    Constraint::Length(10),
                    Constraint::Length(7),
                ],
            )
            .header(Row::new(["ID", "Signal", "Latest", "Unit"]))
            .block(Block::default().borders(Borders::ALL).title(" Signals ")),
            areas[0],
        );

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
        let text = vec![
            Line::from(vec![
                Span::styled("Target: ", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(self.target_interface.as_deref().unwrap_or("unknown")),
                Span::raw(format!(
                    "    socket={} local-echo={}",
                    if self.fd_socket {
                        "CAN FD"
                    } else {
                        "Classical"
                    },
                    if self.local_echo { "on" } else { "off" }
                )),
            ]),
            Line::from(vec![
                Span::styled("ID:   ", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(&self.send_id),
                Span::raw("    (i to edit)"),
            ]),
            Line::from(vec![
                Span::styled("Data: ", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(if self.send_data.is_empty() {
                    "<empty>"
                } else {
                    &self.send_data
                }),
                Span::raw("    (d to edit)"),
            ]),
            Line::from(format!(
                "Mode: {}{}    (f toggles FD, b toggles BRS)",
                if self.send_fd {
                    "CAN FD"
                } else {
                    "Classical CAN"
                },
                if self.send_brs { " + BRS" } else { "" }
            )),
            Line::from(""),
            Line::styled(
                "Press s to send",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        frame.render_widget(
            Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL).title(" Send "))
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_status(&self, frame: &mut Frame<'_>, area: Rect) {
        let error = self.last_error.as_deref().unwrap_or("none");
        let text = format!(
            "Interface:       {}\nSocket mode:     {}\nLocal echo:      {}\nReceived:        {}\nTransmitted:     {}\nDropped events:  {}\nDecode errors:   {}\nRecording:       {}\nLast error:      {}",
            self.target_interface.as_deref().unwrap_or("unknown"),
            if self.fd_socket {
                "CAN FD"
            } else {
                "Classical"
            },
            if self.local_echo { "on" } else { "off" },
            self.rx,
            self.tx,
            self.dropped_events,
            self.decode_errors,
            if self.recording { "active" } else { "off" },
            error
        );
        frame.render_widget(
            Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL).title(" Status "))
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_help(&self, frame: &mut Frame<'_>) {
        let area = centered_rect(64, 60, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(
                "Global\n  q / Ctrl-C  Quit\n  Tab          Next view\n  Shift-Tab    Previous view\n  /            Edit search\n  Space        Pause/resume Trace presentation\n  ? / Esc      Toggle help\n\nPlots view\n  Up / Down    Select signal\n  + / -        Change time window\n  a            Toggle autoscale/include-zero\n\nSend view\n  i            Edit CAN ID\n  d            Edit hexadecimal data\n  f            Toggle CAN FD\n  b            Toggle BRS\n  s            Send frame",
            )
            .alignment(Alignment::Left)
            .block(Block::default().borders(Borders::ALL).title(" Help ")),
            area,
        );
    }
}

pub async fn run(
    events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
) -> io::Result<()> {
    run_with_config(events, commands, PlotConfig::default()).await
}

pub async fn run_with_config(
    mut events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = run_loop(&mut terminal, &mut events, &commands, plot_config).await;
    ratatui::try_restore()?;
    result
}

async fn run_loop(
    terminal: &mut ratatui::DefaultTerminal,
    events: &mut mpsc::Receiver<RuntimeEvent>,
    commands: &mpsc::Sender<UserCommand>,
    plot_config: PlotConfig,
) -> io::Result<()> {
    let mut app = App::with_plot_config(plot_config);
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    loop {
        terminal.draw(|frame| app.render(frame))?;
        tokio::select! {
            _ = tick.tick() => {}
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
    use bustra_core::{CanId, Direction};
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn test_frame(timestamp: i64) -> CanFrame {
        CanFrame::data(
            timestamp,
            "vcan0",
            Direction::Rx,
            CanId::Standard(0x123),
            vec![1, 2],
            false,
        )
        .unwrap()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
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
    fn channel_event_exposes_actual_send_target() {
        let mut app = App::default();
        app.apply_runtime_event(RuntimeEvent::Channel {
            interface: "vcan0".to_owned(),
            fd_socket: false,
            local_echo: true,
        });
        assert_eq!(app.target_interface.as_deref(), Some("vcan0"));
        assert!(!app.fd_socket);
        assert!(app.local_echo);
    }

    #[test]
    fn edits_and_emits_a_send_request() {
        let mut app = App {
            tab: 4,
            ..App::default()
        };
        app.handle_key(key(KeyCode::Char('i')));
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Char('f')));
        let command = app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(
            command,
            Some(UserCommand::Send(SendRequest {
                id: "0x124".to_owned(),
                data: String::new(),
                is_fd: true,
                bit_rate_switch: false,
            }))
        );
    }

    #[test]
    fn renders_every_tab_on_a_small_terminal() {
        let backend = TestBackend::new(100, 30);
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
