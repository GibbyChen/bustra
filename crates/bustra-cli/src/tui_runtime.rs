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
    SendTaskStatusView, TuiChannelConfig, UserCommand,
};
use tokio::{sync::mpsc, task::JoinHandle};

use crate::{args::TuiArgs, display};

const SOCKET_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const LINUX_ENOBUFS: i32 = 105;

struct ResolvedOptions {
    channels: Vec<ResolvedChannel>,
    dbc: Option<PathBuf>,
    output: Option<PathBuf>,
    plot: PlotConfig,
    apply_controller: bool,
}

#[derive(Clone)]
struct ResolvedChannel {
    name: String,
    interface: String,
    fd: bool,
    socket: SocketConfig,
    controller: Option<ControllerConfig>,
    send_messages: Vec<SendMessageConfig>,
}

struct RuntimeChannel {
    options: ResolvedChannel,
    sender: Option<SocketCanBus>,
    receiver_task: JoinHandle<()>,
    generation: u64,
}

struct ActiveSchedule {
    request: PeriodicSendRequest,
    schedule: PeriodicSchedule,
}

struct RefreshedController {
    view: ChannelView,
    snapshot: ControllerSnapshot,
}

enum ReceiverEvent {
    Frame {
        channel: String,
        generation: u64,
        frame: CanFrame,
    },
    Failed {
        channel: String,
        generation: u64,
        error: String,
    },
    Reconnected {
        channel: String,
        generation: u64,
    },
}

