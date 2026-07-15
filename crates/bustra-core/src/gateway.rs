use std::time::Duration;

use thiserror::Error;

use crate::{CanFrame, CanId, Direction};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GatewayMutation {
    pub rewrite_id: Option<CanId>,
    /// XOR bytes by position. Bytes beyond the mask are unchanged.
    pub xor_mask: Vec<u8>,
    pub set_bytes: Vec<(usize, u8)>,
    /// Number of additional copies after the first forwarded frame.
    pub duplicate: u8,
    /// Drop every Nth matching input frame.
    pub drop_every: Option<u64>,
    pub delay: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayAction {
    Drop {
        matched_index: u64,
    },
    Forward {
        matched_index: u64,
        frames: Vec<CanFrame>,
        delay: Duration,
    },
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GatewayError {
    #[error("gateway destination interface must not be empty")]
    EmptyDestination,
    #[error("drop_every must be greater than zero")]
    ZeroDropInterval,
    #[error("byte patch index {index} is outside payload length {length}")]
    PatchOutOfRange { index: usize, length: usize },
}

/// Stateful transformation pipeline for one safe, directional gateway rule.
#[derive(Debug, Clone)]
pub struct GatewayEngine {
    destination: String,
    mutation: GatewayMutation,
    matched: u64,
    dropped: u64,
    forwarded: u64,
}

impl GatewayEngine {
    pub fn new(
        destination: impl Into<String>,
        mutation: GatewayMutation,
    ) -> Result<Self, GatewayError> {
        let destination = destination.into();
        if destination.trim().is_empty() {
            return Err(GatewayError::EmptyDestination);
        }
        if mutation.drop_every == Some(0) {
            return Err(GatewayError::ZeroDropInterval);
        }
        Ok(Self {
            destination,
            mutation,
            matched: 0,
            dropped: 0,
            forwarded: 0,
        })
    }

    pub fn process(&mut self, frame: &CanFrame) -> Result<GatewayAction, GatewayError> {
        self.matched = self.matched.saturating_add(1);
        if self
            .mutation
            .drop_every
            .is_some_and(|interval| self.matched.is_multiple_of(interval))
        {
            self.dropped = self.dropped.saturating_add(1);
            return Ok(GatewayAction::Drop {
                matched_index: self.matched,
            });
        }

        let mut output = frame.clone();
        output.interface.clone_from(&self.destination);
        output.direction = Direction::Tx;
        if let Some(id) = self.mutation.rewrite_id {
            output.id = id;
        }
        for (value, mask) in output.data.iter_mut().zip(&self.mutation.xor_mask) {
            *value ^= mask;
        }
        for (index, value) in &self.mutation.set_bytes {
            let length = output.data.len();
            let byte = output
                .data
                .get_mut(*index)
                .ok_or(GatewayError::PatchOutOfRange {
                    index: *index,
                    length,
                })?;
            *byte = *value;
        }
        let copies = usize::from(self.mutation.duplicate) + 1;
        self.forwarded = self
            .forwarded
            .saturating_add(u64::try_from(copies).unwrap_or(u64::MAX));
        Ok(GatewayAction::Forward {
            matched_index: self.matched,
            frames: vec![output; copies],
            delay: self.mutation.delay,
        })
    }

    #[must_use]
    pub const fn matched(&self) -> u64 {
        self.matched
    }

    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    #[must_use]
    pub const fn forwarded(&self) -> u64 {
        self.forwarded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanFrame, Direction};

    fn frame(value: u8) -> CanFrame {
        CanFrame::data(
            1,
            "vcan0",
            Direction::Rx,
            CanId::Standard(0x123),
            vec![value, 0x55],
            false,
        )
        .unwrap()
    }

    #[test]
    fn rewrites_and_duplicates_frames() {
        let mut engine = GatewayEngine::new(
            "vcan1",
            GatewayMutation {
                rewrite_id: Some(CanId::Extended(0x123)),
                xor_mask: vec![0x0f],
                set_bytes: vec![(1, 0xaa)],
                duplicate: 1,
                ..GatewayMutation::default()
            },
        )
        .unwrap();
        let GatewayAction::Forward { frames, .. } = engine.process(&frame(0xf0)).unwrap() else {
            panic!("expected forwarded frame");
        };
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].interface, "vcan1");
        assert_eq!(frames[0].id, CanId::Extended(0x123));
        assert_eq!(frames[0].data, [0xff, 0xaa]);
        assert_eq!(engine.forwarded(), 2);
    }

    #[test]
    fn drops_each_configured_match() {
        let mut engine = GatewayEngine::new(
            "vcan1",
            GatewayMutation {
                drop_every: Some(2),
                ..GatewayMutation::default()
            },
        )
        .unwrap();
        assert!(matches!(
            engine.process(&frame(1)),
            Ok(GatewayAction::Forward { .. })
        ));
        assert!(matches!(
            engine.process(&frame(2)),
            Ok(GatewayAction::Drop { .. })
        ));
        assert_eq!(engine.dropped(), 1);
    }
}
