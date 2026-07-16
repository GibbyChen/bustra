use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::CanFrame;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusStatus {
    pub interface: String,
    pub is_up: bool,
    pub fd_enabled: bool,
    pub received: u64,
    pub transmitted: u64,
    pub dropped_events: u64,
}

#[async_trait]
pub trait Bus: Send + Sync {
    async fn receive(&mut self) -> Result<CanFrame, BusError>;
    async fn send(&self, frame: &CanFrame) -> Result<(), BusError>;
    fn status(&self) -> BusStatus;
}

#[derive(Debug, Error)]
pub enum BusError {
    #[error("bus interface `{interface}` is unavailable: {reason}")]
    Unavailable { interface: String, reason: String },
    #[error("I/O error on bus interface `{interface}`: {source}")]
    Io {
        interface: String,
        #[source]
        source: std::io::Error,
    },
    #[error("bus backend rejected frame: {0}")]
    InvalidFrame(String),
}

impl BusError {
    #[must_use]
    pub fn raw_os_error(&self) -> Option<i32> {
        match self {
            Self::Io { source, .. } => source.raw_os_error(),
            Self::Unavailable { .. } | Self::InvalidFrame(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_raw_errno_only_for_io_errors() {
        let io = BusError::Io {
            interface: "can0".to_owned(),
            source: std::io::Error::from_raw_os_error(105),
        };
        let invalid = BusError::InvalidFrame("bad frame".to_owned());

        assert_eq!(io.raw_os_error(), Some(105));
        assert_eq!(invalid.raw_os_error(), None);
    }
}
