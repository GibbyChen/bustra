use std::{
    collections::HashMap,
    future::pending,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use bustra_core::{
    Bus, BusError, CanFrame, ChannelCapabilities, ControllerConfig, ControllerEditCapabilities,
    ControllerSnapshot, ControllerState, Direction, FileLogWriter, FrameKind, PeriodicSchedule,
    ProjectConfig, SessionHeader, SocketConfig, load_project,
};
use bustra_dbc::{Database, DecodedMessage};
use bustra_socketcan::{
    SocketCanBus, apply_controller_config, controller_snapshot, restart_controller,
};
use bustra_tui::{
    ChannelView, DecodedMessageView, DecodedSignalView, PeriodicSendRequest, PlotConfig,
    RuntimeEvent, SendFailureView, SendMessageConfig, SendMode, SendRequest, SendTaskState,
    SendTaskStatusView, UserCommand,
};
use tokio::sync::mpsc;

use crate::{args::TuiArgs, display};

const SOCKET_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const LINUX_ENOBUFS: i32 = 105;

struct ResolvedOptions {
    interface: String,
    fd: bool,
    dbc: Option<PathBuf>,
    output: Option<PathBuf>,
    socket: SocketConfig,
    plot: PlotConfig,
    send_messages: Vec<SendMessageConfig>,
    project_controller: Option<ControllerConfig>,
    apply_controller: bool,
}

struct ActiveSchedule {
    request: PeriodicSendRequest,
    schedule: PeriodicSchedule,
}

struct RefreshedController {
    channel: ChannelView,
    snapshot: ControllerSnapshot,
}

pub async fn run(args: TuiArgs) -> Result<()> {
    let options = resolve_options(args)?;
    let database = options.dbc.as_ref().map(Database::load).transpose()?;
    let applied_at_start = options.apply_controller;
    let controller = if applied_at_start {
        let interface = options.interface.clone();
        let config = options
            .project_controller
            .clone()
            .context("--apply requires controller settings in the first project channel")?;
        tokio::task::spawn_blocking(move || apply_controller_from_tui(&interface, &config))
            .await
            .context("project controller apply task failed before TUI startup")??
            .snapshot
    } else {
        controller_snapshot(&options.interface).with_context(|| {
            format!(
                "failed to inspect CAN controller `{}` before TUI startup",
                options.interface
            )
        })?
    };
    let channel = channel_view(&controller, options.fd, options.socket.local_echo);
    let (initial_receiver, initial_sender) = open_runtime_sockets(&options)?;
    let mut receiver = Some(initial_receiver);
    let mut sender = Some(initial_sender);
    let mut recorder = options
        .output
        .as_ref()
        .map(|path| {
            FileLogWriter::create(
                path,
                SessionHeader::new(
                    now_ns(),
                    env!("CARGO_PKG_VERSION"),
                    vec![options.interface.clone()],
                    options
                        .dbc
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect(),
                ),
            )
        })
        .transpose()?;

    let (event_sender, event_receiver) = mpsc::channel(2_048);
    let (command_sender, mut command_receiver) = mpsc::channel(32);
    event_sender
        .send(RuntimeEvent::ChannelStatus {
            channel,
            controller,
        })
        .await
        .context("TUI event channel closed during controller setup")?;
    if let Some(config) = options.project_controller.clone() {
        event_sender
            .send(RuntimeEvent::ControllerProject {
                config,
                applied_at_start,
            })
            .await
            .context("TUI event channel closed during project setup")?;
    }
    event_sender
        .send(RuntimeEvent::Status {
            dropped_events: 0,
            recording: recorder.is_some(),
        })
        .await
        .context("TUI event channel closed during startup")?;

    let ui = bustra_tui::run_with_send_config(
        event_receiver,
        command_sender,
        options.plot,
        options.send_messages.clone(),
    );
    tokio::pin!(ui);
    let mut dropped_events = 0_u64;
    let mut ui_finished = None;
    let mut active_schedules = HashMap::<u64, ActiveSchedule>::new();
    let mut reconnect_at = None;

    loop {
        let next_deadline = active_schedules
            .values()
            .filter_map(|active| active.schedule.next_deadline())
            .min();
        tokio::select! {
            result = &mut ui => {
                ui_finished = Some(result);
                break;
            }
            command = command_receiver.recv() => {
                match command {
                    Some(UserCommand::Send(request)) => {
                        transmit(
                            &options,
                            sender.as_ref(),
                            &request,
                            database.as_ref(),
                            &mut recorder,
                            &event_sender,
                            &mut dropped_events,
                            true,
                        )
                        .await?;
                    }
                    Some(UserCommand::PeriodicStart(request)) => {
                        start_periodic(
                            &options,
                            request,
                            &mut active_schedules,
                            &event_sender,
                        )
                        .await;
                    }
                    Some(UserCommand::PeriodicStop(entry_id)) => {
                        if let Some(active) = active_schedules.remove(&entry_id) {
                            let _ = event_sender
                                .send(RuntimeEvent::SendTaskStatus(SendTaskStatusView {
                                    entry_id,
                                    state: SendTaskState::Stopped,
                                    sent: active.schedule.sent(),
                                    missed_deadlines: active.schedule.missed_deadlines(),
                                    error: None,
                                }))
                                .await;
                        }
                    }
                    Some(UserCommand::ControllerRefresh) => {
                        publish_controller_refresh(&event_sender, &options).await;
                    }
                    Some(UserCommand::ControllerApply(config)) => {
                        receiver = None;
                        sender = None;
                        reconnect_at = None;
                        let interface = options.interface.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            apply_controller_from_tui(&interface, &config)
                        })
                        .await;
                        let reopen_error = match open_runtime_sockets(&options) {
                            Ok((new_receiver, new_sender)) => {
                                receiver = Some(new_receiver);
                                sender = Some(new_sender);
                                None
                            }
                            Err(error) => {
                                reconnect_at = Some(Instant::now() + SOCKET_RECONNECT_DELAY);
                                Some(format!("{error:#}"))
                            }
                        };
                        match result {
                            Ok(Ok(applied)) => {
                                let channel = reopen_error.is_none().then(|| {
                                    channel_view(
                                            &applied.snapshot,
                                            options.fd,
                                            options.socket.local_echo,
                                        )
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerApplied {
                                        channel,
                                        snapshot: applied.snapshot,
                                        changes: applied.changes,
                                        warnings: applied.warnings,
                                    })
                                    .await;
                                if let Some(error) = reopen_error {
                                    let _ = event_sender
                                        .send(RuntimeEvent::ControllerError(format!(
                                            "controller settings were applied, but CAN socket recovery failed: {error}; retrying in 1 second"
                                        )))
                                        .await;
                                }
                            }
                            Ok(Err(error)) => {
                                publish_controller_refresh(&event_sender, &options).await;
                                let recovery = reopen_error.as_deref().map_or_else(String::new, |reopen| {
                                    format!("; CAN socket recovery also failed: {reopen}; retrying in 1 second")
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError(format!(
                                        "controller apply failed: {error:#}{recovery}"
                                    )))
                                    .await;
                            }
                            Err(error) => {
                                publish_controller_refresh(&event_sender, &options).await;
                                let recovery = reopen_error.as_deref().map_or_else(String::new, |reopen| {
                                    format!("; CAN socket recovery also failed: {reopen}; retrying in 1 second")
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError(format!(
                                        "controller apply task failed: {error}{recovery}"
                                    )))
                                    .await;
                            }
                        }
                    }
                    Some(UserCommand::Quit) | None => break,
                }
            }
            () = wait_for_deadline(next_deadline) => {
                let now = Instant::now();
                let mut due = active_schedules
                    .iter()
                    .filter(|(_, active)| {
                        active.schedule.next_deadline().is_some_and(|deadline| deadline <= now)
                    })
                    .map(|(entry_id, _)| *entry_id)
                    .collect::<Vec<_>>();
                due.sort_unstable();
                for entry_id in due {
                    let Some(request) = active_schedules
                        .get(&entry_id)
                        .map(|active| active.request.frame.clone())
                    else {
                        continue;
                    };
                    let sent = transmit(
                        &options,
                        sender.as_ref(),
                        &request,
                        database.as_ref(),
                        &mut recorder,
                        &event_sender,
                        &mut dropped_events,
                        false,
                    )
                    .await?;
                    if !sent {
                        if let Some(active) = active_schedules.remove(&entry_id) {
                            let _ = event_sender
                                .send(RuntimeEvent::SendTaskStatus(SendTaskStatusView {
                                    entry_id,
                                    state: SendTaskState::Failed,
                                    sent: active.schedule.sent(),
                                    missed_deadlines: active.schedule.missed_deadlines(),
                                    error: None,
                                }))
                                .await;
                        }
                        continue;
                    }
                    let Some(active) = active_schedules.get_mut(&entry_id) else {
                        continue;
                    };
                    active.schedule.mark_sent(Instant::now());
                    let completed = active.schedule.next_deadline().is_none();
                    let status = SendTaskStatusView {
                        entry_id,
                        state: if completed {
                            SendTaskState::Completed
                        } else {
                            SendTaskState::Running
                        },
                        sent: active.schedule.sent(),
                        missed_deadlines: active.schedule.missed_deadlines(),
                        error: None,
                    };
                    let _ = event_sender
                        .send(RuntimeEvent::SendTaskStatus(status))
                        .await;
                    if completed {
                        active_schedules.remove(&entry_id);
                    }
                }
            }
            () = wait_for_deadline(reconnect_at) => {
                match open_runtime_sockets(&options) {
                    Ok((new_receiver, new_sender)) => {
                        receiver = Some(new_receiver);
                        sender = Some(new_sender);
                        reconnect_at = None;
                        publish_controller_refresh(&event_sender, &options).await;
                    }
                    Err(error) => {
                        reconnect_at = Some(Instant::now() + SOCKET_RECONNECT_DELAY);
                        let _ = event_sender
                            .send(RuntimeEvent::Error(format!(
                                "CAN socket reconnect failed: {error:#}; retrying in 1 second"
                            )))
                            .await;
                    }
                }
            }
            result = receive_next(receiver.as_mut()) => {
                match result {
                    Ok(frame) => {
                        if let Some(recorder) = &mut recorder {
                            recorder.write_frame(&frame)?;
                        }
                        let decoded = decode_view(database.as_ref(), &frame, &event_sender).await;
                        publish(&event_sender, &mut dropped_events, RuntimeEvent::Frame { frame, decoded });
                        if dropped_events > 0 {
                            let dropped = dropped_events;
                            publish(&event_sender, &mut dropped_events, RuntimeEvent::Status {
                                dropped_events: dropped,
                                recording: recorder.is_some(),
                            });
                        }
                    }
                    Err(error) => {
                        receiver = None;
                        sender = None;
                        reconnect_at = Some(Instant::now() + SOCKET_RECONNECT_DELAY);
                        let _ = event_sender
                            .send(RuntimeEvent::Error(format!(
                                "CAN receive failed: {error:#}; reconnecting in 1 second"
                            )))
                            .await;
                    }
                }
            }
        }
    }

    drop(event_sender);
    if let Some(result) = ui_finished {
        result.context("TUI failed")?;
    } else {
        ui.await.context("TUI failed")?;
    }
    if let Some(recorder) = recorder {
        let (_, summary) = recorder.finish(dropped_events)?;
        eprintln!("recorded {} frame(s)", summary.frames);
    }
    Ok(())
}

fn open_runtime_sockets(options: &ResolvedOptions) -> Result<(SocketCanBus, SocketCanBus)> {
    let receiver = SocketCanBus::open_with_config(&options.interface, options.fd, &options.socket)
        .with_context(|| {
            format!(
                "failed to open TUI receive socket on `{}`",
                options.interface
            )
        })?;
    let sender = SocketCanBus::open_with_config(&options.interface, options.fd, &options.socket)
        .with_context(|| format!("failed to open TUI send socket on `{}`", options.interface))?;
    Ok((receiver, sender))
}

async fn receive_next(receiver: Option<&mut SocketCanBus>) -> Result<CanFrame> {
    match receiver {
        Some(receiver) => receiver.receive().await.map_err(anyhow::Error::new),
        None => pending::<Result<CanFrame>>().await,
    }
}

async fn start_periodic(
    options: &ResolvedOptions,
    request: PeriodicSendRequest,
    active_schedules: &mut HashMap<u64, ActiveSchedule>,
    events: &mpsc::Sender<RuntimeEvent>,
) {
    let entry_id = request.frame.entry_id;
    if active_schedules.contains_key(&entry_id) {
        send_failure(
            events,
            entry_id,
            Some("periodic task is already running".to_owned()),
            Vec::new(),
        )
        .await;
        return;
    }
    let frame = match build_frame(&options.interface, &request.frame) {
        Ok(frame) => frame,
        Err(error) => {
            send_failure(
                events,
                entry_id,
                Some(format!("frame validation failed: {error:#}")),
                Vec::new(),
            )
            .await;
            return;
        }
    };
    if let Some(refreshed) = refresh_controller(options) {
        let constraints = refreshed.channel.capabilities.send_constraints(frame.is_fd);
        publish_channel_status(events, refreshed).await;
        if !constraints.is_empty() {
            send_failure(events, entry_id, None, constraints).await;
            return;
        }
    }
    let Some(schedule) = PeriodicSchedule::new(
        Instant::now(),
        Duration::from_millis(request.initial_delay_ms),
        Duration::from_millis(request.period_ms),
        request.count,
    ) else {
        send_failure(
            events,
            entry_id,
            Some("period must be greater than zero and count must not be zero".to_owned()),
            Vec::new(),
        )
        .await;
        return;
    };
    active_schedules.insert(entry_id, ActiveSchedule { request, schedule });
    let _ = events
        .send(RuntimeEvent::SendTaskStatus(SendTaskStatusView {
            entry_id,
            state: SendTaskState::Running,
            sent: 0,
            missed_deadlines: 0,
            error: None,
        }))
        .await;
}

#[allow(clippy::too_many_arguments)]
async fn transmit(
    options: &ResolvedOptions,
    sender: Option<&SocketCanBus>,
    request: &SendRequest,
    database: Option<&Database>,
    recorder: &mut Option<FileLogWriter>,
    events: &mpsc::Sender<RuntimeEvent>,
    dropped_events: &mut u64,
    notify_once: bool,
) -> Result<bool> {
    let frame = match build_frame(&options.interface, request) {
        Ok(frame) => frame,
        Err(error) => {
            send_failure(
                events,
                request.entry_id,
                Some(format!("frame validation failed: {error:#}")),
                Vec::new(),
            )
            .await;
            return Ok(false);
        }
    };
    if let Some(refreshed) = refresh_controller(options) {
        let constraints = refreshed.channel.capabilities.send_constraints(frame.is_fd);
        publish_channel_status(events, refreshed).await;
        if !constraints.is_empty() {
            send_failure(events, request.entry_id, None, constraints).await;
            return Ok(false);
        }
    }
    let Some(sender) = sender else {
        send_failure(
            events,
            request.entry_id,
            Some("CAN channel is reconnecting; try again after recovery".to_owned()),
            Vec::new(),
        )
        .await;
        return Ok(false);
    };
    if let Err(error) = sender.send(&frame).await {
        let refreshed = refresh_controller(options);
        let constraints = refreshed.as_ref().map_or_else(Vec::new, |refreshed| {
            refreshed.channel.capabilities.send_constraints(frame.is_fd)
        });
        let error_message = diagnose_send_error(
            &error,
            refreshed.as_ref().map(|refreshed| &refreshed.snapshot),
        );
        if let Some(refreshed) = refreshed {
            publish_channel_status(events, refreshed).await;
        }
        send_failure(events, request.entry_id, Some(error_message), constraints).await;
        return Ok(false);
    }
    if let Some(recorder) = recorder {
        recorder.write_frame(&frame)?;
    }
    publish(
        events,
        dropped_events,
        RuntimeEvent::Frame {
            decoded: decode_view(database, &frame, events).await,
            frame,
        },
    );
    if notify_once {
        let _ = events
            .send(RuntimeEvent::SendSucceeded(request.entry_id))
            .await;
    }
    Ok(true)
}

async fn send_failure(
    events: &mpsc::Sender<RuntimeEvent>,
    entry_id: u64,
    error: Option<String>,
    constraints: Vec<bustra_core::ChannelConstraint>,
) {
    let _ = events
        .send(RuntimeEvent::SendError(SendFailureView {
            entry_id: Some(entry_id),
            error,
            constraints,
        }))
        .await;
}

fn diagnose_send_error(error: &BusError, snapshot: Option<&ControllerSnapshot>) -> String {
    let raw_error = error.to_string();
    if error.raw_os_error() != Some(LINUX_ENOBUFS) {
        return raw_error;
    }

    let state = snapshot.map_or("unknown", |snapshot| snapshot.state.label());
    let (tec, rec) = snapshot
        .and_then(|snapshot| snapshot.error_counters.as_ref())
        .map_or(("unknown".to_owned(), "unknown".to_owned()), |counters| {
            (counters.tx.to_string(), counters.rx.to_string())
        });
    format!(
        "{raw_error}; SocketCAN TX queue is full (ENOBUFS); controller state={state}, TEC={tec}, REC={rec}; transmitted frames are not completing. Check for another active node providing ACK, matching bitrate/sample point, wiring, common ground, and termination. For a single-adapter test, apply controller hardware loopback; socket local_echo does not provide CAN ACK"
    )
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline.into()).await;
    } else {
        pending::<()>().await;
    }
}

