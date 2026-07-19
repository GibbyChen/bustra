//! Linux SocketCAN backend for Bustra.

pub mod controller;

pub use controller::{
    ControllerApplyReport, ControllerError, apply_controller_config, controller_snapshot,
    restart_controller, set_link_state,
};

use std::{
    fs,
    future::Future,
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use bustra_core::{
    Bus, BusError, BusStatus, CanFrame, CanId, Direction, ErrorFramePolicy, FrameKind, SocketConfig,
};
use serde::Serialize;
use socketcan::{
    CanAnyFrame, CanFdFrame, CanFrame as SocketFrame, EmbeddedFrame, ExtendedId, Id, SocketOptions,
    StandardId,
    id::FdFlags,
    tokio::{CanFdSocket, CanSocket},
};

enum SocketKind {
    Classic(CanSocket),
    Fd(CanFdSocket),
}

/// An asynchronous SocketCAN channel.
pub struct SocketCanBus {
    interface: String,
    socket: SocketKind,
    received: AtomicU64,
    transmitted: AtomicU64,
}

impl SocketCanBus {
    pub fn open(interface: impl Into<String>, fd: bool) -> Result<Self, BusError> {
        Self::open_with_config(interface, fd, &SocketConfig::default())
    }

    /// Opens a channel and controls whether locally sent frames are looped back to other sockets.
    pub fn open_with_loopback(
        interface: impl Into<String>,
        fd: bool,
        local_loopback: bool,
    ) -> Result<Self, BusError> {
        Self::open_with_config(
            interface,
            fd,
            &SocketConfig {
                local_echo: local_loopback,
                ..SocketConfig::default()
            },
        )
    }

    /// Opens a channel with explicit per-socket echo, receive-own and error-frame behavior.
    pub fn open_with_config(
        interface: impl Into<String>,
        fd: bool,
        config: &SocketConfig,
    ) -> Result<Self, BusError> {
        let interface = interface.into();
        let result = if fd {
            CanFdSocket::open(&interface).map(SocketKind::Fd)
        } else {
            CanSocket::open(&interface).map(SocketKind::Classic)
        };
        let socket = result.map_err(|error| BusError::Unavailable {
            interface: interface.clone(),
            reason: open_error_hint(&interface, &error),
        })?;
        match &socket {
            SocketKind::Classic(socket) => configure_socket(socket, config),
            SocketKind::Fd(socket) => configure_socket(socket, config),
        }
        .map_err(|source| BusError::Io {
            interface: interface.clone(),
            source,
        })?;
        Ok(Self {
            interface,
            socket,
            received: AtomicU64::new(0),
            transmitted: AtomicU64::new(0),
        })
    }

    #[must_use]
    pub fn interface(&self) -> &str {
        &self.interface
    }
}

fn configure_socket<S: SocketOptions>(socket: &S, config: &SocketConfig) -> io::Result<()> {
    socket.set_loopback(config.local_echo)?;
    socket.set_recv_own_msgs(config.receive_own_messages)?;
    socket.set_join_filters(config.join_filters)?;
    match config.error_frames {
        ErrorFramePolicy::None => socket.set_error_filter_drop_all(),
        ErrorFramePolicy::All => socket.set_error_filter_accept_all(),
    }
}

#[async_trait]
impl Bus for SocketCanBus {
    async fn receive(&mut self) -> Result<CanFrame, BusError> {
        let frame = match &self.socket {
            SocketKind::Classic(socket) => {
                let (frame, timestamp_ns) = receive_timestamped(socket.read_frame())
                    .await
                    .map_err(|source| BusError::Io {
                        interface: self.interface.clone(),
                        source,
                    })?;
                from_classic_frame(frame, timestamp_ns, &self.interface)?
            }
            SocketKind::Fd(socket) => {
                let (frame, timestamp_ns) = receive_timestamped(socket.read_frame())
                    .await
                    .map_err(|source| BusError::Io {
                        interface: self.interface.clone(),
                        source,
                    })?;
                from_any_frame(frame, timestamp_ns, &self.interface)?
            }
        };
        self.received.fetch_add(1, Ordering::Relaxed);
        Ok(frame)
    }

    async fn send(&self, frame: &CanFrame) -> Result<(), BusError> {
        if frame.interface != self.interface {
            return Err(BusError::InvalidFrame(format!(
                "frame targets `{}`, but socket is bound to `{}`",
                frame.interface, self.interface
            )));
        }

        match &self.socket {
            SocketKind::Classic(socket) => {
                if frame.is_fd {
                    return Err(BusError::InvalidFrame(format!(
                        "interface `{}` was not opened in CAN FD mode",
                        self.interface
                    )));
                }
                let socket_frame = to_classic_frame(frame)?;
                socket
                    .write_frame(socket_frame)
                    .await
                    .map_err(|source| BusError::Io {
                        interface: self.interface.clone(),
                        source,
                    })?;
            }
            SocketKind::Fd(socket) => {
                let socket_frame = to_any_frame(frame)?;
                socket
                    .write_frame(&socket_frame)
                    .await
                    .map_err(|source| BusError::Io {
                        interface: self.interface.clone(),
                        source,
                    })?;
            }
        }
        self.transmitted.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn status(&self) -> BusStatus {
        BusStatus {
            interface: self.interface.clone(),
            is_up: true,
            fd_enabled: matches!(self.socket, SocketKind::Fd(_)),
            received: self.received.load(Ordering::Relaxed),
            transmitted: self.transmitted.load(Ordering::Relaxed),
            dropped_events: 0,
        }
    }
}

async fn receive_timestamped<T, F>(future: F) -> io::Result<(T, i64)>
where
    F: Future<Output = io::Result<T>>,
{
    let frame = future.await?;
    Ok((frame, now_ns()))
}

fn to_classic_frame(frame: &CanFrame) -> Result<SocketFrame, BusError> {
    let id = to_socket_id(frame.id)?;
    match frame.kind {
        FrameKind::Data => SocketFrame::new(id, &frame.data),
        FrameKind::Remote => SocketFrame::new_remote(id, usize::from(frame.dlc)),
        FrameKind::Error => None,
    }
    .ok_or_else(|| BusError::InvalidFrame("failed to construct Classical CAN frame".to_owned()))
}

fn to_any_frame(frame: &CanFrame) -> Result<CanAnyFrame, BusError> {
    if !frame.is_fd {
        return to_classic_frame(frame).map(Into::into);
    }
    let mut flags = FdFlags::empty();
    flags.set(FdFlags::BRS, frame.bit_rate_switch);
    flags.set(FdFlags::ESI, frame.error_state_indicator);
    CanFdFrame::with_flags(to_socket_id(frame.id)?, &frame.data, flags)
        .map(CanAnyFrame::Fd)
        .ok_or_else(|| BusError::InvalidFrame("failed to construct CAN FD frame".to_owned()))
}

fn to_socket_id(id: CanId) -> Result<Id, BusError> {
    match id {
        CanId::Standard(value) => StandardId::new(value)
            .map(Id::Standard)
            .ok_or_else(|| BusError::InvalidFrame(format!("invalid standard CAN ID 0x{value:X}"))),
        CanId::Extended(value) => ExtendedId::new(value)
            .map(Id::Extended)
            .ok_or_else(|| BusError::InvalidFrame(format!("invalid extended CAN ID 0x{value:X}"))),
    }
}

fn from_classic_frame(
    frame: SocketFrame,
    timestamp_ns: i64,
    interface: &str,
) -> Result<CanFrame, BusError> {
    let (kind, data) = match frame {
        SocketFrame::Data(value) => (FrameKind::Data, value.data().to_vec()),
        SocketFrame::Remote(_) => (FrameKind::Remote, Vec::new()),
        SocketFrame::Error(value) => (FrameKind::Error, value.data().to_vec()),
    };
    CanFrame::new(
        timestamp_ns,
        None,
        interface,
        Direction::Rx,
        from_socket_id(frame.id()),
        kind,
        false,
        false,
        false,
        u8::try_from(frame.dlc()).map_err(|_| {
            BusError::InvalidFrame("SocketCAN returned an invalid Classical CAN DLC".to_owned())
        })?,
        data,
    )
    .map_err(|error| BusError::InvalidFrame(error.to_string()))
}

fn from_any_frame(
    frame: CanAnyFrame,
    timestamp_ns: i64,
    interface: &str,
) -> Result<CanFrame, BusError> {
    match frame {
        CanAnyFrame::Normal(value) => {
            from_classic_frame(SocketFrame::Data(value), timestamp_ns, interface)
        }
        CanAnyFrame::Remote(value) => {
            from_classic_frame(SocketFrame::Remote(value), timestamp_ns, interface)
        }
        CanAnyFrame::Error(value) => {
            from_classic_frame(SocketFrame::Error(value), timestamp_ns, interface)
        }
        CanAnyFrame::Fd(value) => CanFrame::new(
            timestamp_ns,
            None,
            interface,
            Direction::Rx,
            from_socket_id(value.id()),
            FrameKind::Data,
            true,
            value.is_brs(),
            value.is_esi(),
            u8::try_from(value.data().len()).map_err(|_| {
                BusError::InvalidFrame("SocketCAN returned an invalid FD DLC".to_owned())
            })?,
            value.data().to_vec(),
        )
        .map_err(|error| BusError::InvalidFrame(error.to_string())),
    }
}

fn from_socket_id(id: Id) -> CanId {
    match id {
        Id::Standard(value) => CanId::Standard(value.as_raw()),
        Id::Extended(value) => CanId::Extended(value.as_raw()),
    }
}

fn now_ns() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    i64::try_from(nanos).unwrap_or(i64::MAX)
}

fn open_error_hint(interface: &str, error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(19) => format!(
            "{error}; verify that `{interface}` is a CAN interface and is enabled with `ip link`"
        ),
        Some(1 | 13) => format!(
            "{error}; check permissions for `{interface}` or configure it before running Bustra"
        ),
        _ => format!(
            "{error}; verify that `{interface}` exists and is up with `ip link show {interface}`"
        ),
    }
}

