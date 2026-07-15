use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use thiserror::Error;

use crate::controller::ControllerConfig;

fn default_version() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

fn default_history_samples() -> usize {
    2_000
}

fn default_plot_window_seconds() -> u64 {
    10
}

/// A complete, Git-friendly Bustra project configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub channels: Vec<ChannelConfig>,
    #[serde(default)]
    pub dbc: Vec<PathBuf>,
    #[serde(default)]
    pub filters: Vec<String>,
    #[serde(default)]
    pub recording: RecordingConfig,
    #[serde(default)]
    pub periodic: Vec<PeriodicFrameConfig>,
    #[serde(default)]
    pub visualization: VisualizationConfig,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            channels: Vec::new(),
            dbc: Vec::new(),
            filters: Vec::new(),
            recording: RecordingConfig::default(),
            periodic: Vec::new(),
            visualization: VisualizationConfig::default(),
            extra: BTreeMap::new(),
        }
    }
}

impl ProjectConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.version != 1 {
            return Err(ConfigError::UnsupportedVersion(self.version));
        }
        let mut names = HashSet::new();
        for channel in &self.channels {
            if channel.name.trim().is_empty() || channel.interface.trim().is_empty() {
                return Err(ConfigError::Validation(
                    "channel name and interface must not be empty".to_owned(),
                ));
            }
            if !names.insert(channel.name.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "duplicate channel name `{}`",
                    channel.name
                )));
            }
            channel.controller.validate().map_err(|error| {
                ConfigError::Validation(format!("channel `{}`: {error}", channel.name))
            })?;
            if channel.controller.data_bitrate.is_some() && !channel.fd {
                return Err(ConfigError::Validation(format!(
                    "channel `{}` configures data_bitrate but fd is false",
                    channel.name
                )));
            }
        }
        for periodic in &self.periodic {
            if !periodic.enabled {
                continue;
            }
            if !names.contains(periodic.channel.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "periodic frame `{}` references unknown channel `{}`",
                    periodic.id, periodic.channel
                )));
            }
            if periodic.brs
                && self
                    .channels
                    .iter()
                    .find(|channel| channel.name == periodic.channel)
                    .is_none_or(|channel| !channel.fd)
            {
                return Err(ConfigError::Validation(format!(
                    "periodic frame `{}` enables BRS on a non-FD channel",
                    periodic.id
                )));
            }
            if periodic.period_ms == 0 {
                return Err(ConfigError::Validation(format!(
                    "periodic frame `{}` has a zero period",
                    periodic.id
                )));
            }
        }
        if self.visualization.history_samples == 0 {
            return Err(ConfigError::Validation(
                "visualization.history_samples must be greater than zero".to_owned(),
            ));
        }
        if self.visualization.plot_window_seconds == 0 {
            return Err(ConfigError::Validation(
                "visualization.plot_window_seconds must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.extra
            .keys()
            .map(|key| format!("unknown project field `{key}`"))
            .collect()
    }

    fn resolve_paths(&mut self, base: &Path) {
        for path in &mut self.dbc {
            if path.is_relative() {
                *path = base.join(&*path);
            }
        }
        if let Some(path) = &mut self.recording.path
            && path.is_relative()
        {
            *path = base.join(&*path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelConfig {
    pub name: String,
    pub interface: String,
    #[serde(default)]
    pub fd: bool,
    #[serde(default)]
    pub controller: ControllerConfig,
    #[serde(default)]
    pub socket: SocketConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ErrorFramePolicy {
    #[default]
    None,
    All,
}

/// Per-socket behavior; unlike controller modes, these settings do not reconfigure the bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketConfig {
    #[serde(default = "default_true")]
    pub local_echo: bool,
    #[serde(default)]
    pub receive_own_messages: bool,
    #[serde(default)]
    pub join_filters: bool,
    #[serde(default)]
    pub error_frames: ErrorFramePolicy,
}

impl Default for SocketConfig {
    fn default() -> Self {
        Self {
            local_echo: true,
            receive_own_messages: false,
            join_filters: false,
            error_frames: ErrorFramePolicy::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualizationConfig {
    #[serde(default = "default_history_samples")]
    pub history_samples: usize,
    #[serde(default = "default_plot_window_seconds")]
    pub plot_window_seconds: u64,
    #[serde(default = "default_true")]
    pub autoscale: bool,
}

impl Default for VisualizationConfig {
    fn default() -> Self {
        Self {
            history_samples: default_history_samples(),
            plot_window_seconds: default_plot_window_seconds(),
            autoscale: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub filtered_only: bool,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: None,
            filtered_only: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodicFrameConfig {
    #[serde(default)]
    pub name: Option<String>,
    pub channel: String,
    pub id: String,
    pub data: String,
    pub period_ms: u64,
    #[serde(default)]
    pub initial_delay_ms: u64,
    #[serde(default)]
    pub count: Option<u64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub brs: bool,
}

pub fn parse_project(input: &str) -> Result<ProjectConfig, ConfigError> {
    let project: ProjectConfig = serde_yaml_ng::from_str(input).map_err(ConfigError::Parse)?;
    project.validate()?;
    Ok(project)
}

pub fn load_project(path: impl AsRef<Path>) -> Result<ProjectConfig, ConfigError> {
    let path = path.as_ref();
    let input = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let mut project = parse_project(&input)?;
    project.resolve_paths(path.parent().unwrap_or_else(|| Path::new(".")));
    Ok(project)
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read project file `{}`: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse project YAML: {0}")]
    Parse(serde_yaml_ng::Error),
    #[error("unsupported project schema version {0}; expected version 1")]
    UnsupportedVersion(u32),
    #[error("invalid project configuration: {0}")]
    Validation(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_defaults_and_reports_unknown_fields() {
        let project = parse_project(
            r#"
channels:
  - name: powertrain
    interface: vcan0
mystery: true
"#,
        )
        .unwrap();
        assert_eq!(project.version, 1);
        assert!(!project.channels[0].fd);
        assert!(project.recording.filtered_only);
        assert_eq!(project.warnings(), vec!["unknown project field `mystery`"]);
    }

    #[test]
    fn rejects_duplicate_channels_and_zero_periods() {
        let duplicate = r#"
channels:
  - { name: bus, interface: vcan0 }
  - { name: bus, interface: vcan1 }
"#;
        assert!(matches!(
            parse_project(duplicate),
            Err(ConfigError::Validation(_))
        ));

        let zero_period = r#"
periodic:
  - { channel: bus, id: "0x123", data: "00", period_ms: 0 }
"#;
        assert!(matches!(
            parse_project(zero_period),
            Err(ConfigError::Validation(_))
        ));
    }

    #[test]
    fn rejects_unknown_schema_versions() {
        assert!(matches!(
            parse_project("version: 2"),
            Err(ConfigError::UnsupportedVersion(2))
        ));
    }
}
