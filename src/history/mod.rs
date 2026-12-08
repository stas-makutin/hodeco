//! Unified message, task, and state history storage.
//!
//! Every history kind uses the same segmented `.hseg` frame format. Message
//! payloads and full run bodies are never loaded at startup; state records are
//! decoded only when a log query or latest-value load needs them.

pub mod codec;
pub mod format;
pub mod messages;
pub mod partition;
pub mod segment;
pub mod states;
pub mod tasks;
mod wire;

pub use messages::MessageHistory;
pub use states::{StateHistory, StateRecordFilter, StateRecordKey};
pub use tasks::TaskHistory;

use hodeco_contract::utils::FileMode;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Partitions opened at startup and any segments that could not be read.
#[derive(Debug, Default, Clone)]
pub struct HistoryLoadReport {
    pub loaded: usize,
    pub corrupt: Vec<(PathBuf, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("unable to access history storage: {0}")]
    Io(#[from] std::io::Error),
    #[error("history storage is corrupt: {0}")]
    Corrupt(String),
    #[error("history operation failed: {0}")]
    Task(String),
}

pub(crate) fn apply_file_mode(path: &Path, mode: FileMode) -> Result<(), HistoryError> {
    crate::utils::set_file_mode(path, mode)?;
    Ok(())
}

/// Removes history directories whose key is no longer in `known`. Shared by the
/// task and state stores so orphan cleanup keeps identical error handling.
pub(crate) fn cleanup_orphan_directories<T>(
    root: &Path,
    known: &BTreeMap<String, T>,
    kind: &str,
) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return removed;
    };
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if !path.is_dir() {
            continue;
        }
        let Some(id) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if known.contains_key(id) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed.push(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => crate::logging::warn!(
                path = %path.display(),
                error = %error,
                "unable to remove orphan {kind} history directory"
            ),
        }
    }
    removed
}

pub(crate) use segment::segment_time;
