mod args;
mod display;

use std::{process::ExitCode, time::SystemTime};

use anyhow::{Context, Result};
use args::{CaptureArgs, Cli, Command, SendArgs};
use bustra_core::{Bus, CanFrame, Direction, FilterExpr, FilterSet, FrameKind};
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
                    if args.json {
                        println!("{}", serde_json::to_string(&frame)?);
                    } else {
                        println!("{}", display::format_frame(&frame));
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
    let id = args.id.parse().context("invalid --id")?;
    let data = display::parse_data(&args.data)?;
    let dlc = u8::try_from(data.len()).context("payload is too long")?;
    let frame = CanFrame::new(
        now_ns(),
        None,
        &args.interface,
        Direction::Tx,
        id,
        FrameKind::Data,
        args.fd,
        args.brs,
        false,
        dlc,
        data,
    )?;
    let bus = SocketCanBus::open(&args.interface, args.fd)?;
    bus.send(&frame).await?;
    if args.json {
        println!("{}", serde_json::to_string(&frame)?);
    } else {
        println!("sent {}", display::format_frame(&frame));
    }
    Ok(())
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
