mod macros;
mod rotation;

use hodeco_contract::config::LogConfig;
use std::fmt;
use std::sync::RwLock;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const LOG_CHANNEL_CAPACITY: usize = 8192;
/// Bounds how long start, restart, or stop waits for the writer thread. A
/// wedged filesystem must not hold the service lifecycle forever.
const LOG_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const LOG_STOP_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServiceLogLevel {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

pub type ServiceLogger = fn(ServiceLogLevel, &str);

impl ServiceLogLevel {
    /// Console prefix character and whether the line belongs on stderr.
    fn console_parts(self) -> (char, bool) {
        match self {
            Self::Error => ('E', true),
            Self::Warn => ('W', true),
            Self::Info => ('I', false),
            Self::Debug => ('D', false),
        }
    }
}

/// Writes one service log line as `timestamp level message`, errors and
/// warnings to stderr. Used by `hodeco run` and by the systemd service before
/// the file-based logger exists.
pub fn console_logger(level: ServiceLogLevel, message: &str) {
    let (level, use_stderr) = level.console_parts();
    let line = format!("{} {} {}", crate::utils::timestamp(), level, message);
    if use_stderr {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
}

/// Operational log level used by the `info!` / `warn!` / `error!` / `debug!`
/// macros. Ordered so `level <= limit` means the level is enabled. `Trace` is
/// accepted by the `RUST_LOG` filter even though nothing currently emits trace
/// records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

impl Level {
    fn prefix(self) -> char {
        match self {
            Self::Error => 'E',
            Self::Warn => 'W',
            Self::Info => 'I',
            Self::Debug => 'D',
            Self::Trace => 'T',
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "error" | "1" => Some(Self::Error),
            "warn" | "warning" | "2" => Some(Self::Warn),
            "info" | "3" => Some(Self::Info),
            "debug" | "4" => Some(Self::Debug),
            "trace" | "5" => Some(Self::Trace),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("failed to open the log file: {0}")]
    File(#[from] std::io::Error),
    #[error("failed to start the log writer thread: {0}")]
    Thread(#[source] std::io::Error),
}

enum LogCommand {
    Record {
        time: chrono::DateTime<chrono::Utc>,
        bytes: Vec<u8>,
    },
    Flush(SyncSender<()>),
    Shutdown,
}

struct LoggingHandle {
    sender: SyncSender<LogCommand>,
    join: JoinHandle<()>,
}

static LOGGING: RwLock<Option<LoggingHandle>> = RwLock::new(None);

/// Level selection read from the `RUST_LOG` environment variable: a
/// comma-separated list of bare levels and `target=level` directives, where a
/// target is a crate or module path prefix. `off` disables a target or the
/// default. When several directives match, the last one wins. Without `RUST_LOG`
/// everything defaults to `info`, matching the previous subscriber default.
#[derive(Debug)]
struct LogFilter {
    default: Option<Level>,
    directives: Vec<(String, Option<Level>)>,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            default: Some(Level::Info),
            directives: Vec::new(),
        }
    }
}

impl LogFilter {
    fn from_env() -> Option<Self> {
        let value = std::env::var("RUST_LOG").ok()?;
        Self::parse(&value)
    }

    fn parse(input: &str) -> Option<Self> {
        let mut directives = Vec::new();
        // `None` means no bare-level directive was seen; `Some(None)` means an
        // explicit `off`.
        let mut default: Option<Option<Level>> = None;
        for piece in input
            .split(',')
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let Some((target, level)) = piece.split_once('=') else {
                default = Some(
                    if matches!(piece.to_ascii_lowercase().as_str(), "off" | "0") {
                        None
                    } else {
                        Some(Level::parse(piece)?)
                    },
                );
                continue;
            };
            let target = target.trim();
            if target.is_empty() {
                return None;
            }
            let level = match level.trim() {
                "off" | "0" => None,
                text => Some(Level::parse(text)?),
            };
            directives.push((target.to_string(), level));
        }
        Some(Self {
            // Unset or empty input keeps the previous subscriber's `info` level.
            default: default.unwrap_or(Some(Level::Info)),
            directives,
        })
    }

    fn enabled(&self, level: Level, target: &str) -> bool {
        let resolved = self
            .directives
            .iter()
            .rev()
            .find_map(|(prefix, limit)| target_matches(prefix, target).then_some(*limit))
            .unwrap_or(self.default);
        resolved.is_some_and(|limit| level <= limit)
    }
}

fn target_matches(prefix: &str, target: &str) -> bool {
    target == prefix
        || target
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with("::"))
}

static FILTER: RwLock<LogFilter> = RwLock::new(LogFilter {
    default: Some(Level::Info),
    directives: Vec::new(),
});

/// Starts or replaces the log writer with a fresh rotation configuration and
/// re-reads the `RUST_LOG` filter. Repeated calls are safe, which makes
/// in-process restarts work even when the log path or rotation settings change.
pub fn init(config: &LogConfig, logger: ServiceLogger) -> Result<(), LoggingError> {
    stop_writer();

    let writer = rotation::RotatingWriter::new(config, logger)?;
    let (sender, receiver) = sync_channel(LOG_CHANNEL_CAPACITY);
    let join = thread::Builder::new()
        .name("hodeco-log".to_string())
        .spawn(move || run_writer(writer, receiver))
        .map_err(LoggingError::Thread)?;

    *LOGGING
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(LoggingHandle { sender, join });
    *FILTER
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        LogFilter::from_env().unwrap_or_default();

    Ok(())
}

/// Waits until every record queued before this call has been written. This is
/// a blocking function for maintenance and tests; do not call it from an async
/// task.
pub fn flush() {
    let sender = LOGGING
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|handle| handle.sender.clone());
    let Some(sender) = sender else {
        return;
    };

    let (reply, wait) = sync_channel(1);
    let deadline = Instant::now() + LOG_STOP_TIMEOUT;
    if enqueue_before(&sender, LogCommand::Flush(reply), deadline) {
        let _ = wait.recv_timeout(LOG_STOP_TIMEOUT);
    }
}