struct AppliedController {
    snapshot: ControllerSnapshot,
    changes: usize,
    warnings: Vec<String>,
}

fn apply_controller_from_tui(
    interface: &str,
    config: &ControllerConfig,
) -> Result<AppliedController> {
    let before = controller_snapshot(interface)?;
    ControllerEditCapabilities::from_controller(&before)
        .validate_config(&before, config)
        .map_err(anyhow::Error::new)?;
    let report = apply_controller_config(interface, config)?;
    let changes = report.diff.changes.len();
    let warnings = report.diff.warnings;
    let snapshot = if should_auto_restart(config, &report.after) {
        restart_controller(interface).context("automatic BUS-OFF restart after apply failed")?
    } else {
        report.after
    };
    Ok(AppliedController {
        snapshot,
        changes,
        warnings,
    })
}

fn should_auto_restart(config: &ControllerConfig, snapshot: &ControllerSnapshot) -> bool {
    config.up != Some(false) && snapshot.state == ControllerState::BusOff
}

async fn publish_controller_refresh(
    events: &mpsc::Sender<RuntimeEvent>,
    options: &ResolvedOptions,
) {
    match controller_snapshot(&options.interface) {
        Ok(snapshot) => {
            let channel = channel_view(&snapshot, options.fd, options.socket.local_echo);
            let _ = events
                .send(RuntimeEvent::ChannelStatus {
                    channel,
                    controller: snapshot,
                })
                .await;
        }
        Err(error) => {
            let _ = events
                .send(RuntimeEvent::ControllerError(format!(
                    "controller refresh failed: {error}"
                )))
                .await;
        }
    }
}

