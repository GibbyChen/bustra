mod args;
mod display;
mod tui_runtime;

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use args::{
    BridgeArgs, CaptureArgs, Cli, Command, ConvertArgs, InspectArgs, LinkArgs, LinkCommand,
    LinkSetArgs, LinkState, LogFormat, LoopbackArgs, LoopbackCommand, LoopbackMode,
    LoopbackTestArgs, PeriodicArgs, ReplayArgs, ReplayDirection, RestbusArgs, SendArgs,
};
use bustra_core::{
    BitTiming, BitTimingLimits, Bus, CanFrame, CapabilitySupport, ChannelConfig, ControllerConfig,
    ControllerDiff, ControllerMode, ControllerSnapshot, Direction, FileLogWriter, FilterExpr,
    FilterSet, FrameKind, GatewayAction, GatewayEngine, GatewayMutation, LogReader, LogRecord,
    PeriodicSchedule, ProjectConfig, SessionHeader, SocketConfig, format_candump, load_project,
    parse_candump,
};
use bustra_dbc::Database;
use bustra_socketcan::{
    SocketCanBus, apply_controller_config, available_interfaces, controller_snapshot,
    restart_controller, set_link_state,
};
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
        Command::Link(args) => link(args),
        Command::Loopback(args) => loopback(args).await,
        Command::Capture(args) => capture(args).await,
        Command::Send(args) => send(args).await,
        Command::Periodic(args) => periodic(args).await,
        Command::Restbus(args) => restbus(args).await,
        Command::Bridge(args) => bridge(args).await,
        Command::Convert(args) => convert(args),
        Command::Inspect(args) => inspect(args),
        Command::Replay(args) => replay(args).await,
        Command::Tui(args) => tui_runtime::run(args).await,
    }
}

fn convert(args: ConvertArgs) -> Result<()> {
    if args.from == args.to {
        bail!("--from and --to formats must differ");
    }
    let frames = match (args.from, args.to) {
        (LogFormat::Jsonl, LogFormat::Candump) => {
            let output = File::create(&args.output)
                .with_context(|| format!("failed to create `{}`", args.output.display()))?;
            let mut output = BufWriter::new(output);
            let mut frames = 0_u64;
            for record in LogReader::open(&args.input)? {
                if let LogRecord::Frame(frame) = record? {
                    writeln!(output, "{}", format_candump(&frame))?;
                    frames = frames.saturating_add(1);
                }
            }
            output.flush()?;
            frames
        }
        (LogFormat::Candump, LogFormat::Jsonl) => {
            let input = File::open(&args.input)
                .with_context(|| format!("failed to open `{}`", args.input.display()))?;
            let mut output = FileLogWriter::create(
                &args.output,
                SessionHeader::new(now_ns(), env!("CARGO_PKG_VERSION"), Vec::new(), Vec::new()),
            )?;
            let mut frames = 0_u64;
            for (index, line) in BufReader::new(input).lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let frame = parse_candump(&line)
                    .with_context(|| format!("invalid candump record at line {}", index + 1))?;
                output.write_frame(&frame)?;
                frames = frames.saturating_add(1);
            }
            output.finish(0)?;
            frames
        }
        _ => unreachable!("equal formats were rejected above"),
    };
    println!(
        "converted {frames} frame(s): {} -> {}",
        args.input.display(),
        args.output.display()
    );
    Ok(())
}

