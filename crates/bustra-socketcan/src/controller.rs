use std::{
    fs,
    path::{Path, PathBuf},
};

use bustra_core::{
    BitTiming, BitTimingLimits, CapabilitySupport, ControllerConfig, ControllerDiff,
    ControllerMode, ControllerModeStatus, ControllerSnapshot, ControllerState, ErrorCounters,
    sample_point_to_permille,
};
use serde::Serialize;
use socketcan::{
    CanCtrlMode, CanInterface, InterfaceCanParams,
    nl::{CanBitTiming, CanBitTimingConst, CanCtrlModes, CanState, Mtu},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("failed to open CAN interface `{interface}`: {reason}")]
    Open { interface: String, reason: String },
    #[error("failed to query CAN interface `{interface}`: {reason}")]
    Query { interface: String, reason: String },
    #[error("invalid controller configuration for `{interface}`: {reason}")]
    InvalidConfig { interface: String, reason: String },
    #[error("failed to configure CAN interface `{interface}`: {reason}")]
    Configure { interface: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControllerApplyReport {
    pub before: ControllerSnapshot,
    pub diff: ControllerDiff,
    pub after: ControllerSnapshot,
}

/// Queries one CAN netdevice without changing its state.
pub fn controller_snapshot(interface: &str) -> Result<ControllerSnapshot, ControllerError> {
    controller_snapshot_in(interface, Path::new("/sys/class/net"))
}

/// Applies only explicitly configured values and preserves the original link state by default.
pub fn apply_controller_config(
    interface: &str,
    desired: &ControllerConfig,
) -> Result<ControllerApplyReport, ControllerError> {
    desired
        .validate()
        .map_err(|reason| ControllerError::InvalidConfig {
            interface: interface.to_owned(),
            reason,
        })?;
    let before = controller_snapshot(interface)?;
    let diff = ControllerDiff::between(&before, desired);
    if diff.is_empty() {
        return Ok(ControllerApplyReport {
            after: before.clone(),
            before,
            diff,
        });
    }

    let controller = CanInterface::open(interface).map_err(|error| ControllerError::Open {
        interface: interface.to_owned(),
        reason: error.to_string(),
    })?;
    let requires_down = diff.changes.iter().any(|change| change.requires_link_down);
    if before.is_up && requires_down {
        configure(interface, "bring link down", || controller.bring_down())?;
    }

    let params = build_params(interface, desired, &before)?;
    if has_can_params(&params)
        && let Err(error) = controller.set_can_params(&params)
    {
        if before.is_up {
            let _ = controller.bring_up();
        }
        return Err(ControllerError::Configure {
            interface: interface.to_owned(),
            reason: format!("apply netlink CAN parameters: {error}"),
        });
    }

    let final_up = desired.up.unwrap_or(before.is_up);
    if final_up {
        configure(interface, "bring link up", || controller.bring_up())?;
    } else if !requires_down && before.is_up {
        configure(interface, "bring link down", || controller.bring_down())?;
    }
    let after = controller_snapshot(interface)?;
    Ok(ControllerApplyReport {
        before,
        diff,
        after,
    })
}

pub fn set_link_state(interface: &str, up: bool) -> Result<ControllerSnapshot, ControllerError> {
    let controller = CanInterface::open(interface).map_err(|error| ControllerError::Open {
        interface: interface.to_owned(),
        reason: error.to_string(),
    })?;
    configure(
        interface,
        if up {
            "bring link up"
        } else {
            "bring link down"
        },
        || {
            if up {
                controller.bring_up()
            } else {
                controller.bring_down()
            }
        },
    )?;
    controller_snapshot(interface)
}

pub fn restart_controller(interface: &str) -> Result<ControllerSnapshot, ControllerError> {
    let controller = CanInterface::open(interface).map_err(|error| ControllerError::Open {
        interface: interface.to_owned(),
        reason: error.to_string(),
    })?;
    configure(interface, "restart bus-off controller", || {
        controller.restart()
    })?;
    controller_snapshot(interface)
}

fn build_params(
    interface: &str,
    desired: &ControllerConfig,
    current: &ControllerSnapshot,
) -> Result<InterfaceCanParams, ControllerError> {
    let mut params = InterfaceCanParams::default();
    if desired.bitrate.is_some() || desired.sample_point.is_some() || desired.sjw.is_some() {
        params.bit_timing = Some(build_timing(
            interface,
            "nominal",
            desired.bitrate,
            desired.sample_point,
            desired.sjw,
            current.bit_timing.as_ref(),
        )?);
    }
    if desired.data_bitrate.is_some()
        || desired.data_sample_point.is_some()
        || desired.data_sjw.is_some()
    {
        if !current.can_fd_capable {
            return Err(ControllerError::InvalidConfig {
                interface: interface.to_owned(),
                reason: "data bit timing requested for a Classical-CAN-only controller".to_owned(),
            });
        }
        params.data_bit_timing = Some(build_timing(
            interface,
            "data",
            desired.data_bitrate,
            desired.data_sample_point,
            desired.data_sjw,
            current.data_bit_timing.as_ref(),
        )?);
    }
    if !desired.modes.is_empty() {
        let mut modes = CanCtrlModes::default();
        for (mode, enabled) in &desired.modes {
            modes.add(mode_to_socketcan(*mode), *enabled);
        }
        params.ctrl_mode = Some(modes);
    }
    params.restart_ms = desired.restart_ms;
    params.termination = desired.termination_ohms;
    Ok(params)
}

fn build_timing(
    interface: &str,
    label: &str,
    bitrate: Option<u32>,
    sample_point: Option<f64>,
    sjw: Option<u32>,
    current: Option<&BitTiming>,
) -> Result<CanBitTiming, ControllerError> {
    let bitrate = bitrate
        .or_else(|| current.map(|timing| timing.bitrate))
        .ok_or_else(|| ControllerError::InvalidConfig {
            interface: interface.to_owned(),
            reason: format!(
                "{label} bitrate is required because the interface has no current timing"
            ),
        })?;
    Ok(CanBitTiming {
        bitrate,
        sample_point: sample_point.map_or(0, sample_point_to_permille),
        sjw: sjw.unwrap_or(0),
        ..CanBitTiming::default()
    })
}

fn has_can_params(params: &InterfaceCanParams) -> bool {
    params.bit_timing.is_some()
        || params.data_bit_timing.is_some()
        || params.ctrl_mode.is_some()
        || params.restart_ms.is_some()
        || params.termination.is_some()
}

fn configure<E: std::fmt::Display>(
    interface: &str,
    action: &str,
    operation: impl FnOnce() -> Result<(), E>,
) -> Result<(), ControllerError> {
    operation().map_err(|error| ControllerError::Configure {
        interface: interface.to_owned(),
        reason: format!("{action}: {error}"),
    })
}

fn controller_snapshot_in(
    interface: &str,
    sys_class_net: &Path,
) -> Result<ControllerSnapshot, ControllerError> {
    let controller = CanInterface::open(interface).map_err(|error| ControllerError::Open {
        interface: interface.to_owned(),
        reason: error.to_string(),
    })?;
    let details = controller
        .details()
        .map_err(|error| ControllerError::Query {
            interface: interface.to_owned(),
            reason: error.to_string(),
        })?;
    let net_path = sys_class_net.join(interface);
    let is_virtual = canonical(&net_path)
        .is_some_and(|path| path.components().any(|part| part.as_os_str() == "virtual"));
    let driver = symlink_name(&net_path.join("device/driver"));
    let parent_bus = symlink_name(&net_path.join("device/subsystem"));
    let parent_device = canonical(&net_path.join("device")).and_then(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    });
    let sysfs_mtu = read_u32(&net_path.join("mtu"));
    let max_mtu = read_u32(&net_path.join("max_mtu"));
    let can_fd_capable = details.can.data_bit_timing_const.is_some()
        || max_mtu == Some(Mtu::Fd as u32)
        || details.mtu == Some(Mtu::Fd);
    let current_modes = details.can.ctrl_mode;

    Ok(ControllerSnapshot {
        interface: details.name.unwrap_or_else(|| interface.to_owned()),
        index: details.index,
        driver,
        parent_bus,
        parent_device,
        is_virtual,
        is_up: details.is_up,
        mtu: sysfs_mtu.or_else(|| details.mtu.map(|mtu| mtu as u32)),
        state: details.can.state.map_or_else(
            || {
                if is_virtual {
                    ControllerState::ErrorActive
                } else {
                    ControllerState::Unknown
                }
            },
            state_from_socketcan,
        ),
        clock_hz: details.can.clock.map(|clock| clock.freq),
        restart_ms: details.can.restart_ms,
        bit_timing: details.can.bit_timing.map(timing_from_socketcan),
        bit_timing_limits: details
            .can
            .bit_timing_const
            .map(timing_limits_from_socketcan),
        data_bit_timing: details.can.data_bit_timing.map(timing_from_socketcan),
        data_bit_timing_limits: details
            .can
            .data_bit_timing_const
            .map(timing_limits_from_socketcan),
        error_counters: details.can.berr_counter.map(|counters| ErrorCounters {
            tx: counters.txerr,
            rx: counters.rxerr,
        }),
        termination_ohms: details.can.termination,
        can_fd_capable,
        modes: ControllerMode::ALL
            .into_iter()
            .map(|mode| {
                let socket_mode = mode_to_socketcan(mode);
                let enabled = current_modes
                    .as_ref()
                    .is_some_and(|modes| modes.has_mode(socket_mode));
                let support = mode_support(mode, enabled, can_fd_capable, is_virtual);
                ControllerModeStatus {
                    mode,
                    enabled,
                    support,
                }
            })
            .collect(),
    })
}

