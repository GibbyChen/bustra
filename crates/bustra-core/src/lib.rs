//! Backend-independent domain types and services for Bustra.

pub mod bus;
pub mod candump;
pub mod config;
pub mod controller;
pub mod filter;
pub mod frame;
pub mod gateway;
pub mod log;
pub mod scheduler;
pub mod statistics;

pub use bus::{Bus, BusError, BusStatus};
pub use candump::{CandumpError, format_candump, parse_candump};
pub use config::{
    ChannelConfig, ConfigError, ErrorFramePolicy, ProjectConfig, SocketConfig, VisualizationConfig,
    load_project, parse_project,
};
pub use controller::{
    BitTiming, BitTimingLimits, CapabilitySupport, ChannelCapabilities, ChannelConstraint,
    ControllerChange, ControllerConfig, ControllerDiff, ControllerEditCapabilities,
    ControllerEditError, ControllerMode, ControllerModeStatus, ControllerSnapshot, ControllerState,
    ErrorCounters, sample_point_to_permille,
};
pub use filter::{FilterError, FilterExpr, FilterSet};
pub use frame::{CanFrame, CanId, Direction, FrameError, FrameKind, IdFormat};
pub use gateway::{GatewayAction, GatewayEngine, GatewayError, GatewayMutation};
pub use log::{
    FileLogWriter, LogError, LogReader, LogRecord, LogWriter, SessionHeader, SessionSummary,
};
pub use scheduler::PeriodicSchedule;
pub use statistics::{FrameKey, FrameStatistics, FrameStats};
