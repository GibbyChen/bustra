use clap::{Args, Parser, Subcommand};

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
    /// Print frames received from a CAN interface.
    Capture(CaptureArgs),
    /// Send one raw CAN frame.
    Send(SendArgs),
}

#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// SocketCAN interface, for example vcan0 or can0.
    #[arg(short, long)]
    pub interface: String,
    /// Open the interface in CAN FD mode.
    #[arg(long)]
    pub fd: bool,
    /// Filter expression; repeat the option to OR expressions.
    #[arg(short, long = "filter")]
    pub filters: Vec<String>,
    /// Stop after this many matching frames.
    #[arg(short, long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,
    /// Emit one JSON object per frame.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// SocketCAN interface, for example vcan0 or can0.
    #[arg(short, long)]
    pub interface: String,
    /// CAN ID in decimal, 0x-prefixed hex, or e:0x123 extended form.
    #[arg(long)]
    pub id: String,
    /// Payload bytes, for example "01 02 ff" or "0102ff".
    #[arg(long, default_value = "")]
    pub data: String,
    /// Send a CAN FD frame.
    #[arg(long)]
    pub fd: bool,
    /// Enable CAN FD bit-rate switching.
    #[arg(long, requires = "fd")]
    pub brs: bool,
    /// Emit the sent frame as JSON.
    #[arg(long)]
    pub json: bool,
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
        assert!(
            Cli::try_parse_from([
                "bustra",
                "send",
                "--interface",
                "vcan0",
                "--id",
                "1",
                "--brs"
            ])
            .is_err()
        );
    }
}
