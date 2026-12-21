use crate::domain::command::CommandDefinition;
use crate::domain::schedule::{Location, ScheduleDefinition};
use crate::domain::task::TaskDefinition;
use crate::utils::{FileMode, HumanDuration, Size};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Config {
    pub working_dir: PathBuf,
    pub log: LogConfig,
    pub http_server: HttpServerConfig,
    pub history: HistoryConfig,
    pub files: FileSetConfig,
    pub task_engine: TaskEngineConfig,
    pub state_engine: StateEngineConfig,
}

impl Config {
    /// Top-level sections that only apply after a restart.
    ///
    /// Catalogs have their own live APIs, so they are intentionally not
    /// compared here.
    pub fn restart_required(previous: &Self, next: &Self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if previous.working_dir != next.working_dir {
            fields.push("workingDir");
        }
        if previous.log != next.log {
            fields.push("log");
        }
        if previous.http_server != next.http_server {
            fields.push("httpServer");
        }
        if previous.history != next.history {
            fields.push("history");
        }
        if previous.files != next.files {
            fields.push("files");
        }
        if previous.task_engine != next.task_engine {
            fields.push("taskEngine");
        }
        if previous.state_engine != next.state_engine {
            fields.push("stateEngine");
        }
        fields
    }
}

/// Paths to the sibling catalogs. Relative paths are resolved against the
/// directory containing `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct FileSetConfig {
    pub services: PathBuf,
    pub tasks: PathBuf,
    pub schedules: PathBuf,
    pub commands: PathBuf,
    pub states: PathBuf,
    pub things: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryConfig {
    pub flush_interval: HumanDuration,
    pub file_mode: FileMode,
    pub on_corrupt: CorruptPolicy,
    pub messages: MessageHistoryConfig,
    pub tasks: HistoryTasksConfig,
    pub states: HistoryStatesConfig,
    pub things: HistoryThingsConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageHistoryConfig {
    pub dir: PathBuf,
    pub memory_size: Size,
    pub history_size: Size,
    pub segment_size: Size,
    pub pending_timeout: HumanDuration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryTasksConfig {
    pub dir: PathBuf,
    pub segment_size: Size,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryStatesConfig {
    pub dir: PathBuf,
    pub segment_size: Size,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryThingsConfig {
    pub dir: PathBuf,
    pub segment_size: Size,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskEngineConfig {
    pub max_trigger_payload_size: Size,
    pub max_concurrent_runs: u32,
    pub max_chain_depth: u32,
    pub max_fan_out: u32,
    pub run_feed: RunFeedConfig,
}

/// Bounded in-memory feed used by the Runs view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct RunFeedConfig {
    pub max_rows: u32,
    pub max_size: Size,
}

/// Background state collector pacing, response timeout, and backoff cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateEngineConfig {
    pub min_poll_interval: HumanDuration,
    pub response_timeout: HumanDuration,
    pub max_backoff: HumanDuration,
}

impl StateEngineConfig {
    /// Effective backoff cap, never below twice the response timeout.
    pub fn effective_max_backoff(&self) -> Duration {
        self.max_backoff
            .as_std()
            .max(self.response_timeout.as_std().saturating_mul(2))
    }
}

/// Services file shape (`services.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ServicesFile {
    pub services: Vec<ServiceConfig>,
}

/// Tasks file shape (`tasks.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct TasksFile {
    pub tasks: Vec<TaskDefinition>,
}

/// Schedules file shape (`schedules.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct SchedulesFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub schedules: Vec<ScheduleDefinition>,
}

/// Commands file shape (`commands.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CommandsFile {
    pub commands: Vec<CommandDefinition>,
}

/// States file shape (`states.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StatesFile {
    pub states: Vec<crate::domain::StateDefinition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct LogConfig {
    pub dir: PathBuf,
    pub file: String,
    pub dir_mode: FileMode,
    pub file_mode: FileMode,
    pub max_size: Size,
    pub max_age: HumanDuration,
    pub backups: u32,
    pub backup_days: u32,
    pub archive: Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Archive {
    #[default]
    None,
    Zip,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpServerConfig {
    pub bind: String,
    pub port: u16,
    /// 0 removes the practical connection limit.
    pub max_connections: u32,
    pub read_timeout: HumanDuration,
    pub read_header_timeout: HumanDuration,
    pub write_timeout: HumanDuration,
    pub idle_timeout: HumanDuration,
    pub max_header_bytes: u32,
    #[serde(rename = "static")]
    pub static_assets: StaticAssetsConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StaticAssetsConfig {
    pub dir: PathBuf,
    pub index: String,
    pub spa_fallback: bool,
    /// Prefer sibling `.br`/`.gz` files when the client supports them.
    pub precompressed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum CorruptPolicy {
    #[default]
    Ignore,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(deserialize_with = "crate::catalog::deserialize_protocol")]
    pub protocol: crate::catalog::ProtocolId,
    #[serde(deserialize_with = "crate::catalog::deserialize_transport")]
    pub transport: crate::catalog::TransportId,
    pub entry: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
}

impl Serialize for ServiceConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        if let Some(alias) = &self.alias {
            map.serialize_entry("alias", alias)?;
        }
        map.serialize_entry(
            "protocol",
            &crate::catalog::ComponentName(self.protocol, crate::catalog::ComponentKind::Protocol),
        )?;
        map.serialize_entry(
            "transport",
            &crate::catalog::ComponentName(
                self.transport,
                crate::catalog::ComponentKind::Transport,
            ),
        )?;
        map.serialize_entry("entry", &self.entry)?;
        if !self.params.is_empty() {
            map.serialize_entry("params", &self.params)?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::HumanDuration;

    #[test]
    fn service_config_serializes_protocol_names() {
        let config = ServiceConfig {
            alias: Some("ZW".to_string()),
            protocol: crate::catalog::PROTOCOL_ZWAVE,
            transport: crate::catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
            params: BTreeMap::new(),
        };
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert!(yaml.contains("protocol: zwave"), "{yaml}");
        assert!(yaml.contains("transport: serial"), "{yaml}");
        assert!(!yaml.contains("protocol: 1"), "{yaml}");
    }

    #[test]
    fn effective_max_backoff_never_drops_below_twice_the_response_timeout() {
        let clamped = StateEngineConfig {
            response_timeout: HumanDuration::from_std(Duration::from_secs(5)),
            max_backoff: HumanDuration::from_std(Duration::from_secs(1)),
            ..StateEngineConfig::default()
        };
        assert_eq!(clamped.effective_max_backoff(), Duration::from_secs(10));

        let configured = StateEngineConfig {
            max_backoff: HumanDuration::from_std(Duration::from_secs(30)),
            ..clamped
        };
        assert_eq!(configured.effective_max_backoff(), Duration::from_secs(30));
    }
}