async fn bridge(args: BridgeArgs) -> Result<()> {
    if args.source == args.destination {
        bail!("bridge source and destination must differ to prevent an echo loop");
    }
    let filters = parse_filters(&args.filters)?;
    let rewrite_id = args
        .rewrite_id
        .as_deref()
        .map(str::parse)
        .transpose()
        .context("invalid --rewrite-id")?;
    let xor_mask = args
        .xor_data
        .as_deref()
        .map(display::parse_data)
        .transpose()?
        .unwrap_or_default();
    let set_bytes = parse_byte_patches(&args.set_bytes)?;
    let mutation = GatewayMutation {
        rewrite_id,
        xor_mask,
        set_bytes,
        duplicate: args.duplicate,
        drop_every: args.drop_every,
        delay: args.delay,
    };
    let mut engine = GatewayEngine::new(&args.destination, mutation.clone())?;
    if args.dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "source": args.source,
                "destination": args.destination,
                "filters": args.filters,
                "rewrite_id": mutation.rewrite_id.map(|id| id.to_string()),
                "xor_mask": display::format_bytes(&mutation.xor_mask),
                "set_bytes": mutation.set_bytes,
                "drop_every": mutation.drop_every,
                "duplicate": mutation.duplicate,
                "delay_ns": mutation.delay.as_nanos(),
                "max_rate": args.max_rate,
                "fd": args.fd,
            }))?
        );
        return Ok(());
    }

    let mut receiver = SocketCanBus::open_with_config(
        &args.source,
        args.fd,
        &SocketConfig {
            local_echo: true,
            receive_own_messages: false,
            ..SocketConfig::default()
        },
    )?;
    let sender = SocketCanBus::open_with_config(
        &args.destination,
        args.fd,
        &SocketConfig {
            local_echo: false,
            receive_own_messages: false,
            ..SocketConfig::default()
        },
    )?;
    let minimum_interval = args
        .max_rate
        .map(|rate| Duration::from_secs_f64(1.0 / rate));
    let mut next_allowed = Instant::now();
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    loop {
        let frame = tokio::select! {
            signal = &mut ctrl_c => {
                signal.context("failed to listen for Ctrl-C")?;
                break;
            }
            result = receiver.receive() => result?,
        };
        if !filters.matches(&frame) {
            continue;
        }
        let action = engine.process(&frame)?;
        match action {
            GatewayAction::Drop { matched_index } => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({"event":"drop", "matched_index":matched_index})
                    );
                }
            }
            GatewayAction::Forward {
                matched_index,
                mut frames,
                delay,
            } => {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if let Some(interval) = minimum_interval {
                    tokio::time::sleep_until(next_allowed.into()).await;
                    next_allowed = Instant::now() + interval;
                }
                for frame in &mut frames {
                    frame.timestamp_ns = now_ns();
                    sender.send(frame).await?;
                }
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "event":"forward",
                            "matched_index":matched_index,
                            "copies":frames.len(),
                            "frame":frames.first(),
                        })
                    );
                }
            }
        }
        if args.count.is_some_and(|count| engine.matched() >= count) {
            break;
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "event":"summary",
                "matched":engine.matched(),
                "dropped":engine.dropped(),
                "forwarded":engine.forwarded(),
            })
        );
    } else {
        println!(
            "bridge {} -> {}: matched={} dropped={} output-frames={}",
            args.source,
            args.destination,
            engine.matched(),
            engine.dropped(),
            engine.forwarded()
        );
    }
    Ok(())
}

fn parse_byte_patches(values: &[String]) -> Result<Vec<(usize, u8)>> {
    values
        .iter()
        .map(|assignment| {
            let (index, value) = assignment.split_once('=').with_context(|| {
                format!("invalid byte patch `{assignment}`; expected INDEX=VALUE")
            })?;
            let index = index
                .parse::<usize>()
                .with_context(|| format!("invalid byte index in `{assignment}`"))?;
            let value = value.trim();
            let value = value
                .strip_prefix("0x")
                .or_else(|| value.strip_prefix("0X"))
                .map_or_else(|| value.parse::<u8>(), |hex| u8::from_str_radix(hex, 16))
                .with_context(|| format!("invalid byte value in `{assignment}`"))?;
            Ok((index, value))
        })
        .collect()
}

async fn loopback(args: LoopbackArgs) -> Result<()> {
    match args.command {
        LoopbackCommand::Test(args) => loopback_test(args).await,
    }
}