pub async fn run(args: TuiArgs) -> Result<()> {
    let options = resolve_options(args)?;
    let database = options.dbc.as_ref().map(Database::load).transpose()?;
    let applied_at_start = options.apply_controller;
    let mut initial_channels = Vec::with_capacity(options.channels.len());
    for channel in &options.channels {
        let controller = if applied_at_start {
            if let Some(config) = channel.controller.clone() {
                let interface = channel.interface.clone();
                tokio::task::spawn_blocking(move || {
                    apply_controller_from_tui(&interface, &config)
                })
                .await
                .with_context(|| {
                    format!(
                        "project controller apply task failed before TUI startup for channel `{}`",
                        channel.name
                    )
                })??
                .snapshot
            } else {
                inspect_controller(channel)?
            }
        } else {
            inspect_controller(channel)?
        };
        let view = channel_view(&controller, channel.fd, channel.socket.local_echo);
        let (receiver, sender) = open_runtime_sockets(channel)?;
        initial_channels.push((channel.clone(), controller, view, receiver, sender));
    }

    let mut recorder = options
        .output
        .as_ref()
        .map(|path| {
            FileLogWriter::create(
                path,
                SessionHeader::new(
                    now_ns(),
                    env!("CARGO_PKG_VERSION"),
                    options
                        .channels
                        .iter()
                        .map(|channel| channel.interface.clone())
                        .collect(),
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
    for (channel, controller, view, _, _) in &initial_channels {
        event_sender
            .send(RuntimeEvent::ChannelStatus {
                channel: channel.name.clone(),
                view: view.clone(),
                controller: controller.clone(),
            })
            .await
            .with_context(|| {
                format!(
                    "TUI event channel closed during `{}` controller setup",
                    channel.name
                )
            })?;
        if let Some(config) = channel.controller.clone() {
            event_sender
                .send(RuntimeEvent::ControllerProject {
                    channel: channel.name.clone(),
                    config,
                    applied_at_start,
                })
                .await
                .with_context(|| {
                    format!(
                        "TUI event channel closed during `{}` project setup",
                        channel.name
                    )
                })?;
        }
    }
    event_sender
        .send(RuntimeEvent::Status {
            dropped_events: 0,
            recording: recorder.is_some(),
        })
        .await
        .context("TUI event channel closed during startup")?;

    let ui_channels = options
        .channels
        .iter()
        .map(|channel| TuiChannelConfig {
            name: channel.name.clone(),
            send_messages: channel.send_messages.clone(),
        })
        .collect();
    let ui =
        bustra_tui::run_with_channels(event_receiver, command_sender, options.plot, ui_channels);
    tokio::pin!(ui);
    let (receiver_sender, mut receiver_events) = mpsc::channel(2_048);
    let mut runtime_channels = initial_channels
        .into_iter()
        .map(|(options, _, _, receiver, sender)| RuntimeChannel {
            receiver_task: spawn_receiver(
                options.clone(),
                0,
                Some(receiver),
                receiver_sender.clone(),
            ),
            options,
            sender: Some(sender),
            generation: 0,
        })
        .collect::<Vec<_>>();
    let mut dropped_events = 0_u64;
    let mut ui_finished = None;
    let mut active_schedules = HashMap::<(String, u64), ActiveSchedule>::new();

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
                    Some(UserCommand::Send { channel, request }) => {
                        let runtime = runtime_channel(&runtime_channels, &channel)
                            .with_context(|| format!("unknown TUI channel `{channel}`"))?;
                        transmit(
                            &runtime.options,
                            runtime.sender.as_ref(),
                            &request,
                            database.as_ref(),
                            &mut recorder,
                            &event_sender,
                            &mut dropped_events,
                            true,
                        )
                        .await?;
                    }
                    Some(UserCommand::PeriodicStart { channel, request }) => {
                        let runtime = runtime_channel(&runtime_channels, &channel)
                            .with_context(|| format!("unknown TUI channel `{channel}`"))?;
                        start_periodic(
                            &runtime.options,
                            request,
                            &mut active_schedules,
                            &event_sender,
                        )
                        .await;
                    }
                    Some(UserCommand::PeriodicStop { channel, entry_id }) => {
                        if let Some(active) = active_schedules.remove(&(channel.clone(), entry_id)) {
                            let _ = event_sender
                                .send(RuntimeEvent::SendTaskStatus {
                                    channel,
                                    status: SendTaskStatusView {
                                        entry_id,
                                        state: SendTaskState::Stopped,
                                        sent: active.schedule.sent(),
                                        missed_deadlines: active.schedule.missed_deadlines(),
                                        error: None,
                                    },
                                })
                                .await;
                        }
                    }
                    Some(UserCommand::ControllerRefresh { channel }) => {
                        let runtime = runtime_channel(&runtime_channels, &channel)
                            .with_context(|| format!("unknown TUI channel `{channel}`"))?;
                        publish_controller_refresh(&event_sender, &runtime.options).await;
                    }
                    Some(UserCommand::ControllerApply { channel, config }) => {
                        let index = runtime_channel_index(&runtime_channels, &channel)
                            .with_context(|| format!("unknown TUI channel `{channel}`"))?;
                        runtime_channels[index].receiver_task.abort();
                        runtime_channels[index].sender = None;
                        let channel_options = runtime_channels[index].options.clone();
                        let interface = channel_options.interface.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            apply_controller_from_tui(&interface, &config)
                        })
                        .await;
                        let (receiver, reopen_error) = match open_runtime_sockets(&channel_options) {
                            Ok((new_receiver, new_sender)) => {
                                runtime_channels[index].sender = Some(new_sender);
                                (Some(new_receiver), None)
                            }
                            Err(error) => {
                                (None, Some(format!("{error:#}")))
                            }
                        };
                        runtime_channels[index].generation =
                            runtime_channels[index].generation.saturating_add(1);
                        let generation = runtime_channels[index].generation;
                        runtime_channels[index].receiver_task = spawn_receiver(
                            channel_options.clone(),
                            generation,
                            receiver,
                            receiver_sender.clone(),
                        );
                        match result {
                            Ok(Ok(applied)) => {
                                let view = reopen_error.is_none().then(|| {
                                    channel_view(
                                        &applied.snapshot,
                                        channel_options.fd,
                                        channel_options.socket.local_echo,
                                    )
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerApplied {
                                        channel: channel.clone(),
                                        view,
                                        snapshot: applied.snapshot,
                                        changes: applied.changes,
                                        warnings: applied.warnings,
                                    })
                                    .await;
                                if let Some(error) = reopen_error {
                                    let _ = event_sender
                                        .send(RuntimeEvent::ControllerError {
                                            channel: channel.clone(),
                                            error: format!(
                                                "controller settings were applied, but CAN socket recovery failed: {error}; retrying in 1 second"
                                            ),
                                        })
                                        .await;
                                }
                            }
                            Ok(Err(error)) => {
                                publish_controller_refresh(&event_sender, &channel_options).await;
                                let recovery = reopen_error.as_deref().map_or_else(String::new, |reopen| {
                                    format!("; CAN socket recovery also failed: {reopen}; retrying in 1 second")
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError {
                                        channel: channel.clone(),
                                        error: format!("controller apply failed: {error:#}{recovery}"),
                                    })
                                    .await;
                            }
                            Err(error) => {
                                publish_controller_refresh(&event_sender, &channel_options).await;
                                let recovery = reopen_error.as_deref().map_or_else(String::new, |reopen| {
                                    format!("; CAN socket recovery also failed: {reopen}; retrying in 1 second")
                                });
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError {
                                        channel: channel.clone(),
                                        error: format!("controller apply task failed: {error}{recovery}"),
                                    })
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
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                due.sort();
                for key in due {
                    let Some(request) = active_schedules
                        .get(&key)
                        .map(|active| active.request.frame.clone())
                    else {
                        continue;
                    };
                    let (channel, entry_id) = &key;
                    let runtime = runtime_channel(&runtime_channels, channel)
                        .with_context(|| format!("unknown TUI channel `{channel}`"))?;
                    let sent = transmit(
                        &runtime.options,
                        runtime.sender.as_ref(),
                        &request,
                        database.as_ref(),
                        &mut recorder,
                        &event_sender,
                        &mut dropped_events,
                        false,
                    )
                    .await?;
                    if !sent {
                        if let Some(active) = active_schedules.remove(&key) {
                            let _ = event_sender
                                .send(RuntimeEvent::SendTaskStatus {
                                    channel: channel.clone(),
                                    status: SendTaskStatusView {
                                        entry_id: *entry_id,
                                        state: SendTaskState::Failed,
                                        sent: active.schedule.sent(),
                                        missed_deadlines: active.schedule.missed_deadlines(),
                                        error: None,
                                    },
                                })
                                .await;
                        }
                        continue;
                    }
                    let Some(active) = active_schedules.get_mut(&key) else {
                        continue;
                    };
                    active.schedule.mark_sent(Instant::now());
                    let completed = active.schedule.next_deadline().is_none();
                    let status = SendTaskStatusView {
                        entry_id: *entry_id,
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
                        .send(RuntimeEvent::SendTaskStatus {
                            channel: channel.clone(),
                            status,
                        })
                        .await;
                    if completed {
                        active_schedules.remove(&key);
                    }
                }
            }
            event = receiver_events.recv() => {
                match event {
                    Some(ReceiverEvent::Frame { channel, generation, frame }) => {
                        if !receiver_event_is_current(&runtime_channels, &channel, generation) {
                            continue;
                        }
                        if let Some(recorder) = &mut recorder {
                            recorder.write_frame(&frame)?;
                        }
                        let decoded = decode_view(
                            database.as_ref(),
                            &channel,
                            &frame,
                            &event_sender,
                        )
                        .await;
                        publish(&event_sender, &mut dropped_events, RuntimeEvent::Frame { frame, decoded });
                        if dropped_events > 0 {
                            let dropped = dropped_events;
                            publish(&event_sender, &mut dropped_events, RuntimeEvent::Status {
                                dropped_events: dropped,
                                recording: recorder.is_some(),
                            });
                        }
                    }
                    Some(ReceiverEvent::Failed { channel, generation, error }) => {
                        if !receiver_event_is_current(&runtime_channels, &channel, generation) {
                            continue;
                        }
                        if let Some(runtime) = runtime_channel_mut(&mut runtime_channels, &channel) {
                            runtime.sender = None;
                        }
                        let _ = event_sender
                            .send(RuntimeEvent::ChannelError {
                                channel,
                                error: format!(
                                    "CAN receive failed: {error}; reconnecting in 1 second"
                                ),
                            })
                            .await;
                    }
                    Some(ReceiverEvent::Reconnected { channel, generation }) => {
                        if !receiver_event_is_current(&runtime_channels, &channel, generation) {
                            continue;
                        }
                        let Some(runtime) = runtime_channel_mut(&mut runtime_channels, &channel) else {
                            continue;
                        };
                        match open_sender(&runtime.options) {
                            Ok(sender) => {
                                runtime.sender = Some(sender);
                                publish_controller_refresh(&event_sender, &runtime.options).await;
                            }
                            Err(error) => {
                                let _ = event_sender
                                    .send(RuntimeEvent::ChannelError {
                                        channel,
                                        error: format!(
                                            "CAN send socket recovery failed: {error:#}"
                                        ),
                                    })
                                    .await;
                            }
                        }
                    }
                    None => break,
                }
            }
        }
    }

    for runtime in &runtime_channels {
        runtime.receiver_task.abort();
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

fn inspect_controller(options: &ResolvedChannel) -> Result<ControllerSnapshot> {
    controller_snapshot(&options.interface).with_context(|| {
        format!(
            "failed to inspect CAN controller `{}` for channel `{}` before TUI startup",
            options.interface, options.name
        )
    })
}

fn open_runtime_sockets(options: &ResolvedChannel) -> Result<(SocketCanBus, SocketCanBus)> {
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

fn open_sender(options: &ResolvedChannel) -> Result<SocketCanBus> {
    SocketCanBus::open_with_config(&options.interface, options.fd, &options.socket)
        .with_context(|| format!("failed to open TUI send socket on `{}`", options.interface))
}

fn spawn_receiver(
    options: ResolvedChannel,
    generation: u64,
    initial: Option<SocketCanBus>,
    events: mpsc::Sender<ReceiverEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut receiver = initial;
        loop {
            if receiver.is_none() {
                match SocketCanBus::open_with_config(
                    &options.interface,
                    options.fd,
                    &options.socket,
                ) {
                    Ok(new_receiver) => {
                        receiver = Some(new_receiver);
                        if events
                            .send(ReceiverEvent::Reconnected {
                                channel: options.name.clone(),
                                generation,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        if events
                            .send(ReceiverEvent::Failed {
                                channel: options.name.clone(),
                                generation,
                                error: format!("{error:#}"),
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                        tokio::time::sleep(SOCKET_RECONNECT_DELAY).await;
                        continue;
                    }
                }
            }

            let result = receiver
                .as_mut()
                .expect("receiver was opened")
                .receive()
                .await;
            match result {
                Ok(frame) => {
                    if events
                        .send(ReceiverEvent::Frame {
                            channel: options.name.clone(),
                            generation,
                            frame,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Err(error) => {
                    receiver = None;
                    if events
                        .send(ReceiverEvent::Failed {
                            channel: options.name.clone(),
                            generation,
                            error: format!("{error:#}"),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    tokio::time::sleep(SOCKET_RECONNECT_DELAY).await;
                }
            }
        }
    })
}

fn runtime_channel<'a>(channels: &'a [RuntimeChannel], name: &str) -> Option<&'a RuntimeChannel> {
    channels.iter().find(|channel| channel.options.name == name)
}

fn runtime_channel_mut<'a>(
    channels: &'a mut [RuntimeChannel],
    name: &str,
) -> Option<&'a mut RuntimeChannel> {
    channels
        .iter_mut()
        .find(|channel| channel.options.name == name)
}

fn runtime_channel_index(channels: &[RuntimeChannel], name: &str) -> Option<usize> {
    channels
        .iter()
        .position(|channel| channel.options.name == name)
}

fn receiver_event_is_current(channels: &[RuntimeChannel], name: &str, generation: u64) -> bool {
    runtime_channel(channels, name).is_some_and(|channel| channel.generation == generation)
}

async fn start_periodic(
    options: &ResolvedChannel,
    request: PeriodicSendRequest,
    active_schedules: &mut HashMap<(String, u64), ActiveSchedule>,
    events: &mpsc::Sender<RuntimeEvent>,
) {
    let entry_id = request.frame.entry_id;
    let key = (options.name.clone(), entry_id);
    if active_schedules.contains_key(&key) {
        send_failure(
            events,
            &options.name,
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
                &options.name,
                entry_id,
                Some(format!("frame validation failed: {error:#}")),
                Vec::new(),
            )
            .await;
            return;
        }
    };
    if let Some(refreshed) = refresh_controller(options) {
        let constraints = refreshed.view.capabilities.send_constraints(frame.is_fd);
        publish_channel_status(events, &options.name, refreshed).await;
        if !constraints.is_empty() {
            send_failure(events, &options.name, entry_id, None, constraints).await;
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
            &options.name,
            entry_id,
            Some("period must be greater than zero and count must not be zero".to_owned()),
            Vec::new(),
        )
        .await;
        return;
    };
    active_schedules.insert(key, ActiveSchedule { request, schedule });
    let _ = events
        .send(RuntimeEvent::SendTaskStatus {
            channel: options.name.clone(),
            status: SendTaskStatusView {
                entry_id,
                state: SendTaskState::Running,
                sent: 0,
                missed_deadlines: 0,
                error: None,
            },
        })
        .await;
}

#[allow(clippy::too_many_arguments)]
async fn transmit(
    options: &ResolvedChannel,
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
                &options.name,
                request.entry_id,
                Some(format!("frame validation failed: {error:#}")),
                Vec::new(),
            )
            .await;
            return Ok(false);
        }
    };
    if let Some(refreshed) = refresh_controller(options) {
        let constraints = refreshed.view.capabilities.send_constraints(frame.is_fd);
        publish_channel_status(events, &options.name, refreshed).await;
        if !constraints.is_empty() {
            send_failure(events, &options.name, request.entry_id, None, constraints).await;
            return Ok(false);
        }
    }
    let Some(sender) = sender else {
        send_failure(
            events,
            &options.name,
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
            refreshed.view.capabilities.send_constraints(frame.is_fd)
        });
        let error_message = diagnose_send_error(
            &error,
            refreshed.as_ref().map(|refreshed| &refreshed.snapshot),
        );
        if let Some(refreshed) = refreshed {
            publish_channel_status(events, &options.name, refreshed).await;
        }
        send_failure(
            events,
            &options.name,
            request.entry_id,
            Some(error_message),
            constraints,
        )
        .await;
        return Ok(false);
    }
    if let Some(recorder) = recorder {
        recorder.write_frame(&frame)?;
    }
    publish(
        events,
        dropped_events,
        RuntimeEvent::Frame {
            decoded: decode_view(database, &options.name, &frame, events).await,
            frame,
        },
    );
    if notify_once {
        let _ = events
            .send(RuntimeEvent::SendSucceeded {
                channel: options.name.clone(),
                entry_id: request.entry_id,
            })
            .await;
    }
    Ok(true)
}

async fn send_failure(
    events: &mpsc::Sender<RuntimeEvent>,
    channel: &str,
    entry_id: u64,
    error: Option<String>,
    constraints: Vec<bustra_core::ChannelConstraint>,
) {
    let _ = events
        .send(RuntimeEvent::SendError {
            channel: channel.to_owned(),
            failure: SendFailureView {
                entry_id: Some(entry_id),
                error,
                constraints,
            },
        })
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
        "{raw_error}; TX queue full (ENOBUFS), state={state}, TEC={tec}, REC={rec}; frames are not completing; check ACK and bus configuration"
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
    options: &ResolvedChannel,
) {
    match controller_snapshot(&options.interface) {
        Ok(snapshot) => {
            let view = channel_view(&snapshot, options.fd, options.socket.local_echo);
            let _ = events
                .send(RuntimeEvent::ChannelStatus {
                    channel: options.name.clone(),
                    view,
                    controller: snapshot,
                })
                .await;
        }
        Err(error) => {
            let _ = events
                .send(RuntimeEvent::ControllerError {
                    channel: options.name.clone(),
                    error: format!("controller refresh failed: {error}"),
                })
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

fn refresh_controller(options: &ResolvedChannel) -> Option<RefreshedController> {
    let snapshot = controller_snapshot(&options.interface).ok()?;
    let view = channel_view(&snapshot, options.fd, options.socket.local_echo);
    Some(RefreshedController { view, snapshot })
}

async fn publish_channel_status(
    events: &mpsc::Sender<RuntimeEvent>,
    channel: &str,
    refreshed: RefreshedController,
) {
    let _ = events
        .send(RuntimeEvent::ChannelStatus {
            channel: channel.to_owned(),
            view: refreshed.view,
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
    let channels = resolve_channels(args.interface.as_deref(), args.fd, project.as_ref())?;
    if apply_controller && channels.iter().all(|channel| channel.controller.is_none()) {
        bail!("--apply requires controller settings in at least one selected project channel");
    }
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
        channels,
        dbc,
        output,
        plot,
        apply_controller,
    })
}

fn resolve_channels(
    explicit_interface: Option<&str>,
    force_fd: bool,
    project: Option<&ProjectConfig>,
) -> Result<Vec<ResolvedChannel>> {
    if let Some(interface) = explicit_interface {
        let channel = project.and_then(|project| project.channels.first());
        let name = channel.map_or(interface, |channel| channel.name.as_str());
        let fd = force_fd || channel.is_some_and(|channel| channel.fd);
        let send_messages =
            project.map_or_else(Vec::new, |project| channel_send_messages(project, name, fd));
        return Ok(vec![ResolvedChannel {
            name: name.to_owned(),
            interface: interface.to_owned(),
            fd,
            socket: channel.map_or_else(SocketConfig::default, |channel| channel.socket.clone()),
            controller: channel
                .map(|channel| channel.controller.clone())
                .filter(|controller| !controller.is_empty()),
            send_messages,
        }]);
    }

    let project = project.context("--interface is required when the project has no channels")?;
    if project.channels.is_empty() {
        bail!("--interface is required when the project has no channels");
    }
    Ok(project
        .channels
        .iter()
        .map(|channel| {
            let fd = force_fd || channel.fd;
            ResolvedChannel {
                name: channel.name.clone(),
                interface: channel.interface.clone(),
                fd,
                socket: channel.socket.clone(),
                controller: (!channel.controller.is_empty()).then(|| channel.controller.clone()),
                send_messages: channel_send_messages(project, &channel.name, fd),
            }
        })
        .collect())
}

fn channel_send_messages(
    project: &ProjectConfig,
    channel_name: &str,
    channel_fd: bool,
) -> Vec<SendMessageConfig> {
    project
        .periodic
        .iter()
        .filter(|message| message.enabled && message.channel == channel_name)
        .map(|message| SendMessageConfig {
            name: message.name.clone().unwrap_or_else(|| message.id.clone()),
            id: message.id.clone(),
            data: message.data.clone(),
            mode: SendMode::Periodic,
            is_fd: channel_fd,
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
    channel: &str,
    frame: &CanFrame,
    events: &mpsc::Sender<RuntimeEvent>,
) -> Option<DecodedMessageView> {
    let database = database?;
    match database.decode(frame) {
        Ok(decoded) => decoded.map(convert_decoded),
        Err(error) => {
            let _ = events
                .send(RuntimeEvent::DecodeError {
                    channel: channel.to_owned(),
                    error: error.to_string(),
                })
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

    fn test_resolved_channel(name: &str, interface: &str) -> ResolvedChannel {
        ResolvedChannel {
            name: name.to_owned(),
            interface: interface.to_owned(),
            fd: false,
            socket: SocketConfig::default(),
            controller: None,
            send_messages: Vec::new(),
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
    fn extracts_each_project_controller_as_a_channel_draft() {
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

        let channels = resolve_channels(None, false, Some(&project)).unwrap();
        let controller = channels[0].controller.as_ref().unwrap();
        assert_eq!(controller.bitrate, Some(500_000));
        assert_eq!(controller.restart_ms, Some(100));
        assert_eq!(controller.modes.get(&ControllerMode::Loopback), Some(&true));
        assert_eq!(controller.up, Some(true));
    }

    #[test]
    fn maps_enabled_periodic_frames_for_each_project_channel() {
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

        let channels = resolve_channels(None, false, Some(&project)).unwrap();
        assert_eq!(channels.len(), 2);
        assert_eq!(
            channels[0].send_messages,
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
        assert_eq!(channels[1].send_messages.len(), 1);
        assert_eq!(channels[1].send_messages[0].name, "Other");
    }

    #[test]
    fn explicit_interface_keeps_single_channel_override_compatibility() {
        let project = parse_project(
            r#"
channels:
  - { name: primary, interface: can0 }
  - { name: secondary, interface: can1, fd: true }
periodic:
  - { name: First, channel: primary, id: "0x100", data: "", period_ms: 10 }
  - { name: Second, channel: secondary, id: "0x200", data: "", period_ms: 20 }
"#,
        )
        .unwrap();

        let channels = resolve_channels(Some("vcan9"), false, Some(&project)).unwrap();

        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].name, "primary");
        assert_eq!(channels[0].interface, "vcan9");
        assert_eq!(channels[0].send_messages.len(), 1);
        assert_eq!(channels[0].send_messages[0].name, "First");
    }

    #[test]
    fn dual_pcan_example_resolves_two_tui_channels() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-pcan.yaml");
        let project = load_project(&path).unwrap();

        let channels = resolve_channels(None, false, Some(&project)).unwrap();

        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].name, "pcan_classic");
        assert_eq!(channels[0].interface, "can0");
        assert_eq!(channels[1].name, "pcan_fd");
        assert_eq!(channels[1].interface, "can1");
        assert_eq!(channels[0].send_messages.len(), 1);
        assert_eq!(channels[1].send_messages.len(), 1);
        assert_eq!(channels[0].send_messages[0].name, "ClassicHeartbeat");
        assert_eq!(channels[1].send_messages[0].name, "FdAdapterHeartbeat");
        assert!(channels.iter().all(|channel| channel.controller.is_some()));
    }

    #[tokio::test]
    async fn starts_a_valid_periodic_task_without_sending_immediately() {
        let options = test_resolved_channel("powertrain", "bustra-test-missing0");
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

        let key = ("powertrain".to_owned(), 7);
        assert!(active.contains_key(&key));
        assert!(active[&key].schedule.next_deadline().is_some());
        let Some(RuntimeEvent::SendTaskStatus { channel, status }) = receiver.recv().await else {
            panic!("expected periodic running status");
        };
        assert_eq!(channel, "powertrain");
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
    async fn identical_entry_ids_do_not_collide_across_channels() {
        let first = test_resolved_channel("powertrain", "missing0");
        let second = test_resolved_channel("chassis", "missing1");
        let request = PeriodicSendRequest {
            frame: SendRequest {
                entry_id: 1,
                id: "0x123".to_owned(),
                data: String::new(),
                is_fd: false,
                bit_rate_switch: false,
            },
            period_ms: 100,
            initial_delay_ms: 0,
            count: None,
        };
        let (events, mut receiver) = mpsc::channel(4);
        let mut active = HashMap::new();

        start_periodic(&first, request.clone(), &mut active, &events).await;
        start_periodic(&second, request, &mut active, &events).await;

        assert!(active.contains_key(&("powertrain".to_owned(), 1)));
        assert!(active.contains_key(&("chassis".to_owned(), 1)));
        assert_eq!(active.len(), 2);
        let mut channels = Vec::new();
        for _ in 0..2 {
            let Some(RuntimeEvent::SendTaskStatus { channel, .. }) = receiver.recv().await else {
                panic!("expected periodic status")
            };
            channels.push(channel);
        }
        channels.sort();
        assert_eq!(channels, ["chassis", "powertrain"]);
    }

    #[tokio::test]
    async fn receiver_generations_reject_stale_events_per_channel() {
        let channels = vec![
            RuntimeChannel {
                options: test_resolved_channel("powertrain", "missing0"),
                sender: None,
                receiver_task: tokio::spawn(pending()),
                generation: 2,
            },
            RuntimeChannel {
                options: test_resolved_channel("chassis", "missing1"),
                sender: None,
                receiver_task: tokio::spawn(pending()),
                generation: 7,
            },
        ];

        assert!(receiver_event_is_current(&channels, "powertrain", 2));
        assert!(!receiver_event_is_current(&channels, "powertrain", 1));
        assert!(receiver_event_is_current(&channels, "chassis", 7));
        assert!(!receiver_event_is_current(&channels, "missing", 0));

        for channel in channels {
            channel.receiver_task.abort();
        }
    }

    #[tokio::test]
    async fn missing_schedule_deadline_stays_pending() {
        let result = tokio::time::timeout(Duration::from_millis(10), wait_for_deadline(None)).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn send_while_reconnecting_reports_failure_without_a_socket() {
        let options = test_resolved_channel("powertrain", "bustra-test-missing0");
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
        let Some(RuntimeEvent::SendError { channel, failure }) = event_receiver.recv().await else {
            panic!("expected reconnecting send failure");
        };
        assert_eq!(channel, "powertrain");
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
    fn diagnoses_enobufs_concisely_with_controller_state() {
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
        assert!(message.contains("bus configuration"));
        assert!(!message.contains("hardware loopback"));
        assert!(!message.contains("local_echo"));
    }

    #[test]
    fn preserves_non_enobufs_send_errors() {
        let error = BusError::InvalidFrame("bad frame".to_owned());

        assert_eq!(diagnose_send_error(&error, None), error.to_string());
    }
}
