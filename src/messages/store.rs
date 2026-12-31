#[cfg(test)]
use crate::paging::{empty_range, next_bounds};
use chrono::{DateTime, TimeDelta, Utc};
#[cfg(test)]
use hodeco_contract::api::payloads::MessageTimeRange;
use hodeco_contract::catalog::{ProtocolId, TransportId};
#[cfg(test)]
use hodeco_contract::domain::MessageOrder;
use hodeco_contract::domain::{Message, MessageDirection, MessageState, PayloadExpr, ServiceKey};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;
use uuid::Uuid;
const MESSAGE_ENTRY_OVERHEAD: u64 = 29;
const MINIMUM_STORE_SIZE: u64 = 8 * 1024;
const EVENT_QUEUE_CAPACITY: usize = 4096;

fn message_entry_length(payload_length: usize) -> u64 {
    MESSAGE_ENTRY_OVERHEAD + payload_length as u64
}

fn service_entry_length(service: &ServiceKey) -> u64 {
    4 + 2 + 2 + service.entry.len() as u64
}

#[derive(Debug, Clone)]
pub enum StoreEvent {
    New { key: ServiceKey, message: Message },
    StateChanged { key: ServiceKey, message: Message },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageFilter {
    pub states: Vec<MessageState>,
    pub directions: Vec<MessageDirection>,
    pub protocols: Vec<ProtocolId>,
    pub transports: Vec<TransportId>,
    pub services: Vec<ServiceKey>,
    /// Candidate IDs. Empty means no ID restriction.
    pub ids: HashSet<Uuid>,
    pub payload: Option<PayloadExpr>,
}

impl MessageFilter {
    #[cfg(test)]
    pub(crate) fn matches(&self, key: &ServiceKey, message: &Message) -> bool {
        if !self.ids.is_empty() && !self.ids.contains(&message.id) {
            return false;
        }
        self.matches_metadata(key, message)
    }

    /// Matches all list filters except the candidate-ID restriction. `ids` is
    /// used to resolve a known batch of rows; it does not narrow the reported
    /// total of the filtered list.
    pub(crate) fn matches_metadata(&self, key: &ServiceKey, message: &Message) -> bool {
        self.matches_parts(
            key.protocol,
            key.transport,
            key.entry.as_bytes(),
            message.state,
            message.payload.as_slice(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.states.is_empty()
            && self.directions.is_empty()
            && self.protocols.is_empty()
            && self.transports.is_empty()
            && self.services.is_empty()
            && self.ids.is_empty()
            && self.payload.is_none()
    }

    /// Matches a record decoded as borrowed header fields and payload bytes.
    /// Used by the filter index builder to avoid allocating a `Message` for
    /// every history row.
    pub(crate) fn matches_parts(
        &self,
        protocol: ProtocolId,
        transport: TransportId,
        entry: &[u8],
        state: MessageState,
        payload: &[u8],
    ) -> bool {
        if !self.states.is_empty() && !self.states.contains(&state) {
            return false;
        }
        if !self.directions.is_empty() && !self.directions.contains(&state.direction()) {
            return false;
        }
        if !self.protocols.is_empty() && !self.protocols.contains(&protocol) {
            return false;
        }
        if !self.transports.is_empty() && !self.transports.contains(&transport) {
            return false;
        }
        if !self.services.is_empty()
            && !self.services.iter().any(|candidate| {
                candidate.protocol == protocol
                    && candidate.transport == transport
                    && candidate.entry.as_bytes() == entry
            })
        {
            return false;
        }
        if let Some(payload_expr) = &self.payload
            && !payload_expr.matches(payload)
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct MessagePage {
    pub(crate) messages: Vec<Message>,
    pub(crate) next: Option<MessageTimeRange>,
    pub(crate) store_total: u64,
}

#[derive(Debug, Clone)]
pub struct MessageWindow {
    pub messages: Vec<Message>,
    /// Matching rows after timestamp bounds.
    pub total: u64,
    /// Lowest oldest-first row index covered by the page.
    pub position: u64,
    pub store_total: u64,
}

#[derive(Debug, Clone)]
pub struct MessageFind {
    pub message: Option<Message>,
    pub position: Option<u64>,
    pub total: u64,
}

#[derive(Debug)]
struct StoredMessage {
    key: ServiceKey,
    message: Message,
}

#[derive(Debug, Default)]
struct StoreInner {
    entries: VecDeque<StoredMessage>,
    index: HashMap<Uuid, u64>,
    service_counts: HashMap<ServiceKey, u64>,
    next_seq: u64,
    base_seq: u64,
    bytes: u64,
    last_time: Option<DateTime<Utc>>,
}

impl StoreInner {
    fn position(&self, id: &Uuid) -> Option<usize> {
        let seq = *self.index.get(id)?;
        usize::try_from(seq.saturating_sub(self.base_seq)).ok()
    }

    fn next_timestamp(&mut self, now: DateTime<Utc>) -> DateTime<Utc> {
        let time = match self.last_time {
            Some(last) if now <= last => last
                .checked_add_signed(TimeDelta::nanoseconds(1))
                .unwrap_or(now),
            _ => now,
        };
        self.last_time = Some(time);
        time
    }
}

#[derive(Default)]
struct EventQueue {
    events: VecDeque<StoreEvent>,
    reserved: usize,
}

struct EventReservation<'a> {
    store: &'a MessageStore,
    reserved: bool,
    active: bool,
}

impl Drop for EventReservation<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if self.reserved {
            {
                let mut queue = self.store.events.lock();
                queue.reserved = queue.reserved.saturating_sub(1);
            }
            self.store.event_space.notify_waiters();
        }
    }
}

pub struct MessageStore {
    inner: RwLock<StoreInner>,
    max_bytes: u64,
    events: Mutex<EventQueue>,
    event_ready: Notify,
    event_space: Notify,
    accepting_events: AtomicBool,
}

impl MessageStore {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            inner: RwLock::new(StoreInner::default()),
            max_bytes: max_bytes.max(MINIMUM_STORE_SIZE),
            events: Mutex::new(EventQueue::default()),
            event_ready: Notify::new(),
            event_space: Notify::new(),
            accepting_events: AtomicBool::new(true),
        }
    }