fn channel_view(snapshot: &ControllerSnapshot, fd_socket: bool, local_echo: bool) -> ChannelView {
    ChannelView {
        capabilities: ChannelCapabilities::from_controller(snapshot, fd_socket),
        local_echo,
    }
}

fn refresh_controller(options: &ResolvedOptions) -> Option<RefreshedController> {
    let snapshot = controller_snapshot(&options.interface).ok()?;
    let channel = channel_view(&snapshot, options.fd, options.socket.local_echo);
    Some(RefreshedController { channel, snapshot })
}

async fn publish_channel_status(
    events: &mpsc::Sender<RuntimeEvent>,
    refreshed: RefreshedController,
) {
    let _ = events
        .send(RuntimeEvent::ChannelStatus {
            channel: refreshed.channel,
            controller: refreshed.snapshot,
        })
        .await;
}

fn resolve_options(args: TuiArgs) -> Result<ResolvedOptions> {
    let apply_controller = args.apply;
    let project = args.project.as_ref().map(load_project).transpose()?;
    if let Some(project) = &project {
        for warning in project.warnings() {
            eprintln!("warning: {warning}");
        }
    }
    let project_channel = project
        .as_ref()
        .and_then(|project| project.channels.first());
    let project_controller = first_project_controller(project.as_ref());
    if apply_controller && project_controller.is_none() {
        bail!("--apply requires controller settings in the first project channel");
    }
    let send_messages = project
        .as_ref()
        .map_or_else(Vec::new, project_send_messages);
    let interface = args
        .interface
        .or_else(|| project_channel.map(|channel| channel.interface.clone()))
        .context("--interface is required when the project has no channels")?;
    let fd = args.fd || project_channel.is_some_and(|channel| channel.fd);
    let socket =
        project_channel.map_or_else(SocketConfig::default, |channel| channel.socket.clone());
    let visualization = project
        .as_ref()
        .map_or_else(Default::default, |project| project.visualization.clone());
    let plot = PlotConfig {
        history_samples: args
            .history_samples
            .unwrap_or(visualization.history_samples),
        window: args
            .plot_window
            .unwrap_or_else(|| std::time::Duration::from_secs(visualization.plot_window_seconds)),
        autoscale: args.autoscale.unwrap_or(visualization.autoscale),
    };
    let dbc = args.dbc.or_else(|| {
        project
            .as_ref()
            .and_then(|project| project.dbc.first().cloned())
    });
    let output = args.output.or_else(|| {
        project.as_ref().and_then(|project| {
            project
                .recording
                .enabled
                .then(|| project.recording.path.clone())
                .flatten()
        })
    });
    Ok(ResolvedOptions {
        interface,
        fd,
        dbc,
        output,
        socket,
        plot,
        send_messages,
        project_controller,
        apply_controller,
    })
}

