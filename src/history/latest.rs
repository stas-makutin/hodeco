//! General latest snapshot files (`latest.bin`) for state and thing collectors.
//!
//! Snapshot format (little-endian):
//! - magic `HLAT` (4)
//! - version u8 = 1
//! - record count u32
//! - records: state history record body (without state_id), concatenated
//! - trailing CRC32 u32 over all preceding bytes

use crate::history::HistoryError;
use crate::history::states::{decode_record_from, encode_record};
use hodeco_contract::domain::StateRecord;
use hodeco_contract::utils::FileMode;
use parking_lot::Mutex;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAGIC: &[u8; 4] = b"HLAT";
const VERSION: u8 = 1;
const MAX_RECORDS: usize = 1_000_000;

#[derive(Debug)]
pub struct LatestStore {
    states_root: PathBuf,
    things_root: PathBuf,
    file_mode: Option<FileMode>,
    closed: AtomicBool,
    /// Guards the final rename/remove against close, so an old blocked write
    /// cannot replace a newer snapshot after shutdown began.
    commit_gate: Mutex<()>,
}

impl LatestStore {
    pub fn new(states_root: PathBuf, things_root: PathBuf, file_mode: Option<FileMode>) -> Self {
        Self {
            states_root,
            things_root,
            file_mode,
            closed: AtomicBool::new(false),
            commit_gate: Mutex::new(()),
        }
    }

    /// Stops ordinary writes/removes from committing. Shutdown persistence uses
    /// the `*_final` variants after calling this.
    pub fn close(&self) {
        let _gate = self.commit_gate.lock();
        self.closed.store(true, Ordering::Release);
    }

    /// Maps a public state collector ID to its directory:
    /// `things/<thing-id>` -> `<things_root>/<thing-id>`, otherwise
    /// `<states_root>/<state-id>`.
    pub fn collector_dir(&self, state_id: &str) -> PathBuf {
        match state_id.strip_prefix("things/") {
            Some(thing_id) => self.things_root.join(thing_id),
            None => self.states_root.join(state_id),
        }
    }

    pub fn latest_path(&self, state_id: &str) -> PathBuf {
        self.collector_dir(state_id).join("latest.bin")
    }

    pub fn cleanup_stale_temps(&self) {
        for root in [&self.states_root, &self.things_root] {
            let Ok(entries) = std::fs::read_dir(root) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                self.cleanup_stale_temps_in(&dir);
            }
        }
    }

    fn cleanup_stale_temps_in(&self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with("latest.tmp-") || name.ends_with(".hseg.tmp") {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// Loads one collector snapshot. Missing file returns an empty vector.
    pub fn load(&self, state_id: &str) -> Result<Vec<StateRecord>, HistoryError> {
        let path = self.latest_path(state_id);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(HistoryError::Io(error)),
        };
        decode_snapshot(state_id, &data)
    }

    /// Loads all snapshots under both roots. Returns records keyed by state ID
    /// and any corrupt file errors.
    pub fn load_all(&self) -> (Vec<StateRecord>, Vec<(PathBuf, String)>) {
        let mut records = Vec::new();
        let mut corrupt = Vec::new();
        for (root, prefix) in [(&self.states_root, ""), (&self.things_root, "things/")] {
            let Ok(entries) = std::fs::read_dir(root) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let state_id = format!("{prefix}{name}");
                match self.load(&state_id) {
                    Ok(mut loaded) => records.append(&mut loaded),
                    Err(error) => corrupt.push((dir.join("latest.bin"), error.to_string())),
                }
            }
        }
        (records, corrupt)
    }

    /// Atomically writes a collector snapshot (sorted deterministically).
    pub fn write(&self, state_id: &str, records: &[StateRecord]) -> Result<(), HistoryError> {
        self.write_inner(state_id, records, false)
    }

    /// Writes during final shutdown after [`close`](Self::close).
    pub fn write_final(&self, state_id: &str, records: &[StateRecord]) -> Result<(), HistoryError> {
        self.write_inner(state_id, records, true)
    }

    fn write_inner(
        &self,
        state_id: &str,
        records: &[StateRecord],
        allow_closed: bool,
    ) -> Result<(), HistoryError> {
        let mut sorted: Vec<&StateRecord> = records.iter().collect();
        sorted.sort_by(|a, b| {
            (&a.target_id, &a.probe_id, &a.device).cmp(&(&b.target_id, &b.probe_id, &b.device))
        });
        let encoded = encode_snapshot(&sorted)?;

        let dir = self.collector_dir(state_id);
        std::fs::create_dir_all(&dir)?;
        let temp = dir.join(format!("latest.tmp-{}", uuid::Uuid::new_v4()));
        let target = dir.join("latest.bin");
        let prepared = (|| -> Result<(), std::io::Error> {
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
            drop(file);
            if let Some(mode) = self.file_mode {
                let _ = crate::utils::set_file_mode(&temp, mode);
            }
            Ok(())
        })();
        if let Err(error) = prepared {
            let _ = std::fs::remove_file(&temp);
            return Err(HistoryError::Io(error));
        }
        let _gate = self.commit_gate.lock();
        if self.closed.load(Ordering::Acquire) && !allow_closed {
            let _ = std::fs::remove_file(&temp);
            return Ok(());
        }
        if let Err(error) = std::fs::rename(&temp, &target) {
            let _ = std::fs::remove_file(&temp);
            return Err(HistoryError::Io(error));
        }
        Ok(())
    }

    pub fn remove(&self, state_id: &str) -> Result<(), HistoryError> {
        self.remove_inner(state_id, false)
    }

    pub fn remove_final(&self, state_id: &str) -> Result<(), HistoryError> {
        self.remove_inner(state_id, true)
    }

    fn remove_inner(&self, state_id: &str, allow_closed: bool) -> Result<(), HistoryError> {
        let _gate = self.commit_gate.lock();
        if self.closed.load(Ordering::Acquire) && !allow_closed {
            return Ok(());
        }
        let path = self.latest_path(state_id);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(HistoryError::Io(error)),
        }
    }
}