    /// Lossless event intake used by the gateway. The internal queue is
    /// bounded; producers use the async recording methods so a slow history
    /// write applies backpressure instead of dropping a frame.
    pub async fn next_event(&self) -> StoreEvent {
        loop {
            // Register interest before checking the queue so a producer that
            // queues between the check and `await` is never missed.
            let notified = self.event_ready.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(event) = self.pop_event() {
                return event;
            }
            notified.await;
        }
    }

    pub fn try_next_event(&self) -> Option<StoreEvent> {
        self.pop_event()
    }

    /// Wakes producers waiting for queue space when the gateway stops. The
    /// remaining records are accepted without a consumer during shutdown.
    pub fn stop_events(&self) {
        self.accepting_events.store(false, Ordering::Release);
        self.event_space.notify_waiters();
    }

    fn pop_event(&self) -> Option<StoreEvent> {
        let event = self.events.lock().events.pop_front();
        if event.is_some() {
            self.event_space.notify_waiters();
        }
        event
    }

    fn queue_event(&self, event: StoreEvent) {
        self.events.lock().events.push_back(event);
        self.event_ready.notify_one();
    }

    fn queue_reserved_event(&self, event: StoreEvent, mut reservation: EventReservation<'_>) {
        let mut queue = self.events.lock();
        if reservation.reserved {
            queue.reserved = queue.reserved.saturating_sub(1);
        }
        queue.events.push_back(event);
        reservation.active = false;
        drop(queue);
        self.event_ready.notify_one();
    }

