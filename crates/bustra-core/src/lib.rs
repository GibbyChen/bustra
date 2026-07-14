//! Backend-independent domain types and services for Bustra.

pub mod bus;
pub mod config;
pub mod filter;
pub mod frame;
pub mod log;
pub mod scheduler;
pub mod statistics;

pub use bus::{Bus, BusError, BusStatus};
pub use config::{ChannelConfig, ConfigError, ProjectConfig, load_project, parse_project};
pub use filter::{FilterError, FilterExpr, FilterSet};
pub use frame::{CanFrame, CanId, Direction, FrameError, FrameKind, IdFormat};
pub use log::{
    FileLogWriter, LogError, LogReader, LogRecord, LogWriter, SessionHeader, SessionSummary,
};
pub use scheduler::PeriodicSchedule;
pub use statistics::{FrameKey, FrameStatistics, FrameStats};
