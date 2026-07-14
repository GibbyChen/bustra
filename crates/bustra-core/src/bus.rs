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
