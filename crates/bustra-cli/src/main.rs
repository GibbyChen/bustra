mod args;
mod display;

use std::{collections::HashMap, process::ExitCode, time::SystemTime};

use anyhow::{Context, Result, bail};
use args::{CaptureArgs, Cli, Command, SendArgs};
use bustra_core::{Bus, CanFrame, Direction, FilterExpr, FilterSet, FrameKind};
use bustra_dbc::Database;
use bustra_socketcan::{SocketCanBus, available_interfaces};
use clap::Parser;

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Interfaces { json } => list_interfaces(json),
        Command::Capture(args) => capture(args).await,
        Command::Send(args) => send(args).await,
    }
}

fn list_interfaces(json: bool) -> Result<()> {
    let interfaces = available_interfaces().context("failed to enumerate SocketCAN interfaces")?;
    if json {
        println!("{}", serde_json::to_string_pretty(&interfaces)?);
    } else if interfaces.is_empty() {
        println!("No SocketCAN interfaces found.");
    } else {
        println!("INTERFACE\tSTATE");
        for interface in interfaces {
            println!("{}\t{}", interface.name, interface.state);
        }
    }
    Ok(())
}

async fn capture(args: CaptureArgs) -> Result<()> {
    let filters = parse_filters(&args.filters)?;
    let database = args.dbc.as_ref().map(Database::load).transpose()?;
    let mut bus = SocketCanBus::open(&args.interface, args.fd)?;
    let mut received = 0_u64;

    loop {
        tokio::select! {
            signal = tokio::signal::ctrl_c() => {
                signal.context("failed to listen for Ctrl-C")?;
                break;
            }
            result = bus.receive() => {
                let frame = result?;
                if filters.matches(&frame) {
                    let (decoded, decode_error) = if let Some(database) = &database {
                        match database.decode(&frame) {
                            Ok(decoded) => (decoded, None),
                            Err(error) => (None, Some(error.to_string())),
                        }
                    } else {
                        (None, None)
                    };
                    if args.json {
                        println!("{}", serde_json::to_string(&serde_json::json!({
                            "frame": frame,
                            "decoded": decoded,
                            "decode_error": decode_error,
                        }))?);
                    } else {
                        let suffix = decoded.as_ref().map_or_else(
                            || decode_error.as_ref().map_or_else(String::new, |error| format!(" decode-error={error}")),
                            |message| format!(" {}", display::format_decoded(message)),
                        );
                        println!("{}{suffix}", display::format_frame(&frame));
                    }
                    received += 1;
                    if args.count.is_some_and(|limit| received >= limit) {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

async fn send(args: SendArgs) -> Result<()> {
    let (id, data, dbc_fd) = if let Some(id) = &args.id {
        (
            id.parse().context("invalid --id")?,
            display::parse_data(args.data.as_deref().unwrap_or_default())?,
            false,
        )
    } else {
        let path = args
            .dbc
            .as_ref()
            .context("--dbc is required for DBC signal sending")?;
        let message = args
            .message
            .as_deref()
            .context("--message is required for DBC signal sending")?;
        let database = Database::load(path)?;
        let values = parse_signal_assignments(&args.signals)?;
        let encoded = database.encode(message, &values)?;
        (encoded.id, encoded.data, encoded.is_fd)
    };
    let is_fd = args.fd || dbc_fd;
    if args.brs && !is_fd {
        bail!("--brs requires --fd or a CAN FD DBC message");
    }
    let dlc = u8::try_from(data.len()).context("payload is too long")?;
    let frame = CanFrame::new(
        now_ns(),
        None,
        &args.interface,
        Direction::Tx,
        id,
        FrameKind::Data,
        is_fd,
        args.brs,
        false,
        dlc,
        data,
    )?;
    let bus = SocketCanBus::open(&args.interface, is_fd)?;
    bus.send(&frame).await?;
    if args.json {
        println!("{}", serde_json::to_string(&frame)?);
    } else {
        println!("sent {}", display::format_frame(&frame));
    }
    Ok(())
}

fn parse_signal_assignments(values: &[String]) -> Result<HashMap<String, f64>> {
    values
        .iter()
        .map(|assignment| {
            let (name, value) = assignment.split_once('=').with_context(|| {
                format!("invalid signal assignment `{assignment}`; expected NAME=VALUE")
            })?;
            if name.trim().is_empty() {
                bail!("signal name must not be empty in `{assignment}`");
            }
            let value = value
                .trim()
                .parse::<f64>()
                .with_context(|| format!("invalid physical value in `{assignment}`"))?;
            Ok((name.trim().to_owned(), value))
        })
        .collect()
}

fn parse_filters(values: &[String]) -> Result<FilterSet> {
    let filters = values
        .iter()
        .map(|value| {
            value
                .parse::<FilterExpr>()
                .with_context(|| format!("invalid filter `{value}`"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(FilterSet::new(filters))
}

fn now_ns() -> i64 {
    let Ok(duration) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
        return 0;
    };
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_signal_assignments() {
        let values =
            parse_signal_assignments(&["Speed=12.5".to_owned(), "Mode=1".to_owned()]).unwrap();
        assert_eq!(values["Speed"], 12.5);
        assert_eq!(values["Mode"], 1.0);
        assert!(parse_signal_assignments(&["broken".to_owned()]).is_err());
    }
}
