mod args;
mod display;
mod tui_runtime;

use std::{
    collections::HashMap,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use args::{
    CaptureArgs, Cli, Command, InspectArgs, PeriodicArgs, ReplayArgs, ReplayDirection, SendArgs,
};
use bustra_core::{
    Bus, CanFrame, Direction, FileLogWriter, FilterExpr, FilterSet, FrameKind, LogReader,
    LogRecord, PeriodicSchedule, ProjectConfig, SessionHeader, load_project,
};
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
        Command::Periodic(args) => periodic(args).await,
        Command::Inspect(args) => inspect(args),
        Command::Replay(args) => replay(args).await,
        Command::Tui(args) => tui_runtime::run(args).await,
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
    let project = load_cli_project(args.project.as_ref())?;
    let (interface, project_fd) = resolve_channel(args.interface.clone(), &project, None)?;
    let fd = args.fd || project_fd;
    let filter_values = if args.filters.is_empty() {
        project
            .as_ref()
            .map_or_else(Vec::new, |project| project.filters.clone())
    } else {
        args.filters.clone()
    };
    let filters = parse_filters(&filter_values)?;
    let dbc_path = args.dbc.clone().or_else(|| {
        project
            .as_ref()
            .and_then(|project| project.dbc.first().cloned())
    });
    let output = args.output.clone().or_else(|| {
        project.as_ref().and_then(|project| {
            project
                .recording
                .enabled
                .then(|| project.recording.path.clone())
                .flatten()
        })
    });
    let database = dbc_path.as_ref().map(Database::load).transpose()?;
    let mut bus = SocketCanBus::open(&interface, fd)?;
    let mut recorder = output
        .as_ref()
        .map(|path| {
            FileLogWriter::create(
                path,
                SessionHeader::new(
                    now_ns(),
                    env!("CARGO_PKG_VERSION"),
                    vec![interface.clone()],
                    dbc_path
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect(),
                ),
            )
        })
        .transpose()?;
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
                    if let Some(recorder) = &mut recorder {
                        recorder.write_frame(&frame)?;
                    }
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
    if let Some(recorder) = recorder {
        let (_, summary) = recorder.finish(0)?;
        eprintln!(
            "recorded {} frames over {}",
            summary.frames,
            humantime::format_duration(Duration::from_nanos(summary.duration_ns))
        );
    }
    Ok(())
}

async fn send(args: SendArgs) -> Result<()> {
    let project = load_cli_project(args.project.as_ref())?;
    let (interface, project_fd) = resolve_channel(args.interface.clone(), &project, None)?;
    let dbc_path = args.dbc.clone().or_else(|| {
        project
            .as_ref()
            .and_then(|project| project.dbc.first().cloned())
    });
    let (id, data, dbc_fd) = if let Some(id) = &args.id {
        (
            id.parse().context("invalid --id")?,
            display::parse_data(args.data.as_deref().unwrap_or_default())?,
            false,
        )
    } else {
        let path = dbc_path
            .as_ref()
            .context("--dbc or a project DBC is required for DBC signal sending")?;
        let message = args
            .message
            .as_deref()
            .context("--message is required for DBC signal sending")?;
        let database = Database::load(path)?;
        let values = parse_signal_assignments(&args.signals)?;
        let encoded = database.encode(message, &values)?;
        (encoded.id, encoded.data, encoded.is_fd)
    };
    let is_fd = args.fd || project_fd || dbc_fd;
    if args.brs && !is_fd {
        bail!("--brs requires --fd or a CAN FD DBC message");
    }
    let dlc = u8::try_from(data.len()).context("payload is too long")?;
    let frame = CanFrame::new(
        now_ns(),
        None,
        &interface,
        Direction::Tx,
        id,
        FrameKind::Data,
        is_fd,
        args.brs,
        false,
        dlc,
        data,
    )?;
    let bus = SocketCanBus::open(&interface, is_fd)?;
    bus.send(&frame).await?;
    if args.json {
        println!("{}", serde_json::to_string(&frame)?);
    } else {
        println!("sent {}", display::format_frame(&frame));
    }
    Ok(())
}

