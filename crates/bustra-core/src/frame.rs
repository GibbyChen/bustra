use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The wire format of a CAN identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdFormat {
    Standard,
    Extended,
}

/// A validated 11-bit or 29-bit CAN identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "format", content = "value", rename_all = "snake_case")]
pub enum CanId {
    Standard(u16),
    Extended(u32),
}

impl CanId {
    pub const MAX_STANDARD: u32 = 0x7ff;
    pub const MAX_EXTENDED: u32 = 0x1fff_ffff;

    pub fn standard(value: u16) -> Result<Self, FrameError> {
        if u32::from(value) <= Self::MAX_STANDARD {
            Ok(Self::Standard(value))
        } else {
            Err(FrameError::InvalidId {
                value: u32::from(value),
                format: IdFormat::Standard,
            })
        }
    }

    pub fn extended(value: u32) -> Result<Self, FrameError> {
        if value <= Self::MAX_EXTENDED {
            Ok(Self::Extended(value))
        } else {
            Err(FrameError::InvalidId {
                value,
                format: IdFormat::Extended,
            })
        }
    }

    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::Standard(value) => value as u32,
            Self::Extended(value) => value,
        }
    }

    #[must_use]
    pub const fn format(self) -> IdFormat {
        match self {
            Self::Standard(_) => IdFormat::Standard,
            Self::Extended(_) => IdFormat::Extended,
        }
    }
}

impl fmt::Display for CanId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard(value) => write!(formatter, "{value:03X}"),
            Self::Extended(value) => write!(formatter, "{value:08X}"),
        }
    }
}

impl FromStr for CanId {
    type Err = FrameError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let input = input.trim();
        let (format, value) = if let Some(value) = input.strip_prefix("s:") {
            (Some(IdFormat::Standard), parse_u32(value)?)
        } else if let Some(value) = input.strip_prefix("e:") {
            (Some(IdFormat::Extended), parse_u32(value)?)
        } else {
            (None, parse_u32(input)?)
        };

        match format {
            Some(IdFormat::Standard) => {
                let value = u16::try_from(value).map_err(|_| FrameError::InvalidId {
                    value,
                    format: IdFormat::Standard,
                })?;
                Self::standard(value)
            }
            Some(IdFormat::Extended) => Self::extended(value),
            None if value <= Self::MAX_STANDARD => Self::standard(value as u16),
            None => Self::extended(value),
        }
    }
}

fn parse_u32(input: &str) -> Result<u32, FrameError> {
    let trimmed = input.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
    } else {
        trimmed.parse()
    };
    parsed.map_err(|_| FrameError::InvalidIdText(input.to_owned()))
}

/// Whether a frame was received from or transmitted to a bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Rx,
    Tx,
}

impl FromStr for Direction {
    type Err = FrameError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        match input.trim().to_ascii_lowercase().as_str() {
            "rx" => Ok(Self::Rx),
            "tx" => Ok(Self::Tx),
            _ => Err(FrameError::InvalidDirection(input.to_owned())),
        }
    }
}

/// CAN frame category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind {
    Data,
    Remote,
    Error,
}

/// A validated, backend-independent CAN/CAN FD frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanFrame {
    pub timestamp_ns: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monotonic_offset_ns: Option<u64>,
    pub interface: String,
    pub direction: Direction,
    pub id: CanId,
    pub kind: FrameKind,
    pub is_fd: bool,
    #[serde(default)]
    pub bit_rate_switch: bool,
    #[serde(default)]
    pub error_state_indicator: bool,
    pub dlc: u8,
    #[serde(default)]
    pub data: Vec<u8>,
}