fn first_project_controller(project: Option<&ProjectConfig>) -> Option<ControllerConfig> {
    project
        .and_then(|project| project.channels.first())
        .map(|channel| channel.controller.clone())
        .filter(|controller| !controller.is_empty())
}

fn project_send_messages(project: &ProjectConfig) -> Vec<SendMessageConfig> {
    let Some(channel) = project.channels.first() else {
        return Vec::new();
    };
    project
        .periodic
        .iter()
        .filter(|message| message.enabled && message.channel == channel.name)
        .map(|message| SendMessageConfig {
            name: message.name.clone().unwrap_or_else(|| message.id.clone()),
            id: message.id.clone(),
            data: message.data.clone(),
            mode: SendMode::Periodic,
            is_fd: channel.fd,
            bit_rate_switch: message.brs,
            period_ms: message.period_ms,
            initial_delay_ms: message.initial_delay_ms,
            count: message.count,
        })
        .collect()
}

fn build_frame(interface: &str, request: &SendRequest) -> Result<CanFrame> {
    let id = request.id.parse().context("invalid CAN ID")?;
    let data = display::parse_data(&request.data)?;
    let dlc = u8::try_from(data.len()).context("payload is too long")?;
    CanFrame::new(
        now_ns(),
        None,
        interface,
        Direction::Tx,
        id,
        FrameKind::Data,
        request.is_fd,
        request.bit_rate_switch,
        false,
        dlc,
        data,
    )
    .map_err(Into::into)
}