async fn loopback_test(args: LoopbackTestArgs) -> Result<()> {
    let initial = controller_snapshot(&args.interface)?;
    match args.mode {
        LoopbackMode::Virtual if !initial.is_virtual => {
            bail!(
                "{} is not a virtual CAN interface; use --mode socket, hardware, or external",
                args.interface
            );
        }
        LoopbackMode::Hardware if initial.is_virtual => {
            bail!("hardware loopback requires a physical CAN controller");
        }
        LoopbackMode::Hardware if initial.bit_timing.is_none() => {
            bail!(
                "hardware loopback requires configured bit timing; run `bustra link set {} --bitrate <BITRATE>` first",
                args.interface
            );
        }
        _ => {}
    }

    let original_loopback = initial
        .mode(ControllerMode::Loopback)
        .is_some_and(|mode| mode.enabled);
    if args.mode == LoopbackMode::Hardware {
        let setup = ControllerConfig {
            modes: BTreeMap::from([(ControllerMode::Loopback, true)]),
            up: Some(true),
            ..ControllerConfig::default()
        };
        apply_controller_config(&args.interface, &setup)
            .context("failed to enter temporary hardware loopback mode")?;
    }

    let result = perform_loopback_test(&args).await;
    let restore = if args.mode == LoopbackMode::Hardware {
        let restore = ControllerConfig {
            modes: BTreeMap::from([(ControllerMode::Loopback, original_loopback)]),
            up: Some(initial.is_up),
            ..ControllerConfig::default()
        };
        apply_controller_config(&args.interface, &restore)
            .context("failed to restore controller after hardware loopback test")
            .map(|_| ())
    } else {
        Ok(())
    };

    match (result, restore) {
        (Ok(latencies), Ok(())) => print_loopback_result(&args, &latencies),
        (Err(test_error), Ok(())) => Err(test_error),
        (Ok(_), Err(restore_error)) => Err(restore_error),
        (Err(test_error), Err(restore_error)) => Err(test_error.context(format!(
            "controller restoration also failed: {restore_error:#}"
        ))),
    }
}

async fn perform_loopback_test(args: &LoopbackTestArgs) -> Result<Vec<Duration>> {
    let id = args.id.parse().context("invalid loopback probe --id")?;
    let data = display::parse_data(&args.data)?;
    let dlc = u8::try_from(data.len()).context("loopback payload is too long")?;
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
    let mut latencies = Vec::with_capacity(usize::try_from(args.count).unwrap_or(usize::MAX));

    if args.mode == LoopbackMode::Socket {
        let config = SocketConfig {
            local_echo: true,
            receive_own_messages: true,
            ..SocketConfig::default()
        };
        let mut bus = SocketCanBus::open_with_config(&args.interface, args.fd, &config)?;
        for _ in 0..args.count {
            latencies.push(send_and_wait_same(&mut bus, &frame, args.timeout).await?);
        }
    } else {
        let local_echo = args.mode == LoopbackMode::Virtual;
        let config = SocketConfig {
            local_echo,
            receive_own_messages: false,
            ..SocketConfig::default()
        };
        let sender = SocketCanBus::open_with_config(&args.interface, args.fd, &config)?;
        let mut receiver = SocketCanBus::open_with_config(&args.interface, args.fd, &config)?;
        for _ in 0..args.count {
            latencies.push(send_and_wait(&sender, &mut receiver, &frame, args.timeout).await?);
        }
    }
    Ok(latencies)
}

async fn send_and_wait_same(
    bus: &mut SocketCanBus,
    frame: &CanFrame,
    timeout: Duration,
) -> Result<Duration> {
    let started = Instant::now();
    bus.send(frame).await?;
    wait_for_probe(bus, frame, timeout).await?;
    Ok(started.elapsed())
}

async fn send_and_wait(
    sender: &SocketCanBus,
    receiver: &mut SocketCanBus,
    frame: &CanFrame,
    timeout: Duration,
) -> Result<Duration> {
    let started = Instant::now();
    sender.send(frame).await?;
    wait_for_probe(receiver, frame, timeout).await?;
    Ok(started.elapsed())
}