/// A SocketCAN network interface discovered through sysfs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InterfaceInfo {
    pub name: String,
    pub state: String,
}

/// Lists CAN interfaces without requiring libudev or elevated privileges.
pub fn available_interfaces() -> io::Result<Vec<InterfaceInfo>> {
    available_interfaces_in(Path::new("/sys/class/net"))
}

fn available_interfaces_in(root: &Path) -> io::Result<Vec<InterfaceInfo>> {
    let mut interfaces = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(kind) = fs::read_to_string(path.join("type")) else {
            continue;
        };
        if kind.trim() != "280" {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let state = fs::read_to_string(path.join("operstate"))
            .map_or_else(|_| "unknown".to_owned(), |value| value.trim().to_owned());
        interfaces.push(InterfaceInfo { name, state });
    }
    interfaces.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(interfaces)
}

#[cfg(test)]
mod tests {
    use bustra_core::IdFormat;

    use super::*;

    #[test]
    fn round_trips_classic_data_and_remote_frames() {
        let data = CanFrame::data(
            0,
            "vcan0",
            Direction::Tx,
            CanId::Standard(0x123),
            vec![1, 2, 3],
            false,
        )
        .unwrap();
        let socket = to_classic_frame(&data).unwrap();
        let decoded = from_classic_frame(socket, 42, "vcan0").unwrap();
        assert_eq!(decoded.timestamp_ns, 42);
        assert_eq!(decoded.direction, Direction::Rx);
        assert_eq!(decoded.id, data.id);
        assert_eq!(decoded.data, data.data);

        let remote = CanFrame::new(
            0,
            None,
            "vcan0",
            Direction::Tx,
            CanId::Extended(0x123),
            FrameKind::Remote,
            false,
            false,
            false,
            4,
            Vec::new(),
        )
        .unwrap();
        let socket = to_classic_frame(&remote).unwrap();
        let decoded = from_classic_frame(socket, 0, "vcan0").unwrap();
        assert_eq!(decoded.kind, FrameKind::Remote);
        assert_eq!(decoded.dlc, 4);
        assert_eq!(decoded.id.format(), IdFormat::Extended);
    }

    #[test]
    fn round_trips_fd_flags_and_padded_length() {
        let frame = CanFrame::new(
            0,
            None,
            "vcan0",
            Direction::Tx,
            CanId::Extended(0x18da_f110),
            FrameKind::Data,
            true,
            true,
            true,
            12,
            vec![0xaa; 12],
        )
        .unwrap();
        let socket = to_any_frame(&frame).unwrap();
        let decoded = from_any_frame(socket, 10, "vcan0").unwrap();
        assert!(decoded.is_fd);
        assert!(decoded.bit_rate_switch);
        assert!(decoded.error_state_indicator);
        assert_eq!(decoded.data, frame.data);
    }

    #[tokio::test]
    async fn receive_timestamp_is_sampled_after_the_frame_future_completes() {
        let (completed_ns, timestamp_ns) = receive_timestamped(async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            Ok(now_ns())
        })
        .await
        .unwrap();

        assert!(timestamp_ns >= completed_ns);
    }
}
