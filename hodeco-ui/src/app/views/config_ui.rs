//! Editable configuration draft and save state.

use hodeco_contract::config::{
    Archive, Config, CorruptPolicy, FileSetConfig, HistoryConfig, HistoryStatesConfig,
    HistoryTasksConfig, HttpServerConfig, LogConfig, MessageHistoryConfig, RunFeedConfig,
    StateEngineConfig, StaticAssetsConfig, TaskEngineConfig,
};
use hodeco_contract::utils::{FileMode, HumanDuration, Size};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct ConfigUi {
    pub draft: Option<ConfigDraft>,
    pub dirty: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub restart_required: Vec<String>,
    pub saved: bool,
}

impl ConfigUi {
    pub fn load(&mut self, config: &Config) {
        self.draft = Some(ConfigDraft::from_config(config));
        self.dirty = false;
        self.saving = false;
        self.error = None;
    }

    pub fn apply_saved(&mut self, config: &Config, restart_required: Vec<String>) {
        self.load(config);
        self.saved = true;
        self.restart_required = restart_required;
    }

    pub fn build(&mut self) -> Result<Config, String> {
        self.draft
            .as_mut()
            .ok_or_else(|| "configuration is not loaded".to_string())?
            .build_config()
    }
}

#[derive(Debug, Clone)]
pub struct ConfigDraft {
    pub working_dir: String,
    pub log: LogDraft,
    pub http_server: HttpDraft,
    pub history: HistoryDraft,
    pub files: FilesDraft,
    pub task_engine: TaskEngineDraft,
    pub state_engine: StateEngineDraft,
}

#[derive(Debug, Clone)]
pub struct LogDraft {
    pub dir: String,
    pub file: String,
    pub dir_mode: String,
    pub file_mode: String,
    pub max_size: String,
    pub max_age: String,
    pub backups: String,
    pub backup_days: String,
    pub archive: Archive,
}

#[derive(Debug, Clone)]
pub struct HttpDraft {
    pub bind: String,
    pub port: String,
    pub max_connections: String,
    pub read_timeout: String,
    pub read_header_timeout: String,
    pub write_timeout: String,
    pub idle_timeout: String,
    pub max_header_bytes: String,
    pub static_assets: StaticDraft,
}

#[derive(Debug, Clone)]
pub struct StaticDraft {
    pub dir: String,
    pub index: String,
    pub spa_fallback: bool,
    pub precompressed: bool,
}

#[derive(Debug, Clone)]
pub struct HistoryDraft {
    pub flush_interval: String,
    pub file_mode: String,
    pub on_corrupt: CorruptPolicy,
    pub messages: MessageHistoryDraft,
    pub tasks: HistoryTasksDraft,
    pub states: HistoryStatesDraft,
    pub things: HistoryThingsDraft,
}

#[derive(Debug, Clone)]
pub struct MessageHistoryDraft {
    pub dir: String,
    pub memory_size: String,
    pub history_size: String,
    pub segment_size: String,
    pub pending_timeout: String,
}

#[derive(Debug, Clone)]
pub struct HistoryTasksDraft {
    pub dir: String,
    pub segment_size: String,
}

#[derive(Debug, Clone)]
pub struct HistoryStatesDraft {
    pub dir: String,
    pub segment_size: String,
}

#[derive(Debug, Clone)]
pub struct HistoryThingsDraft {
    pub dir: String,
    pub segment_size: String,
}

#[derive(Debug, Clone)]
pub struct FilesDraft {
    pub services: String,
    pub tasks: String,
    pub schedules: String,
    pub commands: String,
    pub states: String,
    pub things: String,
}

#[derive(Debug, Clone)]
pub struct StateEngineDraft {
    pub min_poll_interval: String,
    pub response_timeout: String,
    pub max_backoff: String,
}

#[derive(Debug, Clone)]
pub struct TaskEngineDraft {
    pub max_trigger_payload_size: String,
    pub max_concurrent_runs: String,
    pub max_chain_depth: String,
    pub max_fan_out: String,
    pub run_feed: RunFeedDraft,
}

#[derive(Debug, Clone)]
pub struct RunFeedDraft {
    pub max_rows: String,
    pub max_size: String,
}

