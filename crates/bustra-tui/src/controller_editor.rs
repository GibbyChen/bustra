use bustra_core::{
    CapabilitySupport, ControllerConfig, ControllerDiff, ControllerEditCapabilities,
    ControllerMode, ControllerSnapshot,
};
use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, TableState, Wrap},
};

use crate::selected_row_style;

const FIELDS: [ControllerField; 18] = [
    ControllerField::LinkUp,
    ControllerField::Bitrate,
    ControllerField::SamplePoint,
    ControllerField::Sjw,
    ControllerField::DataBitrate,
    ControllerField::DataSamplePoint,
    ControllerField::DataSjw,
    ControllerField::RestartMs,
    ControllerField::Termination,
    ControllerField::Mode(ControllerMode::Loopback),
    ControllerField::Mode(ControllerMode::ListenOnly),
    ControllerField::Mode(ControllerMode::TripleSampling),
    ControllerField::Mode(ControllerMode::OneShot),
    ControllerField::Mode(ControllerMode::BerrReporting),
    ControllerField::Mode(ControllerMode::Fd),
    ControllerField::Mode(ControllerMode::PresumeAck),
    ControllerField::Mode(ControllerMode::FdNonIso),
    ControllerField::Mode(ControllerMode::CcLen8Dlc),
];

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ControllerAction {
    Refresh,
    Apply(ControllerConfig),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ControllerKeyResult {
    Ignored,
    Handled,
    Action(ControllerAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControllerField {
    LinkUp,
    Bitrate,
    SamplePoint,
    Sjw,
    DataBitrate,
    DataSamplePoint,
    DataSjw,
    RestartMs,
    Termination,
    Mode(ControllerMode),
}

impl ControllerField {
    const fn group(self) -> &'static str {
        match self {
            Self::LinkUp => "Link",
            Self::Bitrate | Self::SamplePoint | Self::Sjw => "Nominal",
            Self::DataBitrate | Self::DataSamplePoint | Self::DataSjw => "Data",
            Self::RestartMs | Self::Termination => "Controller",
            Self::Mode(_) => "Modes",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::LinkUp => "state",
            Self::Bitrate => "bitrate",
            Self::SamplePoint => "sample_point",
            Self::Sjw => "sjw",
            Self::DataBitrate => "data_bitrate",
            Self::DataSamplePoint => "data_sample_point",
            Self::DataSjw => "data_sjw",
            Self::RestartMs => "restart_ms",
            Self::Termination => "termination_ohms",
            Self::Mode(mode) => mode.label(),
        }
    }

    const fn is_boolean(self) -> bool {
        matches!(self, Self::LinkUp | Self::Mode(_))
    }
}

#[derive(Debug, Clone)]
struct FieldInput {
    field: ControllerField,
    value: String,
}

#[derive(Default)]
pub(crate) struct ControllerEditor {
    snapshot: Option<ControllerSnapshot>,
    draft: ControllerConfig,
    selected: usize,
    input: Option<FieldInput>,
    confirmation: Option<ControllerDiff>,
    applying: bool,
    status: Option<String>,
    error: Option<String>,
    pending_local_error: Option<String>,
}

impl ControllerEditor {
    pub(crate) fn has_modal(&self) -> bool {
        self.error.is_some() || self.input.is_some() || self.confirmation.is_some()
    }

    pub(crate) fn is_text_editing(&self) -> bool {
        self.input.is_some()
    }

    pub(crate) fn take_local_error(&mut self) -> Option<String> {
        self.pending_local_error.take()
    }

    pub(crate) fn set_snapshot(&mut self, snapshot: ControllerSnapshot) {
        let was_refreshing = self.applying;
        self.snapshot = Some(snapshot);
        self.applying = false;
        self.selected = self.selected.min(FIELDS.len().saturating_sub(1));
        if was_refreshing {
            self.status = Some("snapshot refreshed".to_owned());
        }
    }

    pub(crate) fn set_project_draft(&mut self, config: ControllerConfig, applied_at_start: bool) {
        self.draft = config;
        self.status = Some(if applied_at_start {
            "project configuration applied at startup".to_owned()
        } else {
            "project draft loaded".to_owned()
        });
    }

    pub(crate) fn applied(
        &mut self,
        snapshot: ControllerSnapshot,
        changes: usize,
        warnings: &[String],
    ) {
        self.snapshot = Some(snapshot);
        self.draft = ControllerConfig::default();
        self.applying = false;
        self.confirmation = None;
        self.input = None;
        self.error = None;
        self.status = Some(if warnings.is_empty() {
            format!("applied {changes} controller change(s)")
        } else {
            format!("applied {changes} change(s), {} warning(s)", warnings.len())
        });
    }

    pub(crate) fn operation_error(&mut self, error: String) {
        self.set_operation_error(error);
    }

    fn local_operation_error(&mut self, error: String) {
        self.pending_local_error = Some(error.clone());
        self.set_operation_error(error);
    }

    fn set_operation_error(&mut self, error: String) {
        self.applying = false;
        self.confirmation = None;
        self.input = None;
        self.status = None;
        self.error = Some(error);
    }

    pub(crate) fn handle_key(&mut self, key: KeyCode) -> ControllerKeyResult {
        if self.error.is_some() {
            return self.handle_error_key(key);
        }
        if self.confirmation.is_some() {
            return self.handle_confirmation_key(key);
        }
        if self.input.is_some() {
            return self.handle_input_key(key);
        }
        if self.applying {
            return ControllerKeyResult::Handled;
        }
        match key {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                ControllerKeyResult::Handled
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(FIELDS.len() - 1);
                ControllerKeyResult::Handled
            }
            KeyCode::Enter | KeyCode::Char('e') => {
                self.edit_selected();
                ControllerKeyResult::Handled
            }
            KeyCode::Char(' ') => {
                self.toggle_selected();
                ControllerKeyResult::Handled
            }
            KeyCode::Char('x') => {
                self.draft = ControllerConfig::default();
                self.status = Some("draft discarded".to_owned());
                ControllerKeyResult::Handled
            }
            KeyCode::Char('r') => {
                self.draft = ControllerConfig::default();
                self.applying = true;
                self.status = Some("refreshing snapshot".to_owned());
                ControllerKeyResult::Action(ControllerAction::Refresh)
            }
            KeyCode::Char('a') => {
                self.preview_apply();
                ControllerKeyResult::Handled
            }
            _ => ControllerKeyResult::Ignored,
        }
    }

    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(snapshot) = &self.snapshot else {
            frame.render_widget(
                Paragraph::new("Waiting for controller snapshot...")
                    .block(Block::default().borders(Borders::ALL).title(" Controller ")),
                area,
            );
            if let Some(error) = &self.error {
                self.render_error(frame, error);
            }
            return;
        };
        let capabilities = ControllerEditCapabilities::from_controller(snapshot);
        let areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(4), Constraint::Min(8)])
            .split(area);
        let status = if self.applying {
            Some("APPLYING")
        } else {
            self.status.as_deref()
        };
        let status_title = status.map_or_else(
            || " Status ".to_owned(),
            |status| format!(" Status | {status} "),
        );
        let (tec, rec) = snapshot.error_counters.map_or_else(
            || ("unknown".to_owned(), "unknown".to_owned()),
            |counters| (counters.tx.to_string(), counters.rx.to_string()),
        );
        let status_table = Table::new(
            [Row::new([
                snapshot.interface.clone(),
                snapshot.driver.as_deref().unwrap_or("unknown").to_owned(),
                if snapshot.is_up { "UP" } else { "DOWN" }.to_owned(),
                snapshot.state.label().to_owned(),
                tec,
                rec,
            ])],
            [
                Constraint::Length(14),
                Constraint::Length(16),
                Constraint::Length(8),
                Constraint::Min(16),
                Constraint::Length(9),
                Constraint::Length(9),
            ],
        )
        .header(
            Row::new(["Interface", "Driver", "Link", "State", "TEC", "REC"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .block(Block::default().borders(Borders::ALL).title(status_title));
        frame.render_widget(status_table, areas[0]);

        let rows = FIELDS.iter().map(|field| {
            let support = self.field_support(*field, &capabilities);
            let row = Row::new(vec![
                field.group().to_owned(),
                field.label().to_owned(),
                self.current_value(*field, snapshot),
                self.draft_value(*field),
                support_label(support).to_owned(),
            ]);
            if support == CapabilitySupport::Unsupported {
                row.style(Style::default().fg(Color::DarkGray))
            } else {
                row
            }
        });
        let table = Table::new(
            rows,
            [
                Constraint::Length(11),
                Constraint::Length(20),
                Constraint::Length(16),
                Constraint::Length(16),
                Constraint::Min(11),
            ],
        )
        .header(
            Row::new(["Group", "Property", "Current", "Draft", "Support"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .row_highlight_style(selected_row_style())
        .highlight_symbol("> ")
        .block(Block::default().borders(Borders::ALL).title(" Properties "));
        let mut state = TableState::default().with_selected(Some(self.selected));
        frame.render_stateful_widget(table, areas[1], &mut state);

        if let Some(error) = &self.error {
            self.render_error(frame, error);
        } else if let Some(diff) = &self.confirmation {
            self.render_confirmation(frame, diff);
        } else if let Some(input) = &self.input {
            self.render_input(frame, input);
        }
    }

    fn handle_error_key(&mut self, key: KeyCode) -> ControllerKeyResult {
        if matches!(key, KeyCode::Enter | KeyCode::Esc) {
            self.error = None;
        }
        ControllerKeyResult::Handled
    }

    fn handle_confirmation_key(&mut self, key: KeyCode) -> ControllerKeyResult {
        match key {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.confirmation = None;
                self.applying = true;
                self.status = Some("applying controller configuration".to_owned());
                ControllerKeyResult::Action(ControllerAction::Apply(self.draft.clone()))
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.confirmation = None;
                ControllerKeyResult::Handled
            }
            _ => ControllerKeyResult::Handled,
        }
    }

    fn handle_input_key(&mut self, key: KeyCode) -> ControllerKeyResult {
        match key {
            KeyCode::Esc => {
                self.input = None;
            }
            KeyCode::Enter => {
                let input = self.input.take().expect("input exists");
                if let Err(error) = self.commit_input(input.field, &input.value) {
                    self.local_operation_error(error);
                }
            }
            KeyCode::Backspace => {
                if let Some(input) = &mut self.input {
                    input.value.pop();
                }
            }
            KeyCode::Char(character) if character.is_ascii_digit() || character == '.' => {
                if let Some(input) = &mut self.input {
                    input.value.push(character);
                }
            }
            _ => {}
        }
        ControllerKeyResult::Handled
    }

    fn edit_selected(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            self.local_operation_error("controller snapshot is unavailable".to_owned());
            return;
        };
        let field = FIELDS[self.selected];
        if !self.field_editable(field, snapshot) {
            self.unsupported_message(field);
            return;
        }
        if field.is_boolean() {
            self.toggle_selected();
            return;
        }
        let value = self
            .draft_value_raw(field)
            .unwrap_or_else(|| self.current_value_raw(field, snapshot).unwrap_or_default());
        self.input = Some(FieldInput { field, value });
        self.status = None;
    }

    fn toggle_selected(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            self.local_operation_error("controller snapshot is unavailable".to_owned());
            return;
        };
        let field = FIELDS[self.selected];
        if !self.field_editable(field, snapshot) {
            self.unsupported_message(field);
            return;
        }
        match field {
            ControllerField::LinkUp => {
                self.draft.up = Some(!self.draft.up.unwrap_or(snapshot.is_up));
            }
            ControllerField::Mode(mode) => {
                let current = snapshot.mode(mode).is_some_and(|status| status.enabled);
                let value = !self.draft.modes.get(&mode).copied().unwrap_or(current);
                self.draft.modes.insert(mode, value);
            }
            _ => {
                self.local_operation_error("selected property requires numeric editing".to_owned());
                return;
            }
        }
        self.status = None;
    }

    fn preview_apply(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            self.local_operation_error("controller snapshot is unavailable".to_owned());
            return;
        };
        let capabilities = ControllerEditCapabilities::from_controller(snapshot);
        if let Err(error) = capabilities.validate_config(snapshot, &self.draft) {
            self.local_operation_error(format!("controller draft is invalid: {error}"));
            return;
        }
        let diff = ControllerDiff::between(snapshot, &self.draft);
        if diff.is_empty() {
            self.status = Some("no draft changes".to_owned());
            return;
        }
        self.status = None;
        self.confirmation = Some(diff);
    }

    fn commit_input(&mut self, field: ControllerField, value: &str) -> Result<(), String> {
        if value.is_empty() {
            return Err(format!("{} cannot be empty", field.label()));
        }
        match field {
            ControllerField::Bitrate => self.draft.bitrate = Some(parse(value, field)?),
            ControllerField::SamplePoint => self.draft.sample_point = Some(parse(value, field)?),
            ControllerField::Sjw => self.draft.sjw = Some(parse(value, field)?),
            ControllerField::DataBitrate => self.draft.data_bitrate = Some(parse(value, field)?),
            ControllerField::DataSamplePoint => {
                self.draft.data_sample_point = Some(parse(value, field)?)
            }
            ControllerField::DataSjw => self.draft.data_sjw = Some(parse(value, field)?),
            ControllerField::RestartMs => self.draft.restart_ms = Some(parse(value, field)?),
            ControllerField::Termination => {
                self.draft.termination_ohms = Some(parse(value, field)?)
            }
            ControllerField::LinkUp | ControllerField::Mode(_) => {
                return Err("boolean property cannot be edited as text".to_owned());
            }
        }
        self.status = None;
        Ok(())
    }

    fn field_editable(&self, field: ControllerField, snapshot: &ControllerSnapshot) -> bool {
        let capabilities = ControllerEditCapabilities::from_controller(snapshot);
        self.field_support(field, &capabilities) != CapabilitySupport::Unsupported
    }

    fn field_support(
        &self,
        field: ControllerField,
        capabilities: &ControllerEditCapabilities,
    ) -> CapabilitySupport {
        match field {
            ControllerField::LinkUp => CapabilitySupport::Supported,
            ControllerField::Bitrate | ControllerField::SamplePoint | ControllerField::Sjw => {
                capabilities.nominal_timing
            }
            ControllerField::DataBitrate
            | ControllerField::DataSamplePoint
            | ControllerField::DataSjw => capabilities.data_timing,
            ControllerField::RestartMs => capabilities.restart_ms,
            ControllerField::Termination => capabilities.termination,
            ControllerField::Mode(mode) => capabilities.mode(mode),
        }
    }

    fn unsupported_message(&mut self, field: ControllerField) {
        self.local_operation_error(format!(
            "controller property `{}` is unsupported",
            field.label()
        ));
    }

    fn current_value(&self, field: ControllerField, snapshot: &ControllerSnapshot) -> String {
        self.current_value_raw(field, snapshot)
            .unwrap_or_else(|| "unset".to_owned())
    }

    fn current_value_raw(
        &self,
        field: ControllerField,
        snapshot: &ControllerSnapshot,
    ) -> Option<String> {
        match field {
            ControllerField::LinkUp => Some(on_off(snapshot.is_up).to_owned()),
            ControllerField::Bitrate => snapshot
                .bit_timing
                .as_ref()
                .map(|timing| timing.bitrate.to_string()),
            ControllerField::SamplePoint => snapshot
                .bit_timing
                .as_ref()
                .map(|timing| format!("{:.3}", f64::from(timing.sample_point_permille) / 1000.0)),
            ControllerField::Sjw => snapshot
                .bit_timing
                .as_ref()
                .map(|timing| timing.sjw.to_string()),
            ControllerField::DataBitrate => snapshot
                .data_bit_timing
                .as_ref()
                .map(|timing| timing.bitrate.to_string()),
            ControllerField::DataSamplePoint => snapshot
                .data_bit_timing
                .as_ref()
                .map(|timing| format!("{:.3}", f64::from(timing.sample_point_permille) / 1000.0)),
            ControllerField::DataSjw => snapshot
                .data_bit_timing
                .as_ref()
                .map(|timing| timing.sjw.to_string()),
            ControllerField::RestartMs => snapshot.restart_ms.map(|value| value.to_string()),
            ControllerField::Termination => {
                snapshot.termination_ohms.map(|value| value.to_string())
            }
            ControllerField::Mode(mode) => snapshot
                .mode(mode)
                .map(|status| on_off(status.enabled).to_owned()),
        }
    }

    fn draft_value(&self, field: ControllerField) -> String {
        self.draft_value_raw(field)
            .unwrap_or_else(|| "-".to_owned())
    }

    fn draft_value_raw(&self, field: ControllerField) -> Option<String> {
        match field {
            ControllerField::LinkUp => self.draft.up.map(|value| on_off(value).to_owned()),
            ControllerField::Bitrate => self.draft.bitrate.map(|value| value.to_string()),
            ControllerField::SamplePoint => {
                self.draft.sample_point.map(|value| format!("{value:.3}"))
            }
            ControllerField::Sjw => self.draft.sjw.map(|value| value.to_string()),
            ControllerField::DataBitrate => self.draft.data_bitrate.map(|value| value.to_string()),
            ControllerField::DataSamplePoint => self
                .draft
                .data_sample_point
                .map(|value| format!("{value:.3}")),
            ControllerField::DataSjw => self.draft.data_sjw.map(|value| value.to_string()),
            ControllerField::RestartMs => self.draft.restart_ms.map(|value| value.to_string()),
            ControllerField::Termination => {
                self.draft.termination_ohms.map(|value| value.to_string())
            }
            ControllerField::Mode(mode) => self
                .draft
                .modes
                .get(&mode)
                .map(|value| on_off(*value).to_owned()),
        }
    }

    fn render_confirmation(&self, frame: &mut Frame<'_>, diff: &ControllerDiff) {
        let area = centered_rect(82, 72, frame.area());
        frame.render_widget(Clear, area);
        let mut lines = vec![Line::from("Apply these controller changes?")];
        for change in diff.changes.iter().take(12) {
            lines.push(Line::from(format!(
                "{}: {} -> {}{}",
                change.field,
                change.current.as_deref().unwrap_or("unset"),
                change.desired,
                if change.requires_link_down {
                    " [requires DOWN]"
                } else {
                    ""
                }
            )));
        }
        for warning in diff.warnings.iter().take(4) {
            lines.push(Line::from(format!("warning: {warning}")));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("y apply    n/Esc cancel"));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Confirm Controller Apply "),
                )
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_input(&self, frame: &mut Frame<'_>, input: &FieldInput) {
        let area = centered_rect(54, 22, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(format!("{}: {}", input.field.label(), input.value))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Edit Controller Property "),
                )
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_error(&self, frame: &mut Frame<'_>, error: &str) {
        let area = centered_rect(90, 50, frame.area());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(format!("{error}\n\nEnter/Esc close"))
                .style(Style::default().fg(Color::Red))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Controller Error "),
                )
                .wrap(Wrap { trim: false }),
            area,
        );
    }
}