async fn wait_for_probe(
    receiver: &mut SocketCanBus,
    frame: &CanFrame,
    timeout: Duration,
) -> Result<()> {
    tokio::time::timeout(timeout, async {
        loop {
            let received = receiver.receive().await?;
            if received.id == frame.id
                && received.kind == frame.kind
                && received.is_fd == frame.is_fd
                && received.data == frame.data
            {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .with_context(|| {
        format!(
            "loopback probe timed out after {}",
            humantime::format_duration(timeout)
        )
    })??;
    Ok(())
}

fn print_loopback_result(args: &LoopbackTestArgs, latencies: &[Duration]) -> Result<()> {
    let total_ns = latencies.iter().map(Duration::as_nanos).sum::<u128>();
    let average_ns = total_ns / u128::try_from(latencies.len()).unwrap_or(1);
    let minimum_ns = latencies.iter().map(Duration::as_nanos).min().unwrap_or(0);
    let maximum_ns = latencies.iter().map(Duration::as_nanos).max().unwrap_or(0);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "interface": args.interface,
                "mode": format!("{:?}", args.mode).to_lowercase(),
                "probes": latencies.len(),
                "minimum_ns": minimum_ns,
                "average_ns": average_ns,
                "maximum_ns": maximum_ns,
            }))?
        );
    } else {
        println!(
            "loopback {:?} passed: {} probe(s), latency min/avg/max = {}/{}/{}",
            args.mode,
            latencies.len(),
            humantime::format_duration(duration_from_nanos(minimum_ns)),
            humantime::format_duration(duration_from_nanos(average_ns)),
            humantime::format_duration(duration_from_nanos(maximum_ns)),
        );
    }
    Ok(())
}

fn duration_from_nanos(value: u128) -> Duration {
    Duration::from_nanos(u64::try_from(value).unwrap_or(u64::MAX))
}

fn link(args: LinkArgs) -> Result<()> {
    match args.command {
        LinkCommand::Show { interface, json } => {
            let snapshot = controller_snapshot(&interface)?;
            print_controller(&snapshot, json)
        }
        LinkCommand::Capabilities { interface, json } => {
            let snapshot = controller_snapshot(&interface)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "interface": snapshot.interface,
                        "driver": snapshot.driver,
                        "is_virtual": snapshot.is_virtual,
                        "can_fd_capable": snapshot.can_fd_capable,
                        "bit_timing_limits": snapshot.bit_timing_limits,
                        "data_bit_timing_limits": snapshot.data_bit_timing_limits,
                        "termination_ohms": snapshot.termination_ohms,
                        "modes": snapshot.modes,
                    }))?
                );
            } else {
                println!(
                    "{} driver={} CAN-FD={}",
                    snapshot.interface,
                    snapshot.driver.as_deref().unwrap_or("unknown"),
                    yes_no(snapshot.can_fd_capable)
                );
                print_timing_limits("nominal", snapshot.bit_timing_limits.as_ref());
                print_timing_limits("data", snapshot.data_bit_timing_limits.as_ref());
                println!("MODE\tENABLED\tSUPPORT");
                for mode in snapshot.modes {
                    println!(
                        "{}\t{}\t{}",
                        mode.mode.label(),
                        yes_no(mode.enabled),
                        support_label(mode.support)
                    );
                }
            }
            Ok(())
        }
        LinkCommand::Diff {
            project,
            channel,
            interface,
            json,
        } => {
            let project = load_project(&project)?;
            let channel = project_channel(&project, channel.as_deref())?;
            let interface = interface.as_deref().unwrap_or(&channel.interface);
            let snapshot = controller_snapshot(interface)?;
            let diff = ControllerDiff::between(&snapshot, &channel.controller);
            print_controller_diff(interface, &diff, json)?;
            Ok(())
        }
        LinkCommand::Apply {
            project,
            channel,
            interface,
            dry_run,
            json,
        } => {
            let project = load_project(&project)?;
            let channel = project_channel(&project, channel.as_deref())?;
            let interface = interface.as_deref().unwrap_or(&channel.interface);
            apply_or_diff(interface, &channel.controller, dry_run, json)
        }
        LinkCommand::Set(args) => set_link(args),
        LinkCommand::Up { interface } => {
            let snapshot = set_link_state(&interface, true)?;
            print_controller(&snapshot, false)
        }
        LinkCommand::Down { interface } => {
            let snapshot = set_link_state(&interface, false)?;
            print_controller(&snapshot, false)
        }
        LinkCommand::Restart { interface } => {
            let snapshot = restart_controller(&interface)?;
            print_controller(&snapshot, false)
        }
    }
}