impl ConfigDraft {
    pub fn from_config(config: &Config) -> Self {
        Self {
            working_dir: config.working_dir.display().to_string(),
            log: LogDraft {
                dir: config.log.dir.display().to_string(),
                file: config.log.file.clone(),
                dir_mode: config.log.dir_mode.to_string(),
                file_mode: config.log.file_mode.to_string(),
                max_size: config.log.max_size.to_string(),
                max_age: config.log.max_age.to_string(),
                backups: config.log.backups.to_string(),
                backup_days: config.log.backup_days.to_string(),
                archive: config.log.archive,
            },
            http_server: HttpDraft {
                bind: config.http_server.bind.clone(),
                port: config.http_server.port.to_string(),
                max_connections: config.http_server.max_connections.to_string(),
                read_timeout: config.http_server.read_timeout.to_string(),
                read_header_timeout: config.http_server.read_header_timeout.to_string(),
                write_timeout: config.http_server.write_timeout.to_string(),
                idle_timeout: config.http_server.idle_timeout.to_string(),
                max_header_bytes: config.http_server.max_header_bytes.to_string(),
                static_assets: StaticDraft {
                    dir: config.http_server.static_assets.dir.display().to_string(),
                    index: config.http_server.static_assets.index.clone(),
                    spa_fallback: config.http_server.static_assets.spa_fallback,
                    precompressed: config.http_server.static_assets.precompressed,
                },
            },
            history: HistoryDraft {
                flush_interval: config.history.flush_interval.to_string(),
                file_mode: config.history.file_mode.to_string(),
                on_corrupt: config.history.on_corrupt,
                messages: MessageHistoryDraft {
                    dir: config.history.messages.dir.display().to_string(),
                    memory_size: config.history.messages.memory_size.to_string(),
                    history_size: config.history.messages.history_size.to_string(),
                    segment_size: config.history.messages.segment_size.to_string(),
                    pending_timeout: config.history.messages.pending_timeout.to_string(),
                },
                tasks: HistoryTasksDraft {
                    dir: config.history.tasks.dir.display().to_string(),
                    segment_size: config.history.tasks.segment_size.to_string(),
                },
                states: HistoryStatesDraft {
                    dir: config.history.states.dir.display().to_string(),
                    segment_size: config.history.states.segment_size.to_string(),
                },
                things: HistoryThingsDraft {
                    dir: config.history.things.dir.display().to_string(),
                    segment_size: config.history.things.segment_size.to_string(),
                },
            },
            files: FilesDraft {
                services: config.files.services.display().to_string(),
                tasks: config.files.tasks.display().to_string(),
                schedules: config.files.schedules.display().to_string(),
                commands: config.files.commands.display().to_string(),
                states: config.files.states.display().to_string(),
                things: config.files.things.display().to_string(),
            },
            task_engine: TaskEngineDraft {
                max_trigger_payload_size: config.task_engine.max_trigger_payload_size.to_string(),
                max_concurrent_runs: config.task_engine.max_concurrent_runs.to_string(),
                max_chain_depth: config.task_engine.max_chain_depth.to_string(),
                max_fan_out: config.task_engine.max_fan_out.to_string(),
                run_feed: RunFeedDraft {
                    max_rows: config.task_engine.run_feed.max_rows.to_string(),
                    max_size: config.task_engine.run_feed.max_size.to_string(),
                },
            },
            state_engine: StateEngineDraft {
                min_poll_interval: config.state_engine.min_poll_interval.to_string(),
                response_timeout: config.state_engine.response_timeout.to_string(),
                max_backoff: config.state_engine.max_backoff.to_string(),
            },
        }
    }

    /// True when the editable draft no longer represents the loaded config.
    /// Parsing is used so whitespace or equivalent duration/size spellings do
    /// not keep the form dirty. Invalid input counts as dirty.
    pub fn differs_from(&mut self, config: &Config) -> bool {
        match self.build_config() {
            Ok(built) => built != *config,
            Err(_) => true,
        }
    }