/// Stops the dedicated writer thread and flushes pending records. A later
/// [`init`] starts a fresh writer.
pub fn shutdown() {
    stop_writer();
}

/// Stops the writer without blocking forever on a wedged filesystem. The
/// queued records are still written; the writer gets the remaining
/// `LOG_STOP_TIMEOUT` and is detached if it cannot finish.
fn stop_writer() {
    let handle = LOGGING
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let Some(LoggingHandle { sender, join }) = handle else {
        return;
    };

    let deadline = Instant::now() + LOG_STOP_TIMEOUT;
    if !enqueue_before(&sender, LogCommand::Shutdown, deadline) {
        eprintln!("log writer queue did not drain; detaching the writer thread");
        return;
    }

    while !join.is_finished() {
        if Instant::now() >= deadline {
            eprintln!("log writer did not stop in time; detaching the writer thread");
            return;
        }
        thread::sleep(LOG_STOP_POLL);
    }
    let _ = join.join();
}

/// Enqueues one writer command without blocking past `deadline`. Returns false
/// when the writer is gone or the queue stayed full. Dropping the sender is
/// enough to let the writer drain and exit when shutdown cannot be enqueued.
fn enqueue_before(
    sender: &SyncSender<LogCommand>,
    mut command: LogCommand,
    deadline: Instant,
) -> bool {
    loop {
        match sender.try_send(command) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(returned)) => {
                command = returned;
                if Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(LOG_STOP_POLL);
            }
        }
    }
}

/// Returns whether a record at `level` from `target` would be written. The log
/// macros check this before formatting fields or the message.
pub fn enabled(level: Level, target: &str) -> bool {
    FILTER
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .enabled(level, target)
}

/// Constructs one key/value field pair for [`emit`]. Used by the log macros.
#[doc(hidden)]
pub fn field(name: &'static str, value: String) -> (&'static str, String) {
    (name, value)
}

