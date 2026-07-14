use std::str::FromStr;

use thiserror::Error;

use crate::{CanFrame, CanId, Direction, FrameKind, IdFormat};

#[derive(Debug, Clone, PartialEq, Eq)]
struct IdMask {
    id: CanId,
    mask: u32,
}

impl IdMask {
    fn matches(&self, candidate: CanId) -> bool {
        self.id.format() == candidate.format()
            && candidate.value() & self.mask == self.id.value() & self.mask
    }
}

/// One AND-combined filter expression.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterExpr {
    id: Option<IdMask>,
    interface: Option<String>,
    direction: Option<Direction>,
    format: Option<IdFormat>,
    is_fd: Option<bool>,
    kind: Option<FrameKind>,
}

impl FilterExpr {
    #[must_use]
    pub fn matches(&self, frame: &CanFrame) -> bool {
        self.id.as_ref().is_none_or(|id| id.matches(frame.id))
            && self
                .interface
                .as_ref()
                .is_none_or(|interface| interface == &frame.interface)
            && self.direction.is_none_or(|value| value == frame.direction)
            && self.format.is_none_or(|value| value == frame.id.format())
            && self.is_fd.is_none_or(|value| value == frame.is_fd)
            && self.kind.is_none_or(|value| value == frame.kind)
    }
}

impl FromStr for FilterExpr {
    type Err = FilterError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let mut filter = Self::default();
        let input = input.trim();
        if input.is_empty() {
            return Ok(filter);
        }

        for raw_clause in input.split(',') {
            let clause = raw_clause.trim();
            let (key, value) = clause
                .split_once('=')
                .map_or(("id", clause), |(key, value)| (key.trim(), value.trim()));
            match key.to_ascii_lowercase().as_str() {
                "id" => {
                    ensure_unset(filter.id.is_some(), "id")?;
                    filter.id = Some(parse_id_mask(value)?);
                }
                "interface" | "if" => {
                    ensure_unset(filter.interface.is_some(), "interface")?;
                    if value.is_empty() {
                        return Err(FilterError::InvalidValue {
                            key: key.to_owned(),
                            value: value.to_owned(),
                        });
                    }
                    filter.interface = Some(value.to_owned());
                }
                "direction" | "dir" => {
                    ensure_unset(filter.direction.is_some(), "direction")?;
                    filter.direction =
                        Some(value.parse().map_err(|_| FilterError::InvalidValue {
                            key: key.to_owned(),
                            value: value.to_owned(),
                        })?);
                }
                "format" => {
                    ensure_unset(filter.format.is_some(), "format")?;
                    filter.format = Some(match value.to_ascii_lowercase().as_str() {
                        "standard" | "std" | "s" => IdFormat::Standard,
                        "extended" | "ext" | "e" => IdFormat::Extended,
                        _ => {
                            return Err(FilterError::InvalidValue {
                                key: key.to_owned(),
                                value: value.to_owned(),
                            });
                        }
                    });
                }
                "fd" => {
                    ensure_unset(filter.is_fd.is_some(), "fd")?;
                    filter.is_fd = Some(parse_bool(key, value)?);
                }
                "kind" => {
                    ensure_unset(filter.kind.is_some(), "kind")?;
                    filter.kind = Some(match value.to_ascii_lowercase().as_str() {
                        "data" => FrameKind::Data,
                        "remote" | "rtr" => FrameKind::Remote,
                        "error" | "err" => FrameKind::Error,
                        _ => {
                            return Err(FilterError::InvalidValue {
                                key: key.to_owned(),
                                value: value.to_owned(),
                            });
                        }
                    });
                }
                _ => return Err(FilterError::UnknownKey(key.to_owned())),
            }
        }
        Ok(filter)
    }
}

