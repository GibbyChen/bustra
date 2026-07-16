use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A Linux CAN controller mode exposed by SocketCAN netlink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerMode {
    Loopback,
    ListenOnly,
    TripleSampling,
    OneShot,
    BerrReporting,
    Fd,
    PresumeAck,
    FdNonIso,
    CcLen8Dlc,
}

impl ControllerMode {
    pub const ALL: [Self; 9] = [
        Self::Loopback,
        Self::ListenOnly,
        Self::TripleSampling,
        Self::OneShot,
        Self::BerrReporting,
        Self::Fd,
        Self::PresumeAck,
        Self::FdNonIso,
        Self::CcLen8Dlc,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::ListenOnly => "listen_only",
            Self::TripleSampling => "triple_sampling",
            Self::OneShot => "one_shot",
            Self::BerrReporting => "berr_reporting",
            Self::Fd => "fd",
            Self::PresumeAck => "presume_ack",
            Self::FdNonIso => "fd_non_iso",
            Self::CcLen8Dlc => "cc_len8_dlc",
        }
    }
}

/// Whether the backend can establish support for a feature without changing hardware state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySupport {
    Supported,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerModeStatus {
    pub mode: ControllerMode,
    pub enabled: bool,
    pub support: CapabilitySupport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerState {
    ErrorActive,
    ErrorWarning,
    ErrorPassive,
    BusOff,
    Stopped,
    Sleeping,
    Unknown,
}

impl ControllerState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ErrorActive => "error-active",
            Self::ErrorWarning => "error-warning",
            Self::ErrorPassive => "error-passive",
            Self::BusOff => "bus-off",
            Self::Stopped => "stopped",
            Self::Sleeping => "sleeping",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitTiming {
    pub bitrate: u32,
    /// Sample point in one tenth of one percent (875 means 87.5%).
    pub sample_point_permille: u32,
    pub tq_ns: u32,
    pub prop_seg: u32,
    pub phase_seg1: u32,
    pub phase_seg2: u32,
    pub sjw: u32,
    pub brp: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitTimingLimits {
    pub controller: String,
    pub tseg1_min: u32,
    pub tseg1_max: u32,
    pub tseg2_min: u32,
    pub tseg2_max: u32,
    pub sjw_max: u32,
    pub brp_min: u32,
    pub brp_max: u32,
    pub brp_increment: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorCounters {
    pub tx: u16,
    pub rx: u16,
}

/// Read-only snapshot of a SocketCAN network device and its CAN controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerSnapshot {
    pub interface: String,
    pub index: u32,
    pub driver: Option<String>,
    pub parent_bus: Option<String>,
    pub parent_device: Option<String>,
    pub is_virtual: bool,
    pub is_up: bool,
    pub mtu: Option<u32>,
    pub state: ControllerState,
    pub clock_hz: Option<u32>,
    pub restart_ms: Option<u32>,
    pub bit_timing: Option<BitTiming>,
    pub bit_timing_limits: Option<BitTimingLimits>,
    pub data_bit_timing: Option<BitTiming>,
    pub data_bit_timing_limits: Option<BitTimingLimits>,
    pub error_counters: Option<ErrorCounters>,
    pub termination_ohms: Option<u16>,
    pub can_fd_capable: bool,
    pub modes: Vec<ControllerModeStatus>,
}

impl ControllerSnapshot {
    #[must_use]
    pub fn mode(&self, mode: ControllerMode) -> Option<&ControllerModeStatus> {
        self.modes.iter().find(|status| status.mode == mode)
    }
}

/// Which controller settings may be edited for a specific hardware snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerEditCapabilities {
    pub nominal_timing: CapabilitySupport,
    pub data_timing: CapabilitySupport,
    pub restart_ms: CapabilitySupport,
    pub termination: CapabilitySupport,
    pub modes: BTreeMap<ControllerMode, CapabilitySupport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ControllerEditError {
    #[error("{0}")]
    InvalidConfig(String),
    #[error("controller setting `{field}` is unsupported")]
    UnsupportedField { field: &'static str },
    #[error("controller mode `{mode}` is unsupported")]
    UnsupportedMode { mode: &'static str },
    #[error("{field} {value} exceeds controller maximum {maximum}")]
    SjwTooLarge {
        field: &'static str,
        value: u32,
        maximum: u32,
    },
    #[error("data timing requires controller FD mode to be enabled")]
    DataTimingRequiresFd,
    #[error("FD non-ISO mode requires controller FD mode to be enabled")]
    FdNonIsoRequiresFd,
}

impl ControllerEditCapabilities {
    #[must_use]
    pub fn from_controller(snapshot: &ControllerSnapshot) -> Self {
        let restart_ms = if snapshot.restart_ms.is_some() {
            CapabilitySupport::Supported
        } else if snapshot.is_virtual {
            CapabilitySupport::Unsupported
        } else {
            CapabilitySupport::Unknown
        };
        Self {
            nominal_timing: support(snapshot.bit_timing_limits.is_some()),
            data_timing: support(
                snapshot.can_fd_capable && snapshot.data_bit_timing_limits.is_some(),
            ),
            restart_ms,
            termination: support(snapshot.termination_ohms.is_some()),
            modes: ControllerMode::ALL
                .into_iter()
                .map(|mode| {
                    let support = snapshot
                        .mode(mode)
                        .map_or(CapabilitySupport::Unsupported, |status| status.support);
                    (mode, support)
                })
                .collect(),
        }
    }

    #[must_use]
    pub fn mode(&self, mode: ControllerMode) -> CapabilitySupport {
        self.modes
            .get(&mode)
            .copied()
            .unwrap_or(CapabilitySupport::Unsupported)
    }

    pub fn validate_config(
        &self,
        snapshot: &ControllerSnapshot,
        config: &ControllerConfig,
    ) -> Result<(), ControllerEditError> {
        config
            .validate()
            .map_err(ControllerEditError::InvalidConfig)?;
        let nominal_requested =
            config.bitrate.is_some() || config.sample_point.is_some() || config.sjw.is_some();
        ensure_supported(self.nominal_timing, nominal_requested, "nominal_timing")?;
        let data_requested = config.data_bitrate.is_some()
            || config.data_sample_point.is_some()
            || config.data_sjw.is_some();
        ensure_supported(self.data_timing, data_requested, "data_timing")?;
        ensure_supported(self.restart_ms, config.restart_ms.is_some(), "restart_ms")?;
        ensure_supported(
            self.termination,
            config.termination_ohms.is_some(),
            "termination_ohms",
        )?;

        for mode in config.modes.keys() {
            if self.mode(*mode) == CapabilitySupport::Unsupported {
                return Err(ControllerEditError::UnsupportedMode { mode: mode.label() });
            }
        }
        validate_sjw("sjw", config.sjw, snapshot.bit_timing_limits.as_ref())?;
        validate_sjw(
            "data_sjw",
            config.data_sjw,
            snapshot.data_bit_timing_limits.as_ref(),
        )?;

        let fd_enabled = effective_mode(snapshot, config, ControllerMode::Fd);
        if data_requested && !fd_enabled {
            return Err(ControllerEditError::DataTimingRequiresFd);
        }
        if effective_mode(snapshot, config, ControllerMode::FdNonIso) && !fd_enabled {
            return Err(ControllerEditError::FdNonIsoRequiresFd);
        }
        Ok(())
    }
}

const fn support(supported: bool) -> CapabilitySupport {
    if supported {
        CapabilitySupport::Supported
    } else {
        CapabilitySupport::Unsupported
    }
}

fn ensure_supported(
    support: CapabilitySupport,
    requested: bool,
    field: &'static str,
) -> Result<(), ControllerEditError> {
    if requested && support == CapabilitySupport::Unsupported {
        return Err(ControllerEditError::UnsupportedField { field });
    }
    Ok(())
}

fn validate_sjw(
    field: &'static str,
    value: Option<u32>,
    limits: Option<&BitTimingLimits>,
) -> Result<(), ControllerEditError> {
    if let (Some(value), Some(limits)) = (value, limits)
        && value > limits.sjw_max
    {
        return Err(ControllerEditError::SjwTooLarge {
            field,
            value,
            maximum: limits.sjw_max,
        });
    }
    Ok(())
}

fn effective_mode(
    snapshot: &ControllerSnapshot,
    config: &ControllerConfig,
    mode: ControllerMode,
) -> bool {
    config
        .modes
        .get(&mode)
        .copied()
        .unwrap_or_else(|| snapshot.mode(mode).is_some_and(|status| status.enabled))
}

/// Backend-independent capabilities and readiness of one opened CAN channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCapabilities {
    pub interface: String,
    pub driver: Option<String>,
    pub is_virtual: bool,
    pub link_up: bool,
    pub controller_state: ControllerState,
    pub fd_socket: bool,
    pub can_fd_capable: bool,
    pub fd_mode_enabled: bool,
}

/// A structured reason why a requested channel operation is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelConstraint {
    CanFdUnsupported,
    ClassicalSocket,
    FdModeDisabled,
    LinkDown,
    BusOff,
}

impl ChannelCapabilities {
    /// Normalizes backend controller facts together with the actual opened socket mode.
    #[must_use]
    pub fn from_controller(snapshot: &ControllerSnapshot, fd_socket: bool) -> Self {
        let virtual_fd = snapshot.is_virtual;
        Self {
            interface: snapshot.interface.clone(),
            driver: snapshot.driver.clone(),
            is_virtual: snapshot.is_virtual,
            link_up: snapshot.is_up,
            controller_state: snapshot.state,
            fd_socket,
            can_fd_capable: virtual_fd || snapshot.can_fd_capable,
            fd_mode_enabled: virtual_fd
                || snapshot
                    .mode(ControllerMode::Fd)
                    .is_some_and(|mode| mode.enabled),
        }
    }

    /// Validates whether this channel can create and transmit CAN FD frames.
    pub fn validate_fd(&self) -> Result<(), ChannelConstraint> {
        if !self.can_fd_capable {
            return Err(ChannelConstraint::CanFdUnsupported);
        }
        if !self.fd_socket {
            return Err(ChannelConstraint::ClassicalSocket);
        }
        if !self.fd_mode_enabled {
            return Err(ChannelConstraint::FdModeDisabled);
        }
        Ok(())
    }

    /// Returns link/controller constraints plus the highest-priority CAN FD constraint.
    #[must_use]
    pub fn send_constraints(&self, is_fd: bool) -> Vec<ChannelConstraint> {
        let mut constraints = Vec::new();
        if !self.link_up {
            constraints.push(ChannelConstraint::LinkDown);
        }
        if self.controller_state == ControllerState::BusOff {
            constraints.push(ChannelConstraint::BusOff);
        }
        if is_fd && let Err(constraint) = self.validate_fd() {
            constraints.push(constraint);
        }
        constraints
    }
}

/// Desired controller parameters. Unspecified values are left unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ControllerConfig {
    #[serde(default)]
    pub bitrate: Option<u32>,
    /// A value between 0 and 1, for example 0.875.
    #[serde(default)]
    pub sample_point: Option<f64>,
    #[serde(default)]
    pub sjw: Option<u32>,
    #[serde(default)]
    pub data_bitrate: Option<u32>,
    /// A value between 0 and 1, for example 0.80.
    #[serde(default)]
    pub data_sample_point: Option<f64>,
    #[serde(default)]
    pub data_sjw: Option<u32>,
    #[serde(default)]
    pub restart_ms: Option<u32>,
    #[serde(default)]
    pub termination_ohms: Option<u16>,
    #[serde(default)]
    pub modes: BTreeMap<ControllerMode, bool>,
    /// Desired final link state. `None` preserves the current state.
    #[serde(default)]
    pub up: Option<bool>,
}

impl ControllerConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_bitrate("bitrate", self.bitrate, 1_000_000)?;
        validate_bitrate("data_bitrate", self.data_bitrate, 8_000_000)?;
        validate_sample_point("sample_point", self.sample_point)?;
        validate_sample_point("data_sample_point", self.data_sample_point)?;
        if self.sjw == Some(0) || self.data_sjw == Some(0) {
            return Err("sjw and data_sjw must be greater than zero".to_owned());
        }
        if self.data_bitrate.is_some() && self.modes.get(&ControllerMode::Fd) == Some(&false) {
            return Err("data_bitrate conflicts with modes.fd=false".to_owned());
        }
        if self.modes.get(&ControllerMode::FdNonIso) == Some(&true)
            && self.modes.get(&ControllerMode::Fd) == Some(&false)
        {
            return Err("modes.fd_non_iso=true conflicts with modes.fd=false".to_owned());
        }
        Ok(())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn validate_bitrate(name: &str, value: Option<u32>, maximum: u32) -> Result<(), String> {
    if value.is_some_and(|value| value == 0 || value > maximum) {
        return Err(format!("{name} must be within 1..={maximum}"));
    }
    Ok(())
}

fn validate_sample_point(name: &str, value: Option<f64>) -> Result<(), String> {
    if value.is_some_and(|value| !value.is_finite() || value <= 0.0 || value >= 1.0) {
        return Err(format!("{name} must be a finite value between 0 and 1"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerChange {
    pub field: String,
    pub current: Option<String>,
    pub desired: String,
    pub requires_link_down: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ControllerDiff {
    pub changes: Vec<ControllerChange>,
    pub warnings: Vec<String>,
}

impl ControllerDiff {
    #[must_use]
    pub fn between(snapshot: &ControllerSnapshot, desired: &ControllerConfig) -> Self {
        let mut diff = Self::default();
        push_timing_changes(
            &mut diff.changes,
            "bitrate",
            desired.bitrate,
            desired.sample_point,
            desired.sjw,
            snapshot.bit_timing.as_ref(),
        );
        push_timing_changes(
            &mut diff.changes,
            "data_bitrate",
            desired.data_bitrate,
            desired.data_sample_point,
            desired.data_sjw,
            snapshot.data_bit_timing.as_ref(),
        );
        push_change(
            &mut diff.changes,
            "restart_ms",
            snapshot.restart_ms,
            desired.restart_ms,
            true,
        );
        push_change(
            &mut diff.changes,
            "termination_ohms",
            snapshot.termination_ohms,
            desired.termination_ohms,
            true,
        );

        for (mode, enabled) in &desired.modes {
            let status = snapshot.mode(*mode);
            if status.is_some_and(|status| status.enabled == *enabled) {
                continue;
            }
            if status.is_some_and(|status| status.support == CapabilitySupport::Unsupported) {
                diff.warnings.push(format!(
                    "controller reports mode `{}` as unsupported",
                    mode.label()
                ));
            } else if status.is_none_or(|status| status.support == CapabilitySupport::Unknown) {
                diff.warnings.push(format!(
                    "support for mode `{}` cannot be proven without applying it",
                    mode.label()
                ));
            }
            diff.changes.push(ControllerChange {
                field: format!("modes.{}", mode.label()),
                current: status.map(|status| status.enabled.to_string()),
                desired: enabled.to_string(),
                requires_link_down: true,
            });
        }
        if let Some(up) = desired.up
            && up != snapshot.is_up
        {
            diff.changes.push(ControllerChange {
                field: "up".to_owned(),
                current: Some(snapshot.is_up.to_string()),
                desired: up.to_string(),
                requires_link_down: false,
            });
        }
        diff
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

fn push_timing_changes(
    changes: &mut Vec<ControllerChange>,
    bitrate_name: &str,
    desired_bitrate: Option<u32>,
    desired_sample_point: Option<f64>,
    desired_sjw: Option<u32>,
    current: Option<&BitTiming>,
) {
    push_change(
        changes,
        bitrate_name,
        current.map(|timing| timing.bitrate),
        desired_bitrate,
        true,
    );
    let sample_name = if bitrate_name == "bitrate" {
        "sample_point"
    } else {
        "data_sample_point"
    };
    if let Some(desired) = desired_sample_point {
        let desired_permille = sample_point_to_permille(desired);
        push_change(
            changes,
            sample_name,
            current.map(|timing| timing.sample_point_permille),
            Some(desired_permille),
            true,
        );
    }
    let sjw_name = if bitrate_name == "bitrate" {
        "sjw"
    } else {
        "data_sjw"
    };
    push_change(
        changes,
        sjw_name,
        current.map(|timing| timing.sjw),
        desired_sjw,
        true,
    );
}

fn push_change<T: ToString + PartialEq>(
    changes: &mut Vec<ControllerChange>,
    field: &str,
    current: Option<T>,
    desired: Option<T>,
    requires_link_down: bool,
) {
    let Some(desired) = desired else {
        return;
    };
    if current.as_ref() == Some(&desired) {
        return;
    }
    changes.push(ControllerChange {
        field: field.to_owned(),
        current: current.map(|value| value.to_string()),
        desired: desired.to_string(),
        requires_link_down,
    });
}

#[must_use]
pub fn sample_point_to_permille(value: f64) -> u32 {
    (value * 1000.0).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_state_labels_are_stable_and_user_facing() {
        assert_eq!(ControllerState::ErrorActive.label(), "error-active");
        assert_eq!(ControllerState::ErrorWarning.label(), "error-warning");
        assert_eq!(ControllerState::ErrorPassive.label(), "error-passive");
        assert_eq!(ControllerState::BusOff.label(), "bus-off");
        assert_eq!(ControllerState::Stopped.label(), "stopped");
        assert_eq!(ControllerState::Sleeping.label(), "sleeping");
        assert_eq!(ControllerState::Unknown.label(), "unknown");
    }

    fn timing_limits() -> BitTimingLimits {
        BitTimingLimits {
            controller: "test".to_owned(),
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
            restart_ms: Some(0),
            bit_timing: None,
            bit_timing_limits: None,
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
                    support: CapabilitySupport::Unknown,
                })
                .collect(),
        }
    }

    #[test]
    fn validates_controller_configuration() {
        let valid = ControllerConfig {
            bitrate: Some(500_000),
            sample_point: Some(0.875),
            ..ControllerConfig::default()
        };
        assert!(valid.validate().is_ok());

        let invalid = ControllerConfig {
            sample_point: Some(1.0),
            ..ControllerConfig::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn computes_explicit_changes_and_unknown_capability_warnings() {
        let desired = ControllerConfig {
            bitrate: Some(500_000),
            sample_point: Some(0.875),
            restart_ms: Some(100),
            modes: BTreeMap::from([(ControllerMode::Loopback, true)]),
            up: Some(true),
            ..ControllerConfig::default()
        };
        let diff = ControllerDiff::between(&snapshot(), &desired);
        assert_eq!(diff.changes.len(), 5);
        assert!(diff.changes.iter().any(|change| change.field == "bitrate"));
        assert_eq!(diff.warnings.len(), 1);
    }

    #[test]
    fn normalizes_classical_controller_and_reports_send_constraints() {
        let capabilities = ChannelCapabilities::from_controller(&snapshot(), false);

        assert_eq!(capabilities.interface, "can0");
        assert_eq!(capabilities.driver.as_deref(), Some("peak_usb"));
        assert!(!capabilities.can_fd_capable);
        assert_eq!(
            capabilities.validate_fd(),
            Err(ChannelConstraint::CanFdUnsupported)
        );
        assert_eq!(
            capabilities.send_constraints(true),
            [
                ChannelConstraint::LinkDown,
                ChannelConstraint::CanFdUnsupported
            ]
        );
    }

    #[test]
    fn distinguishes_classical_socket_from_disabled_fd_mode() {
        let mut controller = snapshot();
        controller.is_up = true;
        controller.state = ControllerState::ErrorActive;
        controller.can_fd_capable = true;

        let classical_socket = ChannelCapabilities::from_controller(&controller, false);
        assert_eq!(
            classical_socket.validate_fd(),
            Err(ChannelConstraint::ClassicalSocket)
        );

        let fd_socket = ChannelCapabilities::from_controller(&controller, true);
        assert_eq!(
            fd_socket.validate_fd(),
            Err(ChannelConstraint::FdModeDisabled)
        );
    }

    #[test]
    fn accepts_enabled_physical_fd_and_virtual_fd_channels() {
        let mut physical = snapshot();
        physical.is_up = true;
        physical.state = ControllerState::ErrorActive;
        physical.can_fd_capable = true;
        physical
            .modes
            .iter_mut()
            .find(|status| status.mode == ControllerMode::Fd)
            .unwrap()
            .enabled = true;
        assert!(
            ChannelCapabilities::from_controller(&physical, true)
                .validate_fd()
                .is_ok()
        );

        let mut virtual_controller = snapshot();
        virtual_controller.interface = "vcan0".to_owned();
        virtual_controller.driver = None;
        virtual_controller.is_virtual = true;
        virtual_controller.is_up = true;
        virtual_controller.state = ControllerState::ErrorActive;
        let virtual_channel = ChannelCapabilities::from_controller(&virtual_controller, true);
        assert!(virtual_channel.can_fd_capable);
        assert!(virtual_channel.fd_mode_enabled);
        assert!(virtual_channel.validate_fd().is_ok());
    }

    #[test]
    fn reports_bus_off_independently_of_fd_capability() {
        let mut controller = snapshot();
        controller.is_up = true;
        controller.state = ControllerState::BusOff;
        let capabilities = ChannelCapabilities::from_controller(&controller, false);

        assert_eq!(
            capabilities.send_constraints(false),
            [ChannelConstraint::BusOff]
        );
    }

    #[test]
    fn edit_capabilities_follow_controller_timing_and_mode_support() {
        let mut controller = snapshot();
        controller.bit_timing_limits = Some(timing_limits());
        controller
            .modes
            .iter_mut()
            .find(|status| status.mode == ControllerMode::Loopback)
            .unwrap()
            .support = CapabilitySupport::Supported;
        let capabilities = ControllerEditCapabilities::from_controller(&controller);

        assert_eq!(capabilities.nominal_timing, CapabilitySupport::Supported);
        assert_eq!(capabilities.data_timing, CapabilitySupport::Unsupported);
        assert_eq!(
            capabilities.mode(ControllerMode::Loopback),
            CapabilitySupport::Supported
        );
        assert_eq!(
            capabilities.mode(ControllerMode::Fd),
            CapabilitySupport::Unknown
        );
    }

    #[test]
    fn edit_validation_rejects_unsupported_fields_and_sjw_limits() {
        let mut controller = snapshot();
        controller.bit_timing_limits = Some(timing_limits());
        let capabilities = ControllerEditCapabilities::from_controller(&controller);

        assert_eq!(
            capabilities.validate_config(
                &controller,
                &ControllerConfig {
                    data_bitrate: Some(2_000_000),
                    ..ControllerConfig::default()
                }
            ),
            Err(ControllerEditError::UnsupportedField {
                field: "data_timing"
            })
        );
        assert_eq!(
            capabilities.validate_config(
                &controller,
                &ControllerConfig {
                    sjw: Some(5),
                    ..ControllerConfig::default()
                }
            ),
            Err(ControllerEditError::SjwTooLarge {
                field: "sjw",
                value: 5,
                maximum: 4,
            })
        );
    }

    #[test]
    fn edit_validation_enforces_effective_fd_dependencies() {
        let mut controller = snapshot();
        controller.can_fd_capable = true;
        controller.data_bit_timing_limits = Some(timing_limits());
        for mode in [ControllerMode::Fd, ControllerMode::FdNonIso] {
            controller
                .modes
                .iter_mut()
                .find(|status| status.mode == mode)
                .unwrap()
                .support = CapabilitySupport::Supported;
        }
        let capabilities = ControllerEditCapabilities::from_controller(&controller);
        let data_without_fd = ControllerConfig {
            data_bitrate: Some(2_000_000),
            ..ControllerConfig::default()
        };
        assert_eq!(
            capabilities.validate_config(&controller, &data_without_fd),
            Err(ControllerEditError::DataTimingRequiresFd)
        );

        let data_with_fd = ControllerConfig {
            data_bitrate: Some(2_000_000),
            modes: BTreeMap::from([(ControllerMode::Fd, true)]),
            ..ControllerConfig::default()
        };
        assert!(
            capabilities
                .validate_config(&controller, &data_with_fd)
                .is_ok()
        );
    }
}