    async fn reserve_event_space(&self) -> EventReservation<'_> {
        loop {
            // `notify_waiters` does not store a permit, so the future must be
            // registered before the queue is checked. Otherwise a pop between
            // the check and `await` is lost and the producer waits forever.
            let notified = self.event_space.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut queue = self.events.lock();
                if !self.accepting_events.load(Ordering::Acquire) {
                    return EventReservation {
                        store: self,
                        reserved: false,
                        active: true,
                    };
                }
                if queue.events.len() + queue.reserved < EVENT_QUEUE_CAPACITY {
                    queue.reserved += 1;
                    return EventReservation {
                        store: self,
                        reserved: true,
                        active: true,
                    };
                }
            }
            notified.await;
        }
    }

    /// Records a message and waits for space in the lossless gateway queue.
    /// Serial services use this method so a slow disk slows the link instead
    /// of losing history, task triggers, or state records.
    pub async fn record(
        &self,
        service: &ServiceKey,
        payload: &[u8],
        state: MessageState,
    ) -> Message {
        let reservation = self.reserve_event_space().await;
        self.register_reserved(service, payload, state, reservation)
    }

    /// Updates a message state and waits for space in the gateway queue.
    pub async fn record_state(&self, id: Uuid, state: MessageState) -> Option<Message> {
        let reservation = self.reserve_event_space().await;
        self.update_state_reserved(id, state, reservation)
    }

    fn len(&self) -> usize {
        self.inner.read().entries.len()
    }

    pub fn bytes(&self) -> u64 {
        self.inner.read().bytes
    }

    /// Seeds the monotonic timestamp cursor from persisted history. After a
    /// clock rollback, new messages still sort after the retained history.
    pub fn seed_latest_time(&self, time: Option<DateTime<Utc>>) {
        self.inner.write().last_time = time;
    }

    /// Registers a message immediately without waiting for gateway queue
    /// space. Service loops use [`record`](Self::record) so a slow history
    /// write applies backpressure; this form is for tests and fixtures.
    pub fn register(&self, service: &ServiceKey, payload: &[u8], state: MessageState) -> Message {
        self.register_inner(service, payload, state, None)
    }

    fn register_reserved(
        &self,
        service: &ServiceKey,
        payload: &[u8],
        state: MessageState,
        reservation: EventReservation<'_>,
    ) -> Message {
        self.register_inner(service, payload, state, Some(reservation))
    }

    fn register_inner(
        &self,
        service: &ServiceKey,
        payload: &[u8],
        state: MessageState,
        reservation: Option<EventReservation<'_>>,
    ) -> Message {
        let mut inner = self.inner.write();

        let entry_length = message_entry_length(payload.len());

        loop {
            // Recompute the service overhead every time: evicting a message can
            // remove the last entry for the incoming service, and the new
            // message then has to re-add that overhead.
            let service_length = if inner.service_counts.contains_key(service) {
                0
            } else {
                service_entry_length(service)
            };
            if inner.bytes + entry_length + service_length <= self.max_bytes {
                break;
            }
            let Some(front) = inner.entries.pop_front() else {
                break;
            };
            inner.index.remove(&front.message.id);
            inner.bytes -= message_entry_length(front.message.payload.len());

            let count = inner
                .service_counts
                .get_mut(&front.key)
                .expect("service count must exist for stored message");
            *count -= 1;
            if *count == 0 {
                inner.service_counts.remove(&front.key);
                inner.bytes -= service_entry_length(&front.key);
            }

            inner.base_seq += 1;
        }

        let time = inner.next_timestamp(Utc::now());
        let message = Message::from_key(Uuid::new_v4(), time, service, state, payload.to_vec());

        let seq = inner.next_seq;
        inner.next_seq += 1;
        let new_service = !inner.service_counts.contains_key(service);
        if new_service {
            inner.bytes += service_entry_length(service);
        }
        inner.bytes += entry_length;
        inner.entries.push_back(StoredMessage {
            key: service.clone(),
            message: message.clone(),
        });
        inner.index.insert(message.id, seq);
        if new_service {
            inner.service_counts.insert(service.clone(), 1);
        } else {
            *inner
                .service_counts
                .get_mut(service)
                .expect("service count was checked above") += 1;
        }

        drop(inner);

        let event = StoreEvent::New {
            key: service.clone(),
            message: message.clone(),
        };
        if let Some(reservation) = reservation {
            self.queue_reserved_event(event, reservation);
        } else {
            self.queue_event(event);
        }
        message
    }

    /// Updates a message state immediately without waiting for gateway queue
    /// space. Service loops use [`record_state`](Self::record_state); this
    /// form is for tests and fixtures.
    pub fn update_state(&self, id: Uuid, state: MessageState) -> Option<Message> {
        self.update_state_inner(id, state, None)
    }

    fn update_state_reserved(
        &self,
        id: Uuid,
        state: MessageState,
        reservation: EventReservation<'_>,
    ) -> Option<Message> {
        self.update_state_inner(id, state, Some(reservation))
    }

    fn update_state_inner(
        &self,
        id: Uuid,
        state: MessageState,
        reservation: Option<EventReservation<'_>>,
    ) -> Option<Message> {
        let (key, message) = {
            let mut inner = self.inner.write();
            let position = inner.position(&id)?;
            // A pending message gets its final timestamp when it becomes
            // terminal. This keeps history append order aligned with time
            // order even when outgoing messages complete after newer traffic.
            let finalize = inner.entries.get(position).is_some_and(|entry| {
                entry.message.state == MessageState::OutgoingPending
                    && state != MessageState::OutgoingPending
            });
            let timestamp = finalize.then(|| inner.next_timestamp(Utc::now()));
            let entry = inner.entries.get_mut(position)?;
            if let Some(timestamp) = timestamp {
                entry.message.time = timestamp;
            }
            entry.message.state = state;
            (entry.key.clone(), entry.message.clone())
        };

        let event = StoreEvent::StateChanged {
            key,
            message: message.clone(),
        };
        if let Some(reservation) = reservation {
            self.queue_reserved_event(event, reservation);
        } else {
            self.queue_event(event);
        }
        Some(message)
    }

    pub fn get(&self, id: Uuid) -> Option<Message> {
        let inner = self.inner.read();
        let position = inner.position(&id)?;
        inner
            .entries
            .get(position)
            .map(|entry| entry.message.clone())
    }

    /// Lists messages in timestamp order.
    ///
    /// `from` is inclusive and `until` is exclusive. The returned `next` bound
    /// pair continues from the last row in the same paging direction.
    ///
    /// Production listing goes through the persistent history; this remains as
    /// a focused in-memory query for unit tests.
    #[cfg(test)]
    pub(crate) fn list(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: usize,
        filter: &MessageFilter,
    ) -> MessagePage {
        let inner = self.inner.read();
        let length = inner.entries.len();
        let store_total = length as u64;
        let limit = limit.max(1);

        let empty = MessagePage {
            messages: Vec::new(),
            next: None,
            store_total,
        };
        if empty_range(from, until) {
            return empty;
        }

        let start = from.map_or(0, |from| {
            inner
                .entries
                .partition_point(|entry| entry.message.time < from)
        });
        let end = until.map_or(length, |until| {
            inner
                .entries
                .partition_point(|entry| entry.message.time < until)
        });
        if start >= end {
            return empty;
        }

        let positions: Box<dyn Iterator<Item = usize> + '_> = if filter.ids.is_empty() {
            if order == MessageOrder::OldestFirst {
                Box::new(start..end)
            } else {
                Box::new((start..end).rev())
            }
        } else {
            let mut seen = HashSet::new();
            let mut candidates = Vec::new();
            for id in &filter.ids {
                if !seen.insert(*id) {
                    continue;
                }
                let Some(position) = inner.position(id) else {
                    continue;
                };
                if position < start || position >= end {
                    continue;
                }
                candidates.push(position);
            }
            candidates.sort_unstable();
            if order == MessageOrder::NewestFirst {
                candidates.reverse();
            }
            Box::new(candidates.into_iter())
        };

        let mut messages = Vec::with_capacity(limit.min(end - start));
        let mut has_more = false;
        for position in positions {
            let entry = &inner.entries[position];
            if !filter.matches(&entry.key, &entry.message) {
                continue;
            }
            if messages.len() == limit {
                has_more = true;
                break;
            }
            messages.push(entry.message.clone());
        }

        let next = if has_more {
            messages
                .last()
                .map(|message| next_bounds(order, from, until, message.time))
        } else {
            None
        };

        MessagePage {
            messages,
            next,
            store_total,
        }
    }

    /// Returns live entries newer than `after`, preserving order. Listing uses
    /// this with the newest history timestamp so a query does not clone the
    /// whole hot store while only the unwritten tail can contribute rows.
    pub fn snapshot_after(&self, after: Option<DateTime<Utc>>) -> Vec<(ServiceKey, Message)> {
        let inner = self.inner.read();
        // Finalizing a pending message assigns a new timestamp in place, so
        // the entry vector is not guaranteed to stay timestamp-ordered. Scan
        // the compact entries and clone only the unwritten tail.
        inner
            .entries
            .iter()
            .filter(|entry| after.is_none_or(|after| entry.message.time > after))
            .map(|entry| (entry.key.clone(), entry.message.clone()))
            .collect()
    }
}