fn project_channel<'a>(
    project: &'a ProjectConfig,
    name: Option<&str>,
) -> Result<&'a ChannelConfig> {
    name.map_or_else(
        || project.channels.first(),
        |name| {
            project
                .channels
                .iter()
                .find(|candidate| candidate.name == name)
        },
    )
    .with_context(|| "project has no matching channel")
}

fn set_link(args: LinkSetArgs) -> Result<()> {
    let mut modes = BTreeMap::new();
    insert_mode(&mut modes, ControllerMode::Loopback, args.loopback);
    insert_mode(&mut modes, ControllerMode::ListenOnly, args.listen_only);
    insert_mode(
        &mut modes,
        ControllerMode::TripleSampling,
        args.triple_sampling,
    );
    insert_mode(&mut modes, ControllerMode::OneShot, args.one_shot);
    insert_mode(
        &mut modes,
        ControllerMode::BerrReporting,
        args.berr_reporting,
    );
    insert_mode(&mut modes, ControllerMode::Fd, args.fd);
    insert_mode(&mut modes, ControllerMode::PresumeAck, args.presume_ack);
    insert_mode(&mut modes, ControllerMode::FdNonIso, args.fd_non_iso);
    insert_mode(&mut modes, ControllerMode::CcLen8Dlc, args.cc_len8_dlc);
    let config = ControllerConfig {
        bitrate: args.bitrate,
        sample_point: args.sample_point,
        sjw: args.sjw,
        data_bitrate: args.data_bitrate,
        data_sample_point: args.data_sample_point,
        data_sjw: args.data_sjw,
        restart_ms: args.restart_ms,
        termination_ohms: args.termination_ohms,
        modes,
        up: match args.state {
            Some(LinkState::Up) => Some(true),
            Some(LinkState::Down) => Some(false),
            Some(LinkState::Preserve) | None => None,
        },
    };
    if config.is_empty() {
        bail!("link set requires at least one setting");
    }
    apply_or_diff(&args.interface, &config, args.dry_run, args.json)
}

fn insert_mode(
    modes: &mut BTreeMap<ControllerMode, bool>,
    mode: ControllerMode,
    value: Option<bool>,
) {
    if let Some(value) = value {
        modes.insert(mode, value);
    }
}

fn apply_or_diff(
    interface: &str,
    config: &ControllerConfig,
    dry_run: bool,
    json: bool,
) -> Result<()> {
    config.validate().map_err(anyhow::Error::msg)?;
    if dry_run {
        let snapshot = controller_snapshot(interface)?;
        let diff = ControllerDiff::between(&snapshot, config);
        return print_controller_diff(interface, &diff, json);
    }
    let report = apply_controller_config(interface, config)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "applied {} change(s) to {interface}",
            report.diff.changes.len()
        );
        for warning in &report.diff.warnings {
            eprintln!("warning: {warning}");
        }
        print_controller(&report.after, false)?;
    }
    Ok(())
}

fn print_controller_diff(interface: &str, diff: &ControllerDiff, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(diff)?);
    } else if diff.is_empty() {
        println!("{interface}: controller configuration already matches");
    } else {
        println!("FIELD\tCURRENT\tDESIRED\tLINK-DOWN");
        for change in &diff.changes {
            println!(
                "{}\t{}\t{}\t{}",
                change.field,
                change.current.as_deref().unwrap_or("unset"),
                change.desired,
                yes_no(change.requires_link_down)
            );
        }
        for warning in &diff.warnings {
            eprintln!("warning: {warning}");
        }
    }
    Ok(())
}