async fn decode_view(
    database: Option<&Database>,
    frame: &CanFrame,
    events: &mpsc::Sender<RuntimeEvent>,
) -> Option<DecodedMessageView> {
    let database = database?;
    match database.decode(frame) {
        Ok(decoded) => decoded.map(convert_decoded),
        Err(error) => {
            let _ = events
                .send(RuntimeEvent::DecodeError(error.to_string()))
                .await;
            None
        }
    }
}

fn convert_decoded(message: DecodedMessage) -> DecodedMessageView {
    DecodedMessageView {
        name: message.name,
        signals: message
            .signals
            .into_iter()
            .map(|signal| DecodedSignalView {
                name: signal.name,
                value: signal.choice.map_or_else(
                    || format!("{}", signal.value),
                    |choice| format!("{choice} ({})", signal.value),
                ),
                numeric_value: signal.value,
                unit: signal.unit,
            })
            .collect(),
    }
}

fn publish(sender: &mpsc::Sender<RuntimeEvent>, dropped_events: &mut u64, event: RuntimeEvent) {
    if sender.try_send(event).is_err() {
        *dropped_events = dropped_events.saturating_add(1);
    }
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
    use bustra_core::{CanId, ControllerMode, ErrorCounters, parse_project};

    fn test_controller_snapshot(state: ControllerState) -> ControllerSnapshot {
        ControllerSnapshot {
            interface: "can0".to_owned(),
            index: 1,
            driver: None,
            parent_bus: None,
            parent_device: None,
            is_virtual: false,
            is_up: true,
            mtu: Some(16),
            state,
            clock_hz: None,
            restart_ms: Some(100),
            bit_timing: None,
            bit_timing_limits: None,
            data_bit_timing: None,
            data_bit_timing_limits: None,
            error_counters: None,
            termination_ohms: None,
            can_fd_capable: false,
            modes: ControllerMode::ALL
                .into_iter()
                .map(|mode| bustra_core::ControllerModeStatus {
                    mode,
                    enabled: false,
                    support: bustra_core::CapabilitySupport::Unknown,
                })
                .collect(),
        }
    }

    #[test]
    fn builds_valid_raw_send_frames() {
        let frame = build_frame(
            "vcan0",
            &SendRequest {
                entry_id: 1,
                id: "e:0x123".to_owned(),
                data: "01 02".to_owned(),
                is_fd: false,
                bit_rate_switch: false,
            },
        )
        .unwrap();
        assert_eq!(frame.id, CanId::Extended(0x123));
        assert_eq!(frame.data, [1, 2]);
    }

    #[test]
    fn requires_an_interface_without_project() {
        assert!(
            resolve_options(TuiArgs {
                project: None,
                apply: false,
                interface: None,
                fd: false,
                dbc: None,
                output: None,
                history_samples: None,
                plot_window: None,
                autoscale: None,
            })
            .is_err()
        );
    }

    #[test]
    fn apply_requires_project_controller_settings() {
        let error = resolve_options(TuiArgs {
            project: None,
            apply: true,
            interface: Some("can0".to_owned()),
            fd: false,
            dbc: None,
            output: None,
            history_samples: None,
            plot_window: None,
            autoscale: None,
        })
        .err()
        .expect("--apply without project controller settings must fail");

        assert!(
            error
                .to_string()
                .contains("--apply requires controller settings")
        );
    }

    #[test]
    fn extracts_first_project_controller_as_tui_draft() {
        let project = parse_project(
            r#"
channels:
  - name: primary
    interface: can0
    controller:
      bitrate: 500000
      restart_ms: 100
      modes:
        loopback: true
      up: true
"#,
        )
        .unwrap();

        let controller = first_project_controller(Some(&project)).unwrap();
        assert_eq!(controller.bitrate, Some(500_000));
        assert_eq!(controller.restart_ms, Some(100));
        assert_eq!(controller.modes.get(&ControllerMode::Loopback), Some(&true));
        assert_eq!(controller.up, Some(true));
    }

    #[test]
    fn maps_enabled_periodic_frames_for_the_active_project_channel() {
        let project = parse_project(
            r#"
channels:
  - { name: primary, interface: vcan0, fd: true }
  - { name: secondary, interface: vcan1 }
periodic:
  - { name: Heartbeat, channel: primary, id: "0x100", data: "01", period_ms: 20, initial_delay_ms: 5, count: 3, brs: true }
  - { name: Disabled, channel: primary, id: "0x101", data: "02", period_ms: 30, enabled: false }
  - { name: Other, channel: secondary, id: "0x102", data: "03", period_ms: 40 }
"#,
        )
        .unwrap();

        assert_eq!(
            project_send_messages(&project),
            vec![SendMessageConfig {
                name: "Heartbeat".to_owned(),
                id: "0x100".to_owned(),
                data: "01".to_owned(),
                mode: SendMode::Periodic,
                is_fd: true,
                bit_rate_switch: true,
                period_ms: 20,
                initial_delay_ms: 5,
                count: Some(3),
            }]
        );
    }

    #[tokio::test]
    async fn starts_a_valid_periodic_task_without_sending_immediately() {
        let options = ResolvedOptions {
            interface: "bustra-test-missing0".to_owned(),
            fd: false,
            dbc: None,
            output: None,
            socket: SocketConfig::default(),
            plot: PlotConfig::default(),
            send_messages: Vec::new(),
            project_controller: None,
            apply_controller: false,
        };
        let request = PeriodicSendRequest {
            frame: SendRequest {
                entry_id: 7,
                id: "0x123".to_owned(),
                data: "01 02".to_owned(),
                is_fd: false,
                bit_rate_switch: false,
            },
            period_ms: 100,
            initial_delay_ms: 50,
            count: Some(2),
        };
        let (events, mut receiver) = mpsc::channel(4);
        let mut active = HashMap::new();

        start_periodic(&options, request, &mut active, &events).await;

        assert!(active.contains_key(&7));
        assert!(active[&7].schedule.next_deadline().is_some());
        let Some(RuntimeEvent::SendTaskStatus(status)) = receiver.recv().await else {
            panic!("expected periodic running status");
        };
        assert_eq!(
            status,
            SendTaskStatusView {
                entry_id: 7,
                state: SendTaskState::Running,
                sent: 0,
                missed_deadlines: 0,
                error: None,
            }
        );
    }

    #[tokio::test]
    async fn disconnected_receiver_stays_pending_instead_of_ending_runtime() {
        let result = tokio::time::timeout(Duration::from_millis(10), receive_next(None)).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn send_while_reconnecting_reports_failure_without_a_socket() {
        let options = ResolvedOptions {
            interface: "bustra-test-missing0".to_owned(),
            fd: false,
            dbc: None,
            output: None,
            socket: SocketConfig::default(),
            plot: PlotConfig::default(),
            send_messages: Vec::new(),
            project_controller: None,
            apply_controller: false,
        };
        let request = SendRequest {
            entry_id: 17,
            id: "0x123".to_owned(),
            data: "01 02".to_owned(),
            is_fd: false,
            bit_rate_switch: false,
        };
        let (events, mut event_receiver) = mpsc::channel(4);
        let mut recorder = None;
        let mut dropped_events = 0;

        let sent = transmit(
            &options,
            None,
            &request,
            None,
            &mut recorder,
            &events,
            &mut dropped_events,
            true,
        )
        .await
        .unwrap();

        assert!(!sent);
        let Some(RuntimeEvent::SendError(failure)) = event_receiver.recv().await else {
            panic!("expected reconnecting send failure");
        };
        assert_eq!(failure.entry_id, Some(17));
        assert!(
            failure
                .error
                .as_deref()
                .is_some_and(|error| error.contains("reconnecting"))
        );
    }

    #[test]
    fn automatic_restart_only_targets_non_down_bus_off_apply() {
        let mut snapshot = test_controller_snapshot(ControllerState::BusOff);
        assert!(should_auto_restart(&ControllerConfig::default(), &snapshot));
        assert!(!should_auto_restart(
            &ControllerConfig {
                up: Some(false),
                ..ControllerConfig::default()
            },
            &snapshot
        ));

        snapshot.state = ControllerState::ErrorActive;
        assert!(!should_auto_restart(
            &ControllerConfig::default(),
            &snapshot
        ));
    }

    #[test]
    fn diagnoses_enobufs_with_controller_state_and_loopback_guidance() {
        let error = BusError::Io {
            interface: "can0".to_owned(),
            source: std::io::Error::from_raw_os_error(LINUX_ENOBUFS),
        };
        let mut snapshot = test_controller_snapshot(ControllerState::ErrorPassive);
        snapshot.error_counters = Some(ErrorCounters { tx: 128, rx: 0 });

        let message = diagnose_send_error(&error, Some(&snapshot));

        assert!(message.contains("ENOBUFS"));
        assert!(message.contains("state=error-passive"));
        assert!(message.contains("TEC=128"));
        assert!(message.contains("REC=0"));
        assert!(message.contains("ACK"));
        assert!(message.contains("hardware loopback"));
        assert!(message.contains("local_echo does not provide CAN ACK"));
    }

    #[test]
    fn preserves_non_enobufs_send_errors() {
        let error = BusError::InvalidFrame("bad frame".to_owned());

        assert_eq!(diagnose_send_error(&error, None), error.to_string());
    }
}
