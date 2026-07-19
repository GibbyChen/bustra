use std::str::FromStr;

use bustra_core::CanId;
use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, TableState, Wrap},
};

use crate::{
    ChannelView, centered_rect, format_channel_constraint, on_off, selected_row_style, yes_no,
};

const PROPERTIES: [SendProperty; 13] = [
    SendProperty::Name,
    SendProperty::Id,
    SendProperty::Data,
    SendProperty::Mode,
    SendProperty::Fd,
    SendProperty::Brs,
    SendProperty::PeriodMs,
    SendProperty::InitialDelayMs,
    SendProperty::Count,
    SendProperty::State,
    SendProperty::Sent,
    SendProperty::Missed,
    SendProperty::LastError,
];

fn focus_row_style(active: bool, retain_inactive_context: bool) -> Style {
    if active {
        selected_row_style()
    } else if retain_inactive_context {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    Manual,
    Periodic,
}

impl SendMode {
    const fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Periodic => "Periodic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessageConfig {
    pub name: String,
    pub id: String,
    pub data: String,
    pub mode: SendMode,
    pub is_fd: bool,
    pub bit_rate_switch: bool,
    pub period_ms: u64,
    pub initial_delay_ms: u64,
    pub count: Option<u64>,
}

impl Default for SendMessageConfig {
    fn default() -> Self {
        Self {
            name: "Frame 1".to_owned(),
            id: "0x123".to_owned(),
            data: String::new(),
            mode: SendMode::Manual,
            is_fd: false,
            bit_rate_switch: false,
            period_ms: 100,
            initial_delay_ms: 0,
            count: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    pub entry_id: u64,
    pub id: String,
    pub data: String,
    pub is_fd: bool,
    pub bit_rate_switch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodicSendRequest {
    pub frame: SendRequest,
    pub period_ms: u64,
    pub initial_delay_ms: u64,
    pub count: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendTaskState {
    Idle,
    Running,
    Completed,
    Stopped,
    Failed,
}

impl SendTaskState {
    const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendTaskStatusView {
    pub entry_id: u64,
    pub state: SendTaskState,
    pub sent: u64,
    pub missed_deadlines: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendAction {
    Send(SendRequest),
    Start(PeriodicSendRequest),
    Stop(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendKeyResult {
    Ignored,
    Handled,
    Action(SendAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendFocus {
    Messages,
    Properties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendProperty {
    Name,
    Id,
    Data,
    Mode,
    Fd,
    Brs,
    PeriodMs,
    InitialDelayMs,
    Count,
    State,
    Sent,
    Missed,
    LastError,
}

impl SendProperty {
    const fn group(self) -> &'static str {
        match self {
            Self::Name | Self::Id | Self::Data => "Frame",
            Self::Mode | Self::Fd | Self::Brs => "Transmit",
            Self::PeriodMs | Self::InitialDelayMs | Self::Count => "Schedule",
            Self::State | Self::Sent | Self::Missed | Self::LastError => "Runtime",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Id => "id",
            Self::Data => "data",
            Self::Mode => "mode",
            Self::Fd => "can_fd",
            Self::Brs => "brs",
            Self::PeriodMs => "period_ms",
            Self::InitialDelayMs => "initial_delay_ms",
            Self::Count => "count",
            Self::State => "state",
            Self::Sent => "sent",
            Self::Missed => "missed_deadlines",
            Self::LastError => "last_error",
        }
    }

    const fn is_runtime(self) -> bool {
        matches!(
            self,
            Self::State | Self::Sent | Self::Missed | Self::LastError
        )
    }

    const fn is_toggle(self) -> bool {
        matches!(self, Self::Mode | Self::Fd | Self::Brs)
    }
}

#[derive(Debug, Clone)]
struct SendMessage {
    entry_id: u64,
    config: SendMessageConfig,
    state: SendTaskState,
    sent: u64,
    missed_deadlines: u64,
    last_error: Option<String>,
}

impl SendMessage {
    fn new(entry_id: u64, config: SendMessageConfig) -> Self {
        Self {
            entry_id,
            config,
            state: SendTaskState::Idle,
            sent: 0,
            missed_deadlines: 0,
            last_error: None,
        }
    }

    const fn is_running(&self) -> bool {
        matches!(self.state, SendTaskState::Running)
    }

    fn send_request(&self) -> SendRequest {
        SendRequest {
            entry_id: self.entry_id,
            id: self.config.id.clone(),
            data: self.config.data.clone(),
            is_fd: self.config.is_fd,
            bit_rate_switch: self.config.bit_rate_switch,
        }
    }
}

#[derive(Debug, Clone)]
struct PropertyInput {
    property: SendProperty,
    value: String,
}

pub(crate) struct SendEditor {
    messages: Vec<SendMessage>,
    selected_message: usize,
    selected_property: usize,
    focus: SendFocus,
    input: Option<PropertyInput>,
    error: Option<String>,
    pending_local_error: Option<String>,
    status: Option<String>,
    next_entry_id: u64,
}

impl Default for SendEditor {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl SendEditor {
    pub(crate) fn new(configs: Vec<SendMessageConfig>) -> Self {
        let configs = if configs.is_empty() {
            vec![SendMessageConfig::default()]
        } else {
            configs
        };
        let messages = configs
            .into_iter()
            .enumerate()
            .map(|(index, config)| SendMessage::new(index as u64 + 1, config))
            .collect::<Vec<_>>();
        Self {
            next_entry_id: messages.len() as u64 + 1,
            messages,
            selected_message: 0,
            selected_property: 0,
            focus: SendFocus::Messages,
            input: None,
            error: None,
            pending_local_error: None,
            status: None,
        }
    }

    pub(crate) fn has_modal(&self) -> bool {
        self.input.is_some() || self.error.is_some()
    }

    pub(crate) fn is_text_editing(&self) -> bool {
        self.input.is_some()
    }

    pub(crate) fn take_local_error(&mut self) -> Option<String> {
        self.pending_local_error.take()
    }

    pub(crate) fn operation_error(&mut self, entry_id: Option<u64>, error: String) {
        self.set_operation_error(entry_id, error);
    }

    fn local_operation_error(&mut self, entry_id: Option<u64>, error: String) {
        self.pending_local_error = Some(error.clone());
        self.set_operation_error(entry_id, error);
    }

    fn set_operation_error(&mut self, entry_id: Option<u64>, error: String) {
        if let Some(message) = entry_id.and_then(|id| self.message_mut(id)) {
            if !message.is_running() {
                message.state = SendTaskState::Failed;
            }
            message.last_error = Some(error.clone());
        }
        self.input = None;
        self.status = None;
        self.error = Some(error);
    }

    pub(crate) fn sent_once(&mut self, entry_id: u64) {
        if let Some(message) = self.message_mut(entry_id) {
            message.sent = message.sent.saturating_add(1);
            message.last_error = None;
            if !message.is_running() {
                message.state = SendTaskState::Idle;
            }
        }
        self.status = Some("frame sent".to_owned());
    }

    pub(crate) fn apply_task_status(&mut self, status: SendTaskStatusView) {
        if let Some(message) = self.message_mut(status.entry_id) {
            message.state = status.state;
            message.sent = status.sent;
            message.missed_deadlines = status.missed_deadlines;
            if status.state != SendTaskState::Failed || status.error.is_some() {
                message.last_error.clone_from(&status.error);
            }
        }
        if let Some(error) = status.error {
            self.error = Some(error);
            self.status = None;
        } else {
            self.status = Some(format!(
                "periodic task {}",
                status.state.label().to_lowercase()
            ));
        }
    }

    pub(crate) fn handle_key(
        &mut self,
        key: KeyCode,
        channel: Option<&ChannelView>,
    ) -> SendKeyResult {
        if self.error.is_some() {
            if matches!(key, KeyCode::Enter | KeyCode::Esc) {
                self.error = None;
            }
            return SendKeyResult::Handled;
        }
        if self.input.is_some() {
            return self.handle_input_key(key, channel);
        }
        match key {
            KeyCode::Left => {
                self.focus = SendFocus::Messages;
                SendKeyResult::Handled
            }
            KeyCode::Right => {
                self.focus = SendFocus::Properties;
                SendKeyResult::Handled
            }
            KeyCode::Up => {
                match self.focus {
                    SendFocus::Messages => {
                        self.selected_message = self.selected_message.saturating_sub(1);
                    }
                    SendFocus::Properties => {
                        self.selected_property = self.selected_property.saturating_sub(1);
                    }
                }
                SendKeyResult::Handled
            }
            KeyCode::Down => {
                match self.focus {
                    SendFocus::Messages => {
                        self.selected_message =
                            (self.selected_message + 1).min(self.messages.len().saturating_sub(1));
                    }
                    SendFocus::Properties => {
                        self.selected_property =
                            (self.selected_property + 1).min(PROPERTIES.len() - 1);
                    }
                }
                SendKeyResult::Handled
            }
            KeyCode::Char('n') => {
                self.add_message();
                SendKeyResult::Handled
            }
            KeyCode::Char('c') => {
                self.clone_selected();
                SendKeyResult::Handled
            }
            KeyCode::Delete | KeyCode::Char('x') => {
                self.delete_selected();
                SendKeyResult::Handled
            }
            KeyCode::Enter | KeyCode::Char('e') => {
                self.edit_selected(channel);
                SendKeyResult::Handled
            }
            KeyCode::Char(' ') => {
                self.toggle_selected(channel);
                SendKeyResult::Handled
            }
            KeyCode::Char('s') => self.send_selected(),
            KeyCode::Char('p') => self.toggle_periodic(),
            _ => SendKeyResult::Ignored,
        }
    }

    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, channel: Option<&ChannelView>) {
        let areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Percentage(38),
                Constraint::Min(10),
            ])
            .split(area);
        self.render_target(frame, areas[0], channel);
        self.render_messages(frame, areas[1]);
        self.render_properties(frame, areas[2]);
        if let Some(error) = &self.error {
            self.render_error(frame, error);
        } else if let Some(input) = &self.input {
            self.render_input(frame, input);
        }
    }

    fn render_target(&self, frame: &mut Frame<'_>, area: Rect, channel: Option<&ChannelView>) {
        let text = channel.map_or_else(
            || {
                vec![
                    Line::from("target=unknown driver=unknown link=unknown controller=unknown"),
                    Line::from("socket=unknown FD-capable=unknown mode=unknown echo=unknown"),
                ]
            },
            |channel| {
                let capabilities = &channel.capabilities;
                vec![
                    Line::from(format!(
                        "target={} driver={} link={} controller={}",
                        capabilities.interface,
                        capabilities.driver.as_deref().unwrap_or("unknown"),
                        if capabilities.link_up { "UP" } else { "DOWN" },
                        capabilities.controller_state.label(),
                    )),
                    Line::from(format!(
                        "socket={} FD-capable={} mode={} echo={}{}",
                        if capabilities.fd_socket {
                            "CAN FD"
                        } else {
                            "Classical"
                        },
                        yes_no(capabilities.can_fd_capable),
                        on_off(capabilities.fd_mode_enabled),
                        on_off(channel.local_echo),
                        self.status
                            .as_ref()
                            .map_or_else(String::new, |status| format!(" | {status}")),
                    )),
                ]
            },
        );
        frame.render_widget(
            Paragraph::new(text).block(Block::default().borders(Borders::ALL).title(" Send ")),
            area,
        );
    }

    fn render_messages(&self, frame: &mut Frame<'_>, area: Rect) {
        let rows = self.messages.iter().map(|message| {
            let bytes = payload_length(&message.config.data)
                .map_or_else(|_| "ERR".to_owned(), |length| length.to_string());
            Row::new(vec![
                message.config.name.clone(),
                message.config.id.clone(),
                bytes,
                message.config.mode.label().to_owned(),
                match (message.config.is_fd, message.config.bit_rate_switch) {
                    (true, true) => "FD+BRS".to_owned(),
                    (true, false) => "FD".to_owned(),
                    (false, _) => "Classic".to_owned(),
                },
                message.state.label().to_owned(),
                message.sent.to_string(),
            ])
        });
        let active = self.focus == SendFocus::Messages;
        let table = Table::new(
            rows,
            [
                Constraint::Percentage(24),
                Constraint::Length(13),
                Constraint::Length(6),
                Constraint::Length(10),
                Constraint::Length(10),
                Constraint::Length(11),
                Constraint::Min(7),
            ],
        )
        .header(
            Row::new(["Name", "ID", "Bytes", "Mode", "Frame", "State", "Sent"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .row_highlight_style(focus_row_style(active, true))
        .highlight_symbol(if active { "> " } else { "  " })
        .block(Block::default().borders(Borders::ALL).title(if active {
            " Messages [ACTIVE] "
        } else {
            " Messages "
        }));
        let mut state = TableState::default().with_selected(Some(self.selected_message));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn render_properties(&self, frame: &mut Frame<'_>, area: Rect) {
        let message = &self.messages[self.selected_message];
        let rows = PROPERTIES.iter().map(|property| {
            let support = self.property_support(*property, message);
            let row = Row::new(vec![
                property.group().to_owned(),
                property.label().to_owned(),
                self.property_value(*property, message),
                support.to_owned(),
            ]);
            if support != "editable" {
                row.style(Style::default().fg(Color::DarkGray))
            } else {
                row
            }
        });
        let active = self.focus == SendFocus::Properties;
        let table = Table::new(
            rows,
            [
                Constraint::Length(11),
                Constraint::Length(20),
                Constraint::Min(30),
                Constraint::Length(15),
            ],
        )
        .header(
            Row::new(["Group", "Property", "Value", "Support"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .row_highlight_style(focus_row_style(active, false))
        .highlight_symbol(if active { "> " } else { "  " })
        .block(Block::default().borders(Borders::ALL).title(if active {
            " Properties [ACTIVE] "
        } else {
            " Properties "
        }));
        let mut state = TableState::default().with_selected(Some(self.selected_property));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn render_error(&self, frame: &mut Frame<'_>, error: &str) {
        let area = centered_rect(72, 30, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(format!("{error}\n\nEnter/Esc: close"))
                .style(Style::default().fg(Color::Red))
                .block(Block::default().borders(Borders::ALL).title(" Send error "))
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_input(&self, frame: &mut Frame<'_>, input: &PropertyInput) {
        let area = centered_rect(64, 24, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(format!(
                "{}\n\nEnter: apply   Esc: cancel",
                if input.value.is_empty() {
                    "<empty>"
                } else {
                    &input.value
                }
            ))
            .style(selected_row_style().add_modifier(Modifier::BOLD))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Edit {} ", input.property.label())),
            )
            .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn add_message(&mut self) {
        let number = self.next_entry_id;
        let config = SendMessageConfig {
            name: format!("Frame {number}"),
            ..SendMessageConfig::default()
        };
        self.messages
            .push(SendMessage::new(self.next_entry_id, config));
        self.next_entry_id = self.next_entry_id.saturating_add(1);
        self.selected_message = self.messages.len() - 1;
        self.focus = SendFocus::Messages;
        self.status = Some("message added".to_owned());
    }

    fn clone_selected(&mut self) {
        let mut config = self.messages[self.selected_message].config.clone();
        config.name = format!("{} copy", config.name);
        self.messages
            .push(SendMessage::new(self.next_entry_id, config));
        self.next_entry_id = self.next_entry_id.saturating_add(1);
        self.selected_message = self.messages.len() - 1;
        self.focus = SendFocus::Messages;
        self.status = Some("message cloned".to_owned());
    }

    fn delete_selected(&mut self) {
        if self.messages[self.selected_message].is_running() {
            self.local_operation_error(
                None,
                "stop the periodic task before deleting this message".to_owned(),
            );
            return;
        }
        if self.messages.len() == 1 {
            self.local_operation_error(
                None,
                "the Send view must keep at least one message".to_owned(),
            );
            return;
        }
        self.messages.remove(self.selected_message);
        self.selected_message = self
            .selected_message
            .min(self.messages.len().saturating_sub(1));
        self.status = Some("message deleted".to_owned());
    }

    fn edit_selected(&mut self, channel: Option<&ChannelView>) {
        self.focus = SendFocus::Properties;
        let property = PROPERTIES[self.selected_property];
        if property.is_toggle() {
            self.toggle_selected(channel);
            return;
        }
        let message = &self.messages[self.selected_message];
        if message.is_running() {
            self.local_operation_error(
                None,
                "stop the periodic task before editing its properties".to_owned(),
            );
            return;
        }
        if property.is_runtime() {
            self.local_operation_error(None, format!("{} is read-only", property.label()));
            return;
        }
        if self.property_support(property, message) != "editable" {
            self.local_operation_error(
                None,
                format!("{} is inactive in Manual mode", property.label()),
            );
            return;
        }
        let value = self.property_value(property, message);
        self.input = Some(PropertyInput {
            property,
            value: if (property == SendProperty::Count && value == "unlimited")
                || (property == SendProperty::Data && value == "<empty>")
            {
                String::new()
            } else {
                value
            },
        });
        self.status = None;
    }

    fn toggle_selected(&mut self, channel: Option<&ChannelView>) {
        self.focus = SendFocus::Properties;
        let property = PROPERTIES[self.selected_property];
        if self.messages[self.selected_message].is_running() {
            self.local_operation_error(
                None,
                "stop the periodic task before editing its properties".to_owned(),
            );
            return;
        }
        match property {
            SendProperty::Mode => {
                let config = &mut self.messages[self.selected_message].config;
                config.mode = match config.mode {
                    SendMode::Manual => SendMode::Periodic,
                    SendMode::Periodic => SendMode::Manual,
                };
            }
            SendProperty::Fd => {
                let enabling = !self.messages[self.selected_message].config.is_fd;
                if enabling {
                    if let Some(error) = fd_enable_error(channel) {
                        self.local_operation_error(None, error);
                        return;
                    }
                    self.messages[self.selected_message].config.is_fd = true;
                } else {
                    let config = &mut self.messages[self.selected_message].config;
                    config.is_fd = false;
                    config.bit_rate_switch = false;
                }
            }
            SendProperty::Brs => {
                let config = &mut self.messages[self.selected_message].config;
                if !config.is_fd {
                    self.local_operation_error(None, "BRS requires CAN FD".to_owned());
                    return;
                }
                config.bit_rate_switch = !config.bit_rate_switch;
            }
            _ => {
                self.local_operation_error(
                    None,
                    format!("{} requires text editing", property.label()),
                );
                return;
            }
        }
        self.messages[self.selected_message].last_error = None;
        self.status = Some(format!("{} updated", property.label()));
    }

    fn handle_input_key(&mut self, key: KeyCode, channel: Option<&ChannelView>) -> SendKeyResult {
        match key {
            KeyCode::Esc => self.input = None,
            KeyCode::Enter => {
                let input = self.input.take().expect("input exists");
                if let Err(error) = self.commit_input(input.property, &input.value, channel) {
                    self.local_operation_error(None, error);
                }
            }
            KeyCode::Backspace => {
                if let Some(input) = &mut self.input {
                    input.value.pop();
                }
            }
            KeyCode::Char(character)
                if input_character_allowed(
                    self.input.as_ref().expect("input exists").property,
                    character,
                ) =>
            {
                if let Some(input) = &mut self.input {
                    input.value.push(character);
                }
            }
            _ => {}
        }
        SendKeyResult::Handled
    }

    fn commit_input(
        &mut self,
        property: SendProperty,
        value: &str,
        _channel: Option<&ChannelView>,
    ) -> Result<(), String> {
        let config = &mut self.messages[self.selected_message].config;
        match property {
            SendProperty::Name => {
                if value.trim().is_empty() {
                    return Err("name cannot be empty".to_owned());
                }
                config.name = value.to_owned();
            }
            SendProperty::Id => {
                CanId::from_str(value).map_err(|error| format!("invalid CAN ID: {error}"))?;
                config.id = value.to_owned();
            }
            SendProperty::Data => {
                let length = payload_length(value)?;
                let maximum = if config.is_fd { 64 } else { 8 };
                if length > maximum {
                    return Err(format!(
                        "payload has {length} bytes; {} allows at most {maximum}",
                        if config.is_fd {
                            "CAN FD"
                        } else {
                            "Classical CAN"
                        }
                    ));
                }
                config.data = value.to_owned();
            }
            SendProperty::PeriodMs => {
                let parsed = parse_u64(value, property)?;
                if parsed == 0 {
                    return Err("period_ms must be greater than zero".to_owned());
                }
                config.period_ms = parsed;
            }
            SendProperty::InitialDelayMs => {
                config.initial_delay_ms = parse_u64(value, property)?;
            }
            SendProperty::Count => {
                config.count = if value.trim().is_empty() {
                    None
                } else {
                    let parsed = parse_u64(value, property)?;
                    if parsed == 0 {
                        return Err("count must be greater than zero or empty".to_owned());
                    }
                    Some(parsed)
                };
            }
            SendProperty::Mode | SendProperty::Fd | SendProperty::Brs => {
                return Err(format!("{} is a toggle", property.label()));
            }
            SendProperty::State
            | SendProperty::Sent
            | SendProperty::Missed
            | SendProperty::LastError => {
                return Err(format!("{} is read-only", property.label()));
            }
        }
        self.messages[self.selected_message].last_error = None;
        self.status = Some(format!("{} updated", property.label()));
        Ok(())
    }

    fn send_selected(&mut self) -> SendKeyResult {
        let message = &self.messages[self.selected_message];
        if let Err(error) = validate_message(message, false) {
            self.local_operation_error(None, error);
            return SendKeyResult::Handled;
        }
        SendKeyResult::Action(SendAction::Send(message.send_request()))
    }

    fn toggle_periodic(&mut self) -> SendKeyResult {
        let message = &self.messages[self.selected_message];
        if message.is_running() {
            return SendKeyResult::Action(SendAction::Stop(message.entry_id));
        }
        if message.config.mode != SendMode::Periodic {
            self.local_operation_error(
                None,
                "set mode to Periodic before starting a task".to_owned(),
            );
            return SendKeyResult::Handled;
        }
        if let Err(error) = validate_message(message, true) {
            self.local_operation_error(None, error);
            return SendKeyResult::Handled;
        }
        let request = PeriodicSendRequest {
            frame: message.send_request(),
            period_ms: message.config.period_ms,
            initial_delay_ms: message.config.initial_delay_ms,
            count: message.config.count,
        };
        SendKeyResult::Action(SendAction::Start(request))
    }

    fn property_value(&self, property: SendProperty, message: &SendMessage) -> String {
        match property {
            SendProperty::Name => message.config.name.clone(),
            SendProperty::Id => message.config.id.clone(),
            SendProperty::Data => {
                if message.config.data.is_empty() {
                    "<empty>".to_owned()
                } else {
                    message.config.data.clone()
                }
            }
            SendProperty::Mode => message.config.mode.label().to_owned(),
            SendProperty::Fd => yes_no(message.config.is_fd).to_owned(),
            SendProperty::Brs => yes_no(message.config.bit_rate_switch).to_owned(),
            SendProperty::PeriodMs => message.config.period_ms.to_string(),
            SendProperty::InitialDelayMs => message.config.initial_delay_ms.to_string(),
            SendProperty::Count => message
                .config
                .count
                .map_or_else(|| "unlimited".to_owned(), |count| count.to_string()),
            SendProperty::State => message.state.label().to_owned(),
            SendProperty::Sent => message.sent.to_string(),
            SendProperty::Missed => message.missed_deadlines.to_string(),
            SendProperty::LastError => message
                .last_error
                .clone()
                .unwrap_or_else(|| "none".to_owned()),
        }
    }

    fn property_support(&self, property: SendProperty, message: &SendMessage) -> &'static str {
        if property.is_runtime() {
            "read-only"
        } else if matches!(
            property,
            SendProperty::PeriodMs | SendProperty::InitialDelayMs | SendProperty::Count
        ) && message.config.mode == SendMode::Manual
        {
            "inactive"
        } else if message.is_running() {
            "stop to edit"
        } else {
            "editable"
        }
    }

    fn message_mut(&mut self, entry_id: u64) -> Option<&mut SendMessage> {
        self.messages
            .iter_mut()
            .find(|message| message.entry_id == entry_id)
    }
}

fn validate_message(message: &SendMessage, periodic: bool) -> Result<(), String> {
    CanId::from_str(&message.config.id).map_err(|error| format!("invalid CAN ID: {error}"))?;
    let length = payload_length(&message.config.data)?;
    let maximum = if message.config.is_fd { 64 } else { 8 };
    if length > maximum {
        return Err(format!("payload has {length} bytes; maximum is {maximum}"));
    }
    if message.config.bit_rate_switch && !message.config.is_fd {
        return Err("BRS requires CAN FD".to_owned());
    }
    if periodic && message.config.period_ms == 0 {
        return Err("period_ms must be greater than zero".to_owned());
    }
    if periodic && message.config.count == Some(0) {
        return Err("count must be greater than zero or unlimited".to_owned());
    }
    Ok(())
}

fn payload_length(value: &str) -> Result<usize, String> {
    let compact = value
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && *character != '_')
        .collect::<String>();
    if compact.is_empty() {
        return Ok(0);
    }
    if !compact.len().is_multiple_of(2) {
        return Err("payload must contain an even number of hexadecimal digits".to_owned());
    }
    if !compact
        .chars()
        .all(|character| character.is_ascii_hexdigit())
    {
        return Err("payload contains a non-hexadecimal character".to_owned());
    }
    Ok(compact.len() / 2)
}

fn fd_enable_error(channel: Option<&ChannelView>) -> Option<String> {
    let Some(channel) = channel else {
        return Some(
            "CAN FD capability is unavailable; wait for controller inspection to complete"
                .to_owned(),
        );
    };
    channel
        .capabilities
        .validate_fd()
        .err()
        .map(|constraint| format_channel_constraint(constraint, &channel.capabilities))
}

fn parse_u64(value: &str, property: SendProperty) -> Result<u64, String> {
    value
        .parse()
        .map_err(|error| format!("invalid {}: {error}", property.label()))
}

fn input_character_allowed(property: SendProperty, character: char) -> bool {
    match property {
        SendProperty::Name => !character.is_control(),
        SendProperty::Id => {
            character.is_ascii_hexdigit() || matches!(character, 'x' | 'X' | 's' | ':')
        }
        SendProperty::Data => character.is_ascii_hexdigit() || matches!(character, ' ' | '_'),
        SendProperty::PeriodMs | SendProperty::InitialDelayMs | SendProperty::Count => {
            character.is_ascii_digit()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use bustra_core::{ChannelCapabilities, ControllerState};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    use super::*;

    fn ready_fd_channel() -> ChannelView {
        ChannelView {
            capabilities: ChannelCapabilities {
                interface: "vcan0".to_owned(),
                driver: Some("vcan".to_owned()),
                is_virtual: true,
                link_up: true,
                controller_state: ControllerState::ErrorActive,
                fd_socket: true,
                can_fd_capable: true,
                fd_mode_enabled: true,
            },
            local_echo: true,
        }
    }

    #[derive(Debug)]
    struct FocusVisuals {
        message_dark: usize,
        property_dark: usize,
        message_bold: usize,
        property_bold: usize,
    }

    fn focus_visuals(editor: &SendEditor) -> FocusVisuals {
        let area = Rect::new(0, 0, 100, 30);
        let areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Percentage(38),
                Constraint::Min(10),
            ])
            .split(area);
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| editor.render(frame, frame.area(), Some(&ready_fd_channel())))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let message_row = Rect::new(areas[1].x, areas[1].y + 2, areas[1].width, 1);
        let property_row = Rect::new(areas[2].x, areas[2].y + 2, areas[2].width, 1);
        FocusVisuals {
            message_dark: dark_background_cells(buffer, message_row),
            property_dark: dark_background_cells(buffer, property_row),
            message_bold: bold_cells(buffer, message_row),
            property_bold: bold_cells(buffer, property_row),
        }
    }

    fn dark_background_cells(buffer: &Buffer, area: Rect) -> usize {
        (area.y..area.y + area.height)
            .flat_map(|y| (area.x..area.x + area.width).map(move |x| (x, y)))
            .filter(|position| buffer[*position].bg == Color::DarkGray)
            .count()
    }

    fn bold_cells(buffer: &Buffer, area: Rect) -> usize {
        (area.y..area.y + area.height)
            .flat_map(|y| (area.x..area.x + area.width).map(move |x| (x, y)))
            .filter(|position| buffer[*position].modifier.contains(Modifier::BOLD))
            .count()
    }

    #[test]
    fn left_and_right_apply_asymmetric_focus_styles() {
        let mut editor = SendEditor::default();

        let visuals = focus_visuals(&editor);
        assert!(visuals.message_dark > 0);
        assert_eq!(visuals.property_dark, 0);
        assert_eq!(visuals.property_bold, 0);

        editor.handle_key(KeyCode::Right, None);
        let visuals = focus_visuals(&editor);
        assert_eq!(visuals.message_dark, 0);
        assert!(visuals.message_bold > 0);
        assert!(visuals.property_dark > 0);

        editor.handle_key(KeyCode::Left, None);
        let visuals = focus_visuals(&editor);
        assert!(visuals.message_dark > 0);
        assert_eq!(visuals.property_dark, 0);
        assert_eq!(visuals.property_bold, 0);
    }

    #[test]
    fn adds_clones_and_deletes_messages_with_stable_ids() {
        let mut editor = SendEditor::default();
        assert_eq!(editor.messages.len(), 1);

        editor.handle_key(KeyCode::Char('n'), None);
        editor.handle_key(KeyCode::Char('c'), None);
        assert_eq!(editor.messages.len(), 3);
        assert_eq!(editor.messages[0].entry_id, 1);
        assert_eq!(editor.messages[1].entry_id, 2);
        assert_eq!(editor.messages[2].entry_id, 3);
        assert_eq!(editor.messages[2].config.name, "Frame 2 copy");

        editor.handle_key(KeyCode::Char('x'), None);
        assert_eq!(editor.messages.len(), 2);
        assert_eq!(editor.messages[1].entry_id, 2);
    }

    #[test]
    fn emits_periodic_start_and_stop_for_the_selected_message() {
        let config = SendMessageConfig {
            name: "Heartbeat".to_owned(),
            mode: SendMode::Periodic,
            period_ms: 25,
            initial_delay_ms: 5,
            count: Some(3),
            ..SendMessageConfig::default()
        };
        let mut editor = SendEditor::new(vec![config]);

        assert_eq!(
            editor.handle_key(KeyCode::Char('p'), None),
            SendKeyResult::Action(SendAction::Start(PeriodicSendRequest {
                frame: SendRequest {
                    entry_id: 1,
                    id: "0x123".to_owned(),
                    data: String::new(),
                    is_fd: false,
                    bit_rate_switch: false,
                },
                period_ms: 25,
                initial_delay_ms: 5,
                count: Some(3),
            }))
        );
        editor.apply_task_status(SendTaskStatusView {
            entry_id: 1,
            state: SendTaskState::Running,
            sent: 1,
            missed_deadlines: 0,
            error: None,
        });
        assert_eq!(
            editor.handle_key(KeyCode::Char('p'), None),
            SendKeyResult::Action(SendAction::Stop(1))
        );
    }

    #[test]
    fn protects_running_messages_from_edit_and_delete() {
        let mut editor = SendEditor::new(vec![SendMessageConfig {
            mode: SendMode::Periodic,
            ..SendMessageConfig::default()
        }]);
        editor.apply_task_status(SendTaskStatusView {
            entry_id: 1,
            state: SendTaskState::Running,
            sent: 0,
            missed_deadlines: 0,
            error: None,
        });

        editor.handle_key(KeyCode::Char('x'), None);
        assert!(
            editor
                .error
                .as_deref()
                .is_some_and(|error| error.contains("stop the periodic task"))
        );
        editor.handle_key(KeyCode::Esc, None);
        editor.handle_key(KeyCode::Right, None);
        editor.handle_key(KeyCode::Enter, None);
        assert!(
            editor
                .error
                .as_deref()
                .is_some_and(|error| error.contains("stop the periodic task"))
        );
    }

    #[test]
    fn toggles_fd_and_brs_only_when_the_channel_allows_it() {
        let mut editor = SendEditor::default();
        let channel = ready_fd_channel();
        editor.handle_key(KeyCode::Right, None);
        for _ in 0..4 {
            editor.handle_key(KeyCode::Down, None);
        }
        editor.handle_key(KeyCode::Char(' '), Some(&channel));
        assert!(editor.messages[0].config.is_fd);

        editor.handle_key(KeyCode::Down, None);
        editor.handle_key(KeyCode::Char(' '), Some(&channel));
        assert!(editor.messages[0].config.bit_rate_switch);

        editor.handle_key(KeyCode::Up, None);
        editor.handle_key(KeyCode::Char(' '), Some(&channel));
        assert!(!editor.messages[0].config.is_fd);
        assert!(!editor.messages[0].config.bit_rate_switch);
    }

    #[test]
    fn accepts_compact_spaced_and_underscored_payloads() {
        assert_eq!(payload_length("01 02 ff"), Ok(3));
        assert_eq!(payload_length("0102_FF"), Ok(3));
        assert!(payload_length("123").is_err());
        assert!(payload_length("zz").is_err());
    }

    #[test]
    fn keeps_a_running_task_active_until_runtime_marks_periodic_failure() {
        let mut editor = SendEditor::new(vec![SendMessageConfig {
            mode: SendMode::Periodic,
            ..SendMessageConfig::default()
        }]);
        editor.apply_task_status(SendTaskStatusView {
            entry_id: 1,
            state: SendTaskState::Running,
            sent: 2,
            missed_deadlines: 1,
            error: None,
        });

        editor.operation_error(Some(1), "raw socket error".to_owned());
        assert_eq!(editor.messages[0].state, SendTaskState::Running);
        editor.apply_task_status(SendTaskStatusView {
            entry_id: 1,
            state: SendTaskState::Failed,
            sent: 2,
            missed_deadlines: 1,
            error: None,
        });
        assert_eq!(editor.messages[0].state, SendTaskState::Failed);
        assert_eq!(
            editor.messages[0].last_error.as_deref(),
            Some("raw socket error")
        );
    }
}
