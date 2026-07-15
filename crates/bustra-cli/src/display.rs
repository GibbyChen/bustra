use anyhow::{Context, Result, bail};
use bustra_core::{CanFrame, Direction};
use bustra_dbc::DecodedMessage;

pub fn format_frame(frame: &CanFrame) -> String {
    let direction = match frame.direction {
        Direction::Rx => "RX",
        Direction::Tx => "TX",
    };
    let fd = if frame.is_fd { " FD" } else { "" };
    let flags = match (frame.bit_rate_switch, frame.error_state_indicator) {
        (true, true) => " BRS ESI",
        (true, false) => " BRS",
        (false, true) => " ESI",
        (false, false) => "",
    };
    let data = frame
        .data
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{} {} {} {} [{}]{}{} {}",
        frame.timestamp_ns, frame.interface, direction, frame.id, frame.dlc, fd, flags, data
    )
}

pub fn format_bytes(data: &[u8]) -> String {
    data.iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn format_decoded(message: &DecodedMessage) -> String {
    let signals = message
        .signals
        .iter()
        .map(|signal| {
            let value = signal
                .choice
                .as_ref()
                .map_or_else(|| format!("{}", signal.value), Clone::clone);
            if signal.unit.is_empty() {
                format!("{}={value}", signal.name)
            } else {
                format!("{}={value} {}", signal.name, signal.unit)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{} {signals}", message.name)
}

pub fn parse_data(input: &str) -> Result<Vec<u8>> {
    let compact: String = input
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && *character != '_')
        .collect();
    if compact.is_empty() {
        return Ok(Vec::new());
    }
    if !compact.len().is_multiple_of(2) {
        bail!("payload must contain an even number of hexadecimal digits");
    }
    (0..compact.len())
        .step_by(2)
        .map(|offset| {
            u8::from_str_radix(&compact[offset..offset + 2], 16)
                .with_context(|| format!("invalid payload byte at hex offset {offset}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compact_and_spaced_data() {
        assert_eq!(parse_data("01 02 ff").unwrap(), [1, 2, 255]);
        assert_eq!(parse_data("0102_FF").unwrap(), [1, 2, 255]);
        assert!(parse_data("123").is_err());
        assert!(parse_data("zz").is_err());
    }
}