    pub fn build_config(&mut self) -> Result<Config, String> {
        Ok(Config {
            working_dir: PathBuf::from(&self.working_dir),
            log: LogConfig {
                dir: PathBuf::from(&self.log.dir),
                file: self.log.file.clone(),
                dir_mode: parse_file_mode(&self.log.dir_mode, "log.dirMode")?,
                file_mode: parse_file_mode(&self.log.file_mode, "log.fileMode")?,
                max_size: parse_size(&self.log.max_size, "log.maxSize")?,
                max_age: parse_duration(&self.log.max_age, "log.maxAge")?,
                backups: parse_u32(&self.log.backups, "log.backups")?,
                backup_days: parse_u32(&self.log.backup_days, "log.backupDays")?,
                archive: self.log.archive,
            },
            http_server: HttpServerConfig {
                bind: self.http_server.bind.clone(),
                port: parse_u16(&self.http_server.port, "httpServer.port")?,
                max_connections: parse_u32(
                    &self.http_server.max_connections,
                    "httpServer.maxConnections",
                )?,
                read_timeout: parse_duration(
                    &self.http_server.read_timeout,
                    "httpServer.readTimeout",
                )?,
                read_header_timeout: parse_duration(
                    &self.http_server.read_header_timeout,
                    "httpServer.readHeaderTimeout",
                )?,
                write_timeout: parse_duration(
                    &self.http_server.write_timeout,
                    "httpServer.writeTimeout",
                )?,
                idle_timeout: parse_duration(
                    &self.http_server.idle_timeout,
                    "httpServer.idleTimeout",
                )?,
                max_header_bytes: parse_u32(
                    &self.http_server.max_header_bytes,
                    "httpServer.maxHeaderBytes",
                )?,
                static_assets: StaticAssetsConfig {
                    dir: PathBuf::from(&self.http_server.static_assets.dir),
                    index: self.http_server.static_assets.index.clone(),
                    spa_fallback: self.http_server.static_assets.spa_fallback,
                    precompressed: self.http_server.static_assets.precompressed,
                },
            },
            history: HistoryConfig {
                flush_interval: parse_duration(
                    &self.history.flush_interval,
                    "history.flushInterval",
                )?,
                file_mode: parse_file_mode(&self.history.file_mode, "history.fileMode")?,
                on_corrupt: self.history.on_corrupt,
                messages: MessageHistoryConfig {
                    dir: PathBuf::from(&self.history.messages.dir),
                    memory_size: parse_size(
                        &self.history.messages.memory_size,
                        "history.messages.memorySize",
                    )?,
                    history_size: parse_size(
                        &self.history.messages.history_size,
                        "history.messages.historySize",
                    )?,
                    segment_size: parse_size(
                        &self.history.messages.segment_size,
                        "history.messages.segmentSize",
                    )?,
                    pending_timeout: parse_duration(
                        &self.history.messages.pending_timeout,
                        "history.messages.pendingTimeout",
                    )?,
                },
                tasks: HistoryTasksConfig {
                    dir: PathBuf::from(&self.history.tasks.dir),
                    segment_size: parse_size(
                        &self.history.tasks.segment_size,
                        "history.tasks.segmentSize",
                    )?,
                },
                states: HistoryStatesConfig {
                    dir: PathBuf::from(&self.history.states.dir),
                    segment_size: parse_size(
                        &self.history.states.segment_size,
                        "history.states.segmentSize",
                    )?,
                },
                things: hodeco_contract::config::HistoryThingsConfig {
                    dir: PathBuf::from(&self.history.things.dir),
                    segment_size: parse_size(
                        &self.history.things.segment_size,
                        "history.things.segmentSize",
                    )?,
                },
            },
            files: FileSetConfig {
                services: PathBuf::from(&self.files.services),
                tasks: PathBuf::from(&self.files.tasks),
                schedules: PathBuf::from(&self.files.schedules),
                commands: PathBuf::from(&self.files.commands),
                states: PathBuf::from(&self.files.states),
                things: PathBuf::from(&self.files.things),
            },
            task_engine: TaskEngineConfig {
                max_trigger_payload_size: parse_size(
                    &self.task_engine.max_trigger_payload_size,
                    "taskEngine.maxTriggerPayloadSize",
                )?,
                max_concurrent_runs: parse_u32(
                    &self.task_engine.max_concurrent_runs,
                    "taskEngine.maxConcurrentRuns",
                )?,
                max_chain_depth: parse_u32(
                    &self.task_engine.max_chain_depth,
                    "taskEngine.maxChainDepth",
                )?,
                max_fan_out: parse_u32(&self.task_engine.max_fan_out, "taskEngine.maxFanOut")?,
                run_feed: RunFeedConfig {
                    max_rows: parse_u32(
                        &self.task_engine.run_feed.max_rows,
                        "taskEngine.runFeed.maxRows",
                    )?,
                    max_size: parse_size(
                        &self.task_engine.run_feed.max_size,
                        "taskEngine.runFeed.maxSize",
                    )?,
                },
            },
            state_engine: StateEngineConfig {
                min_poll_interval: parse_duration(
                    &self.state_engine.min_poll_interval,
                    "stateEngine.minPollInterval",
                )?,
                response_timeout: parse_duration(
                    &self.state_engine.response_timeout,
                    "stateEngine.responseTimeout",
                )?,
                max_backoff: parse_duration(
                    &self.state_engine.max_backoff,
                    "stateEngine.maxBackoff",
                )?,
            },
        })
    }
}

