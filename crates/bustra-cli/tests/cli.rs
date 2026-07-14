use std::{path::PathBuf, process::Command};

fn bustra() -> Command {
    Command::new(env!("CARGO_BIN_EXE_bustra"))
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
}

#[test]
fn lists_interfaces_as_json() {
    let output = bustra().args(["interfaces", "--json"]).output().unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value.is_array());
}

#[test]
fn inspects_and_filters_the_example_log() {
    let output = bustra()
        .args(["inspect"])
        .arg(example("capture.jsonl"))
        .args(["--filter", "0x100", "--count", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("vcan0 RX 100"));
}

#[test]
fn default_replay_does_not_inject_captured_rx_frames() {
    let output = bustra()
        .arg("replay")
        .arg(example("capture.jsonl"))
        .args(["--interface", "not-a-can-interface"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("use --direction any"));
}

#[test]
fn reports_invalid_filters_before_opening_the_interface() {
    let output = bustra()
        .args([
            "capture",
            "--interface",
            "not-a-can-interface",
            "--filter",
            "unknown=value",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unknown filter key"));
}

#[test]
fn project_supplies_channel_and_dbc_defaults() {
    let output = bustra()
        .args(["send", "--project"])
        .arg(example("project.yaml"))
        .args(["--message", "EngineData", "--signal", "Speed=300"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("outside declared range"));
    assert!(!stderr.contains("--interface is required"));
}
