//! Persistent per-state response records.

use crate::history::format::SegmentKind;
use crate::history::partition::{Partition, remove_segment_files};
use crate::history::wire::{
    read_i64, read_service_key, read_string, read_u8, read_u32, timestamp, write_service_key,
    write_string,
};
use crate::history::{HistoryError, HistoryLoadReport};
use crate::paging::{page_limit, window_by_time, window_sorted_by_time};
use chrono::{DateTime, Utc};
use hodeco_contract::api::payloads::StatesLogParams;
use hodeco_contract::domain::{
    PayloadExpr, ServiceRef, StateHistoryConfig, StateRecord, StateSource,
};
use hodeco_contract::utils::FileMode;
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateTrim {
    pub state_id: String,
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

pub struct StateHistory {
    root: PathBuf,
    things_root: PathBuf,
    segment_size: u64,
    things_segment_size: u64,
    file_mode: Option<FileMode>,
    on_corrupt: hodeco_contract::config::CorruptPolicy,
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    limits: RwLock<BTreeMap<String, StateHistoryConfig>>,
    trim: Mutex<Vec<StateTrim>>,
    purging: RwLock<BTreeSet<String>>,
    closed: RwLock<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct StateLogPage {
    pub records: Vec<StateRecord>,
    pub total: u64,
}

#[derive(Debug, Clone, Default)]
pub struct StateRecordFind {
    pub record: Option<StateRecord>,
    pub index: Option<u64>,
    pub total: u64,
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
    ) -> (Self, HistoryLoadReport) {
        let things_root = root.clone();
        Self::open_with_things(
            root,
            things_root,
            segment_size,
            segment_size,
            file_mode,
            on_corrupt,
            states,
        )
    }

    /// Opens user state partitions under `root` and thing-owned partitions
    /// (`things/<thing-id>`) under `things_root`.
    pub fn open_with_things(
        root: PathBuf,
        things_root: PathBuf,
        segment_size: u64,
        things_segment_size: u64,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
        states: &BTreeMap<String, StateHistoryConfig>,
    ) -> (Self, HistoryLoadReport) {
        let mut report = HistoryLoadReport::default();
        let history = Self {
            root: root.clone(),
            things_root,
            segment_size: segment_size.max(1),
            things_segment_size: things_segment_size.max(1),
            file_mode,
            on_corrupt,
            partitions: RwLock::new(BTreeMap::new()),
            limits: RwLock::new(states.clone()),
            trim: Mutex::new(Vec::new()),
            purging: RwLock::new(BTreeSet::new()),
            closed: RwLock::new(false),
        };
        if let Err(error) = std::fs::create_dir_all(&root) {
            report.corrupt.push((root, error.to_string()));
            return (history, report);
        }
        if let Err(error) = std::fs::create_dir_all(&history.things_root) {
            report
                .corrupt
                .push((history.things_root.clone(), error.to_string()));
            return (history, report);
        }

        for (state_id, limits) in states {
            if limits.max_rows == 0
                || limits.max_size.as_bytes() == 0
                || !history.partition_path(state_id).is_dir()
            {
                continue;
            }
            match history.open_partition(state_id, limits) {
                Ok(partition) => {
                    history
                        .partitions
                        .write()
                        .insert(state_id.clone(), partition);
                    report.loaded += 1;
                }
                Err(error) => report
                    .corrupt
                    .push((history.partition_path(state_id), error.to_string())),
            }
        }
        (history, report)
    }

    pub fn set_limits(&self, limits: BTreeMap<String, StateHistoryConfig>) {
        *self.limits.write() = limits;
    }

    pub fn cleanup_orphans(&self, states: &BTreeMap<String, StateHistoryConfig>) -> Vec<PathBuf> {
        crate::history::cleanup_orphan_directories(&self.root, states, "state")
    }

    /// Removes `<things_root>/<id>` directories not present in `thing_ids`.
    pub fn cleanup_thing_orphans(&self, thing_ids: &BTreeSet<String>) -> Vec<PathBuf> {
        let mut removed = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.things_root) else {
            return removed;
        };
        for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
            if !path.is_dir() {
                continue;
            }
            let Some(id) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if thing_ids.contains(id) {
                continue;
            }
            match std::fs::remove_dir_all(&path) {
                Ok(()) => removed.push(path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => crate::logging::warn!(
                    path = %path.display(),
                    error = %error,
                    "unable to remove orphan thing history directory"
                ),
            }
        }
        removed
    }

    fn partition_path(&self, state_id: &str) -> PathBuf {
        match state_id.strip_prefix("things/") {
            Some(thing_id) => self.things_root.join(thing_id),
            None => self.root.join(state_id),
        }
    }

    pub fn append(&self, record: &StateRecord) -> Result<(), HistoryError> {
        // Keep the closed guard for the whole write. Shutdown sets it before
        // flushing, so an in-flight record cannot pass the check and then
        // recreate a removed partition or write after close.
        let closed = self.closed.read();
        if *closed {
            return Ok(());
        }
        if self.purging.read().contains(&record.state_id) {
            return Ok(());
        }
        // Do not hold the limits read guard across the append or retention
        // rewrite. `set_limits` runs from an API request and must not wait for
        // disk work in progress.
        let Some(limits) = self.limits.read().get(&record.state_id).cloned() else {
            return Ok(());
        };
        if limits.max_rows == 0 || limits.max_size.as_bytes() == 0 {
            return Ok(());
        }
        let partition = match self.partition(&record.state_id, &limits) {
            Ok(partition) => partition,
            Err(HistoryError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        };
        let body = encode_record(record)?;
        let time = record.time.timestamp_nanos_opt().ok_or_else(|| {
            HistoryError::Corrupt("state record time is out of range".to_string())
        })?;
        partition.append(&body, time)?;
        if Self::over_limit(&partition, &limits) {
            let target_rows = (u64::from(limits.max_rows) * 9 / 10).max(1);
            let target_bytes = (limits.max_size.as_bytes().saturating_mul(9) / 10).max(1);
            if partition.prune_exact(Some(target_bytes), Some(target_rows))? {
                let before = partition
                    .oldest_retained_time()
                    .and_then(timestamp)
                    .unwrap_or_else(Utc::now);
                self.trim.lock().push(StateTrim {
                    state_id: record.state_id.clone(),
                    before,
                    store_total: partition.rows(),
                });
            }
        }
        Ok(())
    }

    pub async fn append_many_async(
        self: &Arc<Self>,
        records: Arc<[StateRecord]>,
    ) -> Result<(), HistoryError> {
        let history = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut first_error = None;
            for record in records.iter() {
                if let Err(error) = history.append(record) {
                    first_error.get_or_insert(error);
                }
            }
            first_error.map_or(Ok(()), Err)
        })
        .await
        .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    pub fn list(
        &self,
        params: &StatesLogParams,
        filter: &StateRecordFilter,
    ) -> Result<StateLogPage, HistoryError> {
        self.list_with_limit(params, filter, page_limit(params.limit))
    }

    fn list_with_limit(
        &self,
        params: &StatesLogParams,
        filter: &StateRecordFilter,
        limit: usize,
    ) -> Result<StateLogPage, HistoryError> {
        let from = params.from;
        let until = params.until;
        let from_nanos = from.and_then(|time| time.timestamp_nanos_opt());
        let until_nanos = until.and_then(|time| time.timestamp_nanos_opt());
        let state_id = params.state_id.as_str();
        let mut records = Vec::new();
        let Some(partition) = self.partition_for_query(state_id)? else {
            return Ok(StateLogPage::default());
        };
        let mut seen = HashSet::new();
        for meta in partition.segment_metas() {
            partition.for_each_record_in(&meta, from_nanos, until_nanos, |_, body| {
                let record = decode_record(state_id, body)?;
                if seen.insert(record.id) && filter.matches(&record) {
                    records.push(record);
                }
                Ok(true)
            })?;
        }
        let ascending = records.windows(2).all(|pair| pair[0].time <= pair[1].time);
        let window = if ascending {
            // A single collector log is appended in ascending time order.
            window_sorted_by_time(records, params.order, params.offset, limit)
        } else {
            window_by_time(records, params.order, params.offset, limit, |record| {
                record.time
            })
        };
        Ok(StateLogPage {
            records: window.items,
            total: window.total,
        })
    }

    /// Locates one record by ID in the requested order and time bounds.
    pub fn find_record(
        &self,
        id: Uuid,
        params: &StatesLogParams,
        filter: &StateRecordFilter,
    ) -> Result<StateRecordFind, HistoryError> {
        // Search the whole filtered log. The record may be far outside the
        // newest page, and the returned index must be relative to every match.
        let mut all = params.clone();
        all.offset = 0;
        all.limit = None;
        let page = self.list_with_limit(&all, filter, usize::MAX)?;
        let index = page.records.iter().position(|record| record.id == id);
        Ok(StateRecordFind {
            record: index.map(|index| page.records[index].clone()),
            index: index.map(|index| index as u64),
            total: page.total,
        })
    }

    pub fn take_trims(&self) -> Vec<StateTrim> {
        std::mem::take(&mut *self.trim.lock())
    }

    /// Deletes a removed state's partition and its retention limits.
    pub fn remove(&self, state_id: &str) -> Result<(), HistoryError> {
        self.limits.write().remove(state_id);
        self.purge(state_id)
    }

    /// Deletes a state's partition while keeping its configured limits.
    pub fn purge(&self, state_id: &str) -> Result<(), HistoryError> {
        let partition = {
            let mut partitions = self.partitions.write();
            self.purging.write().insert(state_id.to_string());
            let partition = partitions.remove(state_id);
            drop(partitions);
            partition
        };
        let result = match partition {
            Some(partition) => partition.delete(),
            None => {
                let path = self.partition_path(state_id);
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(HistoryError::Io(error)),
                }
            }
        };
        self.purging.write().remove(state_id);
        result
    }

    /// Deletes log segment/index files for a collector while preserving its
    /// directory and latest snapshot (used by `things.purgeLog`).
    pub fn purge_log_only(&self, state_id: &str) -> Result<(), HistoryError> {
        let partition = {
            let mut partitions = self.partitions.write();
            self.purging.write().insert(state_id.to_string());
            partitions.remove(state_id)
        };
        let result = match partition {
            Some(partition) => partition.delete_segment_files(),
            None => remove_segment_files(&self.partition_path(state_id)),
        };
        self.purging.write().remove(state_id);
        result
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        // Clone the partition handles so a slow fsync does not hold the map
        // lock against a state that is creating its partition.
        let partitions: Vec<Arc<Partition>> = self.partitions.read().values().cloned().collect();
        for partition in partitions {
            partition.flush()?;
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        *self.closed.write() = true;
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
        if self.purging.read().contains(state_id) {
            return Err(HistoryError::Closed);
        }
        let partition = self.open_partition(state_id, limits)?;
        partitions.insert(state_id.to_string(), partition.clone());
        Ok(partition)
    }

    fn partition_if_exists(&self, state_id: &str) -> Option<Arc<Partition>> {
        self.partitions.read().get(state_id).cloned()
    }

    /// Returns an already-open partition or opens an existing on-disk
    /// partition for a collector added after startup. Never creates a new
    /// directory or segment for an unknown or disabled collector.
    fn partition_for_query(&self, state_id: &str) -> Result<Option<Arc<Partition>>, HistoryError> {
        if let Some(partition) = self.partition_if_exists(state_id) {
            return Ok(Some(partition));
        }
        let Some(limits) = self.limits.read().get(state_id).cloned() else {
            return Ok(None);
        };
        if limits.max_rows == 0
            || limits.max_size.as_bytes() == 0
            || *self.closed.read()
            || !self.partition_path(state_id).is_dir()
        {
            return Ok(None);
        }
        match self.partition(state_id, &limits) {
            Ok(partition) => Ok(Some(partition)),
            Err(HistoryError::Closed) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn open_partition(
        &self,
        state_id: &str,
        limits: &StateHistoryConfig,
    ) -> Result<Arc<Partition>, HistoryError> {
        let configured_segment_size = if state_id.starts_with("things/") {
            self.things_segment_size
        } else {
            self.segment_size
        };
        let segment_size = configured_segment_size.min(limits.max_size.as_bytes().max(1));
        Partition::open(
            &self.partition_path(state_id),
            SegmentKind::States,
            segment_size,
            self.file_mode,
            self.on_corrupt,
        )
        .map(Arc::new)
    }

    fn over_limit(partition: &Partition, limits: &StateHistoryConfig) -> bool {
        let (rows, bytes) = partition.stats();
        rows > u64::from(limits.max_rows) || bytes > limits.max_size.as_bytes()
    }
}

pub(crate) fn encode_record(record: &StateRecord) -> Result<Vec<u8>, HistoryError> {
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

pub(crate) fn decode_record(state_id: &str, body: &[u8]) -> Result<StateRecord, HistoryError> {
    let mut cursor = Cursor::new(body);
    decode_record_from(&mut cursor, state_id)
}

/// Decodes one record body from a cursor positioned at its start. Used by both
/// history segments and sequential `latest.bin` snapshots.
pub(crate) fn decode_record_from(
    cursor: &mut Cursor<&[u8]>,
    state_id: &str,
) -> Result<StateRecord, HistoryError> {
    let time = read_i64(cursor)?;
    let mut uuid = [0_u8; 16];
    std::io::Read::read_exact(cursor, &mut uuid)?;
    let target_id = read_string(cursor)?;
    let probe_id = read_string(cursor)?;
    let device = read_string(cursor)?;
    let service = read_service(cursor)?;
    let source = StateSource::from_code(read_u8(cursor)?)
        .ok_or_else(|| HistoryError::Corrupt("invalid state source code".to_string()))?;
    let message_id = match read_u8(cursor)? {
        0 => None,
        1 => {
            let mut uuid = [0_u8; 16];
            std::io::Read::read_exact(cursor, &mut uuid)?;
            Some(Uuid::from_bytes(uuid))
        }
        _ => {
            return Err(HistoryError::Corrupt(
                "invalid state message-id marker".to_string(),
            ));
        }
    };
    let length = read_u32(cursor)? as usize;
    let remaining = cursor
        .get_ref()
        .len()
        .saturating_sub(cursor.position() as usize);
    if length > remaining {
        return Err(HistoryError::Corrupt(
            "state record payload is truncated".to_string(),
        ));
    }
    let mut payload = vec![0_u8; length];
    std::io::Read::read_exact(cursor, &mut payload)?;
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
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => write_service_key(data, *protocol, *transport, entry),
        ServiceRef::Alias { alias } => {
            // Catalogs store canonical numeric keys. Reject alias forms rather
            // than silently writing a non-resolvable history row.
            Err(HistoryError::Corrupt(format!(
                "state history cannot store alias service '{alias}'"
            )))
        }
    }
}

fn read_service(cursor: &mut Cursor<&[u8]>) -> Result<ServiceRef, HistoryError> {
    read_service_key(cursor).map(ServiceRef::from)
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
            service: ServiceRef::Key {
                protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
                transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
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

        let result = history
            .list(
                &StatesLogParams {
                    state_id: id.clone(),
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert_eq!(result.records.len(), 2);

        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
        let _ = limits;
    }

    #[test]
    fn offset_windows_report_the_matching_total() {
        let (history, root, _limits, id) = history("offset", 1_000);
        let base = Utc::now();
        for index in 0..120 {
            history
                .append(&record(
                    &id,
                    base + TimeDelta::milliseconds(index),
                    &(index + 1).to_string(),
                ))
                .unwrap();
        }
        let newest = history
            .list(
                &StatesLogParams {
                    state_id: id.clone(),
                    limit: Some(50),
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert_eq!(newest.total, 120);
        assert_eq!(newest.records.len(), 50);
        assert_eq!(newest.records[0].device, "120");

        let oldest = history
            .list(
                &StatesLogParams {
                    state_id: id.clone(),
                    order: MessageOrder::OldestFirst,
                    offset: 100,
                    limit: Some(50),
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert_eq!(oldest.total, 120);
        assert_eq!(oldest.records.len(), 20);
        assert_eq!(oldest.records[0].device, "101");

        let recent = history
            .list(
                &StatesLogParams {
                    state_id: id.clone(),
                    from: Some(base + TimeDelta::milliseconds(100)),
                    limit: Some(500),
                    ..StatesLogParams::default()
                },
                &StateRecordFilter::default(),
            )
            .unwrap();
        assert_eq!(recent.total, 20);
        assert!(
            recent
                .records
                .iter()
                .all(|record| record.time >= base + TimeDelta::milliseconds(100))
        );

        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn find_record_searches_past_the_first_page() {
        let (history, root, _limits, id) = history("find", 1_000);
        let base = Utc::now();
        let first = record(&id, base, "5");
        history.append(&first).unwrap();
        for index in 1..150 {
            history
                .append(&record(
                    &id,
                    base + TimeDelta::seconds(index),
                    &(index + 1).to_string(),
                ))
                .unwrap();
        }

        let params = StatesLogParams {
            state_id: id.clone(),
            ..StatesLogParams::default()
        };
        let found = history
            .find_record(first.id, &params, &StateRecordFilter::default())
            .unwrap();
        assert_eq!(found.index, Some(149));
        assert_eq!(found.record.expect("record").id, first.id);
        assert_eq!(found.total, 150);

        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn list_filters_by_one_or_more_devices() {
        let (history, root, _limits, id) = history("devices", 100);
        let base = Utc::now();
        for (index, device) in ["5", "6", "5", "7"].into_iter().enumerate() {
            history
                .append(&record(
                    &id,
                    base + TimeDelta::seconds(index as i64),
                    device,
                ))
                .unwrap();
        }

        let params = StatesLogParams {
            state_id: id.clone(),
            devices: vec!["5".to_string(), "6".to_string()],
            limit: Some(100),
            ..StatesLogParams::default()
        };
        let result = history
            .list(
                &params,
                &StateRecordFilter {
                    devices: params.devices.clone(),
                    ..StateRecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(result.total, 3);
        assert!(
            result
                .records
                .iter()
                .all(|record| record.device == "5" || record.device == "6")
        );

        let params = StatesLogParams {
            state_id: id.clone(),
            devices: vec!["6".to_string()],
            ..StatesLogParams::default()
        };
        let result = history
            .list(
                &params,
                &StateRecordFilter {
                    devices: params.devices.clone(),
                    ..StateRecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.records[0].device, "6");

        history.remove(&id).unwrap();
        let _ = std::fs::remove_dir_all(root);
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
                    state_id: id.clone(),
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
    #[test]
    fn list_opens_an_existing_partition_added_after_startup() {
        let root = std::env::temp_dir().join(format!("hodeco-states-late-{}", Uuid::new_v4()));
        let limits = config(100);
        let (writer, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &BTreeMap::from([("late".to_string(), limits.clone())]),
        );
        assert!(report.corrupt.is_empty());
        writer.append(&record("late", Utc::now(), "5")).unwrap();
        writer.shutdown();

        let (history, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &BTreeMap::new(),
        );
        assert!(report.corrupt.is_empty());
        let params = StatesLogParams {
            state_id: "late".to_string(),
            ..StatesLogParams::default()
        };
        assert!(
            history
                .list(&params, &StateRecordFilter::default())
                .unwrap()
                .records
                .is_empty()
        );
        history.set_limits(BTreeMap::from([("late".to_string(), limits)]));
        let page = history
            .list(&params, &StateRecordFilter::default())
            .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].device, "5");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn purge_log_only_keeps_latest_and_reopens_log() {
        let root = std::env::temp_dir().join(format!("hodeco-states-purge-{}", Uuid::new_v4()));
        let limits = config(100);
        let (history, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &BTreeMap::from([("thing".to_string(), limits.clone())]),
        );
        assert!(report.corrupt.is_empty());
        history.append(&record("thing", Utc::now(), "5")).unwrap();
        let dir = root.join("thing");
        std::fs::write(dir.join("latest.bin"), b"latest").unwrap();
        let params = StatesLogParams {
            state_id: "thing".to_string(),
            ..StatesLogParams::default()
        };
        assert_eq!(
            history
                .list(&params, &StateRecordFilter::default())
                .unwrap()
                .records
                .len(),
            1
        );

        history.purge_log_only("thing").unwrap();
        assert_eq!(std::fs::read(dir.join("latest.bin")).unwrap(), b"latest");
        assert!(
            history
                .list(&params, &StateRecordFilter::default())
                .unwrap()
                .records
                .is_empty()
        );

        history.append(&record("thing", Utc::now(), "6")).unwrap();
        let page = history
            .list(&params, &StateRecordFilter::default())
            .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].device, "6");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn zero_history_limits_disable_logging() {
        let root = std::env::temp_dir().join(format!("hodeco-states-zero-{}", Uuid::new_v4()));
        let limits = BTreeMap::from([
            (
                "disabled-size".to_string(),
                StateHistoryConfig {
                    max_size: Size::from_bytes(0),
                    max_rows: 100,
                },
            ),
            (
                "disabled-rows".to_string(),
                StateHistoryConfig {
                    max_size: Size::from_bytes(1024 * 1024),
                    max_rows: 0,
                },
            ),
        ]);
        let (history, report) = StateHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &limits,
        );
        assert!(report.corrupt.is_empty());
        for id in ["disabled-size", "disabled-rows"] {
            history.append(&record(id, Utc::now(), "5")).unwrap();
            assert!(!root.join(id).exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