fn print_controller(snapshot: &ControllerSnapshot, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(snapshot)?);
        return Ok(());
    }
    println!("Interface:       {}", snapshot.interface);
    println!("Index:           {}", snapshot.index);
    println!(
        "Driver:          {}",
        snapshot.driver.as_deref().unwrap_or("unknown")
    );
    println!(
        "Parent:          {} {}",
        snapshot.parent_bus.as_deref().unwrap_or("unknown"),
        snapshot.parent_device.as_deref().unwrap_or("")
    );
    println!("Virtual:         {}", yes_no(snapshot.is_virtual));
    println!(
        "Link:            {}",
        if snapshot.is_up { "UP" } else { "DOWN" }
    );
    println!("State:           {:?}", snapshot.state);
    println!(
        "MTU / CAN FD:    {} / {}",
        snapshot
            .mtu
            .map_or_else(|| "unknown".to_owned(), |mtu| mtu.to_string()),
        yes_no(snapshot.can_fd_capable)
    );
    println!(
        "Clock:           {}",
        snapshot
            .clock_hz
            .map_or_else(|| "unknown".to_owned(), |clock| format!("{clock} Hz"))
    );
    println!(
        "Restart:         {}",
        snapshot.restart_ms.map_or_else(
            || "unsupported/unknown".to_owned(),
            |value| format!("{value} ms")
        )
    );
    print_timing("Nominal timing", snapshot.bit_timing.as_ref());
    print_timing("Data timing", snapshot.data_bit_timing.as_ref());
    if let Some(counters) = snapshot.error_counters {
        println!("Error counters:  tx={} rx={}", counters.tx, counters.rx);
    }
    let enabled = snapshot
        .modes
        .iter()
        .filter(|mode| mode.enabled)
        .map(|mode| mode.mode.label())
        .collect::<Vec<_>>();
    println!(
        "Modes enabled:   {}",
        if enabled.is_empty() {
            "none".to_owned()
        } else {
            enabled.join(", ")
        }
    );
    Ok(())
}

fn print_timing(label: &str, timing: Option<&BitTiming>) {
    if let Some(timing) = timing {
        println!(
            "{label}: {} bit/s sample={:.1}% sjw={} brp={} tq={}ns",
            timing.bitrate,
            f64::from(timing.sample_point_permille) / 10.0,
            timing.sjw,
            timing.brp,
            timing.tq_ns
        );
    } else {
        println!("{label}: unset");
    }
}

fn print_timing_limits(label: &str, limits: Option<&BitTimingLimits>) {
    if let Some(limits) = limits {
        println!(
            "{label}: controller={} tseg1={}..{} tseg2={}..{} sjw<= {} brp={}..{} step={}",
            limits.controller,
            limits.tseg1_min,
            limits.tseg1_max,
            limits.tseg2_min,
            limits.tseg2_max,
            limits.sjw_max,
            limits.brp_min,
            limits.brp_max,
            limits.brp_increment
        );
    }
}

const fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