impl std::fmt::Debug for MessageStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageStore")
            .field("len", &self.len())
            .field("bytes", &self.bytes())
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    fn key(entry: &str) -> ServiceKey {
        ServiceKey {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: entry.to_string(),
        }
    }

    fn list(store: &MessageStore, filter: &MessageFilter) -> MessagePage {
        store.list(None, None, MessageOrder::OldestFirst, 100, filter)
    }

    #[test]
    fn stores_messages_in_insertion_order_with_increasing_timestamps() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");

        let first = store.register(&key, &[1], MessageState::Incoming);
        let second = store.register(&key, &[2], MessageState::Outgoing);
        let third = store.register(&key, &[3], MessageState::Incoming);

        assert!(first.time < second.time);
        assert!(second.time < third.time);
        let page = list(&store, &MessageFilter::default());
        assert_eq!(
            page.messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id, second.id, third.id]
        );
        assert!(page.next.is_none());
        assert_eq!(page.store_total, 3);
        assert!(matches!(
            page.messages[0].service,
            hodeco_contract::domain::ServiceRef::Key { .. }
        ));
    }

    #[test]
    fn finalizing_a_pending_message_assigns_a_new_monotonic_timestamp() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");

        let first = store.register(&key, &[1], MessageState::OutgoingPending);
        let second = store.register(&key, &[2], MessageState::Incoming);
        let finalized = store
            .update_state(first.id, MessageState::Outgoing)
            .expect("pending message");

        assert_eq!(finalized.state, MessageState::Outgoing);
        assert!(
            finalized.time > second.time,
            "finalization must move the message after newer traffic"
        );
        assert_eq!(store.get(first.id).unwrap().time, finalized.time);
        assert_eq!(store.get(second.id).unwrap().state, MessageState::Incoming);
    }

    #[test]
    fn seeded_history_time_keeps_new_messages_monotonic() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let future = Utc::now() + TimeDelta::days(1);
        store.seed_latest_time(Some(future));

        let message = store.register(&key, &[1], MessageState::Incoming);
        assert!(
            message.time > future,
            "a clock rollback must not move new history before retained rows"
        );
    }

    #[test]
    fn filters_by_direction_protocol_transport_and_payload_bytes() {
        let store = MessageStore::new(1024 * 1024);
        let zwave = key("COM4");
        let other_protocol: ProtocolId = 42;
        let other_transport: TransportId = 43;
        let other = ServiceKey {
            protocol: other_protocol,
            transport: other_transport,
            entry: "127.0.0.1:8080".to_string(),
        };
        store.register(&zwave, b"Hello", MessageState::Incoming);
        let outgoing = store.register(&other, b"world", MessageState::OutgoingPending);

        let filter = MessageFilter {
            directions: vec![MessageDirection::Outgoing],
            protocols: vec![other_protocol],
            transports: vec![other_transport],
            payload: Some(PayloadExpr::anywhere(b"orl".to_vec())),
            ..Default::default()
        };
        assert_eq!(list(&store, &filter).messages[0].id, outgoing.id);

        store.update_state(outgoing.id, MessageState::Outgoing);
        assert_eq!(
            store.get(outgoing.id).unwrap().state,
            MessageState::Outgoing
        );
    }

    #[test]
    fn filters_by_ids_without_duplicates() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let first = store.register(&key, &[1], MessageState::Incoming);
        let second = store.register(&key, &[2], MessageState::Incoming);
        let third = store.register(&key, &[3], MessageState::Incoming);

        let filter = MessageFilter {
            ids: HashSet::from([third.id, first.id, Uuid::new_v4()]),
            ..Default::default()
        };
        let newest = store.list(None, None, MessageOrder::NewestFirst, 10, &filter);
        assert_eq!(
            newest
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![third.id, first.id]
        );
        let oldest = list(&store, &filter);
        assert_eq!(
            oldest
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id, third.id]
        );
        assert!(
            !oldest
                .messages
                .iter()
                .any(|message| message.id == second.id)
        );
    }

    #[test]
    fn paginates_newest_first_with_time_bounds() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let messages: Vec<Message> = (0..5)
            .map(|value| store.register(&key, &[value], MessageState::Incoming))
            .collect();

        let first = store.list(
            None,
            None,
            MessageOrder::NewestFirst,
            2,
            &MessageFilter::default(),
        );
        assert_eq!(
            first
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![messages[4].id, messages[3].id]
        );
        let next = first.next.expect("next bounds");
        assert_eq!(next.from, None);
        assert_eq!(next.until, Some(messages[3].time));

        let second = store.list(
            next.from,
            next.until,
            MessageOrder::NewestFirst,
            2,
            &MessageFilter::default(),
        );
        assert_eq!(
            second
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![messages[2].id, messages[1].id]
        );
        let next = second.next.expect("next bounds");
        let third = store.list(
            next.from,
            next.until,
            MessageOrder::NewestFirst,
            2,
            &MessageFilter::default(),
        );
        assert_eq!(third.messages[0].id, messages[0].id);
        assert!(third.next.is_none());
    }

    #[test]
    fn snapshot_after_keeps_only_the_unwritten_tail() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let messages: Vec<Message> = (0..4)
            .map(|value| store.register(&key, &[value], MessageState::Incoming))
            .collect();

        let all = store.snapshot_after(None);
        assert_eq!(all.len(), messages.len());
        let tail = store.snapshot_after(Some(messages[1].time));
        assert_eq!(
            tail.iter()
                .map(|(_, message)| message.id)
                .collect::<Vec<_>>(),
            vec![messages[2].id, messages[3].id]
        );
        assert!(store.snapshot_after(Some(messages[3].time)).is_empty());
    }

    #[test]
    fn paginates_oldest_first_with_inclusive_from() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let messages: Vec<Message> = (0..4)
            .map(|value| store.register(&key, &[value], MessageState::Incoming))
            .collect();

        let first = store.list(
            None,
            None,
            MessageOrder::OldestFirst,
            2,
            &MessageFilter::default(),
        );
        assert_eq!(first.messages[0].id, messages[0].id);
        assert_eq!(first.messages[1].id, messages[1].id);
        let next = first.next.expect("next bounds");
        let expected = messages[1]
            .time
            .checked_add_signed(TimeDelta::nanoseconds(1))
            .unwrap();
        assert_eq!(next.from, Some(expected));
        assert_eq!(next.until, None);

        let second = store.list(
            next.from,
            next.until,
            MessageOrder::OldestFirst,
            2,
            &MessageFilter::default(),
        );
        assert_eq!(second.messages[0].id, messages[2].id);
        assert_eq!(second.messages[1].id, messages[3].id);
        assert!(second.next.is_none());
    }

    #[test]
    fn time_bounds_are_inclusive_and_exclusive() {
        let store = MessageStore::new(1024 * 1024);
        let key = key("COM3");
        let first = store.register(&key, &[1], MessageState::Incoming);
        let second = store.register(&key, &[2], MessageState::Incoming);

        let page = store.list(
            Some(first.time),
            Some(second.time),
            MessageOrder::OldestFirst,
            10,
            &MessageFilter::default(),
        );
        assert_eq!(
            page.messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id]
        );

        let empty = store.list(
            Some(second.time),
            Some(second.time),
            MessageOrder::OldestFirst,
            10,
            &MessageFilter::default(),
        );
        assert!(empty.messages.is_empty());
    }

    #[test]
    fn eviction_recounts_service_overhead_when_the_last_entry_is_replaced() {
        let store = MessageStore::new(MINIMUM_STORE_SIZE);
        let first = key("COM3");
        let second = key("COM4");
        let payload = vec![0_u8; 3000];

        store.register(&first, &payload, MessageState::Incoming);
        store.register(&second, &payload, MessageState::Incoming);
        // This evicts the only `first` message and must add its service
        // overhead again for the incoming message.
        store.register(&first, &payload, MessageState::Incoming);

        let entries = store.snapshot_after(None);
        let bytes = store.bytes();
        let mut expected = 0;
        let mut services = HashSet::new();
        for (key, message) in &entries {
            expected += message_entry_length(message.payload.len());
            if services.insert(key.clone()) {
                expected += service_entry_length(key);
            }
        }
        assert_eq!(bytes, expected);
        assert!(bytes <= MINIMUM_STORE_SIZE);
    }

    #[test]
    fn evicts_oldest_messages_by_size() {
        let store = MessageStore::new(MINIMUM_STORE_SIZE);
        let key = key("COM3");
        let payload = vec![0_u8; 2048];

        let mut ids = Vec::new();
        for _ in 0..8 {
            ids.push(store.register(&key, &payload, MessageState::Incoming).id);
        }

        assert!(store.bytes() <= MINIMUM_STORE_SIZE);
        assert!(store.len() < ids.len());
        assert!(store.get(ids[0]).is_none());
        assert!(store.get(*ids.last().unwrap()).is_some());
    }

    #[test]
    fn queues_only_new_messages_when_evicting() {
        let store = MessageStore::new(MINIMUM_STORE_SIZE);
        let key = key("COM3");
        let payload = vec![0_u8; 4096];

        store.register(&key, &payload, MessageState::Incoming);
        store.register(&key, &payload, MessageState::Incoming);

        let mut new_count = 0;
        while let Some(event) = store.try_next_event() {
            match event {
                StoreEvent::New { .. } => new_count += 1,
                StoreEvent::StateChanged { .. } => {}
            }
        }
        assert_eq!(new_count, 2);
        assert_eq!(store.len(), 1);
    }

    #[tokio::test]
    async fn queued_recorders_wait_for_gateway_capacity() {
        let store = std::sync::Arc::new(MessageStore::new(1024 * 1024));
        let key = key("COM3");
        for index in 0..EVENT_QUEUE_CAPACITY {
            store.register(&key, &[index as u8], MessageState::Incoming);
        }

        let producer = tokio::spawn({
            let store = store.clone();
            let key = key.clone();
            async move {
                store.record(&key, &[0], MessageState::Incoming).await;
            }
        });
        tokio::task::yield_now().await;
        assert!(
            !producer.is_finished(),
            "a full queue must apply backpressure"
        );

        assert!(store.try_next_event().is_some());
        tokio::time::timeout(std::time::Duration::from_secs(1), producer)
            .await
            .expect("the recorder resumes after the gateway drains a row")
            .expect("the recorder task succeeds");
    }

    #[tokio::test]
    async fn concurrent_recorders_reserve_queue_capacity_atomically() {
        let store = std::sync::Arc::new(MessageStore::new(1024 * 1024));
        let key = key("COM3");
        for index in 0..EVENT_QUEUE_CAPACITY - 1 {
            store.register(&key, &[index as u8], MessageState::Incoming);
        }

        let spawn_recorder = |store: std::sync::Arc<MessageStore>, key: ServiceKey| {
            tokio::spawn(async move {
                store.record(&key, &[0], MessageState::Incoming).await;
            })
        };
        let first = spawn_recorder(store.clone(), key.clone());
        let second = spawn_recorder(store.clone(), key);
        tokio::task::yield_now().await;
        assert_ne!(
            first.is_finished(),
            second.is_finished(),
            "only one producer may take the last queue slot"
        );

        assert!(store.try_next_event().is_some());
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            if first.is_finished() {
                second.await.unwrap();
            } else {
                first.await.unwrap();
            }
        })
        .await
        .expect("the waiting recorder resumes after the gateway drains a row");
    }
}
