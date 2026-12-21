use crate::config::{
    Archive, Config, CorruptPolicy, FileSetConfig, HistoryConfig, HistoryStatesConfig,
    HistoryTasksConfig, HistoryThingsConfig, HttpServerConfig, LogConfig, MessageHistoryConfig,
    RunFeedConfig, StateEngineConfig, StaticAssetsConfig, TaskEngineConfig,
};
use crate::utils::{FileMode, HumanDuration, Size};
use std::path::PathBuf;
use std::time::Duration;

/// Returns the directory containing the current executable, falling back to
/// the process directory. Platform defaults are anchored here.
pub fn executable_directory() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_working_dir() -> PathBuf {
    #[cfg(all(feature = "server-defaults", windows))]
    {
        executable_directory()
    }
    #[cfg(all(feature = "server-defaults", not(windows)))]
    {
        PathBuf::from("/var/lib/hodeco")
    }
    #[cfg(not(feature = "server-defaults"))]
    {
        PathBuf::from(".")
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            working_dir: default_working_dir(),
            log: LogConfig::default(),
            http_server: HttpServerConfig::default(),
            history: HistoryConfig::default(),
            files: FileSetConfig::default(),
            task_engine: TaskEngineConfig::default(),
            state_engine: StateEngineConfig::default(),
        }
    }
}

impl Default for FileSetConfig {
    fn default() -> Self {
        Self {
            services: PathBuf::from("services.yaml"),
            tasks: PathBuf::from("tasks.yaml"),
            schedules: PathBuf::from("schedules.yaml"),
            commands: PathBuf::from("commands.yaml"),
            states: PathBuf::from("states.yaml"),
            things: PathBuf::from("things.yaml"),
        }
    }
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            flush_interval: HumanDuration::from_std(Duration::from_secs(30)),
            file_mode: FileMode::new(0o640),
            on_corrupt: CorruptPolicy::Ignore,
            messages: MessageHistoryConfig::default(),
            tasks: HistoryTasksConfig::default(),
            states: HistoryStatesConfig::default(),
            things: HistoryThingsConfig::default(),
        }
    }
}

impl Default for MessageHistoryConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_message_history_dir()),
            memory_size: Size::from_bytes(10 * 1024 * 1024),
            history_size: Size::from_bytes(10 * 1024 * 1024),
            segment_size: Size::from_bytes(4 * 1024 * 1024),
            pending_timeout: HumanDuration::from_std(Duration::from_secs(5 * 60)),
        }
    }
}

impl Default for HistoryTasksConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_task_history_dir()),
            segment_size: Size::from_bytes(1024 * 1024),
        }
    }
}

impl Default for HistoryStatesConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_state_history_dir()),
            segment_size: Size::from_bytes(1024 * 1024),
        }
    }
}

impl Default for HistoryThingsConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_thing_history_dir()),
            segment_size: Size::from_bytes(1024 * 1024),
        }
    }
}

impl Default for TaskEngineConfig {
    fn default() -> Self {
        Self {
            max_trigger_payload_size: Size::from_bytes(16 * 1024),
            max_concurrent_runs: 32,
            max_chain_depth: 16,
            max_fan_out: 16,
            run_feed: RunFeedConfig::default(),
        }
    }
}

impl Default for StateEngineConfig {
    fn default() -> Self {
        Self {
            min_poll_interval: HumanDuration::from_std(Duration::from_secs(3)),
            response_timeout: HumanDuration::from_std(Duration::from_secs(5)),
            max_backoff: HumanDuration::from_std(Duration::from_secs(5 * 60)),
        }
    }
}

impl Default for RunFeedConfig {
    fn default() -> Self {
        Self {
            max_rows: 1_000,
            max_size: Size::from_bytes(4 * 1024 * 1024),
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_log_dir()),
            file: "hodeco.log".to_string(),
            dir_mode: FileMode::new(0o755),
            file_mode: FileMode::new(0o644),
            max_size: Size::from_bytes(100 * 1024 * 1024),
            max_age: HumanDuration::from_std(Duration::from_secs(24 * 60 * 60)),
            backups: 5,
            backup_days: 14,
            archive: Archive::Zip,
        }
    }
}