fn encode_snapshot(records: &[&StateRecord]) -> Result<Vec<u8>, HistoryError> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for record in records {
        out.extend_from_slice(&encode_record(record)?);
    }
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

fn decode_snapshot(state_id: &str, data: &[u8]) -> Result<Vec<StateRecord>, HistoryError> {
    if data.len() < 4 + 1 + 4 + 4 {
        return Err(HistoryError::Corrupt(
            "latest snapshot is truncated".to_string(),
        ));
    }
    if &data[..4] != MAGIC {
        return Err(HistoryError::Corrupt(
            "latest snapshot magic does not match".to_string(),
        ));
    }
    if data[4] != VERSION {
        return Err(HistoryError::Corrupt(format!(
            "unsupported latest snapshot version {}",
            data[4]
        )));
    }
    let expected_crc = u32::from_le_bytes(data[data.len() - 4..].try_into().unwrap());
    if crc32fast::hash(&data[..data.len() - 4]) != expected_crc {
        return Err(HistoryError::Corrupt(
            "latest snapshot checksum does not match".to_string(),
        ));
    }
    let mut offset = 5usize;
    let count = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
    offset += 4;
    if count > MAX_RECORDS {
        return Err(HistoryError::Corrupt(
            "latest snapshot has too many records".to_string(),
        ));
    }
    let end = data.len() - 4;
    let body = &data[offset..end];
    let mut cursor = Cursor::new(body);
    let mut records: Vec<StateRecord> = Vec::with_capacity(count);
    for _ in 0..count {
        let record = decode_record_from(&mut cursor, state_id).map_err(|error| {
            HistoryError::Corrupt(format!("latest snapshot record is invalid: {error}"))
        })?;
        let key = (
            record.target_id.as_str(),
            record.probe_id.as_str(),
            record.device.as_str(),
        );
        if let Some(previous) = records.last()
            && key
                <= (
                    previous.target_id.as_str(),
                    previous.probe_id.as_str(),
                    previous.device.as_str(),
                )
        {
            return Err(HistoryError::Corrupt(
                "latest snapshot records are not strictly sorted and unique".to_string(),
            ));
        }
        records.push(record);
    }
    if cursor.position() as usize != body.len() {
        return Err(HistoryError::Corrupt(
            "latest snapshot has trailing data".to_string(),
        ));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use hodeco_contract::domain::{ServiceRef, StateSource};
    use hodeco_contract::utils::Base64Bytes;
    use uuid::Uuid;

    fn record(state_id: &str) -> StateRecord {
        StateRecord {
            id: Uuid::new_v4(),
            time: Utc::now(),
            state_id: state_id.to_string(),
            target_id: "main".into(),
            probe_id: "value".into(),
            device: "5".into(),
            service: ServiceRef::Key {
                protocol: 1,
                transport: 1,
                entry: "COM4".into(),
            },
            source: StateSource::Polled,
            message_id: None,
            payload: Base64Bytes::from(vec![1, 2, 3]),
        }
    }

    #[test]
    fn snapshot_round_trips() {
        let dir = std::env::temp_dir().join(format!("hodeco-latest-{}", Uuid::new_v4()));
        let store = LatestStore::new(dir.join("states"), dir.join("things"), None);
        let rec = record("things/dimmer");
        store
            .write("things/dimmer", std::slice::from_ref(&rec))
            .unwrap();
        assert!(store.latest_path("things/dimmer").is_file());
        let loaded = store.load("things/dimmer").unwrap();
        assert_eq!(loaded, vec![rec]);
        store.remove("things/dimmer").unwrap();
        assert!(store.load("things/dimmer").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_rejects_unsorted_records_and_cleans_temp_files() {
        let dir = std::env::temp_dir().join(format!("hodeco-latest-order-{}", Uuid::new_v4()));
        let store = LatestStore::new(dir.join("states"), dir.join("things"), None);
        let a = StateRecord {
            target_id: "a".into(),
            ..record("things/dimmer")
        };
        let b = StateRecord {
            target_id: "b".into(),
            ..record("things/dimmer")
        };
        let encoded = encode_snapshot(&[&b, &a]).unwrap();
        assert!(decode_snapshot("things/dimmer", &encoded).is_err());

        let thing_dir = dir.join("things").join("dimmer");
        std::fs::create_dir_all(&thing_dir).unwrap();
        std::fs::write(thing_dir.join("latest.tmp-1"), b"temp").unwrap();
        std::fs::write(thing_dir.join("00000001.hseg.tmp"), b"temp").unwrap();
        std::fs::write(thing_dir.join("keep.txt"), b"keep").unwrap();
        store.cleanup_stale_temps();
        assert!(!thing_dir.join("latest.tmp-1").exists());
        assert!(!thing_dir.join("00000001.hseg.tmp").exists());
        assert!(thing_dir.join("keep.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn thing_collector_uses_things_root_and_overwrites_snapshots() {
        let dir = std::env::temp_dir().join(format!("hodeco-latest-things-{}", Uuid::new_v4()));
        let store = LatestStore::new(dir.join("states"), dir.join("things"), None);
        let first = record("things/dimmer");
        store
            .write("things/dimmer", std::slice::from_ref(&first))
            .unwrap();
        assert!(
            dir.join("things")
                .join("dimmer")
                .join("latest.bin")
                .is_file()
        );
        assert!(!dir.join("states").join("things").exists());
        let second = StateRecord {
            target_id: "other".into(),
            probe_id: "other".into(),
            ..record("things/dimmer")
        };
        store
            .write("things/dimmer", std::slice::from_ref(&second))
            .unwrap();
        assert_eq!(store.load("things/dimmer").unwrap(), vec![second]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn closed_store_skips_ordinary_writes_but_allows_final_pass() {
        let dir = std::env::temp_dir().join(format!("hodeco-latest-closed-{}", Uuid::new_v4()));
        let store = LatestStore::new(dir.join("states"), dir.join("things"), None);
        let rec = record("abc");
        store.close();
        store.write("abc", std::slice::from_ref(&rec)).unwrap();
        assert!(!store.latest_path("abc").exists());
        store
            .write_final("abc", std::slice::from_ref(&rec))
            .unwrap();
        assert!(store.latest_path("abc").is_file());
        store.remove("abc").unwrap();
        assert!(store.latest_path("abc").is_file());
        store.remove_final("abc").unwrap();
        assert!(!store.latest_path("abc").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_snapshot_is_rejected() {
        let dir = std::env::temp_dir().join(format!("hodeco-latest-corrupt-{}", Uuid::new_v4()));
        let store = LatestStore::new(dir.join("states"), dir.join("things"), None);
        let rec = record("abc");
        store.write("abc", &[rec]).unwrap();
        let path = store.latest_path("abc");
        let mut data = std::fs::read(&path).unwrap();
        data[6] ^= 0xff;
        std::fs::write(&path, data).unwrap();
        assert!(store.load("abc").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