pub(crate) fn mode_to_socketcan(mode: ControllerMode) -> CanCtrlMode {
    match mode {
        ControllerMode::Loopback => CanCtrlMode::Loopback,
        ControllerMode::ListenOnly => CanCtrlMode::ListenOnly,
        ControllerMode::TripleSampling => CanCtrlMode::TripleSampling,
        ControllerMode::OneShot => CanCtrlMode::OneShot,
        ControllerMode::BerrReporting => CanCtrlMode::BerrReporting,
        ControllerMode::Fd => CanCtrlMode::Fd,
        ControllerMode::PresumeAck => CanCtrlMode::PresumeAck,
        ControllerMode::FdNonIso => CanCtrlMode::NonIso,
        ControllerMode::CcLen8Dlc => CanCtrlMode::CcLen8Dlc,
    }
}

fn mode_support(
    mode: ControllerMode,
    enabled: bool,
    can_fd_capable: bool,
    is_virtual: bool,
) -> CapabilitySupport {
    if is_virtual {
        return CapabilitySupport::Unsupported;
    }
    if enabled {
        return CapabilitySupport::Supported;
    }
    match mode {
        ControllerMode::Fd => {
            if can_fd_capable {
                CapabilitySupport::Supported
            } else {
                CapabilitySupport::Unsupported
            }
        }
        ControllerMode::FdNonIso if !can_fd_capable => CapabilitySupport::Unsupported,
        _ => CapabilitySupport::Unknown,
    }
}