impl Default for HttpServerConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".to_string(),
            port: 8180,
            max_connections: 1000,
            read_timeout: HumanDuration::from_std(Duration::from_secs(5)),
            read_header_timeout: HumanDuration::from_std(Duration::from_secs(5)),
            write_timeout: HumanDuration::from_std(Duration::from_secs(5)),
            idle_timeout: HumanDuration::from_std(Duration::from_secs(2 * 60)),
            max_header_bytes: 8192,
            static_assets: StaticAssetsConfig::default(),
        }
    }
}

impl Default for StaticAssetsConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(default_static_dir()),
            index: "index.html".to_string(),
            spa_fallback: true,
            precompressed: true,
        }
    }
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_log_dir() -> &'static str {
    "./log"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_log_dir() -> &'static str {
    "/var/log/hodeco"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_log_dir() -> &'static str {
    "./log"
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_message_history_dir() -> &'static str {
    "./messages"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_message_history_dir() -> &'static str {
    "/var/lib/hodeco/messages"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_message_history_dir() -> &'static str {
    "./messages"
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_task_history_dir() -> &'static str {
    "./tasks"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_task_history_dir() -> &'static str {
    "/var/lib/hodeco/tasks"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_task_history_dir() -> &'static str {
    "./tasks"
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_state_history_dir() -> &'static str {
    "./states"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_state_history_dir() -> &'static str {
    "/var/lib/hodeco/states"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_state_history_dir() -> &'static str {
    "./states"
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_thing_history_dir() -> &'static str {
    "./things"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_thing_history_dir() -> &'static str {
    "/var/lib/hodeco/things"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_thing_history_dir() -> &'static str {
    "./things"
}

#[cfg(all(feature = "server-defaults", windows))]
const fn default_static_dir() -> &'static str {
    "./site"
}

#[cfg(all(feature = "server-defaults", not(windows)))]
const fn default_static_dir() -> &'static str {
    "/usr/share/hodeco/site"
}

#[cfg(not(feature = "server-defaults"))]
const fn default_static_dir() -> &'static str {
    "./site"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_paths_match_the_platform() {
        let config = Config::default();
        assert_eq!(config.log.archive, Archive::Zip);
        assert_eq!(
            config.state_engine.max_backoff.as_std(),
            Duration::from_secs(5 * 60)
        );
        assert_eq!(
            config.state_engine.effective_max_backoff(),
            Duration::from_secs(5 * 60)
        );

        #[cfg(all(feature = "server-defaults", windows))]
        {
            assert_eq!(config.working_dir, executable_directory());
            assert_eq!(config.log.dir, PathBuf::from("./log"));
            assert_eq!(config.history.messages.dir, PathBuf::from("./messages"));
            assert_eq!(config.history.tasks.dir, PathBuf::from("./tasks"));
            assert_eq!(config.history.states.dir, PathBuf::from("./states"));
            assert_eq!(config.history.things.dir, PathBuf::from("./things"));
            assert_eq!(
                config.http_server.static_assets.dir,
                PathBuf::from("./site")
            );
        }

        #[cfg(all(feature = "server-defaults", not(windows)))]
        {
            assert_eq!(config.working_dir, PathBuf::from("/var/lib/hodeco"));
            assert_eq!(config.log.dir, PathBuf::from("/var/log/hodeco"));
            assert_eq!(
                config.history.messages.dir,
                PathBuf::from("/var/lib/hodeco/messages")
            );
            assert_eq!(
                config.history.tasks.dir,
                PathBuf::from("/var/lib/hodeco/tasks")
            );
            assert_eq!(
                config.history.states.dir,
                PathBuf::from("/var/lib/hodeco/states")
            );
            assert_eq!(
                config.history.things.dir,
                PathBuf::from("/var/lib/hodeco/things")
            );
            assert_eq!(
                config.http_server.static_assets.dir,
                PathBuf::from("/usr/share/hodeco/site")
            );
        }

        #[cfg(not(feature = "server-defaults"))]
        {
            assert_eq!(config.working_dir, PathBuf::from("."));
            assert_eq!(config.log.dir, PathBuf::from("./log"));
            assert_eq!(config.history.messages.dir, PathBuf::from("./messages"));
            assert_eq!(config.history.tasks.dir, PathBuf::from("./tasks"));
            assert_eq!(config.history.states.dir, PathBuf::from("./states"));
            assert_eq!(config.history.things.dir, PathBuf::from("./things"));
            assert_eq!(
                config.http_server.static_assets.dir,
                PathBuf::from("./site")
            );
        }
    }
}
