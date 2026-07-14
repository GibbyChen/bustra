//! DBC encoding and decoding for Bustra.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

use bustra_core::{CanFrame, CanId, FrameKind};
use can_dbc::{
    ByteOrder as DbcByteOrder, Dbc, MessageId, MultiplexIndicator, NumericValue,
    ValueType as DbcValueType,
};
use serde::Serialize;
use thiserror::Error;

/// A loaded, validated DBC database.
#[derive(Debug, Clone)]
pub struct Database {
    messages: BTreeMap<CanId, MessageDefinition>,
    names: HashMap<String, CanId>,
}

impl Database {
    pub fn parse(input: &str) -> Result<Self, DatabaseError> {
        let dbc = Dbc::try_from(input).map_err(|error| DatabaseError::Parse(error.to_string()))?;
        let mut messages = BTreeMap::new();
        let mut names = HashMap::new();

        for source in &dbc.messages {
            let id = convert_message_id(source.id);
            if source.size > 64 {
                return Err(DatabaseError::UnsupportedMessageSize {
                    message: source.name.clone(),
                    size: source.size,
                });
            }
            let length =
                u8::try_from(source.size).map_err(|_| DatabaseError::UnsupportedMessageSize {
                    message: source.name.clone(),
                    size: source.size,
                })?;
            let mut signals = Vec::with_capacity(source.signals.len());
            for signal in &source.signals {
                if signal.size == 0 || signal.size > 64 {
                    return Err(DatabaseError::UnsupportedSignalSize {
                        message: source.name.clone(),
                        signal: signal.name.clone(),
                        size: signal.size,
                    });
                }
                validate_bit_positions(
                    &source.name,
                    &signal.name,
                    signal.start_bit,
                    signal.size,
                    signal.byte_order,
                    source.size,
                )?;
                let choices = dbc
                    .value_descriptions_for_signal(source.id, &signal.name)
                    .unwrap_or_default()
                    .iter()
                    .map(|value| (value.id, value.description.clone()))
                    .collect();
                signals.push(SignalDefinition {
                    name: signal.name.clone(),
                    start_bit: signal.start_bit,
                    size: signal.size,
                    byte_order: convert_byte_order(signal.byte_order),
                    signed: signal.value_type == DbcValueType::Signed,
                    factor: signal.factor,
                    offset: signal.offset,
                    minimum: numeric_to_f64(signal.min),
                    maximum: numeric_to_f64(signal.max),
                    unit: signal.unit.clone(),
                    choices,
                    multiplex: convert_multiplex(signal.multiplexer_indicator),
                });
            }
            let definition = MessageDefinition {
                id,
                name: source.name.clone(),
                length,
                signals,
            };
            if messages.insert(id, definition).is_some() {
                return Err(DatabaseError::DuplicateMessageId(id));
            }
            if names.insert(source.name.clone(), id).is_some() {
                return Err(DatabaseError::DuplicateMessageName(source.name.clone()));
            }
        }
        Ok(Self { messages, names })
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, DatabaseError> {
        let path = path.as_ref();
        let input = fs::read_to_string(path).map_err(|source| DatabaseError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&input).map_err(|source| DatabaseError::InvalidFile {
            path: path.to_path_buf(),
            source: Box::new(source),
        })
    }

    #[must_use]
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    #[must_use]
    pub fn message(&self, id: CanId) -> Option<&MessageDefinition> {
        self.messages.get(&id)
    }

    #[must_use]
    pub fn message_named(&self, name: &str) -> Option<&MessageDefinition> {
        self.names.get(name).and_then(|id| self.messages.get(id))
    }

    pub fn decode(&self, frame: &CanFrame) -> Result<Option<DecodedMessage>, DatabaseError> {
        if frame.kind != FrameKind::Data {
            return Ok(None);
        }
        let Some(message) = self.messages.get(&frame.id) else {
            return Ok(None);
        };
        if frame.data.len() < usize::from(message.length) {
            return Err(DatabaseError::FrameTooShort {
                message: message.name.clone(),
                expected: message.length,
                actual: frame.data.len(),
            });
        }

        let multiplexer = message
            .signals
            .iter()
            .find(|signal| signal.multiplex == Multiplex::Multiplexer)
            .map(|signal| extract_raw(&frame.data, signal))
            .transpose()?;
        let mut signals = Vec::new();
        for signal in &message.signals {
            if !signal_is_active(signal, multiplexer) {
                continue;
            }
            let raw = extract_raw(&frame.data, signal)?;
            let signed_raw = if signal.signed {
                Some(sign_extend(raw, signal.size))
            } else {
                None
            };
            let numeric = signed_raw.map_or(raw as f64, |value| value as f64);
            let physical = numeric * signal.factor + signal.offset;
            let choice_key = signed_raw.unwrap_or_else(|| i64::try_from(raw).unwrap_or(i64::MAX));
            signals.push(DecodedSignal {
                name: signal.name.clone(),
                raw: if let Some(value) = signed_raw {
                    RawValue::Signed(value)
                } else {
                    RawValue::Unsigned(raw)
                },
                value: physical,
                unit: signal.unit.clone(),
                choice: signal.choices.get(&choice_key).cloned(),
            });
        }
        Ok(Some(DecodedMessage {
            id: message.id,
            name: message.name.clone(),
            signals,
        }))
    }

    pub fn encode(
        &self,
        message_name: &str,
        values: &HashMap<String, f64>,
    ) -> Result<EncodedMessage, DatabaseError> {
        let message = self
            .message_named(message_name)
            .ok_or_else(|| DatabaseError::UnknownMessage(message_name.to_owned()))?;
        let mut data = vec![0_u8; usize::from(message.length)];

        for name in values.keys() {
            if !message.signals.iter().any(|signal| &signal.name == name) {
                return Err(DatabaseError::UnknownSignal {
                    message: message.name.clone(),
                    signal: name.clone(),
                });
            }
        }

        // Encode the multiplexer first so multiplexed assignments can be validated.
        if let Some(signal) = message
            .signals
            .iter()
            .find(|signal| signal.multiplex == Multiplex::Multiplexer)
            && let Some(value) = values.get(&signal.name)
        {
            let raw = physical_to_raw(signal, *value)?;
            insert_raw(&mut data, signal, raw)?;
        }
        let multiplexer = message
            .signals
            .iter()
            .find(|signal| signal.multiplex == Multiplex::Multiplexer)
            .map(|signal| extract_raw(&data, signal))
            .transpose()?;

        for signal in &message.signals {
            let Some(value) = values.get(&signal.name) else {
                continue;
            };
            if signal.multiplex == Multiplex::Multiplexer {
                continue;
            }
            if !signal_is_active(signal, multiplexer) {
                return Err(DatabaseError::InactiveMultiplexedSignal {
                    message: message.name.clone(),
                    signal: signal.name.clone(),
                    selector: multiplexer.unwrap_or(0),
                });
            }
            let raw = physical_to_raw(signal, *value)?;
            insert_raw(&mut data, signal, raw)?;
        }

        Ok(EncodedMessage {
            id: message.id,
            name: message.name.clone(),
            is_fd: message.length > 8,
            data,
        })
    }
}

#[derive(Debug, Clone)]
pub struct MessageDefinition {
    pub id: CanId,
    pub name: String,
    pub length: u8,
    signals: Vec<SignalDefinition>,
}

#[derive(Debug, Clone)]
struct SignalDefinition {
    name: String,
    start_bit: u64,
    size: u64,
    byte_order: ByteOrder,
    signed: bool,
    factor: f64,
    offset: f64,
    minimum: f64,
    maximum: f64,
    unit: String,
    choices: BTreeMap<i64, String>,
    multiplex: Multiplex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteOrder {
    LittleEndian,
    BigEndian,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Multiplex {
    Plain,
    Multiplexer,
    Multiplexed(u64),
    Nested(u64),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecodedMessage {
    pub id: CanId,
    pub name: String,
    pub signals: Vec<DecodedSignal>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecodedSignal {
    pub name: String,
    pub raw: RawValue,
    pub value: f64,
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum RawValue {
    Signed(i64),
    Unsigned(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedMessage {
    pub id: CanId,
    pub name: String,
    pub is_fd: bool,
    pub data: Vec<u8>,
}

fn extract_raw(data: &[u8], signal: &SignalDefinition) -> Result<u64, DatabaseError> {
    let mut raw = 0_u64;
    match signal.byte_order {
        ByteOrder::LittleEndian => {
            for index in 0..signal.size {
                let position = signal.start_bit + index;
                raw |= u64::from(read_bit(data, position)?) << index;
            }
        }
        ByteOrder::BigEndian => {
            let mut position = signal.start_bit;
            for index in 0..signal.size {
                raw = (raw << 1) | u64::from(read_bit(data, position)?);
                if index + 1 < signal.size {
                    position = next_motorola_bit(position);
                }
            }
        }
    }
    Ok(raw)
}

fn insert_raw(data: &mut [u8], signal: &SignalDefinition, raw: u64) -> Result<(), DatabaseError> {
    match signal.byte_order {
        ByteOrder::LittleEndian => {
            for index in 0..signal.size {
                write_bit(data, signal.start_bit + index, ((raw >> index) & 1) != 0)?;
            }
        }
        ByteOrder::BigEndian => {
            let mut position = signal.start_bit;
            for index in 0..signal.size {
                let shift = signal.size - 1 - index;
                write_bit(data, position, ((raw >> shift) & 1) != 0)?;
                if index + 1 < signal.size {
                    position = next_motorola_bit(position);
                }
            }
        }
    }
    Ok(())
}

fn read_bit(data: &[u8], position: u64) -> Result<u8, DatabaseError> {
    let byte = usize::try_from(position / 8).unwrap_or(usize::MAX);
    let bit = (position % 8) as u8;
    data.get(byte)
        .map(|value| (value >> bit) & 1)
        .ok_or(DatabaseError::BitOutsideMessage(position))
}

fn write_bit(data: &mut [u8], position: u64, value: bool) -> Result<(), DatabaseError> {
    let byte = usize::try_from(position / 8).unwrap_or(usize::MAX);
    let bit = (position % 8) as u8;
    let target = data
        .get_mut(byte)
        .ok_or(DatabaseError::BitOutsideMessage(position))?;
    if value {
        *target |= 1 << bit;
    } else {
        *target &= !(1 << bit);
    }
    Ok(())
}

const fn next_motorola_bit(position: u64) -> u64 {
    if position.is_multiple_of(8) {
        position + 15
    } else {
        position - 1
    }
}

fn sign_extend(raw: u64, size: u64) -> i64 {
    if size == 64 {
        raw as i64
    } else if raw & (1 << (size - 1)) != 0 {
        (raw | (!0_u64 << size)) as i64
    } else {
        raw as i64
    }
}

fn physical_to_raw(signal: &SignalDefinition, value: f64) -> Result<u64, DatabaseError> {
    if !value.is_finite() || !signal.factor.is_finite() || signal.factor == 0.0 {
        return Err(DatabaseError::InvalidPhysicalValue {
            signal: signal.name.clone(),
            value,
        });
    }
    if signal.minimum < signal.maximum
        && (value < signal.minimum - f64::EPSILON || value > signal.maximum + f64::EPSILON)
    {
        return Err(DatabaseError::PhysicalValueOutOfRange {
            signal: signal.name.clone(),
            value,
            minimum: signal.minimum,
            maximum: signal.maximum,
        });
    }
    let raw_float = (value - signal.offset) / signal.factor;
    let rounded = raw_float.round();
    if !rounded.is_finite() {
        return Err(DatabaseError::InvalidPhysicalValue {
            signal: signal.name.clone(),
            value,
        });
    }

    if signal.signed {
        let minimum = if signal.size == 64 {
            i64::MIN as f64
        } else {
            -(2_f64.powi(signal.size as i32 - 1))
        };
        let maximum = if signal.size == 64 {
            i64::MAX as f64
        } else {
            2_f64.powi(signal.size as i32 - 1) - 1.0
        };
        if rounded < minimum || rounded > maximum {
            return Err(DatabaseError::RawValueOutOfRange {
                signal: signal.name.clone(),
                value,
            });
        }
        let signed = rounded as i64;
        let mask = if signal.size == 64 {
            u64::MAX
        } else {
            (1_u64 << signal.size) - 1
        };
        Ok((signed as u64) & mask)
    } else {
        let maximum = if signal.size == 64 {
            u64::MAX as f64
        } else {
            (1_u64 << signal.size) as f64 - 1.0
        };
        if rounded < 0.0 || rounded > maximum {
            return Err(DatabaseError::RawValueOutOfRange {
                signal: signal.name.clone(),
                value,
            });
        }
        Ok(rounded as u64)
    }
}

fn signal_is_active(signal: &SignalDefinition, multiplexer: Option<u64>) -> bool {
    match signal.multiplex {
        Multiplex::Plain | Multiplex::Multiplexer => true,
        Multiplex::Multiplexed(value) => multiplexer == Some(value),
        Multiplex::Nested(_) => false,
    }
}

fn validate_bit_positions(
    message: &str,
    signal: &str,
    start: u64,
    size: u64,
    order: DbcByteOrder,
    message_size: u64,
) -> Result<(), DatabaseError> {
    let mut position = start;
    for index in 0..size {
        if position >= message_size * 8 {
            return Err(DatabaseError::SignalOutsideMessage {
                message: message.to_owned(),
                signal: signal.to_owned(),
            });
        }
        if order == DbcByteOrder::LittleEndian {
            position += 1;
        } else if index + 1 < size {
            position = next_motorola_bit(position);
        }
    }
    Ok(())
}

const fn convert_message_id(id: MessageId) -> CanId {
    match id {
        MessageId::Standard(value) => CanId::Standard(value),
        MessageId::Extended(value) => CanId::Extended(value),
    }
}

const fn convert_byte_order(order: DbcByteOrder) -> ByteOrder {
    match order {
        DbcByteOrder::LittleEndian => ByteOrder::LittleEndian,
        DbcByteOrder::BigEndian => ByteOrder::BigEndian,
    }
}

const fn convert_multiplex(value: MultiplexIndicator) -> Multiplex {
    match value {
        MultiplexIndicator::Plain => Multiplex::Plain,
        MultiplexIndicator::Multiplexor => Multiplex::Multiplexer,
        MultiplexIndicator::MultiplexedSignal(value) => Multiplex::Multiplexed(value),
        MultiplexIndicator::MultiplexorAndMultiplexedSignal(value) => Multiplex::Nested(value),
    }
}

const fn numeric_to_f64(value: NumericValue) -> f64 {
    match value {
        NumericValue::Uint(value) => value as f64,
        NumericValue::Int(value) => value as f64,
        NumericValue::Double(value) => value,
    }
}

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("failed to parse DBC: {0}")]
    Parse(String),
    #[error("failed to read DBC `{}`: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid DBC `{}`: {source}", path.display())]
    InvalidFile {
        path: PathBuf,
        #[source]
        source: Box<DatabaseError>,
    },
    #[error("duplicate DBC message ID {0}")]
    DuplicateMessageId(CanId),
    #[error("duplicate DBC message name `{0}`")]
    DuplicateMessageName(String),
    #[error("DBC message `{message}` has unsupported length {size}; maximum is 64 bytes")]
    UnsupportedMessageSize { message: String, size: u64 },
    #[error("DBC signal `{message}.{signal}` has unsupported size {size}; expected 1..=64 bits")]
    UnsupportedSignalSize {
        message: String,
        signal: String,
        size: u64,
    },
    #[error("DBC signal `{message}.{signal}` extends outside its message")]
    SignalOutsideMessage { message: String, signal: String },
    #[error("bit {0} is outside the message payload")]
    BitOutsideMessage(u64),
    #[error("frame for `{message}` is too short: expected {expected} bytes, got {actual}")]
    FrameTooShort {
        message: String,
        expected: u8,
        actual: usize,
    },
    #[error("unknown DBC message `{0}`")]
    UnknownMessage(String),
    #[error("unknown signal `{signal}` in DBC message `{message}`")]
    UnknownSignal { message: String, signal: String },
    #[error("invalid physical value {value} for signal `{signal}`")]
    InvalidPhysicalValue { signal: String, value: f64 },
    #[error(
        "physical value {value} for signal `{signal}` is outside declared range {minimum}..={maximum}"
    )]
    PhysicalValueOutOfRange {
        signal: String,
        value: f64,
        minimum: f64,
        maximum: f64,
    },
    #[error("physical value {value} does not fit the raw field for signal `{signal}`")]
    RawValueOutOfRange { signal: String, value: f64 },
    #[error("multiplexed signal `{message}.{signal}` is inactive for selector value {selector}")]
    InactiveMultiplexedSignal {
        message: String,
        signal: String,
        selector: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use bustra_core::{Direction, FrameKind};

    const SAMPLE: &str = r#"
VERSION ""
NS_ :
BS_:
BU_: ECU

BO_ 256 EngineData: 8 ECU
 SG_ Mode : 0|8@1+ (1,0) [0|3] "" ECU
 SG_ Speed : 8|16@1+ (0.1,0) [0|250] "km/h" ECU
 SG_ Current : 24|8@1- (1,0) [-128|127] "A" ECU
VAL_ 256 Mode 0 "Off" 1 "On";

BO_ 300 BigEndian: 8 ECU
 SG_ Counter : 7|16@0+ (1,0) [0|65535] "" ECU

BO_ 512 Muxed: 8 ECU
 SG_ Selector M : 0|8@1+ (1,0) [0|2] "" ECU
 SG_ First m1 : 8|8@1+ (1,0) [0|255] "" ECU
 SG_ Second m2 : 8|8@1+ (1,0) [0|255] "" ECU
"#;

    fn frame(id: CanId, data: Vec<u8>) -> CanFrame {
        CanFrame::new(
            0,
            None,
            "vcan0",
            Direction::Rx,
            id,
            FrameKind::Data,
            false,
            false,
            false,
            data.len() as u8,
            data,
        )
        .unwrap()
    }

    #[test]
    fn decodes_little_endian_signed_scaled_and_choice_values() {
        let database = Database::parse(SAMPLE).unwrap();
        let decoded = database
            .decode(&frame(
                CanId::Standard(256),
                vec![1, 0xd2, 0x04, 0xfb, 0, 0, 0, 0],
            ))
            .unwrap()
            .unwrap();
        assert_eq!(decoded.name, "EngineData");
        assert_eq!(decoded.signals[0].choice.as_deref(), Some("On"));
        assert_eq!(decoded.signals[1].value, 123.4);
        assert_eq!(decoded.signals[2].raw, RawValue::Signed(-5));
        assert_eq!(decoded.signals[2].value, -5.0);
    }

    #[test]
    fn encodes_and_decodes_motorola_signals() {
        let database = Database::parse(SAMPLE).unwrap();
        let encoded = database
            .encode(
                "BigEndian",
                &HashMap::from([("Counter".to_owned(), 4660.0)]),
            )
            .unwrap();
        assert_eq!(&encoded.data[..2], &[0x12, 0x34]);
        let decoded = database
            .decode(&frame(encoded.id, encoded.data))
            .unwrap()
            .unwrap();
        assert_eq!(decoded.signals[0].raw, RawValue::Unsigned(0x1234));
    }

    #[test]
    fn handles_common_multiplexing() {
        let database = Database::parse(SAMPLE).unwrap();
        let values = HashMap::from([("Selector".to_owned(), 2.0), ("Second".to_owned(), 42.0)]);
        let encoded = database.encode("Muxed", &values).unwrap();
        assert_eq!(&encoded.data[..2], &[2, 42]);
        let decoded = database
            .decode(&frame(encoded.id, encoded.data))
            .unwrap()
            .unwrap();
        assert_eq!(
            decoded
                .signals
                .iter()
                .map(|signal| signal.name.as_str())
                .collect::<Vec<_>>(),
            ["Selector", "Second"]
        );

        let inactive = HashMap::from([("Selector".to_owned(), 1.0), ("Second".to_owned(), 42.0)]);
        assert!(matches!(
            database.encode("Muxed", &inactive),
            Err(DatabaseError::InactiveMultiplexedSignal { .. })
        ));
    }

    #[test]
    fn rejects_short_frames_and_out_of_range_values() {
        let database = Database::parse(SAMPLE).unwrap();
        assert!(matches!(
            database.decode(&frame(CanId::Standard(256), vec![0; 2])),
            Err(DatabaseError::FrameTooShort { .. })
        ));
        assert!(matches!(
            database.encode("EngineData", &HashMap::from([("Speed".to_owned(), 300.0)])),
            Err(DatabaseError::PhysicalValueOutOfRange { .. })
        ));
    }
}