/// Formats one record and queues it for the writer thread. Never blocks a
/// request, service, or Tokio worker: when the writer is not running or cannot
/// keep up, the record is dropped and the service stays responsive.
pub fn emit(
    level: Level,
    target: &'static str,
    message: fmt::Arguments<'_>,
    fields: &[(&'static str, String)],
) {
    if !FILTER
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .enabled(level, target)
    {
        return;
    }
    let sender = LOGGING
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|handle| handle.sender.clone());
    let Some(sender) = sender else {
        return;
    };

    let mut record = String::with_capacity(128);
    {
        use std::fmt::Write as _;
        // The timestamp is added by the writer thread, where local-time lookup
        // is allowed to touch the filesystem. Only the level and message are
        // formatted here.
        let _ = write!(record, "{} ", level.prefix());

        let message = message.to_string();
        if !target.starts_with("hodeco") {
            if message.is_empty() {
                let _ = write!(record, "{target}");
            } else {
                let _ = write!(record, "{target}: {message}");
            }
        } else if !message.is_empty() {
            let _ = write!(record, "{message}");
        } else {
            let _ = write!(record, "{target}");
        }

        for (name, value) in fields {
            let _ = write!(record, " {name}={value}");
        }
        record.push('\n');
    }

    match sender.try_send(LogCommand::Record {
        time: chrono::Utc::now(),
        bytes: record.into_bytes(),
    }) {
        Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
    }
}

fn run_writer(mut writer: rotation::RotatingWriter, receiver: Receiver<LogCommand>) {
    while let Ok(command) = receiver.recv() {
        match command {
            LogCommand::Record { time, bytes } => {
                // Local-time formatting can read the timezone database, so it
                // belongs on this dedicated writer thread, not on a Tokio worker.
                let header = format!(
                    "{} ",
                    time.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S%.3f")
                );
                let mut line = Vec::with_capacity(header.len() + bytes.len());
                line.extend_from_slice(header.as_bytes());
                line.extend_from_slice(&bytes);
                let _ = std::io::Write::write_all(&mut writer, &line);
            }
            LogCommand::Flush(reply) => {
                let _ = std::io::Write::flush(&mut writer);
                let _ = reply.send(());
            }
            LogCommand::Shutdown => break,
        }
    }

    let _ = std::io::Write::flush(&mut writer);
}

// Make the macros available as `crate::logging::{debug, error, info, warn}`
// in every backend module.
pub use crate::{debug, error, info, warn};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_defaults_to_info_without_a_directive() {
        let filter = LogFilter::parse("").expect("empty input falls back");
        assert!(filter.enabled(Level::Info, "hodeco::app"));
        assert!(!filter.enabled(Level::Debug, "hodeco::app"));
    }

    #[test]
    fn filter_applies_global_levels_and_off() {
        let filter = LogFilter::parse("trace").unwrap();
        assert!(filter.enabled(Level::Trace, "anything"));
        assert!(filter.enabled(Level::Debug, "hodeco::app"));

        let filter = LogFilter::parse("warn").unwrap();
        assert!(filter.enabled(Level::Warn, "anything"));
        assert!(!filter.enabled(Level::Info, "anything"));

        let filter = LogFilter::parse("info,trace").unwrap();
        assert!(filter.enabled(Level::Trace, "anything"));

        let filter = LogFilter::parse("off").unwrap();
        assert!(!filter.enabled(Level::Error, "anything"));
    }

    #[test]
    fn filter_matches_target_prefixes_and_keeps_the_info_default() {
        let filter = LogFilter::parse("hodeco::services=trace").unwrap();
        assert!(filter.enabled(Level::Trace, "hodeco::services::zwave"));
        assert!(filter.enabled(Level::Info, "hodeco::app"));
        assert!(!filter.enabled(Level::Debug, "hodeco::app"));
        assert!(!filter.enabled(Level::Trace, "hodeco::services_next"));
    }

    #[test]
    fn filter_uses_the_last_matching_directive() {
        let filter = LogFilter::parse("hodeco=debug,hodeco::services=off").unwrap();
        assert!(filter.enabled(Level::Debug, "hodeco::app"));
        assert!(!filter.enabled(Level::Error, "hodeco::services::zwave"));
    }

    #[test]
    fn filter_rejects_malformed_input() {
        assert!(LogFilter::parse("hodeco=nope").is_none());
        assert!(LogFilter::parse("=info").is_none());
    }

    #[test]
    fn disabled_levels_do_not_format_fields() {
        struct Bomb;

        impl std::fmt::Display for Bomb {
            fn fmt(&self, _formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                panic!("a disabled log field was formatted");
            }
        }

        // The default filter is info, so this debug record must be dropped
        // before the field's Display implementation runs.
        crate::debug!(value = %Bomb, "disabled debug record");
    }

    #[test]
    fn levels_parse_letters_and_numbers() {
        assert_eq!(Level::parse("warn"), Some(Level::Warn));
        assert_eq!(Level::parse("WARNING"), Some(Level::Warn));
        assert_eq!(Level::parse("5"), Some(Level::Trace));
        assert!(Level::parse("verbose").is_none());
    }
}