fn parse_size(value: &str, field: &str) -> Result<Size, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("{field}: {error}"))
}

fn parse_duration(value: &str, field: &str) -> Result<HumanDuration, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("{field}: {error}"))
}

fn parse_file_mode(value: &str, field: &str) -> Result<FileMode, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("{field}: {error}"))
}

fn parse_u16(value: &str, field: &str) -> Result<u16, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("{field}: {error}"))
}

fn parse_u32(value: &str, field: &str) -> Result<u32, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("{field}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_roundtrip_the_wire_configuration() {
        let config = Config::default();
        let mut draft = ConfigDraft::from_config(&config);
        assert_eq!(draft.build_config().unwrap(), config);
    }

    #[test]
    fn reverting_a_field_clears_dirty_state() {
        let config = Config::default();
        let mut draft = ConfigDraft::from_config(&config);
        draft.http_server.port = "8181".to_string();
        assert!(draft.differs_from(&config));
        draft.http_server.port = "8180".to_string();
        assert!(!draft.differs_from(&config));
    }

    #[test]
    fn invalid_numbers_report_their_field() {
        let config = Config::default();
        let mut draft = ConfigDraft::from_config(&config);
        draft.http_server.port = "not-a-port".to_string();
        let error = draft.build_config().unwrap_err();
        assert!(error.contains("httpServer.port"), "{error}");
    }

    #[test]
    fn history_fields_are_editable() {
        let config = Config::default();
        let mut draft = ConfigDraft::from_config(&config);
        draft.history.flush_interval = "45 s".to_string();
        draft.history.messages.history_size = "20 MiB".to_string();
        draft.history.messages.pending_timeout = "2 min".to_string();
        draft.history.tasks.segment_size = "2 MiB".to_string();
        let built = draft.build_config().unwrap();
        assert_eq!(
            built.history.flush_interval,
            "45 s".parse::<HumanDuration>().unwrap()
        );
        assert_eq!(
            built.history.messages.history_size,
            Size::from_bytes(20 * 1024 * 1024)
        );
        assert_eq!(
            built.history.messages.pending_timeout,
            "2 min".parse::<HumanDuration>().unwrap()
        );
        assert_eq!(
            built.history.tasks.segment_size,
            Size::from_bytes(2 * 1024 * 1024)
        );
    }

    #[test]
    fn task_engine_and_files_are_editable() {
        let config = Config::default();
        let mut draft = ConfigDraft::from_config(&config);
        draft.task_engine.max_chain_depth = "12".to_string();
        draft.task_engine.run_feed.max_rows = "750".to_string();
        draft.task_engine.run_feed.max_size = "8 MiB".to_string();
        draft.files.tasks = "custom-tasks.yaml".to_string();
        let built = draft.build_config().unwrap();
        assert_eq!(built.task_engine.max_chain_depth, 12);
        assert_eq!(built.task_engine.run_feed.max_rows, 750);
        assert_eq!(
            built.task_engine.run_feed.max_size,
            Size::from_bytes(8 * 1024 * 1024)
        );
        assert_eq!(built.files.tasks, PathBuf::from("custom-tasks.yaml"));
    }
}
