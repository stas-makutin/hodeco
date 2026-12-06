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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode.as_u32()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

pub(crate) use segment::segment_time;