fn state_from_socketcan(state: CanState) -> ControllerState {
    match state {
        CanState::ErrorActive => ControllerState::ErrorActive,
        CanState::ErrorWarning => ControllerState::ErrorWarning,
        CanState::ErrorPassive => ControllerState::ErrorPassive,
        CanState::BusOff => ControllerState::BusOff,
        CanState::Stopped => ControllerState::Stopped,
        CanState::Sleeping => ControllerState::Sleeping,
    }
}

fn timing_from_socketcan(timing: CanBitTiming) -> BitTiming {
    BitTiming {
        bitrate: timing.bitrate,
        sample_point_permille: timing.sample_point,
        tq_ns: timing.tq,
        prop_seg: timing.prop_seg,
        phase_seg1: timing.phase_seg1,
        phase_seg2: timing.phase_seg2,
        sjw: timing.sjw,
        brp: timing.brp,
    }
}

fn timing_limits_from_socketcan(limits: CanBitTimingConst) -> BitTimingLimits {
    let bytes = limits
        .name
        .into_iter()
        .take_while(|byte| *byte != 0)
        .map(|byte| byte as u8)
        .collect::<Vec<_>>();
    BitTimingLimits {
        controller: String::from_utf8_lossy(&bytes).into_owned(),
        tseg1_min: limits.tseg1_min,
        tseg1_max: limits.tseg1_max,
        tseg2_min: limits.tseg2_min,
        tseg2_max: limits.tseg2_max,
        sjw_max: limits.sjw_max,
        brp_min: limits.brp_min,
        brp_max: limits.brp_max,
        brp_increment: limits.brp_inc,
    }
}

fn canonical(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

fn symlink_name(path: &Path) -> Option<String> {
    canonical(path).and_then(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    })
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_controller_modes() {
        for mode in ControllerMode::ALL {
            let _ = mode_to_socketcan(mode);
        }
    }

    #[test]
    fn reports_fd_support_from_device_limits() {
        assert_eq!(
            mode_support(ControllerMode::Fd, false, true, false),
            CapabilitySupport::Supported
        );
        assert_eq!(
            mode_support(ControllerMode::Fd, false, false, false),
            CapabilitySupport::Unsupported
        );
        assert_eq!(
            mode_support(ControllerMode::Loopback, false, false, false),
            CapabilitySupport::Unknown
        );
    }

    #[test]
    fn builds_atomic_netlink_parameters() {
        let current = ControllerSnapshot {
            interface: "can0".to_owned(),
            index: 1,
            driver: None,
            parent_bus: None,
            parent_device: None,
            is_virtual: false,
            is_up: false,
            mtu: Some(72),
            state: ControllerState::Stopped,
            clock_hz: None,
            restart_ms: Some(0),
            bit_timing: None,
            bit_timing_limits: None,
            data_bit_timing: None,
            data_bit_timing_limits: None,
            error_counters: None,
            termination_ohms: None,
            can_fd_capable: true,
            modes: Vec::new(),
        };
        let config = ControllerConfig {
            bitrate: Some(500_000),
            sample_point: Some(0.875),
            data_bitrate: Some(2_000_000),
            modes: [(ControllerMode::Fd, true)].into_iter().collect(),
            restart_ms: Some(100),
            ..ControllerConfig::default()
        };
        let params = build_params("can0", &config, &current).unwrap();
        assert_eq!(params.bit_timing.unwrap().sample_point, 875);
        assert_eq!(params.data_bit_timing.unwrap().bitrate, 2_000_000);
        assert_eq!(params.restart_ms, Some(100));
        assert!(params.ctrl_mode.unwrap().has_mode(CanCtrlMode::Fd));
    }
}
