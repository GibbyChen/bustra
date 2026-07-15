use std::{
    fs,
    path::{Path, PathBuf},
};

use bustra_core::{
    BitTiming, BitTimingLimits, CapabilitySupport, ControllerMode, ControllerModeStatus,
    ControllerSnapshot, ControllerState, ErrorCounters,
};
use socketcan::{
    CanCtrlMode, CanInterface,
    nl::{CanBitTiming, CanBitTimingConst, CanState, Mtu},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("failed to open CAN interface `{interface}`: {reason}")]
    Open { interface: String, reason: String },
    #[error("failed to query CAN interface `{interface}`: {reason}")]
    Query { interface: String, reason: String },
}

/// Queries one CAN netdevice without changing its state.
pub fn controller_snapshot(interface: &str) -> Result<ControllerSnapshot, ControllerError> {
    controller_snapshot_in(interface, Path::new("/sys/class/net"))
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
}