fn parse<T>(value: &str, field: ControllerField) -> Result<T, String>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|error| format!("invalid {}: {error}", field.label()))
}

const fn support_label(support: CapabilitySupport) -> &'static str {
    match support {
        CapabilitySupport::Supported => "supported",
        CapabilitySupport::Unsupported => "unsupported",
        CapabilitySupport::Unknown => "unknown*",
    }
}

const fn on_off(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use bustra_core::{
        BitTiming, BitTimingLimits, CapabilitySupport, ControllerModeStatus, ControllerState,
        ErrorCounters,
    };
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn timing_limits() -> BitTimingLimits {
        BitTimingLimits {
            controller: "pcan_usb".to_owned(),
            tseg1_min: 1,
            tseg1_max: 16,
            tseg2_min: 1,
            tseg2_max: 8,
            sjw_max: 4,
            brp_min: 1,
            brp_max: 1024,
            brp_increment: 1,
        }
    }

    fn snapshot() -> ControllerSnapshot {
        ControllerSnapshot {
            interface: "can0".to_owned(),
            index: 1,
            driver: Some("peak_usb".to_owned()),
            parent_bus: Some("usb".to_owned()),
            parent_device: Some("1-1:1.0".to_owned()),
            is_virtual: false,
            is_up: false,
            mtu: Some(16),
            state: ControllerState::Stopped,
            clock_hz: Some(8_000_000),
            restart_ms: Some(100),
            bit_timing: Some(BitTiming {
                bitrate: 500_000,
                sample_point_permille: 875,
                tq_ns: 125,
                prop_seg: 6,
                phase_seg1: 7,
                phase_seg2: 2,
                sjw: 1,
                brp: 1,
            }),
            bit_timing_limits: Some(timing_limits()),
            data_bit_timing: None,
            data_bit_timing_limits: None,
            error_counters: Some(ErrorCounters { tx: 0, rx: 0 }),
            termination_ohms: None,
            can_fd_capable: false,
            modes: ControllerMode::ALL
                .into_iter()
                .map(|mode| ControllerModeStatus {
                    mode,
                    enabled: false,
                    support: if mode == ControllerMode::Fd {
                        CapabilitySupport::Unsupported
                    } else {
                        CapabilitySupport::Unknown
                    },
                })
                .collect(),
        }
    }

    #[test]
    fn toggles_and_discards_link_state_draft() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());

        assert_eq!(
            editor.handle_key(KeyCode::Char(' ')),
            ControllerKeyResult::Handled
        );
        assert_eq!(editor.draft.up, Some(true));

        editor.handle_key(KeyCode::Char('x'));
        assert_eq!(editor.draft, ControllerConfig::default());
    }

    #[test]
    fn loads_project_controller_values_as_a_visible_draft() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.set_project_draft(
            ControllerConfig {
                bitrate: Some(250_000),
                up: Some(true),
                ..ControllerConfig::default()
            },
            false,
        );

        assert_eq!(editor.draft.bitrate, Some(250_000));
        assert_eq!(editor.draft.up, Some(true));
        assert_eq!(editor.status.as_deref(), Some("project draft loaded"));
    }

    #[test]
    fn marks_project_draft_as_applied_at_startup() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.set_project_draft(ControllerConfig::default(), true);

        assert_eq!(
            editor.status.as_deref(),
            Some("project configuration applied at startup")
        );
    }

    #[test]
    fn unsupported_data_timing_cannot_enter_edit_mode() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.selected = 4;

        editor.handle_key(KeyCode::Enter);

        assert!(editor.input.is_none());
        assert!(
            editor
                .error
                .as_deref()
                .is_some_and(|error| error.contains("unsupported"))
        );
    }

    #[test]
    fn edits_previews_and_confirms_nominal_bitrate() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.selected = 1;
        editor.handle_key(KeyCode::Enter);
        editor.input.as_mut().unwrap().value = "250000".to_owned();
        editor.handle_key(KeyCode::Enter);
        assert_eq!(editor.draft.bitrate, Some(250_000));

        editor.handle_key(KeyCode::Char('a'));
        assert!(editor.confirmation.is_some());
        let result = editor.handle_key(KeyCode::Char('y'));

        assert_eq!(
            result,
            ControllerKeyResult::Action(ControllerAction::Apply(ControllerConfig {
                bitrate: Some(250_000),
                ..ControllerConfig::default()
            }))
        );
        assert!(editor.applying);
        assert_eq!(
            editor.handle_key(KeyCode::Char('r')),
            ControllerKeyResult::Handled
        );
    }

    #[test]
    fn renders_properties_and_confirmation_on_small_terminal() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.draft.bitrate = Some(250_000);
        editor.handle_key(KeyCode::Char('a'));

        terminal
            .draw(|frame| editor.render(frame, frame.area()))
            .unwrap();
    }

    #[test]
    fn controller_view_has_no_action_panel() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());

        terminal
            .draw(|frame| editor.render(frame, frame.area()))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();

        assert!(rendered.contains("Properties"));
        assert!(rendered.contains("Status"));
        assert!(!rendered.contains("Action"));
    }

    #[test]
    fn status_table_shows_controller_error_counters() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut editor = ControllerEditor::default();
        let mut controller = snapshot();
        controller.error_counters = Some(ErrorCounters { tx: 12, rx: 34 });
        editor.set_snapshot(controller);

        terminal
            .draw(|frame| editor.render(frame, frame.area()))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();

        assert!(rendered.contains("Interface"));
        assert!(rendered.contains("TEC"));
        assert!(rendered.contains("REC"));
        assert!(rendered.contains("12"));
        assert!(rendered.contains("34"));
    }

    #[test]
    fn status_table_marks_unavailable_error_counters_unknown() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut editor = ControllerEditor::default();
        let mut controller = snapshot();
        controller.error_counters = None;
        editor.set_snapshot(controller);

        terminal
            .draw(|frame| editor.render(frame, frame.area()))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();

        assert!(rendered.matches("unknown").count() >= 2);
    }

    #[test]
    fn error_modal_closes_without_discarding_draft() {
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.draft.bitrate = Some(250_000);
        editor.operation_error("apply failed".to_owned());

        assert!(editor.has_modal());
        assert_eq!(
            editor.handle_key(KeyCode::Enter),
            ControllerKeyResult::Handled
        );
        assert!(editor.error.is_none());
        assert_eq!(editor.draft.bitrate, Some(250_000));
    }

    #[test]
    fn renders_complete_controller_error_reason() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut editor = ControllerEditor::default();
        editor.set_snapshot(snapshot());
        editor.operation_error(
            "controller apply failed: failed to configure CAN interface `vcan0`: bring link down: Operation not permitted"
                .to_owned(),
        );

        terminal
            .draw(|frame| editor.render(frame, frame.area()))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();

        assert!(rendered.contains("Controller Error"));
        assert!(rendered.contains("Operation not permitted"));
    }
}
