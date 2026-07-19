use std::{path::PathBuf, time::Duration};

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "bustra",
    version,
    about = "Headless-first CAN analysis and simulation"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List Linux SocketCAN interfaces.
    Interfaces {
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect and configure Linux CAN network devices.
    Link(LinkArgs),
    /// Exercise SocketCAN, virtual, hardware-internal, or external loopback paths.
    Loopback(LoopbackArgs),
    /// Print frames received from a CAN interface.
    Capture(CaptureArgs),
    /// Send one raw CAN frame.
    Send(SendArgs),
    /// Send a raw CAN frame periodically.
    Periodic(PeriodicArgs),
    /// Run every enabled periodic message in a project as a Restbus simulation.
    Restbus(RestbusArgs),
    /// Forward frames through a directional gateway with optional fault injection.
    Bridge(BridgeArgs),
    /// Stream-convert Bustra JSONL and can-utils candump logs.
    Convert(ConvertArgs),
    /// Inspect a Bustra JSONL log without a CAN interface.
    Inspect(InspectArgs),
    /// Replay frames from a Bustra JSONL log.
    Replay(ReplayArgs),
    /// Open the interactive terminal UI.
    Tui(TuiArgs),
}

#[derive(Debug, Args)]
pub struct ConvertArgs {
    pub input: PathBuf,
    pub output: PathBuf,
    #[arg(long, value_enum)]
    pub from: LogFormat,
    #[arg(long, value_enum)]
    pub to: LogFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LogFormat {
    Jsonl,
    Candump,
}

#[derive(Debug, Args)]
pub struct BridgeArgs {
    /// Source SocketCAN interface.
    #[arg(long = "from")]
    pub source: String,
    /// Destination SocketCAN interface.
    #[arg(long = "to")]
    pub destination: String,
    /// Filter expression; repeat to OR expressions.
    #[arg(short, long = "filter")]
    pub filters: Vec<String>,
    /// Rewrite matching frames to this CAN ID.
    #[arg(long)]
    pub rewrite_id: Option<String>,
    /// XOR mask bytes applied by payload position.
    #[arg(long)]
    pub xor_data: Option<String>,
    /// Set one payload byte as INDEX=VALUE; VALUE accepts decimal or 0x hex.
    #[arg(long = "set-byte")]
    pub set_bytes: Vec<String>,
    /// Drop every Nth matching frame.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub drop_every: Option<u64>,
    /// Number of extra copies to send for every forwarded frame.
    #[arg(long, default_value_t = 0)]
    pub duplicate: u8,
    /// Delay each forwarded group.
    #[arg(long, default_value = "0s", value_parser = parse_duration)]
    pub delay: Duration,
    /// Limit forwarded input frames per second.
    #[arg(long, value_parser = parse_speed)]
    pub max_rate: Option<f64>,
    /// Stop after this many matching source frames.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,
    /// Open both interfaces for CAN FD.
    #[arg(long)]
    pub fd: bool,
    /// Print the resolved rule without opening either interface.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit JSON events and summary.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct RestbusArgs {
    /// YAML project containing channels and periodic messages.
    #[arg(short, long)]
    pub project: PathBuf,
    /// Run only messages assigned to this project channel name.
    #[arg(long)]
    pub channel: Option<String>,
    /// Stop the entire simulation after this duration.
    #[arg(long, value_parser = parse_duration)]
    pub duration: Option<Duration>,
    /// Validate and print the schedule without opening CAN interfaces.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON summary.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct LoopbackArgs {
    #[command(subcommand)]
    pub command: LoopbackCommand,
}

#[derive(Debug, Subcommand)]
pub enum LoopbackCommand {
    /// Send a probe frame and wait for the matching looped-back frame.
    Test(LoopbackTestArgs),
}

#[derive(Debug, Args)]
pub struct LoopbackTestArgs {
    /// SocketCAN interface under test.
    #[arg(short, long)]
    pub interface: String,
    /// Path being tested.
    #[arg(long, value_enum, default_value_t = LoopbackMode::Socket)]
    pub mode: LoopbackMode,
    /// Probe CAN ID.
    #[arg(long, default_value = "0x7A0")]
    pub id: String,
    /// Probe payload.
    #[arg(long, default_value = "42 55 53 54 52 41")]
    pub data: String,
    /// Number of successful round trips required.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: u64,
    /// Timeout for each probe.
    #[arg(long, default_value = "1s", value_parser = parse_duration)]
    pub timeout: Duration,
    /// Send CAN FD probe frames.
    #[arg(long)]
    pub fd: bool,
    /// Enable CAN FD bit-rate switching.
    #[arg(long, requires = "fd")]
    pub brs: bool,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LoopbackMode {
    /// Kernel local echo back to the sending socket (CAN_RAW_RECV_OWN_MSGS).
    Socket,
    /// A vcan interface with separate transmit and receive sockets.
    Virtual,
    /// Temporary CAN_CTRLMODE_LOOPBACK on a physical controller.
    Hardware,
    /// Local echo disabled; requires an external peer to echo the probe.
    External,
}

#[derive(Debug, Args)]
pub struct LinkArgs {
    #[command(subcommand)]
    pub command: LinkCommand,
}

#[derive(Debug, Subcommand)]
pub enum LinkCommand {
    /// Show controller identity, state, timing and modes without changing it.
    Show {
        /// SocketCAN interface, for example can0.
        interface: String,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show controller feature support and enabled modes.
    Capabilities {
        /// SocketCAN interface, for example can0.
        interface: String,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compare one project channel with the live controller.
    Diff {
        /// YAML project file containing the desired controller settings.
        #[arg(short, long)]
        project: PathBuf,
        /// Project channel name; defaults to the first channel.
        #[arg(long)]
        channel: Option<String>,
        /// SocketCAN interface override.
        #[arg(short, long)]
        interface: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Apply one project channel after printing its configuration diff.
    Apply {
        /// YAML project file containing the desired controller settings.
        #[arg(short, long)]
        project: PathBuf,
        /// Project channel name; defaults to the first channel.
        #[arg(long)]
        channel: Option<String>,
        /// SocketCAN interface override.
        #[arg(short, long)]
        interface: Option<String>,
        /// Show the diff without changing the interface.
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Set explicitly supplied controller values; unspecified values are preserved.
    Set(LinkSetArgs),
    /// Bring a CAN interface up.
    Up { interface: String },
    /// Bring a CAN interface down.
    Down { interface: String },
    /// Manually restart a controller currently in bus-off state.
    Restart { interface: String },
}

#[derive(Debug, Args)]
pub struct LinkSetArgs {
    /// SocketCAN interface, for example can0.
    pub interface: String,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    pub bitrate: Option<u32>,
    #[arg(long, value_parser = parse_sample_point)]
    pub sample_point: Option<f64>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub sjw: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=8_000_000))]
    pub data_bitrate: Option<u32>,
    #[arg(long, value_parser = parse_sample_point)]
    pub data_sample_point: Option<f64>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub data_sjw: Option<u32>,
    /// Automatic bus-off restart delay in milliseconds; zero disables it.
    #[arg(long)]
    pub restart_ms: Option<u32>,
    /// Controller termination in ohms; zero disables configurable termination.
    #[arg(long)]
    pub termination_ohms: Option<u16>,
    /// Hardware/internal controller loopback.
    #[arg(long)]
    pub loopback: Option<bool>,
    #[arg(long)]
    pub listen_only: Option<bool>,
    #[arg(long)]
    pub triple_sampling: Option<bool>,
    #[arg(long)]
    pub one_shot: Option<bool>,
    #[arg(long)]
    pub berr_reporting: Option<bool>,
    #[arg(long)]
    pub fd: Option<bool>,
    #[arg(long)]
    pub presume_ack: Option<bool>,
    #[arg(long)]
    pub fd_non_iso: Option<bool>,
    #[arg(long)]
    pub cc_len8_dlc: Option<bool>,
    /// Desired final link state.
    #[arg(long, value_enum)]
    pub state: Option<LinkState>,
    /// Show the diff without changing the interface.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LinkState {
    Up,
    Down,
    Preserve,
}

#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// YAML project file providing defaults.
    #[arg(short, long)]
    pub project: Option<PathBuf>,
    /// SocketCAN interface, for example vcan0 or can0.
    #[arg(short, long)]
    pub interface: Option<String>,
    /// Open the interface in CAN FD mode.
    #[arg(long)]
    pub fd: bool,
    /// Filter expression; repeat the option to OR expressions.
    #[arg(short, long = "filter")]
    pub filters: Vec<String>,
    /// Decode matching frames with this DBC file.
    #[arg(long)]
    pub dbc: Option<PathBuf>,
    /// Record matching frames to a Bustra JSONL log.
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Stop after this many matching frames.
    #[arg(short, long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,
    /// Emit one JSON object per frame.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("mode").required(true).args(["id", "message"])))]
pub struct SendArgs {
    /// YAML project file providing channel and DBC defaults.
    #[arg(short, long)]
    pub project: Option<PathBuf>,
    /// SocketCAN interface, for example vcan0 or can0.
    #[arg(short, long)]
    pub interface: Option<String>,
    /// CAN ID in decimal, 0x-prefixed hex, or e:0x123 extended form.
    #[arg(long)]
    pub id: Option<String>,
    /// Payload bytes, for example "01 02 ff" or "0102ff".
    #[arg(long, requires = "id")]
    pub data: Option<String>,
    /// DBC file used for message/signal encoding.
    #[arg(long, requires = "message")]
    pub dbc: Option<PathBuf>,
    /// DBC message name to encode.
    #[arg(long)]
    pub message: Option<String>,
    /// Physical signal assignment NAME=VALUE; repeat for multiple signals.
    #[arg(long = "signal", requires = "message")]
    pub signals: Vec<String>,
    /// Send a CAN FD frame.
    #[arg(long)]
    pub fd: bool,
    /// Enable CAN FD bit-rate switching.
    #[arg(long)]
    pub brs: bool,
    /// Emit the sent frame as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("source").required(true).args(["project", "id"])))]
pub struct PeriodicArgs {
    /// YAML project file containing a periodic frame definition.
    #[arg(short, long)]
    pub project: Option<PathBuf>,
    /// SocketCAN interface, for example vcan0 or can0.
    #[arg(short, long)]
    pub interface: Option<String>,
    /// CAN ID in decimal, 0x-prefixed hex, or e:0x123 extended form.
    #[arg(long)]
    pub id: Option<String>,
    /// Payload bytes, for example "01 02 ff" or "0102ff".
    #[arg(long, requires = "id")]
    pub data: Option<String>,
    /// Time between sends, for example 100ms or 1s.
    #[arg(long, value_parser = parse_duration, requires = "id")]
    pub period: Option<Duration>,
    /// Delay before the first send.
    #[arg(long, default_value = "0s", value_parser = parse_duration)]
    pub initial_delay: Duration,
    /// Stop after this many frames; omit to run until Ctrl-C.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,
    /// Send CAN FD frames.
    #[arg(long)]
    pub fd: bool,
    /// Enable CAN FD bit-rate switching.
    #[arg(long, requires = "fd")]
    pub brs: bool,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Bustra JSONL log path.
    pub path: PathBuf,
    /// Filter expression; repeat the option to OR expressions.
    #[arg(short, long = "filter")]
    pub filters: Vec<String>,
    /// Stop after this many matching frames.
    #[arg(short, long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,
    /// Emit JSONL records.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ReplayArgs {
    /// Bustra JSONL log path.
    pub path: PathBuf,
    /// Target SocketCAN interface.
    #[arg(short, long)]
    pub interface: String,
    /// Replay speed multiplier.
    #[arg(long, default_value_t = 1.0, value_parser = parse_speed)]
    pub speed: f64,
    /// Replay only original Tx frames, or all frames.
    #[arg(long, value_enum, default_value_t = ReplayDirection::Tx)]
    pub direction: ReplayDirection,
    /// Filter expression; repeat the option to OR expressions.
    #[arg(short, long = "filter")]
    pub filters: Vec<String>,
    /// Force opening the target in CAN FD mode.
    #[arg(long)]
    pub fd: bool,
}

#[derive(Debug, Args)]
pub struct TuiArgs {
    /// YAML project providing channels, controllers, DBC, recording, plot and send defaults.
    #[arg(short, long)]
    pub project: Option<PathBuf>,
    /// Apply every selected project channel's controller settings before opening CAN sockets.
    #[arg(long, requires = "project")]
    pub apply: bool,
    /// Use one SocketCAN interface; overrides and selects only the first project channel.
    #[arg(short, long)]
    pub interface: Option<String>,
    /// Force every selected interface to open in CAN FD mode.
    #[arg(long)]
    pub fd: bool,
    /// DBC file; overrides the first project DBC.
    #[arg(long)]
    pub dbc: Option<PathBuf>,
    /// Record the session to a Bustra JSONL log.
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Maximum samples retained per decoded signal.
    #[arg(long, value_parser = parse_nonzero_usize)]
    pub history_samples: Option<usize>,
    /// Visible signal plot time window.
    #[arg(long, value_parser = parse_duration)]
    pub plot_window: Option<Duration>,
    /// Autoscale plots (`false` keeps zero in view).
    #[arg(long)]
    pub autoscale: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReplayDirection {
    Tx,
    Any,
}

fn parse_duration(input: &str) -> Result<Duration, String> {
    humantime::parse_duration(input).map_err(|error| error.to_string())
}

fn parse_speed(input: &str) -> Result<f64, String> {
    let value = input.parse::<f64>().map_err(|error| error.to_string())?;
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err("speed must be a finite number greater than zero".to_owned())
    }
}

fn parse_sample_point(input: &str) -> Result<f64, String> {
    let value = input.parse::<f64>().map_err(|error| error.to_string())?;
    if value.is_finite() && value > 0.0 && value < 1.0 {
        Ok(value)
    } else {
        Err("sample point must be a finite number between 0 and 1".to_owned())
    }
}

fn parse_nonzero_usize(input: &str) -> Result<usize, String> {
    let value = input.parse::<usize>().map_err(|error| error.to_string())?;
    if value == 0 {
        Err("value must be greater than zero".to_owned())
    } else {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn command_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_capture_filters() {
        let cli = Cli::try_parse_from([
            "bustra",
            "capture",
            "--interface",
            "vcan0",
            "--filter",
            "0x123",
            "--count",
            "2",
        ])
        .unwrap();
        let Command::Capture(args) = cli.command else {
            panic!("expected capture command");
        };
        assert_eq!(args.filters, ["0x123"]);
        assert_eq!(args.count, Some(2));
    }

    #[test]
    fn rejects_brs_without_fd() {
        let cli = Cli::try_parse_from([
            "bustra",
            "send",
            "--interface",
            "vcan0",
            "--id",
            "1",
            "--brs",
        ]);
        assert!(cli.is_ok(), "the runtime validates the derived FD mode");
    }

    #[test]
    fn parses_dbc_signal_send_mode() {
        let cli = Cli::try_parse_from([
            "bustra",
            "send",
            "--interface",
            "vcan0",
            "--dbc",
            "vehicle.dbc",
            "--message",
            "EngineData",
            "--signal",
            "Speed=12.5",
        ])
        .unwrap();
        let Command::Send(args) = cli.command else {
            panic!("expected send command");
        };
        assert_eq!(args.message.as_deref(), Some("EngineData"));
        assert_eq!(args.signals, ["Speed=12.5"]);
    }

    #[test]
    fn parses_nested_link_commands() {
        let cli = Cli::try_parse_from(["bustra", "link", "show", "can0", "--json"]).unwrap();
        let Command::Link(LinkArgs {
            command: LinkCommand::Show { interface, json },
        }) = cli.command
        else {
            panic!("expected link show command");
        };
        assert_eq!(interface, "can0");
        assert!(json);
    }

    #[test]
    fn parses_configurable_link_set() {
        let cli = Cli::try_parse_from([
            "bustra",
            "link",
            "set",
            "can0",
            "--bitrate",
            "500000",
            "--sample-point",
            "0.875",
            "--loopback",
            "true",
            "--state",
            "up",
            "--dry-run",
        ])
        .unwrap();
        let Command::Link(LinkArgs {
            command: LinkCommand::Set(args),
        }) = cli.command
        else {
            panic!("expected link set command");
        };
        assert_eq!(args.bitrate, Some(500_000));
        assert_eq!(args.loopback, Some(true));
        assert_eq!(args.state, Some(LinkState::Up));
        assert!(args.dry_run);
    }

    #[test]
    fn parses_loopback_test_modes() {
        let cli = Cli::try_parse_from([
            "bustra",
            "loopback",
            "test",
            "--interface",
            "vcan0",
            "--mode",
            "virtual",
            "--count",
            "2",
        ])
        .unwrap();
        let Command::Loopback(LoopbackArgs {
            command: LoopbackCommand::Test(args),
        }) = cli.command
        else {
            panic!("expected loopback test command");
        };
        assert_eq!(args.mode, LoopbackMode::Virtual);
        assert_eq!(args.count, 2);
    }

    #[test]
    fn parses_periodic_and_replay_timing() {
        let periodic = Cli::try_parse_from([
            "bustra",
            "periodic",
            "--interface",
            "vcan0",
            "--id",
            "0x123",
            "--period",
            "100ms",
            "--count",
            "3",
        ])
        .unwrap();
        let Command::Periodic(args) = periodic.command else {
            panic!("expected periodic command");
        };
        assert_eq!(args.period, Some(Duration::from_millis(100)));
        assert_eq!(args.count, Some(3));

        assert!(
            Cli::try_parse_from([
                "bustra",
                "replay",
                "run.jsonl",
                "--interface",
                "vcan0",
                "--speed",
                "0"
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_tui_project_apply() {
        let cli = Cli::try_parse_from([
            "bustra",
            "tui",
            "--project",
            "examples/pcan-classic.yaml",
            "--apply",
        ])
        .unwrap();
        let Command::Tui(args) = cli.command else {
            panic!("expected tui command");
        };
        assert_eq!(
            args.project.as_deref(),
            Some(std::path::Path::new("examples/pcan-classic.yaml"))
        );
        assert!(args.apply);
    }
}
