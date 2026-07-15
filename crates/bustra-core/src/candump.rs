use std::str::FromStr;

use thiserror::Error;

use crate::{CanFrame, CanId, Direction, FrameKind};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CandumpError {
    #[error("expected `(timestamp) interface frame`")]
    InvalidColumns,
    #[error("invalid candump timestamp `{0}`")]
    InvalidTimestamp(String),
    #[error("invalid CAN ID `{0}`")]
    InvalidId(String),
    #[error("invalid hexadecimal payload `{0}`")]
    InvalidPayload(String),
    #[error("invalid CAN FD flag nibble `{0}`")]
    InvalidFdFlags(char),
    #[error("invalid remote frame DLC `{0}`")]
    InvalidRemoteDlc(String),
    #[error("invalid candump frame: {0}")]
    InvalidFrame(String),
}

/// Formats the common `candump -L` log representation.
#[must_use]
pub fn format_candump(frame: &CanFrame) -> String {
    let seconds = frame.timestamp_ns.div_euclid(1_000_000_000);
    let nanos = frame.timestamp_ns.rem_euclid(1_000_000_000);
    let id = match frame.id {
        CanId::Standard(value) => format!("{value:03X}"),
        CanId::Extended(value) => format!("{value:08X}"),
    };
    let body = match frame.kind {
        FrameKind::Remote => format!("{id}#R{}", frame.dlc),
        FrameKind::Error => format!("{id}#{}", encode_hex(&frame.data)),
        FrameKind::Data if frame.is_fd => {
            let flags =
                u8::from(frame.bit_rate_switch) | (u8::from(frame.error_state_indicator) << 1);
            format!("{id}##{flags:X}{}", encode_hex(&frame.data))
        }
        FrameKind::Data => format!("{id}#{}", encode_hex(&frame.data)),
    };
    format!("({seconds}.{nanos:09}) {} {body}", frame.interface)
}

pub fn parse_candump(line: &str) -> Result<CanFrame, CandumpError> {
    let mut columns = line.split_whitespace();
    let timestamp = columns.next().ok_or(CandumpError::InvalidColumns)?;
    let interface = columns.next().ok_or(CandumpError::InvalidColumns)?;
    let encoded = columns.next().ok_or(CandumpError::InvalidColumns)?;
    if columns.next().is_some() {
        return Err(CandumpError::InvalidColumns);
    }
    let timestamp_ns = parse_timestamp(timestamp)?;
    let (id_text, payload) = encoded
        .split_once('#')
        .ok_or(CandumpError::InvalidColumns)?;
    let id_value = u32::from_str_radix(id_text, 16)
        .map_err(|_| CandumpError::InvalidId(id_text.to_owned()))?;
    let id = if id_text.len() > 3 {
        CanId::extended(id_value).map_err(|_| CandumpError::InvalidId(id_text.to_owned()))
    } else {
        u16::try_from(id_value)
            .map_err(|_| CandumpError::InvalidId(id_text.to_owned()))
            .and_then(|value| {
                CanId::standard(value).map_err(|_| CandumpError::InvalidId(id_text.to_owned()))
            })
    }?;

    let (kind, is_fd, brs, esi, dlc, data) = if let Some(remote) = payload.strip_prefix('R') {
        let dlc = if remote.is_empty() {
            0
        } else {
            u8::from_str(remote).map_err(|_| CandumpError::InvalidRemoteDlc(remote.to_owned()))?
        };
        (FrameKind::Remote, false, false, false, dlc, Vec::new())
    } else if let Some(fd) = payload.strip_prefix('#') {
        let mut chars = fd.chars();
        let flag = chars
            .next()
            .ok_or_else(|| CandumpError::InvalidPayload(fd.to_owned()))?;
        let flags = flag
            .to_digit(16)
            .ok_or(CandumpError::InvalidFdFlags(flag))? as u8;
        let data = decode_hex(chars.as_str())?;
        let dlc =
            u8::try_from(data.len()).map_err(|_| CandumpError::InvalidPayload(fd.to_owned()))?;
        (
            FrameKind::Data,
            true,
            flags & 1 != 0,
            flags & 2 != 0,
            dlc,
            data,
        )
    } else {
        let data = decode_hex(payload)?;
        let dlc = u8::try_from(data.len())
            .map_err(|_| CandumpError::InvalidPayload(payload.to_owned()))?;
        (FrameKind::Data, false, false, false, dlc, data)
    };
    CanFrame::new(
        timestamp_ns,
        None,
        interface,
        Direction::Rx,
        id,
        kind,
        is_fd,
        brs,
        esi,
        dlc,
        data,
    )
    .map_err(|error| CandumpError::InvalidFrame(error.to_string()))
}

fn parse_timestamp(value: &str) -> Result<i64, CandumpError> {
    let value = value
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .ok_or_else(|| CandumpError::InvalidTimestamp(value.to_owned()))?;
    let (seconds, fraction) = value.split_once('.').unwrap_or((value, ""));
    let seconds = seconds
        .parse::<i64>()
        .map_err(|_| CandumpError::InvalidTimestamp(value.to_owned()))?;
    if fraction.len() > 9 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(CandumpError::InvalidTimestamp(value.to_owned()));
    }
    let mut nanos = fraction.to_owned();
    nanos.extend(std::iter::repeat_n('0', 9 - fraction.len()));
    let nanos = nanos
        .parse::<i64>()
        .map_err(|_| CandumpError::InvalidTimestamp(value.to_owned()))?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(nanos))
        .ok_or_else(|| CandumpError::InvalidTimestamp(value.to_owned()))
}

fn decode_hex(value: &str) -> Result<Vec<u8>, CandumpError> {
    if !value.len().is_multiple_of(2) {
        return Err(CandumpError::InvalidPayload(value.to_owned()));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16)
                .map_err(|_| CandumpError::InvalidPayload(value.to_owned()))
        })
        .collect()
}

fn encode_hex(value: &[u8]) -> String {
    value.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_classic_fd_and_remote_frames() {
        for line in [
            "(1.000000042) can0 123#0102FF",
            "(2.500000000) can1 18DAF110##3AABBCCDDEEFF001122334455",
            "(3.000000000) can0 321#R8",
        ] {
            let frame = parse_candump(line).unwrap();
            assert_eq!(format_candump(&frame), line);
        }
    }

    #[test]
    fn rejects_odd_payloads_and_bad_timestamps() {
        assert!(parse_candump("(1.0) can0 123#ABC").is_err());
        assert!(parse_candump("bad can0 123#00").is_err());
    }
}