async fn periodic(args: PeriodicArgs) -> Result<()> {
    let project = load_cli_project(args.project.as_ref())?;
    let configured = project
        .as_ref()
        .and_then(|project| project.periodic.first())
        .cloned();
    let preferred_channel = configured.as_ref().map(|frame| frame.channel.as_str());
    let (interface, project_fd) =
        resolve_channel(args.interface.clone(), &project, preferred_channel)?;
    let id_text = args
        .id
        .as_deref()
        .or_else(|| configured.as_ref().map(|frame| frame.id.as_str()))
        .context("--id is required when the project has no periodic frame")?;
    let data_text = args
        .data
        .as_deref()
        .or_else(|| configured.as_ref().map(|frame| frame.data.as_str()))
        .unwrap_or_default();
    let period = args
        .period
        .or_else(|| {
            configured
                .as_ref()
                .map(|frame| Duration::from_millis(frame.period_ms))
        })
        .context("--period is required when the project has no periodic frame")?;
    let count = args
        .count
        .or_else(|| configured.as_ref().and_then(|frame| frame.count));
    let fd = args.fd || project_fd;
    let id = id_text.parse().context("invalid --id")?;
    let data = display::parse_data(data_text)?;
    let dlc = u8::try_from(data.len()).context("payload is too long")?;
    let mut frame = CanFrame::new(
        now_ns(),
        None,
        &interface,
        Direction::Tx,
        id,
        FrameKind::Data,
        fd,
        args.brs,
        false,
        dlc,
        data,
    )?;
    let bus = SocketCanBus::open(&interface, fd)?;
    let mut schedule = PeriodicSchedule::new(Instant::now(), args.initial_delay, period, count)
        .context("period must be greater than zero")?;

    while let Some(deadline) = schedule.next_deadline() {
        let should_send = tokio::select! {
            signal = tokio::signal::ctrl_c() => {
                signal.context("failed to listen for Ctrl-C")?;
                false
            }
            () = tokio::time::sleep_until(deadline.into()) => true,
        };
        if !should_send {
            break;
        }
        frame.timestamp_ns = now_ns();
        bus.send(&frame).await?;
        schedule.mark_sent(Instant::now());
    }
    println!(
        "sent {} frame(s), missed {} deadline(s)",
        schedule.sent(),
        schedule.missed_deadlines()
    );
    Ok(())
}

fn inspect(args: InspectArgs) -> Result<()> {
    let filters = parse_filters(&args.filters)?;
    let reader = LogReader::open(&args.path)?;
    let mut matched = 0_u64;
    for record in reader {
        let record = record?;
        match &record {
            LogRecord::Header(header) => {
                if args.json {
                    println!("{}", serde_json::to_string(&record)?);
                } else {
                    println!(
                        "Bustra log schema {} created={} channels={}",
                        header.schema_version,
                        header.created_timestamp_ns,
                        header.channels.join(",")
                    );
                }
            }
            LogRecord::Frame(frame) if filters.matches(frame) => {
                if args.json {
                    println!("{}", serde_json::to_string(&record)?);
                } else {
                    println!("{}", display::format_frame(frame));
                }
                matched += 1;
                if args.count.is_some_and(|limit| matched >= limit) {
                    break;
                }
            }
            LogRecord::Summary(summary) => {
                if args.json {
                    println!("{}", serde_json::to_string(&record)?);
                } else {
                    println!(
                        "Summary: frames={} duration={} dropped={}",
                        summary.frames,
                        humantime::format_duration(Duration::from_nanos(summary.duration_ns)),
                        summary.dropped_events
                    );
                }
            }
            LogRecord::Frame(_) => {}
        }
    }
    Ok(())
}

async fn replay(args: ReplayArgs) -> Result<()> {
    let filters = parse_filters(&args.filters)?;
    let mut frames = Vec::new();
    for record in LogReader::open(&args.path)? {
        if let LogRecord::Frame(frame) = record?
            && (args.direction == ReplayDirection::Any || frame.direction == Direction::Tx)
            && filters.matches(&frame)
        {
            frames.push(frame);
        }
    }
    if frames.is_empty() {
        println!(
            "No frames selected for replay. Capture logs contain Rx frames; use --direction any to replay them explicitly."
        );
        return Ok(());
    }

    let fd = args.fd || frames.iter().any(|frame| frame.is_fd);
    let bus = SocketCanBus::open(&args.interface, fd)?;
    let first_offset = frames[0].monotonic_offset_ns.unwrap_or(0);
    let start = tokio::time::Instant::now();
    let mut sent = 0_u64;
    for mut frame in frames {
        let offset = frame
            .monotonic_offset_ns
            .unwrap_or(first_offset)
            .saturating_sub(first_offset);
        let scaled = (offset as f64 / args.speed).round();
        let scaled_ns = if scaled >= u64::MAX as f64 {
            u64::MAX
        } else {
            scaled as u64
        };
        let should_send = tokio::select! {
            signal = tokio::signal::ctrl_c() => {
                signal.context("failed to listen for Ctrl-C")?;
                false
            }
            () = tokio::time::sleep_until(start + Duration::from_nanos(scaled_ns)) => true,
        };
        if !should_send {
            break;
        }
        frame.interface.clone_from(&args.interface);
        frame.direction = Direction::Tx;
        frame.timestamp_ns = now_ns();
        bus.send(&frame).await?;
        sent += 1;
    }
    println!("replayed {sent} frame(s) at {}x", args.speed);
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

fn load_cli_project(path: Option<&PathBuf>) -> Result<Option<ProjectConfig>> {
    let project = path.map(load_project).transpose()?;
    if let Some(project) = &project {
        for warning in project.warnings() {
            eprintln!("warning: {warning}");
        }
    }
    Ok(project)
}

fn resolve_channel(
    explicit_interface: Option<String>,
    project: &Option<ProjectConfig>,
    preferred_name: Option<&str>,
) -> Result<(String, bool)> {
    let channel = project.as_ref().and_then(|project| {
        preferred_name
            .and_then(|name| project.channels.iter().find(|channel| channel.name == name))
            .or_else(|| project.channels.first())
    });
    let interface = explicit_interface
        .or_else(|| channel.map(|channel| channel.interface.clone()))
        .context("--interface is required when the project has no matching channel")?;
    Ok((interface, channel.is_some_and(|channel| channel.fd)))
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
