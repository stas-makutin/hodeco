//! Message history: terminal-only records, pending map, queries, and trim.

use crate::history::HistoryError;
use crate::history::bitset::RowBitset;
use crate::history::format::SegmentKind;
use crate::history::partition::Partition;
use crate::history::wire::{timestamp, write_service_key};
use crate::messages::store::{MessageFilter, MessageFind, MessageWindow, StoreEvent};
use crate::paging::window_by_time;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::config::MessageHistoryConfig;
use hodeco_contract::domain::{Message, MessageOrder, MessageState, ServiceKey};
use hodeco_contract::utils::FileMode;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct MessageTrim {
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

struct ScannedMessages {
    messages: Vec<Message>,
    /// Matching rows inside the requested timestamp bounds.
    total: u64,
    /// Matching rows older than the lower timestamp bound.
    before: u64,
    store_total: u64,
}

pub struct MessageHistory {
    partition: Partition,
    pending: Mutex<HashMap<Uuid, StoredPending>>,
    filter_cache: Mutex<FilterCacheSet>,
    /// Incremented whenever retention removes leading rows and shifts every
    /// relative row index. Cached filter bitsets from an older generation are
    /// discarded instead of being extended at the wrong offsets.
    generation: AtomicU64,
    history_size: u64,
    pending_timeout: std::time::Duration,
    trim: Mutex<Option<MessageTrim>>,
    closed: RwLock<bool>,
}

struct FilterCache {
    filter: MessageFilter,
    bits: Arc<RowBitset>,
    rows: u64,
    generation: u64,
}

const FILTER_CACHE_ENTRIES: usize = 4;
/// Above this many unwritten rows, list and find fall back to the exact scan
/// instead of merging the tail into every query.
const MAX_OVERLAY_ROWS: usize = 4_096;

#[derive(Default)]
struct FilterCacheSet {
    entries: Vec<FilterCache>,
}

#[derive(Clone)]
struct StoredPending {
    key: ServiceKey,
    message: Message,
}

impl MessageHistory {
    pub fn open(
        config: &MessageHistoryConfig,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
    ) -> Result<Self, HistoryError> {
        let partition = Partition::open(
            &config.dir,
            SegmentKind::Messages,
            config
                .segment_size
                .as_bytes()
                .max(1)
                .min(config.history_size.as_bytes().max(1)),
            file_mode,
            on_corrupt,
        )?;
        Ok(Self {
            partition,
            pending: Mutex::new(HashMap::new()),
            filter_cache: Mutex::new(FilterCacheSet::default()),
            generation: AtomicU64::new(0),
            history_size: config.history_size.as_bytes(),
            pending_timeout: config.pending_timeout.as_std(),
            trim: Mutex::new(None),
            closed: RwLock::new(false),
        })
    }

    pub fn append(&self, event: &StoreEvent) -> Result<(), HistoryError> {
        let closed = self.closed.read();
        if *closed {
            return Ok(());
        }
        match event {
            StoreEvent::New { key, message } => {
                if message.state == MessageState::OutgoingPending {
                    self.pending.lock().insert(
                        message.id,
                        StoredPending {
                            key: key.clone(),
                            message: message.clone(),
                        },
                    );
                } else {
                    self.append_message(key, message)?;
                }
            }
            StoreEvent::StateChanged { key, message } => {
                if message.state == MessageState::OutgoingPending {
                    self.pending.lock().insert(
                        message.id,
                        StoredPending {
                            key: key.clone(),
                            message: message.clone(),
                        },
                    );
                } else {
                    // Keep the guard in its own scope: append_message() can
                    // prune segments and re-lock the pending map for the total.
                    let pending = self.pending.lock().remove(&message.id);
                    if let Some(pending) = pending {
                        // First terminal transition wins. Later state changes
                        // only update the live hot store.
                        if let Err(error) = self.append_message(key, message) {
                            self.pending.lock().insert(message.id, pending);
                            return Err(error);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn on_rows_removed(&self) {
        // Relative row numbers shift when a leading segment is pruned. Bump
        // the generation before clearing so an in-flight scan cannot install
        // bits from the previous row numbering.
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.filter_cache.lock().entries.clear();
    }

    fn append_message(&self, key: &ServiceKey, message: &Message) -> Result<(), HistoryError> {
        let body = encode_message(key, message)?;
        let time = message
            .time
            .timestamp_nanos_opt()
            .ok_or_else(|| HistoryError::Corrupt("message time is out of range".to_string()))?;
        self.partition.append(&body, time)?;
        self.append_to_filter_cache(key, message);
        if !self
            .partition
            .needs_segment_prune(Some(self.history_size), None)
        {
            return Ok(());
        }
        let removed_rows = self
            .partition
            .prune_segments(Some(self.history_size), None)?;
        if removed_rows > 0 {
            self.on_rows_removed();
            let before = self
                .partition
                .oldest_retained_time()
                .and_then(timestamp)
                .unwrap_or_else(Utc::now);
            let total = self.store_total();
            *self.trim.lock() = Some(MessageTrim {
                before,
                store_total: total,
            });
        }
        Ok(())
    }

    fn append_to_filter_cache(&self, key: &ServiceKey, message: &Message) {
        let rows = self.partition.rows();
        let generation = self.generation.load(Ordering::Acquire);
        let mut cache = self.filter_cache.lock();
        cache.entries.retain_mut(|entry| {
            if entry.generation != generation {
                return false;
            }
            if entry.rows == rows {
                return true;
            }
            if entry.rows.saturating_add(1) != rows {
                return false;
            }
            let matches = entry.filter.matches_metadata(key, message);
            Arc::make_mut(&mut entry.bits).push(matches);
            entry.rows = rows;
            true
        });
    }

    fn filter_bitset(&self, filter: &MessageFilter) -> Result<Arc<RowBitset>, HistoryError> {
        self.filter_bitset_with_retry(filter, 3)
    }

    fn filter_bitset_with_retry(
        &self,
        filter: &MessageFilter,
        retries: u8,
    ) -> Result<Arc<RowBitset>, HistoryError> {
        let generation = self.generation.load(Ordering::Acquire);
        let rows = self.partition.rows();
        if let Some(bits) = self.extend_filter_cache(filter, generation, rows)? {
            return Ok(bits);
        }

        let snapshot_rows = rows;
        let mut bits = RowBitset::with_capacity(snapshot_rows);
        let mut seen = 0_u64;
        for meta in self.partition.segment_metas() {
            if seen >= snapshot_rows {
                break;
            }
            self.partition
                .for_each_record_in(&meta, None, None, |_, body| {
                    if seen >= snapshot_rows {
                        return Ok(false);
                    }
                    let meta = decode_message_meta(body)?;
                    bits.push(filter.matches_parts(
                        meta.protocol,
                        meta.transport,
                        meta.entry,
                        meta.state,
                        meta.payload,
                    ));
                    seen += 1;
                    Ok(true)
                })?;
        }
        // Rows appended while the scan was running are appended to the cache
        // under the cache lock before the entry becomes visible.
        let current_rows = self.partition.rows();
        if seen < current_rows {
            let tail = self
                .partition
                .read_window_rows(seen, (current_rows - seen) as usize)?;
            for (_, body) in tail {
                let meta = decode_message_meta(&body)?;
                bits.push(filter.matches_parts(
                    meta.protocol,
                    meta.transport,
                    meta.entry,
                    meta.state,
                    meta.payload,
                ));
            }
        }
        if self.generation.load(Ordering::Acquire) != generation {
            // Retention shifted the row numbering during the scan. Rebuild
            // against the new numbering instead of caching stale bits.
            if retries > 0 {
                return self.filter_bitset_with_retry(filter, retries - 1);
            }
            return Ok(Arc::new(bits));
        }
        if current_rows < seen || bits.len() != current_rows {
            return Ok(Arc::new(bits));
        }
        let bits = Arc::new(bits);
        {
            let mut cache = self.filter_cache.lock();
            if self.generation.load(Ordering::Acquire) != generation {
                return Ok(bits);
            }
            cache.entries.retain(|entry| entry.filter != *filter);
            cache.entries.insert(
                0,
                FilterCache {
                    filter: filter.clone(),
                    bits: bits.clone(),
                    rows: current_rows,
                    generation,
                },
            );
            cache.entries.truncate(FILTER_CACHE_ENTRIES);
        }
        Ok(bits)
    }

    fn extend_filter_cache(
        &self,
        filter: &MessageFilter,
        generation: u64,
        rows: u64,
    ) -> Result<Option<Arc<RowBitset>>, HistoryError> {
        let entry = {
            let mut cache = self.filter_cache.lock();
            let position = cache
                .entries
                .iter()
                .position(|entry| entry.filter == *filter);
            position.map(|position| cache.entries.remove(position))
        };
        let Some(mut entry) = entry else {
            return Ok(None);
        };
        if entry.generation != generation || entry.rows > rows {
            return Ok(None);
        }
        if entry.rows < rows {
            // The tail read happens outside the cache lock; an in-flight append
            // or retention pass can invalidate the entry while it runs.
            let tail = self
                .partition
                .read_window_rows(entry.rows, (rows - entry.rows) as usize)?;
            if self.generation.load(Ordering::Acquire) != generation {
                return Ok(None);
            }
            for (_, body) in tail {
                let meta = decode_message_meta(&body)?;
                Arc::make_mut(&mut entry.bits).push(filter.matches_parts(
                    meta.protocol,
                    meta.transport,
                    meta.entry,
                    meta.state,
                    meta.payload,
                ));
            }
            entry.rows = rows;
        }
        if entry.bits.len() != rows {
            return Ok(None);
        }
        let bits = entry.bits.clone();
        let mut cache = self.filter_cache.lock();
        if self.generation.load(Ordering::Acquire) != generation {
            return Ok(None);
        }
        cache.entries.retain(|cached| cached.filter != *filter);
        cache.entries.insert(0, entry);
        cache.entries.truncate(FILTER_CACHE_ENTRIES);
        Ok(Some(bits))
    }

    pub fn expire_pending(
        &self,
        now: DateTime<Utc>,
        live_state: impl Fn(Uuid) -> Option<MessageState>,
    ) -> Result<(), HistoryError> {
        let timeout =
            TimeDelta::from_std(self.pending_timeout).unwrap_or_else(|_| TimeDelta::zero());
        let expired: Vec<StoredPending> = {
            let mut pending = self.pending.lock();
            let ids: Vec<Uuid> = pending
                .iter()
                .filter_map(|(id, entry)| {
                    if now - entry.message.time < timeout {
                        return None;
                    }
                    // A terminal transition already queued in the live store
                    // must not be replaced by a timeout record.
                    let terminal =
                        live_state(*id).is_some_and(|state| state != MessageState::OutgoingPending);
                    (!terminal).then_some(*id)
                })
                .collect();
            ids.into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect()
        };
        for mut entry in expired {
            entry.message.state = MessageState::OutgoingTimedOut;
            entry.message.time = self.next_finalize_time(now);
            let id = entry.message.id;
            if let Err(error) = self.append_message(&entry.key, &entry.message) {
                self.pending.lock().insert(id, entry);
                return Err(error);
            }
        }
        Ok(())
    }

    fn next_finalize_time(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let latest = self.partition.latest_time();
        let nanos = now.timestamp_nanos_opt().unwrap_or(i64::MAX);
        let nanos = match latest {
            Some(latest) if nanos <= latest => latest.saturating_add(1),
            _ => nanos,
        };
        timestamp(nanos).unwrap_or(now)
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        self.partition.flush()
    }

    pub fn shutdown(&self) -> Result<(), HistoryError> {
        *self.closed.write() = true;
        let pending: Vec<StoredPending> = self
            .pending
            .lock()
            .drain()
            .map(|(_, value)| value)
            .collect();
        let now = Utc::now();
        let mut first_error = None;
        for mut entry in pending {
            entry.message.state = MessageState::OutgoingTimedOut;
            entry.message.time = self.next_finalize_time(now);
            if let Err(error) = self.append_message(&entry.key, &entry.message) {
                first_error.get_or_insert(error);
            }
        }
        if let Err(error) = self.partition.flush() {
            first_error.get_or_insert(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    pub fn take_trim(&self) -> Option<MessageTrim> {
        self.trim.lock().take()
    }

    /// Newest timestamp currently retained on disk.
    pub fn latest_time(&self) -> Option<DateTime<Utc>> {
        self.partition.latest_time().and_then(timestamp)
    }

    fn store_total(&self) -> u64 {
        self.partition.rows() + self.pending.lock().len() as u64
    }

    /// Test-only convenience: lists a window with no live-store overlay.
    #[cfg(test)]
    pub fn list(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        filter: &MessageFilter,
    ) -> Result<MessageWindow, HistoryError> {
        self.list_window(from, until, order, limit, 0, filter, &[])
    }

    /// Fetches a filtered window in `order` and reports the matching total.
    /// `ids` restrict the returned rows but not the reported total.
    #[allow(clippy::too_many_arguments)]
    pub fn list_window(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        offset: u64,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessageWindow, HistoryError> {
        if filter.ids.is_empty() {
            return self.fast_list_window(from, until, order, limit, offset, filter, hot);
        }
        if from.is_none() && until.is_none() {
            return self.id_list_window(order, limit, offset, filter, hot);
        }
        self.scan_list_window(from, until, order, limit, offset, filter, hot)
    }

    #[allow(clippy::too_many_arguments)]
    fn scan_list_window(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        offset: u64,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessageWindow, HistoryError> {
        let scanned = self.scan_matching(from, until, filter, hot)?;
        let window = window_by_time(scanned.messages, order, offset, limit, |message| {
            message.time
        });
        Ok(MessageWindow {
            messages: window.items,
            total: scanned.total,
            position: scanned.before + window.position,
            store_total: scanned.store_total,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fast_list_window(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        offset: u64,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessageWindow, HistoryError> {
        let limit = limit.max(1) as u64;
        let (overlay, hot_extra) = self.overlay_rows(filter, hot);
        if overlay.len() > MAX_OVERLAY_ROWS {
            // A large unwritten tail is not worth merging in memory; the
            // materialized path is exact and this should be rare.
            return self.scan_list_window(from, until, order, limit as usize, offset, filter, hot);
        }
        let bits = if filter.is_empty() {
            None
        } else {
            Some(self.filter_bitset(filter)?)
        };
        let current_rows = self.partition.rows();
        if bits.as_ref().is_some_and(|bits| bits.len() != current_rows) {
            // A trim raced the scan. The fully materialized fallback keeps the
            // response coherent; the cache will be rebuilt next time.
            return self.scan_list_window(from, until, order, limit as usize, offset, filter, hot);
        }
        let history_before = match from {
            Some(from) => self.history_lower_bound(bits.as_deref(), from)?,
            None => 0,
        };
        let history_end = match until {
            Some(until) => self.history_lower_bound(bits.as_deref(), until)?,
            None => self.history_count(bits.as_deref()),
        };
        let overlay_before = from.map_or(0, |from| {
            overlay.partition_point(|message| message.time < from)
        });
        let overlay_end = until.map_or(overlay.len(), |until| {
            overlay.partition_point(|message| message.time < until)
        });
        let history_start = history_before.min(history_end);
        let overlay_start = overlay_before.min(overlay_end);
        let history_total = history_end.saturating_sub(history_start);
        let overlay_total = (overlay_end.saturating_sub(overlay_start)) as u64;
        let total = history_total.saturating_add(overlay_total);
        let global_base = history_before.saturating_add(overlay_before as u64);
        let store_total = current_rows
            .saturating_add(self.pending.lock().len() as u64)
            .saturating_add(hot_extra);

        let (start, end) = match order {
            MessageOrder::OldestFirst => {
                let start = offset.min(total);
                (start, start.saturating_add(limit).min(total))
            }
            MessageOrder::NewestFirst => {
                let start = total.saturating_sub(offset.saturating_add(limit));
                (start, total.saturating_sub(offset))
            }
        };
        let count = end.saturating_sub(start);
        if count == 0 {
            return Ok(MessageWindow {
                messages: Vec::new(),
                total,
                position: global_base.saturating_add(start),
                store_total,
            });
        }

        let local_overlay = &overlay[overlay_start..overlay_end];
        let overlay_len = local_overlay.len() as u64;
        let h_start = start.saturating_sub(overlay_len);
        let h_end = end.saturating_add(overlay_len).min(history_total);
        let history_count = h_end.saturating_sub(h_start);
        let history_messages = self.history_window_messages(
            history_start.saturating_add(h_start),
            usize::try_from(history_count).unwrap_or(usize::MAX),
            bits.as_deref(),
        )?;
        let h_time_start = history_messages.first().map(|message| message.time);
        let overlay_before = if h_start == 0 {
            0
        } else {
            h_time_start.map_or(0, |time| {
                local_overlay.partition_point(|message| message.time < time)
            })
        };
        let first_full = if h_start == 0 {
            0
        } else {
            h_start.saturating_add(overlay_before as u64)
        };
        let skip = usize::try_from(start.saturating_sub(first_full)).unwrap_or(usize::MAX);
        let local_overlay = if h_start == 0 {
            local_overlay
        } else {
            &local_overlay[overlay_before.min(local_overlay.len())..]
        };
        let take = usize::try_from(count).unwrap_or(usize::MAX);
        let mut messages = merge_messages(history_messages, local_overlay, skip, take);
        if order == MessageOrder::NewestFirst {
            messages.reverse();
        }
        Ok(MessageWindow {
            messages,
            total,
            position: global_base.saturating_add(start),
            store_total,
        })
    }

    fn history_window_messages(
        &self,
        start: u64,
        count: usize,
        bits: Option<&RowBitset>,
    ) -> Result<Vec<Message>, HistoryError> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut messages = Vec::with_capacity(count);
        if let Some(bits) = bits {
            let mut rows = Vec::with_capacity(count);
            bits.select_into(start, count, &mut rows);
            for (_, body) in self.partition.read_selected_rows(&rows)? {
                let (_, message) = decode_message(&body)?;
                messages.push(message);
            }
        } else {
            for (_, body) in self.partition.read_window_rows(start, count)? {
                let (_, message) = decode_message(&body)?;
                messages.push(message);
            }
        }
        Ok(messages)
    }

    fn history_count(&self, bits: Option<&RowBitset>) -> u64 {
        bits.map_or_else(|| self.partition.rows(), RowBitset::count)
    }

    fn history_time_at(
        &self,
        bits: Option<&RowBitset>,
        index: u64,
    ) -> Result<DateTime<Utc>, HistoryError> {
        let row = match bits {
            Some(bits) => bits
                .select(index)
                .ok_or_else(|| HistoryError::Corrupt("filtered row is missing".to_string()))?,
            None => index,
        };
        let records = self.partition.read_window_rows(row, 1)?;
        let (_, body) = records
            .into_iter()
            .next()
            .ok_or_else(|| HistoryError::Corrupt("history row is missing".to_string()))?;
        Ok(decode_message_meta(&body)?.time)
    }

    fn history_message_at(
        &self,
        bits: Option<&RowBitset>,
        index: u64,
    ) -> Result<Option<Message>, HistoryError> {
        let row = match bits {
            Some(bits) => match bits.select(index) {
                Some(row) => row,
                None => return Ok(None),
            },
            None => index,
        };
        let Some((_, body)) = self.partition.read_window_rows(row, 1)?.into_iter().next() else {
            return Ok(None);
        };
        let (_, message) = decode_message(&body)?;
        Ok(Some(message))
    }

    fn history_lower_bound(
        &self,
        bits: Option<&RowBitset>,
        time: DateTime<Utc>,
    ) -> Result<u64, HistoryError> {
        let mut low = 0_u64;
        let mut high = self.history_count(bits);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.history_time_at(bits, mid)? < time {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok(low)
    }

    fn history_upper_bound(
        &self,
        bits: Option<&RowBitset>,
        time: DateTime<Utc>,
    ) -> Result<u64, HistoryError> {
        let mut low = 0_u64;
        let mut high = self.history_count(bits);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.history_time_at(bits, mid)? <= time {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok(low)
    }

    fn id_list_window(
        &self,
        order: MessageOrder,
        limit: usize,
        offset: u64,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessageWindow, HistoryError> {
        let limit = limit.max(1);
        let mut base = filter.clone();
        base.ids.clear();
        let history_rows = self.partition.rows();
        let history_total = if base.is_empty() {
            history_rows
        } else {
            let bits = self.filter_bitset(&base)?;
            let current_rows = self.partition.rows();
            if bits.len() != current_rows {
                return self.scan_list_window(None, None, order, limit, offset, filter, hot);
            }
            bits.count()
        };
        let (overlay, hot_extra) = self.overlay_rows(&base, hot);
        let total = history_total.saturating_add(overlay.len() as u64);
        let store_total = self
            .partition
            .rows()
            .saturating_add(self.pending.lock().len() as u64)
            .saturating_add(hot_extra);

        let mut messages = Vec::new();
        let mut seen = HashSet::new();
        for message in overlay {
            if filter.ids.contains(&message.id) && seen.insert(message.id) {
                messages.push(message);
            }
        }
        let missing: HashSet<Uuid> = filter
            .ids
            .iter()
            .copied()
            .filter(|id| !seen.contains(id))
            .collect();
        let found = self.get_many(&missing)?;
        for (_, message) in found {
            if let Some(key) = service_key(&message)
                && filter.matches_metadata(&key, &message)
                && seen.insert(message.id)
            {
                messages.push(message);
            }
        }
        messages.sort_by_key(|message| message.time);
        if order == MessageOrder::NewestFirst {
            messages.reverse();
        }
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(messages.len());
        let end = start.saturating_add(limit).min(messages.len());
        let position = match order {
            MessageOrder::OldestFirst => start as u64,
            MessageOrder::NewestFirst => (messages.len() - end) as u64,
        };
        messages.truncate(end);
        messages.drain(..start);
        Ok(MessageWindow {
            messages,
            total,
            position,
            store_total,
        })
    }

    fn overlay_rows(
        &self,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> (Vec<Message>, u64) {
        let (mut rows, mut seen) = {
            let pending = self.pending.lock();
            let seen: HashSet<Uuid> = pending.keys().copied().collect();
            let rows: Vec<Message> = pending
                .values()
                .filter(|entry| filter.matches_metadata(&entry.key, &entry.message))
                .map(|entry| entry.message.clone())
                .collect();
            (rows, seen)
        };
        let history_latest = self.partition.latest_time();
        let mut hot_extra = 0_u64;
        for (key, message) in hot {
            if !seen.insert(message.id) {
                continue;
            }
            if history_latest.is_some_and(|latest| {
                message.time.timestamp_nanos_opt().unwrap_or(i64::MIN) <= latest
            }) {
                continue;
            }
            hot_extra += 1;
            if filter.matches_metadata(key, message) {
                rows.push(message.clone());
            }
        }
        rows.sort_by_key(|message| message.time);
        (rows, hot_extra)
    }

    /// Finds the first matching message in `order` without timestamp bounds and
    /// reports its absolute oldest-first position and the matching total.
    pub fn find(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessageFind, HistoryError> {
        if filter.ids.len() == 1
            && from.is_none()
            && until.is_none()
            && let Some(found) = self.find_single_id(filter, hot)?
        {
            return Ok(found);
        }
        if filter.ids.is_empty()
            && let Some(found) = self.fast_find(from, until, order, filter, hot)?
        {
            return Ok(found);
        }
        // ID-restricted find still reports the position among every metadata
        // match, so scan the metadata filter with the ID restriction removed and
        // select the first allowed ID inside the time bounds.
        let scanned = if filter.ids.is_empty() {
            self.scan_matching(None, None, filter, hot)?
        } else {
            let mut base = filter.clone();
            base.ids.clear();
            self.scan_matching(None, None, &base, hot)?
        };
        let mut messages = scanned.messages;
        messages.sort_by_key(|message| message.time);
        let start = from.map_or(0, |from| {
            messages.partition_point(|message| message.time < from)
        });
        let end = until.map_or(messages.len(), |until| {
            messages.partition_point(|message| message.time < until)
        });
        if start >= end {
            return Ok(MessageFind {
                message: None,
                position: None,
                total: scanned.total,
            });
        }
        let index = match order {
            MessageOrder::OldestFirst => (start..end)
                .find(|index| filter.ids.is_empty() || filter.ids.contains(&messages[*index].id)),
            MessageOrder::NewestFirst => (start..end)
                .rev()
                .find(|index| filter.ids.is_empty() || filter.ids.contains(&messages[*index].id)),
        };
        let Some(index) = index else {
            return Ok(MessageFind {
                message: None,
                position: None,
                total: scanned.total,
            });
        };
        Ok(MessageFind {
            message: Some(messages[index].clone()),
            position: Some(index as u64),
            total: scanned.total,
        })
    }

    /// Exact-ID lookup with no time bounds. The unique ID makes `order`
    /// irrelevant, so the position can be computed from the filtered row index
    /// plus the unwritten overlay instead of scanning every history record.
    fn find_single_id(
        &self,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<Option<MessageFind>, HistoryError> {
        let id = *filter
            .ids
            .iter()
            .next()
            .expect("single-ID lookup requires one ID");
        let mut base = filter.clone();
        base.ids.clear();
        let (overlay, _) = self.overlay_rows(&base, hot);
        let bits = if base.is_empty() {
            None
        } else {
            Some(self.filter_bitset(&base)?)
        };
        let current_rows = self.partition.rows();
        if bits.as_ref().is_some_and(|bits| bits.len() != current_rows) {
            return Ok(None);
        }
        let history_total = self.history_count(bits.as_deref());
        let total = history_total.saturating_add(overlay.len() as u64);
        let no_hit = MessageFind {
            message: None,
            position: None,
            total,
        };

        let message = if let Some((_, message)) = hot.iter().find(|(_, message)| message.id == id) {
            Some(message.clone())
        } else {
            self.get(id)?
        };
        let Some(message) = message else {
            return Ok(Some(no_hit));
        };
        let Some(key) = service_key(&message) else {
            return Ok(Some(no_hit));
        };
        if !filter.matches_metadata(&key, &message) {
            return Ok(Some(no_hit));
        }

        let position = if let Some(index) = overlay.iter().position(|message| message.id == id) {
            self.history_upper_bound(bits.as_deref(), message.time)?
                .saturating_add(index as u64)
        } else {
            self.history_lower_bound(bits.as_deref(), message.time)?
                .saturating_add(
                    overlay.partition_point(|candidate| candidate.time < message.time) as u64,
                )
        };
        Ok(Some(MessageFind {
            message: Some(message),
            position: Some(position),
            total,
        }))
    }

    fn fast_find(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<Option<MessageFind>, HistoryError> {
        let (overlay, _hot_extra) = self.overlay_rows(filter, hot);
        if overlay.len() > MAX_OVERLAY_ROWS {
            return Ok(None);
        }
        let bits = if filter.is_empty() {
            None
        } else {
            Some(self.filter_bitset(filter)?)
        };
        let current_rows = self.partition.rows();
        if bits.as_ref().is_some_and(|bits| bits.len() != current_rows) {
            return Ok(None);
        }
        let history_total = self.history_count(bits.as_deref());
        let total = history_total.saturating_add(overlay.len() as u64);

        let history_start = match from {
            Some(from) => self.history_lower_bound(bits.as_deref(), from)?,
            None => 0,
        };
        let history_end = match until {
            Some(until) => self.history_lower_bound(bits.as_deref(), until)?,
            None => history_total,
        };
        let overlay_start = from.map_or(0, |from| {
            overlay.partition_point(|message| message.time < from)
        });
        let overlay_end = until.map_or(overlay.len(), |until| {
            overlay.partition_point(|message| message.time < until)
        });
        let history_start = history_start.min(history_end);
        let overlay_start = overlay_start.min(overlay_end);

        let history_candidate = match order {
            MessageOrder::OldestFirst => (history_start < history_end).then_some(history_start),
            MessageOrder::NewestFirst => (history_start < history_end).then(|| history_end - 1),
        }
        .map(|index| {
            self.history_message_at(bits.as_deref(), index)
                .map(|message| (index, message))
        })
        .transpose()?
        .and_then(|(index, message)| message.map(|message| (index, message)));
        let overlay_candidate = match order {
            MessageOrder::OldestFirst => (overlay_start < overlay_end).then_some(overlay_start),
            MessageOrder::NewestFirst => (overlay_start < overlay_end).then(|| overlay_end - 1),
        }
        .map(|index| (index, overlay[index].clone()));

        let choose_history = match (&history_candidate, &overlay_candidate) {
            (Some((_, history)), Some((_, overlay))) => match order {
                MessageOrder::OldestFirst => history.time <= overlay.time,
                MessageOrder::NewestFirst => history.time > overlay.time,
            },
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => {
                return Ok(Some(MessageFind {
                    message: None,
                    position: None,
                    total,
                }));
            }
        };
        if choose_history {
            let Some((index, message)) = history_candidate else {
                return Ok(None);
            };
            let position = index.saturating_add(
                overlay.partition_point(|candidate| candidate.time < message.time) as u64,
            );
            Ok(Some(MessageFind {
                message: Some(message),
                position: Some(position),
                total,
            }))
        } else {
            let Some((index, message)) = overlay_candidate else {
                return Ok(None);
            };
            let position = self
                .history_upper_bound(bits.as_deref(), message.time)?
                .saturating_add(index as u64);
            Ok(Some(MessageFind {
                message: Some(message),
                position: Some(position),
                total,
            }))
        }
    }

    /// Scans full history plus pending and live rows. `messages` is not sorted:
    /// history is append-ordered and the pending map has no order. Callers that
    /// need timestamp order must sort it (the list path uses `window_by_time`).
    fn scan_matching(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<ScannedMessages, HistoryError> {
        // Count rows before `from` and rows inside the range in one pass. An
        // empty range still scans up to `from` so `position` stays meaningful.
        let scan_until = if from.is_some_and(|from| until.is_some_and(|until| from >= until)) {
            from
        } else {
            until
        };
        let scan_until_nanos = scan_until.and_then(|time| time.timestamp_nanos_opt());
        let history_latest = self.partition.latest_time();
        let mut seen = HashSet::with_capacity(hot.len());
        let mut messages = Vec::new();
        let mut total = 0_u64;
        let mut before = 0_u64;

        for meta in self.partition.segment_metas() {
            self.partition
                .for_each_record_in(&meta, None, scan_until_nanos, |_, body| {
                    let (key, message) = decode_message(body)?;
                    if seen.insert(message.id) {
                        consider_message(
                            from,
                            until,
                            filter,
                            &key,
                            message,
                            &mut messages,
                            &mut total,
                            &mut before,
                        );
                    }
                    Ok(true)
                })?;
        }

        let pending_len = {
            let pending = self.pending.lock();
            for entry in pending.values() {
                if !seen.insert(entry.message.id) {
                    continue;
                }
                let time = entry.message.time;
                let in_bounds =
                    from.is_none_or(|from| time >= from) && until.is_none_or(|until| time < until);
                let is_before = from.is_some_and(|from| time < from);
                if (!in_bounds && !is_before)
                    || !filter.matches_metadata(&entry.key, &entry.message)
                {
                    continue;
                }
                if is_before {
                    before += 1;
                    continue;
                }
                total += 1;
                if filter.ids.is_empty() || filter.ids.contains(&entry.message.id) {
                    messages.push(entry.message.clone());
                }
            }
            pending.len()
        };

        let mut hot_extra = 0_u64;
        for (key, message) in hot {
            if !seen.insert(message.id) {
                continue;
            }
            // Older live rows are already in history or pending. Only rows
            // newer than the retained tail are still waiting for a write.
            if history_latest.is_some_and(|latest| {
                message.time.timestamp_nanos_opt().unwrap_or(i64::MIN) <= latest
            }) {
                continue;
            }
            hot_extra += 1;
            consider_message(
                from,
                until,
                filter,
                key,
                message.clone(),
                &mut messages,
                &mut total,
                &mut before,
            );
        }

        let store_total = self.partition.rows() + pending_len as u64 + hot_extra;
        Ok(ScannedMessages {
            messages,
            total,
            before,
            store_total,
        })
    }

    pub fn get(&self, id: Uuid) -> Result<Option<Message>, HistoryError> {
        if let Some(entry) = self.pending.lock().get(&id) {
            return Ok(Some(entry.message.clone()));
        }
        // Segments are append-ordered. Scan newest-first so the common lookup
        // for a recent message does not read the whole history. Decode only the
        // ID for non-matching rows; the full message is built once.
        for meta in self.partition.segment_metas().iter().rev() {
            let mut found = None;
            self.partition
                .for_each_record_in(meta, None, None, |_, body| {
                    let record = decode_message_meta(body)?;
                    if record.id == id {
                        found = Some(message_from_meta(&record)?);
                        return Ok(false);
                    }
                    Ok(true)
                })?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Looks up a batch of IDs with one scan per segment instead of one full
    /// scan per ID.
    fn get_many(&self, ids: &HashSet<Uuid>) -> Result<HashMap<Uuid, Message>, HistoryError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut found = HashMap::new();
        {
            let pending = self.pending.lock();
            for id in ids {
                if let Some(entry) = pending.get(id) {
                    found.insert(*id, entry.message.clone());
                }
            }
        }
        let mut remaining: HashSet<Uuid> = ids
            .iter()
            .copied()
            .filter(|id| !found.contains_key(id))
            .collect();
        if remaining.is_empty() {
            return Ok(found);
        }
        for meta in self.partition.segment_metas().iter().rev() {
            self.partition
                .for_each_record_in(meta, None, None, |_, body| {
                    let record = decode_message_meta(body)?;
                    if remaining.remove(&record.id) {
                        found.insert(record.id, message_from_meta(&record)?);
                        if remaining.is_empty() {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })?;
            if remaining.is_empty() {
                break;
            }
        }
        Ok(found)
    }
}

fn encode_message(key: &ServiceKey, message: &Message) -> Result<Vec<u8>, HistoryError> {
    let mut body = Vec::new();
    write_service_key(&mut body, key.protocol, key.transport, &key.entry)?;
    body.extend_from_slice(message.id.as_bytes());
    let time = message
        .time
        .timestamp_nanos_opt()
        .ok_or_else(|| HistoryError::Corrupt("message time is out of range".to_string()))?;
    body.extend_from_slice(&time.to_le_bytes());
    body.push(message.state as u8);
    let length = u32::try_from(message.payload.len())
        .map_err(|_| HistoryError::Corrupt("message payload is too large".to_string()))?;
    body.extend_from_slice(&length.to_le_bytes());
    body.extend_from_slice(message.payload.as_slice());
    Ok(body)
}

/// Reads the timestamp directly from an encoded message record without
/// allocating its service key or payload. The layout lives next to the encoder
/// so segment scanning cannot drift from the record format.
pub(crate) fn message_time(body: &[u8]) -> Option<i64> {
    decode_message_meta(body)
        .ok()
        .and_then(|meta| meta.time.timestamp_nanos_opt())
}

struct MessageMeta<'a> {
    id: Uuid,
    protocol: hodeco_contract::catalog::ProtocolId,
    transport: hodeco_contract::catalog::TransportId,
    entry: &'a [u8],
    time: DateTime<Utc>,
    state: MessageState,
    payload: &'a [u8],
}

fn decode_message_meta(body: &[u8]) -> Result<MessageMeta<'_>, HistoryError> {
    let mut offset = 0_usize;
    let protocol = body
        .get(offset..offset + 2)
        .ok_or_else(|| HistoryError::Corrupt("a message protocol is truncated".to_string()))?;
    let protocol = u16::from_le_bytes(protocol.try_into().unwrap());
    offset += 2;
    let transport = body
        .get(offset..offset + 2)
        .ok_or_else(|| HistoryError::Corrupt("a message transport is truncated".to_string()))?;
    let transport = u16::from_le_bytes(transport.try_into().unwrap());
    offset += 2;
    let entry = read_borrowed_string(body, &mut offset)?;
    let id = body
        .get(offset..offset + 16)
        .ok_or_else(|| HistoryError::Corrupt("a message ID is truncated".to_string()))?;
    let id = Uuid::from_bytes(id.try_into().unwrap());
    offset += 16;
    let time = body
        .get(offset..offset + 8)
        .ok_or_else(|| HistoryError::Corrupt("a message time is truncated".to_string()))?;
    let time = timestamp(i64::from_le_bytes(time.try_into().unwrap()))
        .ok_or_else(|| HistoryError::Corrupt("a message time is out of range".to_string()))?;
    offset += 8;
    let state = *body
        .get(offset)
        .ok_or_else(|| HistoryError::Corrupt("a message state is truncated".to_string()))?;
    offset += 1;
    let state = MessageState::try_from(state).map_err(HistoryError::Corrupt)?;
    let length = body.get(offset..offset + 4).ok_or_else(|| {
        HistoryError::Corrupt("a message payload length is truncated".to_string())
    })?;
    let length = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    offset += 4;
    let payload = body
        .get(offset..offset + length)
        .ok_or_else(|| HistoryError::Corrupt("a message payload is truncated".to_string()))?;
    Ok(MessageMeta {
        id,
        protocol,
        transport,
        entry,
        time,
        state,
        payload,
    })
}

fn read_borrowed_string<'a>(body: &'a [u8], offset: &mut usize) -> Result<&'a [u8], HistoryError> {
    let length = body
        .get(*offset..*offset + 4)
        .ok_or_else(|| HistoryError::Corrupt("a history string is truncated".to_string()))?;
    let length = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    *offset += 4;
    let value = body
        .get(*offset..*offset + length)
        .ok_or_else(|| HistoryError::Corrupt("a history string is truncated".to_string()))?;
    *offset += length;
    Ok(value)
}

#[allow(clippy::too_many_arguments)]
fn consider_message(
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    filter: &MessageFilter,
    key: &ServiceKey,
    message: Message,
    messages: &mut Vec<Message>,
    total: &mut u64,
    before: &mut u64,
) {
    let time = message.time;
    let in_bounds = from.is_none_or(|from| time >= from) && until.is_none_or(|until| time < until);
    let is_before = from.is_some_and(|from| time < from);
    if (!in_bounds && !is_before) || !filter.matches_metadata(key, &message) {
        return;
    }
    if is_before {
        *before += 1;
        return;
    }
    *total += 1;
    if filter.ids.is_empty() || filter.ids.contains(&message.id) {
        messages.push(message);
    }
}

fn merge_messages(
    history: Vec<Message>,
    overlay: &[Message],
    skip: usize,
    take: usize,
) -> Vec<Message> {
    let mut result = Vec::with_capacity(take);
    let mut history_index = 0_usize;
    let mut overlay_index = 0_usize;
    let mut position = 0_usize;
    while result.len() < take {
        let history_next = history.get(history_index).map(|message| message.time);
        let overlay_next = overlay.get(overlay_index).map(|message| message.time);
        let choose_history = match (history_next, overlay_next) {
            (Some(history), Some(overlay)) => history <= overlay,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let message = if choose_history {
            let message = &history[history_index];
            history_index += 1;
            message
        } else {
            let message = &overlay[overlay_index];
            overlay_index += 1;
            message
        };
        if position >= skip {
            result.push(message.clone());
        }
        position += 1;
    }
    result
}

fn service_key(message: &Message) -> Option<ServiceKey> {
    match &message.service {
        hodeco_contract::domain::ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => Some(ServiceKey {
            protocol: *protocol,
            transport: *transport,
            entry: entry.clone(),
        }),
        hodeco_contract::domain::ServiceRef::Alias { .. } => None,
    }
}

fn service_key_from_meta(meta: &MessageMeta<'_>) -> Result<ServiceKey, HistoryError> {
    let text = |bytes: &[u8]| {
        String::from_utf8(bytes.to_vec())
            .map_err(|_| HistoryError::Corrupt("a history string is not valid UTF-8".to_string()))
    };
    Ok(ServiceKey {
        protocol: meta.protocol,
        transport: meta.transport,
        entry: text(meta.entry)?,
    })
}

fn message_from_meta(meta: &MessageMeta<'_>) -> Result<Message, HistoryError> {
    let key = service_key_from_meta(meta)?;
    Ok(Message::from_key(
        meta.id,
        meta.time,
        &key,
        meta.state,
        meta.payload.to_vec(),
    ))
}

fn decode_message(body: &[u8]) -> Result<(ServiceKey, Message), HistoryError> {
    let meta = decode_message_meta(body)?;
    let key = service_key_from_meta(&meta)?;
    let message = Message::from_key(meta.id, meta.time, &key, meta.state, meta.payload.to_vec());
    Ok((key, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use std::path::PathBuf;

    fn config(name: &str, history_size: u64, segment_size: u64) -> MessageHistoryConfig {
        let _ = name;
        MessageHistoryConfig {
            dir: std::env::temp_dir().join(format!("hodeco-messages-{}", Uuid::new_v4())),
            memory_size: Size::from_bytes(64 * 1024),
            history_size: Size::from_bytes(history_size),
            segment_size: Size::from_bytes(segment_size),
            pending_timeout: "1 min".parse().unwrap(),
        }
    }

    fn key() -> ServiceKey {
        ServiceKey {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "COM3".to_string(),
        }
    }

    fn message(time: DateTime<Utc>, state: MessageState, payload: &[u8]) -> Message {
        Message::from_key(Uuid::new_v4(), time, &key(), state, payload.to_vec())
    }

    fn new_event(message: Message) -> StoreEvent {
        StoreEvent::New {
            key: key(),
            message,
        }
    }

    fn state_event(message: Message) -> StoreEvent {
        StoreEvent::StateChanged {
            key: key(),
            message,
        }
    }

    use hodeco_contract::utils::Size;

    #[test]
    fn pending_messages_are_recorded_when_terminal() {
        let config = config("pending", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let time = Utc::now();
        let pending = message(time, MessageState::OutgoingPending, b"hello");
        history.append(&new_event(pending.clone())).unwrap();
        assert_eq!(
            history.get(pending.id).unwrap().unwrap().state,
            MessageState::OutgoingPending
        );
        assert_eq!(
            history
                .list(
                    None,
                    None,
                    MessageOrder::OldestFirst,
                    10,
                    &MessageFilter::default()
                )
                .unwrap()
                .messages
                .len(),
            1
        );

        let mut terminal = pending.clone();
        terminal.state = MessageState::Outgoing;
        history.append(&state_event(terminal)).unwrap();
        let stored = history.get(pending.id).unwrap().unwrap();
        assert_eq!(stored.state, MessageState::Outgoing);
        assert_eq!(stored.payload.as_slice(), b"hello");
        assert_eq!(history.pending.lock().len(), 0);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn expire_pending_keeps_a_message_with_a_terminal_live_state() {
        let config = config("timeout-race", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let old = Utc::now() - TimeDelta::seconds(120);
        let pending = message(old, MessageState::OutgoingPending, b"x");
        history.append(&new_event(pending.clone())).unwrap();
        history
            .expire_pending(Utc::now(), |_| Some(MessageState::Outgoing))
            .unwrap();
        assert_eq!(history.pending.lock().len(), 1);

        let mut terminal = pending.clone();
        terminal.state = MessageState::Outgoing;
        history.append(&state_event(terminal)).unwrap();
        assert_eq!(
            history.get(pending.id).unwrap().unwrap().state,
            MessageState::Outgoing
        );
        assert_eq!(history.pending.lock().len(), 0);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn pending_messages_time_out_and_flush_on_shutdown() {
        let config = config("timeout", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let old = Utc::now() - TimeDelta::seconds(120);
        let pending = message(old, MessageState::OutgoingPending, b"x");
        history.append(&new_event(pending.clone())).unwrap();
        history
            .expire_pending(Utc::now(), |_| Some(MessageState::OutgoingPending))
            .unwrap();
        assert_eq!(
            history.get(pending.id).unwrap().unwrap().state,
            MessageState::OutgoingTimedOut
        );

        let second = message(Utc::now(), MessageState::OutgoingPending, b"y");
        history.append(&new_event(second.clone())).unwrap();
        history.shutdown().unwrap();
        drop(history);

        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        assert_eq!(
            history.get(second.id).unwrap().unwrap().state,
            MessageState::OutgoingTimedOut
        );
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn paging_merges_pending_and_applies_bounds() {
        let config = config("paging", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = Utc::now();
        let first = message(base, MessageState::Incoming, b"one");
        let second = message(base + TimeDelta::seconds(1), MessageState::Incoming, b"two");
        let pending = message(
            base + TimeDelta::seconds(2),
            MessageState::OutgoingPending,
            b"three",
        );
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(second.clone())).unwrap();
        history.append(&new_event(pending.clone())).unwrap();

        let page = history
            .list(
                None,
                None,
                MessageOrder::NewestFirst,
                2,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0].id, pending.id);
        assert_eq!(page.messages[1].id, second.id);
        assert_eq!(page.store_total, 3);
        assert_eq!(page.total, 3);
        assert_eq!(page.position, 1);

        let filtered = history
            .list(
                Some(base),
                Some(second.time),
                MessageOrder::OldestFirst,
                10,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(filtered.messages.len(), 1);
        assert_eq!(filtered.messages[0].id, first.id);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn offset_windows_report_the_matching_total() {
        let config = config("offset", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut sent = Vec::new();
        for index in 0..120 {
            let time = base + TimeDelta::milliseconds(index);
            let message = message(time, MessageState::Incoming, &[index as u8]);
            sent.push(message.clone());
            history.append(&new_event(message)).unwrap();
        }

        let oldest = history
            .list_window(
                None,
                None,
                MessageOrder::OldestFirst,
                50,
                100,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(oldest.total, 120);
        assert_eq!(oldest.messages.len(), 20);
        assert_eq!(oldest.messages[0].id, sent[100].id);
        assert_eq!(oldest.position, 100);

        let newest = history
            .list_window(
                None,
                None,
                MessageOrder::NewestFirst,
                50,
                0,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(newest.total, 120);
        assert_eq!(newest.messages.len(), 50);
        assert_eq!(newest.messages[0].id, sent[119].id);
        assert_eq!(newest.position, 70);

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn filtered_windows_use_selectable_history_rows() {
        let config = config("filter-index", 1024 * 1024, 1024 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let payload = [0_u8; 4];
        for index in 0..700_u32 {
            let state = if index % 3 == 0 {
                MessageState::Outgoing
            } else {
                MessageState::Incoming
            };
            let time = base + TimeDelta::milliseconds(i64::from(index));
            let message = message(time, state, &payload);
            history.append(&new_event(message)).unwrap();
        }

        let filter = MessageFilter {
            states: vec![MessageState::Incoming],
            ..MessageFilter::default()
        };
        let page = history
            .list_window(None, None, MessageOrder::OldestFirst, 10, 250, &filter, &[])
            .unwrap();
        assert_eq!(page.total, 700 - 700_u64.div_ceil(3));
        assert_eq!(page.position, 250);
        assert_eq!(page.messages.len(), 10);
        assert!(
            page.messages
                .iter()
                .all(|message| message.state == MessageState::Incoming)
        );

        let newest = history
            .list_window(None, None, MessageOrder::NewestFirst, 5, 0, &filter, &[])
            .unwrap();
        assert_eq!(newest.messages.len(), 5);
        assert!(
            newest
                .messages
                .windows(2)
                .all(|pair| pair[0].time >= pair[1].time)
        );

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn filter_cache_keeps_multiple_active_filters() {
        let config = config("filter-multi", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        for index in 0..20 {
            let state = if index % 2 == 0 {
                MessageState::Incoming
            } else {
                MessageState::Outgoing
            };
            history
                .append(&new_event(message(
                    base + TimeDelta::milliseconds(index),
                    state,
                    &[index as u8],
                )))
                .unwrap();
        }
        let incoming = MessageFilter {
            states: vec![MessageState::Incoming],
            ..MessageFilter::default()
        };
        let outgoing = MessageFilter {
            states: vec![MessageState::Outgoing],
            ..MessageFilter::default()
        };
        assert_eq!(
            history
                .list_window(
                    None,
                    None,
                    MessageOrder::OldestFirst,
                    100,
                    0,
                    &incoming,
                    &[]
                )
                .unwrap()
                .total,
            10
        );
        assert_eq!(
            history
                .list_window(
                    None,
                    None,
                    MessageOrder::OldestFirst,
                    100,
                    0,
                    &outgoing,
                    &[]
                )
                .unwrap()
                .total,
            10
        );
        assert_eq!(history.filter_cache.lock().entries.len(), 2);

        history
            .append(&new_event(message(
                base + TimeDelta::seconds(1),
                MessageState::Incoming,
                &[99],
            )))
            .unwrap();
        assert_eq!(
            history
                .list_window(
                    None,
                    None,
                    MessageOrder::OldestFirst,
                    100,
                    0,
                    &incoming,
                    &[]
                )
                .unwrap()
                .total,
            11
        );
        assert_eq!(
            history
                .list_window(
                    None,
                    None,
                    MessageOrder::OldestFirst,
                    100,
                    0,
                    &outgoing,
                    &[]
                )
                .unwrap()
                .total,
            10
        );
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn filter_cache_is_rebuilt_after_retention_prunes_rows() {
        let config = config("filter-trim", 2 * 1024, 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let filter = MessageFilter {
            states: vec![MessageState::Incoming],
            ..MessageFilter::default()
        };
        for index in 0..100_u32 {
            let state = if index % 2 == 0 {
                MessageState::Incoming
            } else {
                MessageState::Outgoing
            };
            history
                .append(&new_event(message(
                    base + TimeDelta::milliseconds(i64::from(index)),
                    state,
                    &[7; 64],
                )))
                .unwrap();
            if index == 10 {
                let _ = history
                    .list_window(None, None, MessageOrder::OldestFirst, 5, 0, &filter, &[])
                    .unwrap();
            }
        }
        let fast = history
            .list_window(None, None, MessageOrder::OldestFirst, 5, 0, &filter, &[])
            .unwrap();
        let scanned = history.scan_matching(None, None, &filter, &[]).unwrap();
        assert_eq!(fast.total, scanned.total);
        assert!(fast.total > 0);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn filter_cache_tracks_matching_and_non_matching_appends() {
        let config = config("filter-cache", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        for index in 0..20 {
            let state = if index % 2 == 0 {
                MessageState::Incoming
            } else {
                MessageState::Outgoing
            };
            let message = message(base + TimeDelta::milliseconds(index), state, &[index as u8]);
            history.append(&new_event(message)).unwrap();
        }
        let filter = MessageFilter {
            states: vec![MessageState::Incoming],
            ..MessageFilter::default()
        };
        let first = history
            .list_window(None, None, MessageOrder::OldestFirst, 100, 0, &filter, &[])
            .unwrap();
        assert_eq!(first.total, 10);

        history
            .append(&new_event(message(
                base + TimeDelta::seconds(1),
                MessageState::Incoming,
                &[99],
            )))
            .unwrap();
        history
            .append(&new_event(message(
                base + TimeDelta::seconds(2),
                MessageState::Outgoing,
                &[100],
            )))
            .unwrap();
        let second = history
            .list_window(None, None, MessageOrder::OldestFirst, 100, 0, &filter, &[])
            .unwrap();
        assert_eq!(second.total, 11);
        assert_eq!(second.messages.last().unwrap().payload.as_slice(), &[99]);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn find_uses_filtered_rows_and_time_bounds() {
        let config = config("find-index", 1024 * 1024, 1024 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut messages = Vec::new();
        for index in 0_u8..100 {
            let state = if index % 2 == 0 {
                MessageState::Incoming
            } else {
                MessageState::Outgoing
            };
            let message = message(
                base + TimeDelta::milliseconds(i64::from(index)),
                state,
                &[index],
            );
            messages.push(message.clone());
            history.append(&new_event(message)).unwrap();
        }
        let filter = MessageFilter {
            states: vec![MessageState::Incoming],
            ..MessageFilter::default()
        };
        let first = history
            .find(None, None, MessageOrder::OldestFirst, &filter, &[])
            .unwrap();
        assert_eq!(
            first.message.as_ref().map(|message| message.id),
            Some(messages[0].id)
        );
        assert_eq!(first.position, Some(0));
        assert_eq!(first.total, 50);

        let next = history
            .find(
                Some(messages[41].time),
                None,
                MessageOrder::OldestFirst,
                &filter,
                &[],
            )
            .unwrap();
        assert_eq!(
            next.message.as_ref().map(|message| message.id),
            Some(messages[42].id)
        );
        assert_eq!(next.position, Some(21));

        let previous = history
            .find(
                None,
                Some(messages[50].time),
                MessageOrder::NewestFirst,
                &filter,
                &[],
            )
            .unwrap();
        assert_eq!(
            previous.message.as_ref().map(|message| message.id),
            Some(messages[48].id)
        );
        assert_eq!(previous.position, Some(24));

        let bounded = history
            .list_window(
                None,
                Some(messages[50].time),
                MessageOrder::NewestFirst,
                5,
                0,
                &filter,
                &[],
            )
            .unwrap();
        assert_eq!(bounded.total, 25);
        assert_eq!(bounded.position, 20);
        assert_eq!(
            bounded.messages[0].id, messages[48].id,
            "a filtered time-bounded window ends before the exclusive until bound"
        );

        let payload_filter = MessageFilter {
            payload: Some(hodeco_contract::domain::PayloadExpr::leaf(
                hodeco_contract::domain::PayloadOffset::At(0),
                vec![42],
            )),
            ..MessageFilter::default()
        };
        let payload_hit = history
            .find(None, None, MessageOrder::OldestFirst, &payload_filter, &[])
            .unwrap();
        assert_eq!(
            payload_hit.message.as_ref().map(|message| message.id),
            Some(messages[42].id)
        );
        assert_eq!(payload_hit.position, Some(0));
        assert_eq!(payload_hit.total, 1);

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn exact_id_find_reports_the_filtered_position() {
        let config = config("find-id", 1024 * 1024, 1024 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut messages = Vec::new();
        for index in 0_u8..100 {
            let state = if index % 2 == 0 {
                MessageState::Incoming
            } else {
                MessageState::Outgoing
            };
            let message = message(
                base + TimeDelta::milliseconds(i64::from(index)),
                state,
                &[index],
            );
            messages.push(message.clone());
            history.append(&new_event(message)).unwrap();
        }

        let filter = MessageFilter {
            states: vec![MessageState::Incoming],
            ids: HashSet::from([messages[50].id]),
            ..MessageFilter::default()
        };
        let found = history
            .find(None, None, MessageOrder::NewestFirst, &filter, &[])
            .unwrap();
        assert_eq!(
            found.message.as_ref().map(|message| message.id),
            Some(messages[50].id)
        );
        assert_eq!(found.position, Some(25));
        assert_eq!(found.total, 50);

        let missing = MessageFilter {
            states: vec![MessageState::Incoming],
            ids: HashSet::from([Uuid::new_v4()]),
            ..MessageFilter::default()
        };
        let found = history
            .find(None, None, MessageOrder::OldestFirst, &missing, &[])
            .unwrap();
        assert!(found.message.is_none());
        assert_eq!(found.position, None);
        assert_eq!(found.total, 50);

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn id_restricted_windows_keep_the_filtered_total() {
        let config = config("ids-total", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut sent = Vec::new();
        for index in 0..5 {
            let time = base + TimeDelta::seconds(index);
            let message = message(time, MessageState::Incoming, &[index as u8]);
            sent.push(message.clone());
            history.append(&new_event(message)).unwrap();
        }
        let filter = MessageFilter {
            ids: HashSet::from([sent[1].id, sent[3].id]),
            ..MessageFilter::default()
        };
        let page = history
            .list_window(None, None, MessageOrder::OldestFirst, 10, 0, &filter, &[])
            .unwrap();
        assert_eq!(
            page.total, 5,
            "the id restriction must not narrow the total"
        );
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0].id, sent[1].id);
        assert_eq!(page.messages[1].id, sent[3].id);

        let page = history
            .list_window(
                Some(sent[1].time),
                Some(sent[4].time),
                MessageOrder::OldestFirst,
                10,
                0,
                &filter,
                &[],
            )
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.position, 1);
        assert_eq!(page.messages.len(), 2);

        let oldest = history
            .find(None, None, MessageOrder::OldestFirst, &filter, &[])
            .unwrap();
        assert_eq!(
            oldest.message.as_ref().map(|message| message.id),
            Some(sent[1].id)
        );
        assert_eq!(
            oldest.position,
            Some(1),
            "find keeps the position among all metadata matches"
        );
        assert_eq!(oldest.total, 5);

        let newest = history
            .find(None, None, MessageOrder::NewestFirst, &filter, &[])
            .unwrap();
        assert_eq!(
            newest.message.as_ref().map(|message| message.id),
            Some(sent[3].id)
        );
        assert_eq!(newest.position, Some(3));

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn id_restricted_find_sorts_pending_rows_by_timestamp() {
        let config = config("ids-find-order", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let first = message(base, MessageState::Incoming, &[1]);
        let third = message(base + TimeDelta::seconds(2), MessageState::Incoming, &[3]);
        let pending = message(
            base + TimeDelta::seconds(1),
            MessageState::OutgoingPending,
            &[2],
        );
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(third.clone())).unwrap();
        history.append(&new_event(pending.clone())).unwrap();

        let filter = MessageFilter {
            ids: HashSet::from([pending.id, third.id]),
            ..MessageFilter::default()
        };
        let found = history
            .find(None, None, MessageOrder::OldestFirst, &filter, &[])
            .unwrap();
        assert_eq!(
            found.message.as_ref().map(|message| message.id),
            Some(pending.id),
            "the fallback scanner must merge pending rows in timestamp order"
        );
        assert_eq!(found.position, Some(1));
        assert_eq!(found.total, 3);

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn anchor_pages_report_their_absolute_offset() {
        let config = config("position", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut sent = Vec::new();
        for index in 0..120 {
            let time = base + TimeDelta::milliseconds(index);
            let message = message(time, MessageState::Incoming, &[index as u8]);
            sent.push(message.clone());
            history.append(&new_event(message)).unwrap();
        }
        let until = sent[70].time + TimeDelta::nanoseconds(1);

        let page = history
            .list_window(
                None,
                Some(until),
                MessageOrder::NewestFirst,
                50,
                0,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(page.messages.len(), 50);
        assert_eq!(page.messages[0].id, sent[70].id);
        assert_eq!(page.messages[49].id, sent[21].id);
        assert_eq!(page.position, 21);
        assert_eq!(page.total, 71);

        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn fast_windows_interleave_pending_rows_with_history() {
        let config = config("pending-overlay", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let first = message(base, MessageState::Incoming, &[1]);
        let third = message(base + TimeDelta::seconds(2), MessageState::Incoming, &[3]);
        let pending = message(
            base + TimeDelta::seconds(1),
            MessageState::OutgoingPending,
            &[2],
        );
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(pending.clone())).unwrap();
        history.append(&new_event(third.clone())).unwrap();

        let page = history
            .list(
                None,
                None,
                MessageOrder::OldestFirst,
                10,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(
            page.messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id, pending.id, third.id]
        );
        assert_eq!(page.total, 3);

        let middle = history
            .list_window(
                None,
                None,
                MessageOrder::OldestFirst,
                1,
                1,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(middle.messages[0].id, pending.id);

        let pending_id = MessageFilter {
            ids: HashSet::from([pending.id]),
            ..MessageFilter::default()
        };
        let found = history
            .find(None, None, MessageOrder::OldestFirst, &pending_id, &[])
            .unwrap();
        assert_eq!(
            found.message.as_ref().map(|message| message.id),
            Some(pending.id)
        );
        assert_eq!(found.position, Some(1));
        assert_eq!(found.total, 3);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn filtered_windows_interleave_pending_rows() {
        let config = config("filtered-overlay", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let first = message(base, MessageState::Incoming, &[1]);
        let outgoing = message(base + TimeDelta::seconds(1), MessageState::Outgoing, &[2]);
        let third = message(base + TimeDelta::seconds(3), MessageState::Incoming, &[3]);
        let pending = message(
            base + TimeDelta::seconds(2),
            MessageState::OutgoingPending,
            &[4],
        );
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(outgoing)).unwrap();
        history.append(&new_event(third.clone())).unwrap();
        history.append(&new_event(pending.clone())).unwrap();
        let filter = MessageFilter {
            states: vec![MessageState::Incoming, MessageState::OutgoingPending],
            ..MessageFilter::default()
        };
        let all = history
            .list_window(None, None, MessageOrder::OldestFirst, 10, 0, &filter, &[])
            .unwrap();
        assert_eq!(
            all.messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id, pending.id, third.id]
        );
        let middle = history
            .list_window(None, None, MessageOrder::OldestFirst, 1, 1, &filter, &[])
            .unwrap();
        assert_eq!(middle.messages[0].id, pending.id);
        assert_eq!(all.total, 3);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn find_interleaves_pending_rows() {
        let config = config("find-pending", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let first = message(base, MessageState::Incoming, &[1]);
        let third = message(base + TimeDelta::seconds(2), MessageState::Incoming, &[3]);
        let pending = message(
            base + TimeDelta::seconds(1),
            MessageState::OutgoingPending,
            &[2],
        );
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(pending.clone())).unwrap();
        history.append(&new_event(third.clone())).unwrap();

        let first_hit = history
            .find(
                None,
                None,
                MessageOrder::OldestFirst,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(
            first_hit.message.as_ref().map(|message| message.id),
            Some(first.id)
        );
        assert_eq!(first_hit.position, Some(0));
        assert_eq!(first_hit.total, 3);

        let pending_hit = history
            .find(
                Some(first.time + TimeDelta::nanoseconds(1)),
                None,
                MessageOrder::OldestFirst,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(
            pending_hit.message.as_ref().map(|message| message.id),
            Some(pending.id)
        );
        assert_eq!(pending_hit.position, Some(1));

        let last_hit = history
            .find(
                Some(pending.time + TimeDelta::nanoseconds(1)),
                None,
                MessageOrder::OldestFirst,
                &MessageFilter::default(),
                &[],
            )
            .unwrap();
        assert_eq!(
            last_hit.message.as_ref().map(|message| message.id),
            Some(third.id)
        );
        assert_eq!(last_hit.position, Some(2));
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn finalized_pending_rows_follow_their_final_timestamp() {
        let config = config("final-time", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let pending = message(base, MessageState::OutgoingPending, &[1]);
        let incoming = message(base + TimeDelta::seconds(1), MessageState::Incoming, &[2]);
        history.append(&new_event(pending.clone())).unwrap();
        history.append(&new_event(incoming.clone())).unwrap();
        let mut finalized = pending;
        finalized.state = MessageState::Outgoing;
        finalized.time = base + TimeDelta::seconds(2);
        history.append(&state_event(finalized.clone())).unwrap();

        let oldest = history
            .list(
                None,
                None,
                MessageOrder::OldestFirst,
                10,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(
            oldest
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![incoming.id, finalized.id]
        );
        let newest = history
            .list(
                None,
                None,
                MessageOrder::NewestFirst,
                10,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(newest.messages[0].id, finalized.id);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn first_terminal_transition_wins() {
        let config = config("terminal", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let pending = message(Utc::now(), MessageState::OutgoingPending, b"x");
        history.append(&new_event(pending.clone())).unwrap();
        let mut sent = pending.clone();
        sent.state = MessageState::Outgoing;
        history.append(&state_event(sent)).unwrap();
        let mut failed = pending.clone();
        failed.state = MessageState::OutgoingFailed;
        history.append(&state_event(failed)).unwrap();
        let page = history
            .list(
                None,
                None,
                MessageOrder::OldestFirst,
                10,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].state, MessageState::Outgoing);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn retention_emits_trim_for_oldest_retained_message() {
        let config = config("trim", 512, 256);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = Utc::now();
        let mut sent = Vec::new();
        for index in 0..80 {
            let time = base + TimeDelta::milliseconds(index);
            let message = message(time, MessageState::Incoming, &[0_u8; 120]);
            sent.push(message.clone());
            history.append(&new_event(message)).unwrap();
            history.flush().unwrap();
        }
        let trim = history.take_trim().expect("trim notification");
        assert!(trim.store_total < sent.len() as u64);
        let page = history
            .list(
                None,
                None,
                MessageOrder::OldestFirst,
                10_000,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(page.messages.len() as u64, page.store_total);
        assert!(
            page.messages
                .iter()
                .all(|message| message.time >= trim.before)
        );
        assert!(page.messages.len() < sent.len());
        assert_eq!(page.store_total, history.store_total());
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn hot_rows_only_extend_the_history_tail() {
        let config = config("hot", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = Utc::now();
        let first = message(base, MessageState::Incoming, b"one");
        let second = message(base + TimeDelta::seconds(1), MessageState::Incoming, b"two");
        history.append(&new_event(first.clone())).unwrap();
        history.append(&new_event(second.clone())).unwrap();
        let newer = message(
            base + TimeDelta::seconds(2),
            MessageState::Incoming,
            b"three",
        );

        let hot = vec![(key(), first), (key(), second), (key(), newer.clone())];
        let page = history
            .list_window(
                None,
                None,
                MessageOrder::NewestFirst,
                10,
                0,
                &MessageFilter::default(),
                &hot,
            )
            .unwrap();
        assert_eq!(page.store_total, 3);
        assert_eq!(page.total, 3);
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.messages[0].id, newer.id);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn fast_pages_follow_history_order_across_segments() {
        let config = config("ordered", 1024 * 1024, 128);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let payload = [0_u8; 96];
        for seconds in [1, 2, 8, 9, 10] {
            let time = base + TimeDelta::seconds(seconds);
            let message = message(time, MessageState::Incoming, &payload);
            history.append(&new_event(message)).unwrap();
        }

        let newest = history
            .list(
                None,
                None,
                MessageOrder::NewestFirst,
                2,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(
            newest
                .messages
                .iter()
                .map(|message| message.time.timestamp())
                .collect::<Vec<_>>(),
            vec![1_700_000_010, 1_700_000_009]
        );

        let oldest = history
            .list(
                None,
                None,
                MessageOrder::OldestFirst,
                2,
                &MessageFilter::default(),
            )
            .unwrap();
        assert_eq!(
            oldest
                .messages
                .iter()
                .map(|message| message.time.timestamp())
                .collect::<Vec<_>>(),
            vec![1_700_000_001, 1_700_000_002]
        );
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn corrupt_tail_is_truncated_and_history_reopens() {
        let config = config("torn", 1024 * 1024, 64 * 1024);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let message = message(Utc::now(), MessageState::Incoming, b"payload");
        history.append(&new_event(message.clone())).unwrap();
        history.flush().unwrap();
        drop(history);

        let files: Vec<PathBuf> = std::fs::read_dir(&config.dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("hseg"))
            .collect();
        assert_eq!(files.len(), 1);
        let mut data = std::fs::read(&files[0]).unwrap();
        data.extend_from_slice(&[0xAA, 0xBB]);
        std::fs::write(&files[0], &data).unwrap();

        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        assert_eq!(
            history.get(message.id).unwrap().unwrap().payload.as_slice(),
            b"payload"
        );
        assert_eq!(
            std::fs::metadata(&files[0]).unwrap().len(),
            data.len() as u64 - 2
        );
        std::fs::remove_dir_all(config.dir).unwrap();
    }
}
