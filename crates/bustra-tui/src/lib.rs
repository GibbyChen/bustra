//! Terminal user interface for Bustra.

use std::{collections::VecDeque, io, time::Duration};

use bustra_core::{CanFrame, CanId, Direction, FrameStatistics};
use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction as LayoutDirection, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, Tabs, Wrap},
};
use tokio::sync::mpsc;

const TRACE_CAPACITY: usize = 2_000;
const TABS: [&str; 5] = ["Trace", "Messages", "Signals", "Send", "Status"];

#[derive(Debug, Clone)]
pub struct DecodedMessageView {
    pub name: String,
    pub signals: Vec<DecodedSignalView>,
}

#[derive(Debug, Clone)]
pub struct DecodedSignalView {
    pub name: String,
    pub value: String,
    pub unit: String,
}

#[derive(Debug)]
pub enum RuntimeEvent {
    Frame {
        frame: CanFrame,
        decoded: Option<DecodedMessageView>,
    },
    DecodeError(String),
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
    selected_message: usize,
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
}

impl Default for App {
    fn default() -> Self {
        Self {
            tab: 0,
            trace: VecDeque::with_capacity(TRACE_CAPACITY),
            paused_trace: None,
            statistics: FrameStatistics::default(),
            latest_decoded: Vec::new(),
            selected_message: 0,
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
        }
    }
}

impl App {
    fn apply_runtime_event(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::Frame { frame, decoded } => self.push_frame(frame, decoded),
            RuntimeEvent::DecodeError(error) => {
                self.decode_errors += 1;
                self.last_error = Some(error);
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
                self.selected_message = self.selected_message.saturating_sub(1);
                None
            }
            KeyCode::Down => {
                self.selected_message = self
                    .selected_message
                    .saturating_add(1)
                    .min(self.latest_decoded.len().saturating_sub(1));
                None
            }
            KeyCode::Char('i') if self.tab == 3 => {
                self.editor = Some(Editor::SendId);
                None
            }
            KeyCode::Char('d') if self.tab == 3 => {
                self.editor = Some(Editor::SendData);
                None
            }
            KeyCode::Char('f') if self.tab == 3 => {
                self.send_fd = !self.send_fd;
                if !self.send_fd {
                    self.send_brs = false;
                }
                None
            }
            KeyCode::Char('b') if self.tab == 3 && self.send_fd => {
                self.send_brs = !self.send_brs;
                None
            }
            KeyCode::Char('s') if self.tab == 3 => Some(UserCommand::Send(SendRequest {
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
            3 => self.render_send(frame, layout[1]),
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

    fn render_send(&self, frame: &mut Frame<'_>, area: Rect) {
        let text = vec![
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
            "Received:        {}\nTransmitted:     {}\nDropped events:  {}\nDecode errors:   {}\nRecording:       {}\nLast error:      {}",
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
                "Global\n  q / Ctrl-C  Quit\n  Tab          Next view\n  Shift-Tab    Previous view\n  /            Edit search\n  Space        Pause/resume Trace presentation\n  ? / Esc      Toggle help\n\nSend view\n  i            Edit CAN ID\n  d            Edit hexadecimal data\n  f            Toggle CAN FD\n  b            Toggle BRS\n  s            Send frame",
            )
            .alignment(Alignment::Left)
            .block(Block::default().borders(Borders::ALL).title(" Help ")),
            area,
        );
    }
}

pub async fn run(
    mut events: mpsc::Receiver<RuntimeEvent>,
    commands: mpsc::Sender<UserCommand>,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = run_loop(&mut terminal, &mut events, &commands).await;
    ratatui::try_restore()?;
    result
}

async fn run_loop(
    terminal: &mut ratatui::DefaultTerminal,
    events: &mut mpsc::Receiver<RuntimeEvent>,
    commands: &mpsc::Sender<UserCommand>,
) -> io::Result<()> {
    let mut app = App::default();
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
    fn edits_and_emits_a_send_request() {
        let mut app = App {
            tab: 3,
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
                    unit: "km/h".to_owned(),
                }],
            }),
        );
        for tab in 0..TABS.len() {
            app.tab = tab;
            terminal.draw(|frame| app.render(frame)).unwrap();
        }
    }
}
