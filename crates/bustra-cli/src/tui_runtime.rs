use std::{path::PathBuf, time::SystemTime};

use anyhow::{Context, Result};
use bustra_core::{
    Bus, CanFrame, ChannelCapabilities, ControllerConfig, ControllerEditCapabilities,
    ControllerSnapshot, ControllerState, Direction, FileLogWriter, FrameKind, SessionHeader,
    SocketConfig, load_project,
};
use bustra_dbc::{Database, DecodedMessage};
use bustra_socketcan::{
    SocketCanBus, apply_controller_config, controller_snapshot, restart_controller,
};
use bustra_tui::{
    ChannelView, DecodedMessageView, DecodedSignalView, PlotConfig, RuntimeEvent, SendFailureView,
    SendRequest, UserCommand,
};
use tokio::sync::mpsc;

use crate::{args::TuiArgs, display};

struct ResolvedOptions {
    interface: String,
    fd: bool,
    dbc: Option<PathBuf>,
    output: Option<PathBuf>,
    socket: SocketConfig,
    plot: PlotConfig,
}

pub async fn run(args: TuiArgs) -> Result<()> {
    let options = resolve_options(args)?;
    let database = options.dbc.as_ref().map(Database::load).transpose()?;
    let controller = controller_snapshot(&options.interface).with_context(|| {
        format!(
            "failed to inspect CAN controller `{}` before TUI startup",
            options.interface
        )
    })?;
    let channel = channel_view(&controller, options.fd, options.socket.local_echo);
    let mut receiver =
        SocketCanBus::open_with_config(&options.interface, options.fd, &options.socket)?;
    let sender = SocketCanBus::open_with_config(&options.interface, options.fd, &options.socket)?;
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
        .send(RuntimeEvent::Channel(channel))
        .await
        .context("TUI event channel closed during channel setup")?;
    event_sender
        .send(RuntimeEvent::ControllerSnapshot(controller))
        .await
        .context("TUI event channel closed during controller setup")?;
    event_sender
        .send(RuntimeEvent::Status {
            dropped_events: 0,
            recording: recorder.is_some(),
        })
        .await
        .context("TUI event channel closed during startup")?;

    let ui = bustra_tui::run_with_config(event_receiver, command_sender, options.plot);
    tokio::pin!(ui);
    let mut dropped_events = 0_u64;
    let mut ui_finished = None;

    loop {
        tokio::select! {
            result = &mut ui => {
                ui_finished = Some(result);
                break;
            }
            command = command_receiver.recv() => {
                match command {
                    Some(UserCommand::Send(request)) => {
                        match build_frame(&options.interface, request) {
                            Ok(frame) => {
                                if let Some(channel) = refresh_channel(&options) {
                                    let constraints = channel
                                        .capabilities
                                        .send_constraints(frame.is_fd);
                                    let _ = event_sender
                                        .send(RuntimeEvent::Channel(channel))
                                        .await;
                                    if !constraints.is_empty() {
                                        let _ = event_sender
                                            .send(RuntimeEvent::SendError(SendFailureView {
                                                error: None,
                                                constraints,
                                            }))
                                            .await;
                                        continue;
                                    }
                                }
                                match sender.send(&frame).await {
                                    Ok(()) => {
                                        if let Some(recorder) = &mut recorder {
                                            recorder.write_frame(&frame)?;
                                        }
                                        publish(&event_sender, &mut dropped_events, RuntimeEvent::Frame {
                                            decoded: decode_view(database.as_ref(), &frame, &event_sender).await,
                                            frame,
                                        });
                                    }
                                    Err(error) => {
                                        let refreshed = refresh_channel(&options);
                                        let constraints = refreshed
                                            .as_ref()
                                            .map_or_else(Vec::new, |channel| {
                                                channel
                                                    .capabilities
                                                    .send_constraints(frame.is_fd)
                                            });
                                        if let Some(channel) = &refreshed {
                                            let _ = event_sender
                                                .send(RuntimeEvent::Channel(channel.clone()))
                                                .await;
                                        }
                                        let _ = event_sender
                                            .send(RuntimeEvent::SendError(SendFailureView {
                                                error: Some(error.to_string()),
                                                constraints,
                                            }))
                                            .await;
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = event_sender
                                    .send(RuntimeEvent::SendError(SendFailureView {
                                        error: Some(format!("frame validation failed: {error:#}")),
                                        constraints: Vec::new(),
                                    }))
                                    .await;
                            }
                        }
                    }
                    Some(UserCommand::ControllerRefresh) => {
                        publish_controller_refresh(&event_sender, &options).await;
                    }
                    Some(UserCommand::ControllerApply(config)) => {
                        let interface = options.interface.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            apply_controller_from_tui(&interface, &config)
                        })
                        .await;
                        match result {
                            Ok(Ok(applied)) => {
                                let _ = event_sender
                                    .send(RuntimeEvent::Channel(channel_view(
                                        &applied.snapshot,
                                        options.fd,
                                        options.socket.local_echo,
                                    )))
                                    .await;
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerApplied {
                                        snapshot: applied.snapshot,
                                        changes: applied.changes,
                                        warnings: applied.warnings,
                                    })
                                    .await;
                            }
                            Ok(Err(error)) => {
                                publish_controller_refresh(&event_sender, &options).await;
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError(format!(
                                        "controller apply failed: {error:#}"
                                    )))
                                    .await;
                            }
                            Err(error) => {
                                publish_controller_refresh(&event_sender, &options).await;
                                let _ = event_sender
                                    .send(RuntimeEvent::ControllerError(format!(
                                        "controller apply task failed: {error}"
                                    )))
                                    .await;
                            }
                        }
                    }
                    Some(UserCommand::Quit) | None => break,
                }
            }
            result = receiver.receive() => {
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
                        let _ = event_sender.send(RuntimeEvent::Error(error.to_string())).await;
                        break;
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
            let _ = events
                .send(RuntimeEvent::Channel(channel_view(
                    &snapshot,
                    options.fd,
                    options.socket.local_echo,
                )))
                .await;
            let _ = events
                .send(RuntimeEvent::ControllerSnapshot(snapshot))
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

fn refresh_channel(options: &ResolvedOptions) -> Option<ChannelView> {
    controller_snapshot(&options.interface)
        .ok()
        .map(|snapshot| channel_view(&snapshot, options.fd, options.socket.local_echo))
}

fn resolve_options(args: TuiArgs) -> Result<ResolvedOptions> {
    let project = args.project.as_ref().map(load_project).transpose()?;
    if let Some(project) = &project {
        for warning in project.warnings() {
            eprintln!("warning: {warning}");
        }
    }
    let project_channel = project
        .as_ref()
        .and_then(|project| project.channels.first());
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
    })
}

fn build_frame(interface: &str, request: SendRequest) -> Result<CanFrame> {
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
    use bustra_core::{CanId, ControllerMode};

    #[test]
    fn builds_valid_raw_send_frames() {
        let frame = build_frame(
            "vcan0",
            SendRequest {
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
    fn automatic_restart_only_targets_non_down_bus_off_apply() {
        let mut snapshot = ControllerSnapshot {
            interface: "can0".to_owned(),
            index: 1,
            driver: None,
            parent_bus: None,
            parent_device: None,
            is_virtual: false,
            is_up: true,
            mtu: Some(16),
            state: ControllerState::BusOff,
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
        };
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
}
