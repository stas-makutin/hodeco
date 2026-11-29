//! Message history: terminal-only records, pending map, queries, and trim.

use crate::history::HistoryError;
use crate::history::format::SegmentKind;
use crate::history::partition::Partition;
use crate::messages::store::{MessageFilter, MessagePage, StoreEvent};
use crate::paging::page_by_time;
use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use hodeco_contract::config::MessageHistoryConfig;
use hodeco_contract::domain::{Message, MessageOrder, MessageState, ServiceKey};
use hodeco_contract::utils::FileMode;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct MessageTrim {
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

pub struct MessageHistory {
    partition: Partition,
    pending: Mutex<HashMap<Uuid, StoredPending>>,
    history_size: u64,
    pending_timeout: std::time::Duration,
    trim: Mutex<Option<MessageTrim>>,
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
            history_size: config.history_size.as_bytes(),
            pending_timeout: config.pending_timeout.as_std(),
            trim: Mutex::new(None),
        })
    }

    pub fn append(&self, event: &StoreEvent) -> Result<(), HistoryError> {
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
            StoreEvent::Dropped { .. } => {}
        }
        Ok(())
    }

    fn append_message(&self, key: &ServiceKey, message: &Message) -> Result<(), HistoryError> {
        let body = encode_message(key, message)?;
        let time = message
            .time
            .timestamp_nanos_opt()
            .ok_or_else(|| HistoryError::Corrupt("message time is out of range".to_string()))?;
        self.partition.append(&body, time)?;
        if self
            .partition
            .prune_segments(Some(self.history_size), None)?
        {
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

    pub fn expire_pending(&self, now: DateTime<Utc>) -> Result<(), HistoryError> {
        let timeout =
            TimeDelta::from_std(self.pending_timeout).unwrap_or_else(|_| TimeDelta::zero());
        let expired: Vec<StoredPending> = {
            let mut pending = self.pending.lock();
            let ids: Vec<Uuid> = pending
                .iter()
                .filter(|(_, entry)| now - entry.message.time >= timeout)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect()
        };
        for mut entry in expired {
            entry.message.state = MessageState::OutgoingTimedOut;
            self.append_message(&entry.key, &entry.message)?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        self.partition.flush()
    }

    pub fn shutdown(&self) -> Result<(), HistoryError> {
        let pending: Vec<StoredPending> = self
            .pending
            .lock()
            .drain()
            .map(|(_, value)| value)
            .collect();
        for mut entry in pending {
            entry.message.state = MessageState::OutgoingTimedOut;
            self.append_message(&entry.key, &entry.message)?;
        }
        self.partition.flush()
    }

    pub fn take_trim(&self) -> Option<MessageTrim> {
        self.trim.lock().take()
    }

    fn store_total(&self) -> u64 {
        self.partition.rows() + self.pending.lock().len() as u64
    }

    /// Test-only convenience: lists with no live-store overlay. Production
    /// listing goes through [`MessageHistory::list_with_hot`].
    #[cfg(test)]
    pub fn list(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        filter: &MessageFilter,
    ) -> Result<MessagePage, HistoryError> {
        self.list_with_hot(from, until, order, limit, filter, &[])
    }

    /// Lists retained history plus pending and live-store rows that have not
    /// been written to history yet. History rows win when IDs overlap.
    pub fn list_with_hot(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        filter: &MessageFilter,
        hot: &[(ServiceKey, Message)],
    ) -> Result<MessagePage, HistoryError> {
        let limit = limit.max(1);
        let from_nanos = from.and_then(|time| time.timestamp_nanos_opt());
        let until_nanos = until.and_then(|time| time.timestamp_nanos_opt());
        let mut metas = self.partition.segment_metas();
        if order == MessageOrder::NewestFirst {
            metas.sort_by_key(|meta| std::cmp::Reverse(meta.max_time));
        } else {
            metas.sort_by_key(|meta| meta.min_time);
        }

        let pending = self.pending.lock().clone();
        let history_latest = self.partition.latest_time();
        let mut seen = HashSet::with_capacity(pending.len() + hot.len() + limit.min(1024));
        let mut messages = Vec::with_capacity(limit.saturating_add(1).min(1024));

        for (index, meta) in metas.iter().enumerate() {
            self.partition
                .for_each_record_in(meta, from_nanos, until_nanos, |_, body| {
                    let (key, message) = decode_message(body)?;
                    if seen.insert(message.id) && matches_filter(filter, &key, &message) {
                        messages.push(message);
                    }
                    Ok(true)
                })?;

            // One extra match is enough to build the page and its `next` bound.
            // Stop once every remaining segment is older/newer than that match.
            if messages.len() > limit {
                messages.sort_by_key(|message| message.time);
                let boundary = if order == MessageOrder::NewestFirst {
                    messages[messages.len() - limit]
                        .time
                        .timestamp_nanos_opt()
                        .unwrap_or(i64::MAX)
                } else {
                    messages[limit - 1]
                        .time
                        .timestamp_nanos_opt()
                        .unwrap_or(i64::MIN)
                };
                let can_stop = metas.get(index + 1).is_none_or(|next| {
                    if order == MessageOrder::NewestFirst {
                        next.max_time < boundary
                    } else {
                        next.min_time > boundary
                    }
                });
                if can_stop {
                    break;
                }
            }
        }

        for entry in pending.values() {
            if seen.insert(entry.message.id) && matches_filter(filter, &entry.key, &entry.message) {
                messages.push(entry.message.clone());
            }
        }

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
            if matches_filter(filter, key, message) {
                messages.push(message.clone());
            }
        }

        let (messages, next) =
            page_by_time(messages, from, until, order, limit, |message| message.time);
        Ok(MessagePage {
            messages,
            next,
            store_total: self.partition.rows() + pending.len() as u64 + hot_extra,
        })
    }

    pub fn get(&self, id: Uuid) -> Result<Option<Message>, HistoryError> {
        if let Some(entry) = self.pending.lock().get(&id) {
            return Ok(Some(entry.message.clone()));
        }
        let mut found = None;
        for meta in self.partition.segment_metas() {
            self.partition
                .for_each_record_in(&meta, None, None, |_, body| {
                    let (_, message) = decode_message(body)?;
                    if message.id == id {
                        found = Some(message);
                        return Ok(false);
                    }
                    Ok(true)
                })?;
            if found.is_some() {
                break;
            }
        }
        Ok(found)
    }
}

fn matches_filter(filter: &MessageFilter, key: &ServiceKey, message: &Message) -> bool {
    (filter.ids.is_empty() || filter.ids.contains(&message.id)) && filter.matches(key, message)
}

fn timestamp(nanos: i64) -> Option<DateTime<Utc>> {
    let seconds = nanos.div_euclid(1_000_000_000);
    let sub = nanos.rem_euclid(1_000_000_000) as u32;
    Utc.timestamp_opt(seconds, sub).single()
}

fn encode_message(key: &ServiceKey, message: &Message) -> Result<Vec<u8>, HistoryError> {
    let mut body = Vec::new();
    write_string(&mut body, &key.protocol)?;
    write_string(&mut body, &key.transport)?;
    write_string(&mut body, &key.entry)?;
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

fn decode_message(body: &[u8]) -> Result<(ServiceKey, Message), HistoryError> {
    let mut cursor = Cursor::new(body);
    let protocol = read_string(&mut cursor)?;
    let transport = read_string(&mut cursor)?;
    let entry = read_string(&mut cursor)?;
    let mut uuid = [0_u8; 16];
    std::io::Read::read_exact(&mut cursor, &mut uuid)?;
    let time = read_i64(&mut cursor)?;
    let state = MessageState::try_from(read_u8(&mut cursor)?).map_err(HistoryError::Corrupt)?;
    let length = read_u32(&mut cursor)? as usize;
    let remaining = body.len().saturating_sub(cursor.position() as usize);
    if length > remaining {
        return Err(HistoryError::Corrupt(
            "a message payload is truncated".to_string(),
        ));
    }
    let mut payload = vec![0_u8; length];
    std::io::Read::read_exact(&mut cursor, &mut payload)?;
    let time = timestamp(time)
        .ok_or_else(|| HistoryError::Corrupt("message time is out of range".to_string()))?;
    let key = ServiceKey {
        protocol,
        transport,
        entry,
    };
    Ok((
        key.clone(),
        Message::from_key(Uuid::from_bytes(uuid), time, &key, state, payload),
    ))
}

fn write_string(data: &mut Vec<u8>, value: &str) -> Result<(), HistoryError> {
    let length = u32::try_from(value.len())
        .map_err(|_| HistoryError::Corrupt("history string is too large".to_string()))?;
    data.extend_from_slice(&length.to_le_bytes());
    data.extend_from_slice(value.as_bytes());
    Ok(())
}

fn read_u8(cursor: &mut Cursor<&[u8]>) -> Result<u8, HistoryError> {
    let mut value = [0_u8; 1];
    std::io::Read::read_exact(cursor, &mut value)?;
    Ok(value[0])
}

fn read_u32(cursor: &mut Cursor<&[u8]>) -> Result<u32, HistoryError> {
    let mut value = [0_u8; 4];
    std::io::Read::read_exact(cursor, &mut value)?;
    Ok(u32::from_le_bytes(value))
}

fn read_i64(cursor: &mut Cursor<&[u8]>) -> Result<i64, HistoryError> {
    let mut value = [0_u8; 8];
    std::io::Read::read_exact(cursor, &mut value)?;
    Ok(i64::from_le_bytes(value))
}

fn read_string(cursor: &mut Cursor<&[u8]>) -> Result<String, HistoryError> {
    let length = read_u32(cursor)? as usize;
    let remaining = cursor
        .get_ref()
        .len()
        .saturating_sub(cursor.position() as usize);
    if length > remaining {
        return Err(HistoryError::Corrupt(
            "a history string is truncated".to_string(),
        ));
    }
    let mut value = vec![0_u8; length];
    std::io::Read::read_exact(cursor, &mut value)?;
    String::from_utf8(value)
        .map_err(|_| HistoryError::Corrupt("a history string is not valid UTF-8".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use hodeco_contract::api::payloads::MessageTimeRange;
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
            protocol: "zwave".to_string(),
            transport: "serial".to_string(),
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
        history.expire_pending(Utc::now()).unwrap();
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
        assert_eq!(
            page.next,
            Some(MessageTimeRange {
                from: None,
                until: Some(second.time),
            })
        );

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
            .list_with_hot(
                None,
                None,
                MessageOrder::NewestFirst,
                10,
                &MessageFilter::default(),
                &hot,
            )
            .unwrap();
        assert_eq!(page.store_total, 3);
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.messages[0].id, newer.id);
        std::fs::remove_dir_all(config.dir).unwrap();
    }

    #[test]
    fn paging_handles_late_records_across_segments() {
        let config = config("out-of-order", 1024 * 1024, 128);
        let history = MessageHistory::open(
            &config,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let base = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let payload = [0_u8; 96];
        for seconds in [10, 1, 9, 2, 8] {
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