impl CanFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        timestamp_ns: i64,
        monotonic_offset_ns: Option<u64>,
        interface: impl Into<String>,
        direction: Direction,
        id: CanId,
        kind: FrameKind,
        is_fd: bool,
        bit_rate_switch: bool,
        error_state_indicator: bool,
        dlc: u8,
        data: Vec<u8>,
    ) -> Result<Self, FrameError> {
        let interface = interface.into();
        if interface.trim().is_empty() {
            return Err(FrameError::EmptyInterface);
        }
        if !is_fd && (bit_rate_switch || error_state_indicator) {
            return Err(FrameError::FdFlagsOnClassicFrame);
        }
        if is_fd && kind != FrameKind::Data {
            return Err(FrameError::InvalidFdKind(kind));
        }

        let maximum = if is_fd { 64 } else { 8 };
        if dlc > maximum {
            return Err(FrameError::PayloadTooLong { dlc, maximum });
        }
        match kind {
            FrameKind::Data | FrameKind::Error if usize::from(dlc) != data.len() => {
                return Err(FrameError::DlcMismatch {
                    dlc,
                    data_length: data.len(),
                });
            }
            FrameKind::Remote if !data.is_empty() => return Err(FrameError::RemoteHasData),
            _ => {}
        }

        Ok(Self {
            timestamp_ns,
            monotonic_offset_ns,
            interface,
            direction,
            id,
            kind,
            is_fd,
            bit_rate_switch,
            error_state_indicator,
            dlc,
            data,
        })
    }

    pub fn data(
        timestamp_ns: i64,
        interface: impl Into<String>,
        direction: Direction,
        id: CanId,
        data: Vec<u8>,
        is_fd: bool,
    ) -> Result<Self, FrameError> {
        let dlc = u8::try_from(data.len()).map_err(|_| FrameError::PayloadTooLong {
            dlc: u8::MAX,
            maximum: if is_fd { 64 } else { 8 },
        })?;
        Self::new(
            timestamp_ns,
            None,
            interface,
            direction,
            id,
            FrameKind::Data,
            is_fd,
            false,
            false,
            dlc,
            data,
        )
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FrameError {
    #[error("invalid {format:?} CAN identifier 0x{value:X}")]
    InvalidId { value: u32, format: IdFormat },
    #[error("invalid CAN identifier `{0}`")]
    InvalidIdText(String),
    #[error("invalid frame direction `{0}`; expected rx or tx")]
    InvalidDirection(String),
    #[error("CAN interface name must not be empty")]
    EmptyInterface,
    #[error("CAN FD flags cannot be set on a Classical CAN frame")]
    FdFlagsOnClassicFrame,
    #[error("CAN FD only supports data frames, got {0:?}")]
    InvalidFdKind(FrameKind),
    #[error("payload length {dlc} exceeds maximum {maximum}")]
    PayloadTooLong { dlc: u8, maximum: u8 },
    #[error("DLC {dlc} does not match data length {data_length}")]
    DlcMismatch { dlc: u8, data_length: usize },
    #[error("remote frames cannot contain data")]
    RemoteHasData,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_extended_ids() {
        assert_eq!("0x123".parse(), Ok(CanId::Standard(0x123)));
        assert_eq!("e:0x123".parse(), Ok(CanId::Extended(0x123)));
        assert_eq!("0x18DAF110".parse(), Ok(CanId::Extended(0x18da_f110)));
    }

    #[test]
    fn rejects_out_of_range_ids() {
        assert!(matches!(
            "s:0x800".parse::<CanId>(),
            Err(FrameError::InvalidId { .. })
        ));
        assert!(matches!(
            "0x20000000".parse::<CanId>(),
            Err(FrameError::InvalidId { .. })
        ));
    }

    #[test]
    fn validates_classical_and_fd_lengths() {
        let id = CanId::Standard(0x123);
        assert!(CanFrame::data(0, "vcan0", Direction::Tx, id, vec![0; 8], false).is_ok());
        assert!(matches!(
            CanFrame::data(0, "vcan0", Direction::Tx, id, vec![0; 9], false),
            Err(FrameError::PayloadTooLong { .. })
        ));
        assert!(CanFrame::data(0, "vcan0", Direction::Tx, id, vec![0; 64], true).is_ok());
    }

    #[test]
    fn rejects_invalid_flag_and_remote_combinations() {
        let id = CanId::Standard(0x123);
        assert_eq!(
            CanFrame::new(
                0,
                None,
                "vcan0",
                Direction::Tx,
                id,
                FrameKind::Data,
                false,
                true,
                false,
                0,
                vec![],
            ),
            Err(FrameError::FdFlagsOnClassicFrame)
        );
        assert_eq!(
            CanFrame::new(
                0,
                None,
                "vcan0",
                Direction::Tx,
                id,
                FrameKind::Remote,
                false,
                false,
                false,
                1,
                vec![1],
            ),
            Err(FrameError::RemoteHasData)
        );
    }
}