fn parse_id_mask(input: &str) -> Result<IdMask, FilterError> {
    let (id_text, mask_text) = input
        .split_once('/')
        .map_or((input, None), |(id, mask)| (id, Some(mask)));
    let id: CanId = id_text
        .parse()
        .map_err(|_| FilterError::InvalidId(input.to_owned()))?;
    let maximum = match id.format() {
        IdFormat::Standard => CanId::MAX_STANDARD,
        IdFormat::Extended => CanId::MAX_EXTENDED,
    };
    let mask = mask_text.map_or(Ok(maximum), |text| {
        let value = parse_number(text)?;
        if value <= maximum {
            Ok(value)
        } else {
            Err(FilterError::InvalidId(input.to_owned()))
        }
    })?;
    Ok(IdMask { id, mask })
}

fn parse_number(input: &str) -> Result<u32, FilterError> {
    let input = input.trim();
    let result = if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
    } else {
        input.parse()
    };
    result.map_err(|_| FilterError::InvalidId(input.to_owned()))
}

fn parse_bool(key: &str, input: &str) -> Result<bool, FilterError> {
    match input.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(FilterError::InvalidValue {
            key: key.to_owned(),
            value: input.to_owned(),
        }),
    }
}

fn ensure_unset(is_set: bool, key: &'static str) -> Result<(), FilterError> {
    if is_set {
        Err(FilterError::DuplicateKey(key))
    } else {
        Ok(())
    }
}

/// OR-combined filters. An empty set matches all frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterSet(Vec<FilterExpr>);

impl FilterSet {
    #[must_use]
    pub fn new(filters: Vec<FilterExpr>) -> Self {
        Self(filters)
    }

    #[must_use]
    pub fn matches(&self, frame: &CanFrame) -> bool {
        self.0.is_empty() || self.0.iter().any(|filter| filter.matches(frame))
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FilterError {
    #[error("unknown filter key `{0}`")]
    UnknownKey(String),
    #[error("duplicate filter key `{0}`")]
    DuplicateKey(&'static str),
    #[error("invalid CAN ID or mask `{0}`")]
    InvalidId(String),
    #[error("invalid value `{value}` for filter key `{key}`")]
    InvalidValue { key: String, value: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CanFrame;

    fn frame(id: CanId) -> CanFrame {
        CanFrame::data(0, "vcan0", Direction::Rx, id, vec![1, 2], false).unwrap()
    }

    #[test]
    fn exact_and_mask_filters_match() {
        let exact: FilterExpr = "0x123".parse().unwrap();
        assert!(exact.matches(&frame(CanId::Standard(0x123))));
        assert!(!exact.matches(&frame(CanId::Standard(0x124))));

        let masked: FilterExpr = "id=0x100/0x700".parse().unwrap();
        assert!(masked.matches(&frame(CanId::Standard(0x123))));
        assert!(!masked.matches(&frame(CanId::Standard(0x223))));
    }

    #[test]
    fn combines_clauses_with_and() {
        let filter: FilterExpr = "id=0x123,if=vcan0,dir=rx,fd=false".parse().unwrap();
        assert!(filter.matches(&frame(CanId::Standard(0x123))));

        let wrong_interface: FilterExpr = "id=0x123,if=can0".parse().unwrap();
        assert!(!wrong_interface.matches(&frame(CanId::Standard(0x123))));
    }

    #[test]
    fn filter_set_combines_expressions_with_or() {
        let filters = FilterSet::new(vec!["0x100".parse().unwrap(), "0x200".parse().unwrap()]);
        assert!(filters.matches(&frame(CanId::Standard(0x200))));
        assert!(!filters.matches(&frame(CanId::Standard(0x300))));
    }

    #[test]
    fn rejects_unknown_and_duplicate_keys() {
        assert!(matches!(
            "wat=1".parse::<FilterExpr>(),
            Err(FilterError::UnknownKey(_))
        ));
        assert_eq!(
            "id=1,id=2".parse::<FilterExpr>(),
            Err(FilterError::DuplicateKey("id"))
        );
    }
}
