//! Persistent per-state response records.

use crate::history::HistoryError;
use crate::history::format::SegmentKind;
use crate::history::partition::Partition;
use crate::history::wire::{read_i64, read_string, read_u8, read_u32, timestamp, write_string};
use crate::paging::{page_by_time, page_limit};
use chrono::{DateTime, Utc};
use hodeco_contract::api::payloads::{StateStoreTotal, StatesLogParams, StatesLogResult};
use hodeco_contract::domain::{
    PayloadExpr, ServiceRef, StateHistoryConfig, StateRecord, StateSource,
};
use hodeco_contract::utils::FileMode;
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct StateHistoryLoadReport {
    pub loaded: usize,
    pub corrupt: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, Default)]
struct StateMeta {
    rows: u64,
    bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateTrim {
    pub state_id: String,
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

pub struct StateHistory {
    root: PathBuf,
    segment_size: u64,
    file_mode: Option<FileMode>,
    on_corrupt: hodeco_contract::config::CorruptPolicy,
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    meta: RwLock<BTreeMap<String, StateMeta>>,
    limits: RwLock<BTreeMap<String, StateHistoryConfig>>,
    trim: Mutex<Option<StateTrim>>,
}

#[derive(Debug, Clone, Default)]
pub struct StateRecordFilter {
    pub state_ids: Vec<String>,
    pub target_ids: Vec<String>,
    pub probe_ids: Vec<String>,
    pub devices: Vec<String>,
    pub sources: Vec<StateSource>,
    pub payload: Option<PayloadExpr>,
}

impl StateRecordFilter {
    pub fn matches(&self, record: &StateRecord) -> bool {
        (self.state_ids.is_empty() || self.state_ids.contains(&record.state_id))
            && (self.target_ids.is_empty() || self.target_ids.contains(&record.target_id))
            && (self.probe_ids.is_empty() || self.probe_ids.contains(&record.probe_id))
            && (self.devices.is_empty() || self.devices.contains(&record.device))
            && (self.sources.is_empty() || self.sources.contains(&record.source))
            && self
                .payload
                .as_ref()
                .is_none_or(|payload| payload.matches(record.payload.as_slice()))
    }
}

impl StateHistory {
    pub fn open(
        root: PathBuf,
        segment_size: u64,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
        states: &BTreeMap<String, StateHistoryConfig>,
    ) -> (Self, StateHistoryLoadReport) {
        let mut report = StateHistoryLoadReport::default();
        let history = Self {
            root: root.clone(),
            segment_size: segment_size.max(1),
            file_mode,
            on_corrupt,
            partitions: RwLock::new(BTreeMap::new()),
            meta: RwLock::new(BTreeMap::new()),
            limits: RwLock::new(states.clone()),
            trim: Mutex::new(None),
        };
        if let Err(error) = std::fs::create_dir_all(&root) {
            report.corrupt.push((root, error.to_string()));
            return (history, report);
        }

        for (state_id, limits) in states {
            if limits.max_rows == 0 || !root.join(state_id).is_dir() {
                continue;
            }
            match history.open_partition(state_id, limits) {
                Ok(partition) => {
                    let (rows, bytes) = partition.stats();
                    history
                        .partitions
                        .write()
                        .insert(state_id.clone(), partition);
                    history
                        .meta
                        .write()
                        .insert(state_id.clone(), StateMeta { rows, bytes });
                    report.loaded += 1;
                }
                Err(error) => report
                    .corrupt
                    .push((root.join(state_id), error.to_string())),
            }
        }
        (history, report)
    }

    pub fn set_limits(&self, limits: BTreeMap<String, StateHistoryConfig>) {
        *self.limits.write() = limits;
    }

    pub fn cleanup_orphans(&self, states: &BTreeMap<String, StateHistoryConfig>) -> Vec<PathBuf> {
        let mut removed = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return removed;
        };
        for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
            if !path.is_dir() {
                continue;
            }
            let Some(state_id) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if states.contains_key(state_id) {
                continue;
            }
            match std::fs::remove_dir_all(&path) {
                Ok(()) => removed.push(path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => crate::logging::warn!(
                    path = %path.display(),
                    error = %error,
                    "unable to remove orphan state history directory"
                ),
            }
        }
        removed
    }

    pub fn append(&self, record: &StateRecord) -> Result<(), HistoryError> {
        // Keep the read guard for the write. `remove` takes the write lock
        // first, so an in-flight record cannot recreate a removed state's
        // partition after its directory was deleted.
        let limits_guard = self.limits.read();
        let Some(limits) = limits_guard.get(&record.state_id).cloned() else {
            return Ok(());
        };
        if limits.max_rows == 0 {
            return Ok(());
        }
        let partition = self.partition(&record.state_id, &limits)?;
        let body = encode_record(record)?;
        let time = record.time.timestamp_nanos_opt().ok_or_else(|| {
            HistoryError::Corrupt("state record time is out of range".to_string())
        })?;
        partition.append(&body, time)?;
        if self.over_limit(&partition, &limits) {
            let target_rows = (u64::from(limits.max_rows) * 9 / 10).max(1);
            let target_bytes = (limits.max_size.as_bytes() * 9 / 10).max(1);
            if partition.prune_exact(Some(target_bytes), Some(target_rows))? {
                let before = partition
                    .oldest_retained_time()
                    .and_then(timestamp)
                    .unwrap_or_else(Utc::now);
                *self.trim.lock() = Some(StateTrim {
                    state_id: record.state_id.clone(),
                    before,
                    store_total: partition.rows(),
                });
            }
        }
        let (rows, bytes) = partition.stats();
        self.meta
            .write()
            .insert(record.state_id.clone(), StateMeta { rows, bytes });
        Ok(())
    }

    pub async fn append_async(self: &Arc<Self>, record: StateRecord) -> Result<(), HistoryError> {
        let history = self.clone();
        tokio::task::spawn_blocking(move || history.append(&record))
            .await
            .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    pub fn latest_records(&self) -> Result<Vec<StateRecord>, HistoryError> {
        let mut latest: BTreeMap<(String, String, String, String), StateRecord> = BTreeMap::new();
        for (state_id, partition) in self.partitions.read().clone() {
            for meta in partition.segment_metas() {
                partition.for_each_record_in(&meta, None, None, |_, body| {
                    let record = decode_record(&state_id, body)?;
                    let key = (
                        record.state_id.clone(),
                        record.target_id.clone(),
                        record.probe_id.clone(),
                        record.device.clone(),
                    );
                    let replace = latest
                        .get(&key)
                        .is_none_or(|current| record.time >= current.time);
                    if replace {
                        latest.insert(key, record);
                    }
                    Ok(true)
                })?;
            }
        }
        Ok(latest.into_values().collect())
    }

    pub fn list(
        &self,
        params: &StatesLogParams,
        filter: &StateRecordFilter,
    ) -> Result<StatesLogResult, HistoryError> {
        let from = params.from;
        let until = params.until;
        let from_nanos = from.and_then(|time| time.timestamp_nanos_opt());
        let until_nanos = until.and_then(|time| time.timestamp_nanos_opt());
        let state_ids: Vec<String> = if params.state_ids.is_empty() {
            self.partitions.read().keys().cloned().collect()
        } else {
            params.state_ids.clone()
        };

        let mut records = Vec::new();
        let mut seen = HashSet::new();
        let mut store_totals = Vec::new();
        for state_id in &state_ids {
            let Some(partition) = self.partition_if_exists(state_id) else {
                store_totals.push(StateStoreTotal {
                    state_id: state_id.clone(),
                    rows: 0,
                    bytes: 0,
                });
                continue;
            };
            let (rows, bytes) = partition.stats();
            store_totals.push(StateStoreTotal {
                state_id: state_id.clone(),
                rows,
                bytes,
            });
            for meta in partition.segment_metas() {
                partition.for_each_record_in(&meta, from_nanos, until_nanos, |_, body| {
                    let record = decode_record(state_id, body)?;
                    if seen.insert(record.id) && filter.matches(&record) {
                        records.push(record);
                    }
                    Ok(true)
                })?;
            }
        }
        let (records, next) = page_by_time(
            records,
            from,
            until,
            params.order,
            page_limit(params.limit),
            |record| record.time,
        );
        Ok(StatesLogResult {
            records,
            next,
            store_totals,
        })
    }

    pub fn take_trim(&self) -> Option<StateTrim> {
        self.trim.lock().take()
    }

    pub fn stats_for(&self, state_id: &str) -> (u64, u64) {
        self.meta
            .read()
            .get(state_id)
            .map(|meta| (meta.rows, meta.bytes))
            .unwrap_or_default()
    }

    /// Deletes a removed state's partition and its retention limits.
    pub fn remove(&self, state_id: &str) -> Result<(), HistoryError> {
        self.limits.write().remove(state_id);
        self.purge(state_id)
    }

    /// Deletes a state's partition while keeping its configured limits.
    pub fn purge(&self, state_id: &str) -> Result<(), HistoryError> {
        // Serialize with `append`, so a record already in flight cannot
        // recreate the directory while it is being removed.
        let _limits_guard = self.limits.write();
        self.partitions.write().remove(state_id);
        self.meta.write().remove(state_id);
        let path = self.root.join(state_id);
        match std::fs::remove_dir_all(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(HistoryError::Io(error)),
        }
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        for partition in self.partitions.read().values() {
            partition.flush()?;
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        if let Err(error) = self.flush() {
            crate::logging::warn!(error = %error, "unable to flush state history");
        }
    }

    fn partition(
        &self,
        state_id: &str,
        limits: &StateHistoryConfig,
    ) -> Result<Arc<Partition>, HistoryError> {
        let mut partitions = self.partitions.write();
        if let Some(partition) = partitions.get(state_id) {
            return Ok(partition.clone());
        }
        let partition = self.open_partition(state_id, limits)?;
        partitions.insert(state_id.to_string(), partition.clone());
        Ok(partition)
    }

    fn partition_if_exists(&self, state_id: &str) -> Option<Arc<Partition>> {
        self.partitions.read().get(state_id).cloned()
    }

    fn open_partition(
        &self,
        state_id: &str,
        limits: &StateHistoryConfig,
    ) -> Result<Arc<Partition>, HistoryError> {
        let segment_size = self.segment_size.min(limits.max_size.as_bytes().max(1));
        Partition::open(
            &self.root.join(state_id),
            SegmentKind::States,
            segment_size,
            self.file_mode,
            self.on_corrupt,
        )
        .map(Arc::new)
    }

    fn over_limit(&self, partition: &Partition, limits: &StateHistoryConfig) -> bool {
        let (rows, bytes) = partition.stats();
        rows > u64::from(limits.max_rows) || bytes > limits.max_size.as_bytes()
    }
}

fn encode_record(record: &StateRecord) -> Result<Vec<u8>, HistoryError> {
    let mut body = Vec::new();
    let time = record
        .time
        .timestamp_nanos_opt()
        .ok_or_else(|| HistoryError::Corrupt("state record time is out of range".to_string()))?;
    body.extend_from_slice(&time.to_le_bytes());
    body.extend_from_slice(record.id.as_bytes());
    write_string(&mut body, &record.target_id)?;
    write_string(&mut body, &record.probe_id)?;
    write_string(&mut body, &record.device)?;
    write_service(&mut body, &record.service)?;
    body.push(record.source.code());
    match record.message_id {
        Some(id) => {
            body.push(1);
            body.extend_from_slice(id.as_bytes());
        }
        None => body.push(0),
    }
    let length = u32::try_from(record.payload.len())
        .map_err(|_| HistoryError::Corrupt("state payload is too large".to_string()))?;
    body.extend_from_slice(&length.to_le_bytes());
    body.extend_from_slice(record.payload.as_slice());
    Ok(body)
}

fn decode_record(state_id: &str, body: &[u8]) -> Result<StateRecord, HistoryError> {
    let mut cursor = Cursor::new(body);
    let time = read_i64(&mut cursor)?;
    let mut uuid = [0_u8; 16];
    std::io::Read::read_exact(&mut cursor, &mut uuid)?;
    let target_id = read_string(&mut cursor)?;
    let probe_id = read_string(&mut cursor)?;
    let device = read_string(&mut cursor)?;
    let service = read_service(&mut cursor)?;
    let source = StateSource::from_code(read_u8(&mut cursor)?)
        .ok_or_else(|| HistoryError::Corrupt("invalid state source code".to_string()))?;
    let message_id = match read_u8(&mut cursor)? {
        0 => None,
        1 => {
            let mut uuid = [0_u8; 16];
            std::io::Read::read_exact(&mut cursor, &mut uuid)?;
            Some(Uuid::from_bytes(uuid))
        }
        _ => {
            return Err(HistoryError::Corrupt(
                "invalid state message-id marker".to_string(),
            ));
        }
    };
    let length = read_u32(&mut cursor)? as usize;
    let remaining = body.len().saturating_sub(cursor.position() as usize);
    if length > remaining {
        return Err(HistoryError::Corrupt(
            "state record payload is truncated".to_string(),
        ));
    }
    let mut payload = vec![0_u8; length];
    std::io::Read::read_exact(&mut cursor, &mut payload)?;
    let time = timestamp(time)
        .ok_or_else(|| HistoryError::Corrupt("state record time is out of range".to_string()))?;
    Ok(StateRecord {
        id: Uuid::from_bytes(uuid),
        time,
        state_id: state_id.to_string(),
        target_id,
        probe_id,
        device,
        service,
        source,
        message_id,
        payload: payload.into(),
    })
}

fn write_service(data: &mut Vec<u8>, service: &ServiceRef) -> Result<(), HistoryError> {
    match service {
        ServiceRef::Alias { alias } => {
            data.push(0);
            write_string(data, alias)
        }
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => {
            data.push(1);
            write_string(data, protocol)?;
            write_string(data, transport)?;
            write_string(data, entry)
        }
    }
}

fn read_service(cursor: &mut Cursor<&[u8]>) -> Result<ServiceRef, HistoryError> {
    match read_u8(cursor)? {
        0 => Ok(ServiceRef::Alias {
            alias: read_string(cursor)?,
        }),
        1 => Ok(ServiceRef::Key {
            protocol: read_string(cursor)?,
            transport: read_string(cursor)?,
            entry: read_string(cursor)?,
        }),
        _ => Err(HistoryError::Corrupt(
            "invalid state service reference tag".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use hodeco_contract::domain::MessageOrder;
    use hodeco_contract::utils::Size;

    fn config(rows: u32) -> StateHistoryConfig {
        StateHistoryConfig {
            max_size: Size::from_bytes(1024 * 1024),
            max_rows: rows,
        }
    }

    fn history(name: &str, rows: u32) -> (StateHistory, PathBuf, StateHistoryConfig, String) {
        let id = format!("state-{name}");
        let root = std::env::temp_dir().join(format!("hodeco-states-{}", Uuid::new_v4()));
        let limits = config(rows);
        let (history, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &BTreeMap::from([(id.clone(), limits.clone())]),
        );
        assert!(report.corrupt.is_empty());
        (history, root, limits, id)
    }

    fn record(id: &str, time: DateTime<Utc>, device: &str) -> StateRecord {
        StateRecord {
            id: Uuid::new_v4(),
            time,
            state_id: id.to_string(),
            target_id: "switches".to_string(),
            probe_id: "switch".to_string(),
            device: device.to_string(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            source: StateSource::Polled,
            message_id: None,
            payload: vec![1, 2, 3].into(),
        }
    }

    #[test]
    fn appends_lists_and_reports_latest() {
        let (history, root, limits, id) = history("list", 100);
        let base = Utc::now();
        let first = record(&id, base, "5");
        let second = record(&id, base + TimeDelta::seconds(1), "6");
        history.append(&first).unwrap();
        history.append(&second).unwrap();
        assert_eq!(history.stats_for(&id), (2, history.stats_for(&id).1));

        let result = history
            .list(
                &StatesLogParams {
                    state_ids: vec![id.clone()],
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert_eq!(result.records.len(), 2);
        assert_eq!(result.store_totals[0].rows, 2);
        let latest = history.latest_records().unwrap();
        assert_eq!(latest.len(), 2);

        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
        let _ = limits;
    }

    #[test]
    fn removed_states_do_not_recreate_their_partition() {
        let root = std::env::temp_dir().join(format!("hodeco-states-{}", Uuid::new_v4()));
        let (history, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &BTreeMap::new(),
        );
        assert!(report.corrupt.is_empty());
        history.append(&record("removed", Utc::now(), "5")).unwrap();
        assert!(!root.join("removed").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn retention_keeps_newest_rows() {
        let (history, root, _limits, id) = history("retain", 10);
        let base = Utc::now();
        for index in 0..20 {
            history
                .append(&record(&id, base + TimeDelta::seconds(index), "5"))
                .unwrap();
        }
        let result = history
            .list(
                &StatesLogParams {
                    state_ids: vec![id.clone()],
                    order: MessageOrder::OldestFirst,
                    limit: Some(100),
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert!(result.records.len() <= 10);
        assert_eq!(result.records.last().unwrap().device, "5");
        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