const fn support_label(value: CapabilitySupport) -> &'static str {
    match value {
        CapabilitySupport::Supported => "supported",
        CapabilitySupport::Unsupported => "unsupported",
        CapabilitySupport::Unknown => "unknown",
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
    let (interface, project_fd, socket_config) =
        resolve_channel(args.interface.clone(), &project, None)?;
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
    let mut bus = SocketCanBus::open_with_config(&interface, fd, &socket_config)?;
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
    let (interface, project_fd, socket_config) =
        resolve_channel(args.interface.clone(), &project, None)?;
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
    let bus = SocketCanBus::open_with_config(&interface, is_fd, &socket_config)?;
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
        .and_then(|project| project.periodic.iter().find(|frame| frame.enabled))
        .cloned();
    let preferred_channel = configured.as_ref().map(|frame| frame.channel.as_str());
    let (interface, project_fd, socket_config) =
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
    let bus = SocketCanBus::open_with_config(&interface, fd, &socket_config)?;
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

async fn restbus(args: RestbusArgs) -> Result<()> {
    let project = load_project(&args.project)?;
    let selected = project
        .periodic
        .iter()
        .filter(|message| message.enabled)
        .filter(|message| {
            args.channel
                .as_ref()
                .is_none_or(|channel| message.channel == *channel)
        })
        .collect::<Vec<_>>();
    if selected.is_empty() {
        bail!("project has no enabled periodic messages matching the selection");
    }

    if args.dry_run {
        let schedule = selected
            .iter()
            .map(|message| {
                serde_json::json!({
                    "name": message.name.as_deref().unwrap_or(&message.id),
                    "channel": message.channel,
                    "id": message.id,
                    "period_ms": message.period_ms,
                    "initial_delay_ms": message.initial_delay_ms,
                    "count": message.count,
                    "brs": message.brs,
                })
            })
            .collect::<Vec<_>>();
        if args.json {
            println!("{}", serde_json::to_string_pretty(&schedule)?);
        } else {
            println!("NAME\tCHANNEL\tID\tPERIOD\tDELAY\tCOUNT");
            for message in selected {
                println!(
                    "{}\t{}\t{}\t{}ms\t{}ms\t{}",
                    message.name.as_deref().unwrap_or(&message.id),
                    message.channel,
                    message.id,
                    message.period_ms,
                    message.initial_delay_ms,
                    message
                        .count
                        .map_or_else(|| "unlimited".to_owned(), |count| count.to_string())
                );
            }
        }
        return Ok(());
    }

    let mut tasks = tokio::task::JoinSet::new();
    for message in selected {
        let channel = project
            .channels
            .iter()
            .find(|channel| channel.name == message.channel)
            .with_context(|| format!("unknown Restbus channel `{}`", message.channel))?;
        let id = message
            .id
            .parse()
            .with_context(|| format!("invalid Restbus ID `{}`", message.id))?;
        let data = display::parse_data(&message.data)?;
        let dlc = u8::try_from(data.len()).context("Restbus payload is too long")?;
        let frame = CanFrame::new(
            now_ns(),
            None,
            &channel.interface,
            Direction::Tx,
            id,
            FrameKind::Data,
            channel.fd,
            message.brs,
            false,
            dlc,
            data,
        )?;
        let label = message.name.clone().unwrap_or_else(|| message.id.clone());
        let interface = channel.interface.clone();
        let socket = channel.socket.clone();
        let initial_delay = Duration::from_millis(message.initial_delay_ms);
        let period = Duration::from_millis(message.period_ms);
        let count = message.count;
        tasks.spawn(async move {
            let bus = SocketCanBus::open_with_config(&interface, frame.is_fd, &socket)?;
            let mut schedule = PeriodicSchedule::new(Instant::now(), initial_delay, period, count)
                .context("Restbus period must be greater than zero")?;
            while let Some(deadline) = schedule.next_deadline() {
                tokio::time::sleep_until(deadline.into()).await;
                let mut frame = frame.clone();
                frame.timestamp_ns = now_ns();
                bus.send(&frame).await?;
                schedule.mark_sent(Instant::now());
            }
            Ok::<_, anyhow::Error>((label, schedule.sent(), schedule.missed_deadlines()))
        });
    }

    let mut summaries = Vec::new();
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let stop_after = args.duration.unwrap_or(Duration::from_secs(3_153_600_000));
    let stop_timer = tokio::time::sleep(stop_after);
    tokio::pin!(stop_timer);
    let stop_reason = loop {
        tokio::select! {
            signal = &mut ctrl_c => {
                signal.context("failed to listen for Ctrl-C")?;
                break Some("interrupt");
            }
            () = &mut stop_timer => break Some("duration"),
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(result) = result {
                    summaries.push(result.context("Restbus task panicked")??);
                }
                if tasks.is_empty() {
                    break None;
                }
            }
        }
    };
    if stop_reason.is_some() {
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "stop_reason": stop_reason,
                "completed": summaries.iter().map(|(name, sent, missed)| serde_json::json!({
                    "name": name,
                    "sent": sent,
                    "missed_deadlines": missed,
                })).collect::<Vec<_>>(),
            }))?
        );
    } else {
        if let Some(reason) = stop_reason {
            println!("Restbus stopped by {reason}; active tasks were cancelled");
        }
        for (name, sent, missed) in summaries {
            println!("{name}: sent={sent} missed-deadlines={missed}");
        }
    }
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
) -> Result<(String, bool, SocketConfig)> {
    let channel = project.as_ref().and_then(|project| {
        preferred_name
            .and_then(|name| project.channels.iter().find(|channel| channel.name == name))
            .or_else(|| project.channels.first())
    });
    let interface = explicit_interface
        .or_else(|| channel.map(|channel| channel.interface.clone()))
        .context("--interface is required when the project has no matching channel")?;
    Ok((
        interface,
        channel.is_some_and(|channel| channel.fd),
        channel.map_or_else(SocketConfig::default, |channel| channel.socket.clone()),
    ))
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
