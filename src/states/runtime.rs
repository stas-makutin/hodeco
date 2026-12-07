//! Compiled state definitions, freshness tracking, latest values, and the
//! in-memory manual poll queue.

use crate::automation::AutomationSnapshot;
use crate::services::registry::ServiceRegistry;
use crate::states::zwave;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::config::StateEngineConfig;
use hodeco_contract::domain::{Message, ServiceKey, ServiceRef};
use hodeco_contract::domain::{
    MessageState, StateDefinition, StateDetail, StateInfo, StateLatestPoint, StatePointInfo,
    StatePollReason, StateRecord, StateRequest, StateResponse, StateSource, StateTarget,
    StateUpdate,
};
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PointKey {
    pub state_id: String,
    pub target_id: String,
    pub probe_id: String,
    pub device: String,
}

impl PointKey {
    pub fn new(state_id: &str, target_id: &str, probe_id: &str, device: &str) -> Self {
        Self {
            state_id: state_id.to_string(),
            target_id: target_id.to_string(),
            probe_id: probe_id.to_string(),
            device: device.to_string(),
        }
    }

    /// Tuple form used by state-history lookups.
    pub fn record_key(&self) -> (String, String, String, String) {
        (
            self.state_id.clone(),
            self.target_id.clone(),
            self.probe_id.clone(),
            self.device.clone(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeKey {
    pub state_id: String,
    pub target_id: String,
    pub device: String,
}

#[derive(Debug, Clone)]
pub struct CompiledPoint {
    pub key: PointKey,
    pub node: u8,
    pub service: ServiceKey,
    pub interval: Duration,
    pub enabled: bool,
    pub request: Option<StateRequest>,
    pub responses: Vec<StateResponse>,
    pub updates: Vec<StateUpdate>,
    /// Bit masks aligned with `updates`; empty means exact `params` matching.
    pub update_masks: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
pub struct CompiledStates {
    pub points: BTreeMap<PointKey, CompiledPoint>,
    /// Point keys grouped by service so message handling only scans one
    /// controller's points.
    pub points_by_service: BTreeMap<ServiceKey, Vec<PointKey>>,
    pub state_errors: BTreeMap<String, String>,
}

impl CompiledStates {
    pub fn compile(snapshot: &AutomationSnapshot, registry: &ServiceRegistry) -> Self {
        let mut compiled = Self::default();
        for state in snapshot.states.values() {
            for target in &state.targets {
                compile_target(&mut compiled, state, target, registry);
            }
        }
        compiled
    }

    pub fn points_for_service(&self, service: &ServiceKey) -> impl Iterator<Item = &CompiledPoint> {
        self.points_by_service
            .get(service)
            .into_iter()
            .flatten()
            .filter_map(|key| self.points.get(key))
    }
}

fn compile_target(
    compiled: &mut CompiledStates,
    state: &StateDefinition,
    target: &StateTarget,
    registry: &ServiceRegistry,
) {
    let service = match registry.resolve(&target.service) {
        Ok(service) => service,
        Err(error) => {
            crate::logging::warn!(
                state = %state.id,
                target = %target.id,
                error = %error,
                "state target service is unavailable"
            );
            compiled
                .state_errors
                .entry(state.id.clone())
                .or_insert_with(|| format!("target '{}': {error}", target.id));
            return;
        }
    };
    if service.protocol != crate::services::catalog::PROTOCOL_ZWAVE {
        crate::logging::warn!(
            state = %state.id,
            target = %target.id,
            protocol = %service.protocol,
            "state target protocol is not supported"
        );
        compiled
            .state_errors
            .entry(state.id.clone())
            .or_insert_with(|| {
                format!(
                    "target '{}': protocol '{}' is not supported by the state collector",
                    target.id, service.protocol
                )
            });
        return;
    }
    let interval = target
        .interval
        .map(|interval| interval.as_std())
        .unwrap_or(Duration::from_secs(60));
    for address in &target.addresses {
        let Ok(node) = address.parse::<u8>() else {
            continue;
        };
        if !(1..=232).contains(&node) {
            continue;
        }
        for probe in &target.probes {
            if probe.request.is_none() && probe.responses.is_empty() && probe.updates.is_empty() {
                continue;
            }
            let key = PointKey::new(&state.id, &target.id, &probe.id, address);
            compiled
                .points_by_service
                .entry(service.clone())
                .or_default()
                .push(key.clone());
            compiled.points.insert(
                key.clone(),
                CompiledPoint {
                    key,
                    node,
                    service: service.clone(),
                    interval,
                    enabled: state.enabled,
                    request: probe.request.clone(),
                    responses: probe.responses.clone(),
                    updates: probe.updates.clone(),
                    update_masks: probe.updates.iter().map(compile_update_mask).collect(),
                },
            );
        }
    }
}

fn compile_update_mask(update: &StateUpdate) -> Vec<u8> {
    let StateRequest::ZWave(command) = update;
    let mut mask = command.mask.as_slice().to_vec();
    while mask.last() == Some(&0) {
        mask.pop();
    }
    mask
}

#[derive(Debug, Clone)]
struct InFlight {
    deadline: DateTime<Utc>,
    reason: StatePollReason,
}

#[derive(Debug, Clone, Default)]
struct PointRuntime {
    last_observed: Option<DateTime<Utc>>,
    last_polled: Option<DateTime<Utc>>,
    next_due: Option<DateTime<Utc>>,
    in_flight: Option<InFlight>,
    last_error: Option<String>,
    timeout_count: u64,
    last_poll_reason: Option<StatePollReason>,
}

impl PointRuntime {
    fn refresh_due(&mut self, interval: Duration) {
        let base = match (self.last_observed, self.last_polled) {
            (Some(observed), Some(polled)) => Some(observed.max(polled)),
            (Some(observed), None) => Some(observed),
            (None, Some(polled)) => Some(polled),
            (None, None) => None,
        };
        // A newly configured point has no observation or poll timestamp yet.
        // Keep the caller's initial due time instead of clearing it.
        if let Some(base) = base {
            self.next_due = Some(base + duration_delta(interval));
        }
    }
}

fn duration_delta(duration: Duration) -> TimeDelta {
    TimeDelta::from_std(duration).unwrap_or_else(|_| TimeDelta::zero())
}

#[derive(Debug, Default)]
struct RuntimeInner {
    points: BTreeMap<PointKey, PointRuntime>,
    latest: BTreeMap<PointKey, StateRecord>,
    manual: BTreeSet<PointKey>,
    service_slots: BTreeMap<ServiceKey, DateTime<Utc>>,
    last_record_time: i64,
}

#[derive(Debug, Clone)]
pub struct StateSelection {
    pub service: ServiceKey,
    pub node: NodeKey,
    pub keys: Vec<PointKey>,
    pub manual: bool,
}

pub struct StateRuntime {
    engine: StateEngineConfig,
    compiled: RwLock<Arc<CompiledStates>>,
    inner: Mutex<RuntimeInner>,
    wake: Notify,
}

impl StateRuntime {
    pub fn new(
        engine: StateEngineConfig,
        compiled: Arc<CompiledStates>,
        latest: Vec<StateRecord>,
    ) -> Self {
        let mut inner = RuntimeInner::default();
        let now = Utc::now();
        for (key, point) in &compiled.points {
            let mut runtime = PointRuntime::default();
            if point.request.is_some() {
                runtime.next_due = Some(now);
            }
            inner.points.insert(key.clone(), runtime);
        }
        for record in latest {
            let key = PointKey::new(
                &record.state_id,
                &record.target_id,
                &record.probe_id,
                &record.device,
            );
            if let Some(point) = inner.points.get_mut(&key) {
                point.last_observed = Some(record.time);
                if compiled.points[&key].request.is_some() {
                    point.refresh_due(compiled.points[&key].interval);
                }
                inner.last_record_time = inner
                    .last_record_time
                    .max(record.time.timestamp_nanos_opt().unwrap_or_default());
                inner.latest.insert(key, record);
            }
        }
        Self {
            engine,
            compiled: RwLock::new(compiled),
            inner: Mutex::new(inner),
            wake: Notify::new(),
        }
    }

    pub fn compiled(&self) -> Arc<CompiledStates> {
        self.compiled.read().clone()
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub async fn wait_for_wake(&self) {
        self.wake.notified().await;
    }

    pub fn reconfigure(&self, compiled: Arc<CompiledStates>) {
        let mut inner = self.inner.lock();
        let now = Utc::now();
        inner
            .points
            .retain(|key, _| compiled.points.contains_key(key));
        inner
            .latest
            .retain(|key, _| compiled.points.contains_key(key));
        inner.manual.retain(|key| compiled.points.contains_key(key));
        inner
            .service_slots
            .retain(|service, _| compiled.points_by_service.contains_key(service));
        for (key, point) in &compiled.points {
            let runtime = inner.points.entry(key.clone()).or_insert_with(|| {
                let mut runtime = PointRuntime::default();
                if point.request.is_some() {
                    runtime.next_due = Some(now);
                }
                runtime
            });
            if point.request.is_some() {
                if runtime.next_due.is_none() {
                    runtime.next_due = Some(now);
                }
                runtime.refresh_due(point.interval);
            } else {
                runtime.next_due = None;
                runtime.in_flight = None;
            }
        }
        drop(inner);
        *self.compiled.write() = compiled;
        self.wake();
    }

    /// Observe an incoming message. Returns the records to append and publish.
    pub fn observe_incoming(&self, key: &ServiceKey, message: &Message) -> Vec<StateRecord> {
        if message.state != MessageState::Incoming {
            return Vec::new();
        }
        let compiled = self.compiled.read().clone();
        let matched: Vec<&CompiledPoint> = compiled
            .points_for_service(key)
            .filter(|point| {
                point.enabled
                    && point.responses.iter().any(|response| {
                        let (class, command, params, endpoint) = zwave::response_parts(response);
                        zwave::matches_incoming(
                            message.payload.as_slice(),
                            point.node,
                            class,
                            command,
                            params,
                            endpoint,
                        )
                    })
            })
            .collect();
        if matched.is_empty() {
            return Vec::new();
        }
        let mut records = Vec::with_capacity(matched.len());
        let mut inner = self.inner.lock();
        for point in matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            let reason = inner
                .points
                .get(&point.key)
                .and_then(|state| state.in_flight.as_ref())
                .map(|flight| flight.reason);
            let source = match reason {
                Some(StatePollReason::Scheduled | StatePollReason::Manual) => StateSource::Polled,
                None => StateSource::Unsolicited,
            };
            let record = self.make_record(&mut inner, point, message, source, message.time);
            self.observe_point(&mut inner, point, &record);
            records.push(record);
        }
        records
    }

    /// Observe an outgoing message only after it reaches the successful
    /// `Outgoing` state. Returns optimistic records.
    pub fn observe_outgoing(&self, key: &ServiceKey, message: &Message) -> Vec<StateRecord> {
        if message.state != MessageState::Outgoing {
            return Vec::new();
        }
        let compiled = self.compiled.read().clone();
        let multi = zwave::parse_send_data_multi(message.payload.as_slice());
        let matched: Vec<&CompiledPoint> =
            compiled
                .points_for_service(key)
                .filter(|point| {
                    point.enabled
                        && !point.updates.is_empty()
                        && point.updates.iter().zip(point.update_masks.iter()).any(
                            |(update, mask)| {
                                let Some((class, command, params, endpoint)) =
                                    zwave::request_parts(update)
                                else {
                                    return false;
                                };
                                let mask = (!mask.is_empty()).then_some(mask.as_slice());
                                let params = match mask {
                                    Some(mask) => params.get(..mask.len()).unwrap_or_default(),
                                    None => params,
                                };
                                if let Some(multi) = multi {
                                    multi.nodes.contains(&point.node)
                                        && zwave::matches_multi_update(
                                            multi.command_data,
                                            class,
                                            command,
                                            Some(params),
                                            mask,
                                            endpoint,
                                        )
                                } else {
                                    zwave::matches_outgoing(
                                        message.payload.as_slice(),
                                        point.node,
                                        class,
                                        command,
                                        Some(params),
                                        mask,
                                        endpoint,
                                    )
                                }
                            },
                        )
                })
                .collect();
        if matched.is_empty() {
            return Vec::new();
        }
        let mut records = Vec::with_capacity(matched.len());
        let mut inner = self.inner.lock();
        for point in matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            let record = self.make_record(
                &mut inner,
                point,
                message,
                StateSource::Optimistic,
                Utc::now(),
            );
            self.observe_point(&mut inner, point, &record);
            records.push(record);
        }
        records
    }

    fn make_record(
        &self,
        inner: &mut RuntimeInner,
        point: &CompiledPoint,
        message: &Message,
        source: StateSource,
        base: DateTime<Utc>,
    ) -> StateRecord {
        let base_nanos = base.timestamp_nanos_opt().unwrap_or_default();
        let time = if base_nanos > inner.last_record_time {
            base_nanos
        } else {
            inner.last_record_time.saturating_add(1)
        };
        inner.last_record_time = time;
        StateRecord {
            id: Uuid::new_v4(),
            time: DateTime::from_timestamp_nanos(time),
            state_id: point.key.state_id.clone(),
            target_id: point.key.target_id.clone(),
            probe_id: point.key.probe_id.clone(),
            device: point.key.device.clone(),
            service: ServiceRef::from(&point.service),
            source,
            message_id: Some(message.id),
            payload: message.payload.clone(),
        }
    }

    fn observe_point(&self, inner: &mut RuntimeInner, point: &CompiledPoint, record: &StateRecord) {
        let interval = point.interval;
        let state = inner.points.entry(point.key.clone()).or_default();
        state.last_observed = Some(
            state
                .last_observed
                .map_or(record.time, |time| time.max(record.time)),
        );
        state.in_flight = None;
        state.last_error = None;
        if point.request.is_some() {
            state.refresh_due(interval);
        }
        inner
            .latest
            .entry(point.key.clone())
            .and_modify(|current| {
                if record.time >= current.time {
                    *current = record.clone();
                }
            })
            .or_insert_with(|| record.clone());
    }

    pub fn expire(&self, now: DateTime<Utc>) {
        let compiled = self.compiled.read().clone();
        let mut inner = self.inner.lock();
        for (key, state) in &mut inner.points {
            let Some(flight) = &state.in_flight else {
                continue;
            };
            if flight.deadline > now {
                continue;
            }
            state.in_flight = None;
            state.last_error = Some("response timeout".to_string());
            state.timeout_count += 1;
            if let Some(point) = compiled.points.get(key) {
                state.refresh_due(point.interval);
            }
        }
    }

    pub fn mark_sent(
        &self,
        key: &PointKey,
        reason: StatePollReason,
        now: DateTime<Utc>,
        timeout: Duration,
    ) {
        let compiled = self.compiled.read().clone();
        let Some(point) = compiled.points.get(key) else {
            return;
        };
        let interval = point.interval;
        let mut inner = self.inner.lock();
        let state = inner.points.entry(key.clone()).or_default();
        state.last_polled = Some(now);
        state.last_poll_reason = Some(reason);
        state.in_flight = Some(InFlight {
            deadline: now + duration_delta(timeout),
            reason,
        });
        state.last_error = None;
        state.refresh_due(interval);
    }

    pub fn mark_failed(&self, key: &PointKey, error: String, now: DateTime<Utc>) {
        let compiled = self.compiled.read().clone();
        let Some(point) = compiled.points.get(key) else {
            return;
        };
        let interval = point.interval;
        let mut inner = self.inner.lock();
        let state = inner.points.entry(key.clone()).or_default();
        state.last_polled = Some(now);
        state.in_flight = None;
        state.last_error = Some(error);
        state.refresh_due(interval);
    }

    /// Selects one node slot for a service. Manual points take precedence;
    /// otherwise the earliest due node wins.
    pub fn select_node(&self, now: DateTime<Utc>, service: &ServiceKey) -> Option<StateSelection> {
        let compiled = self.compiled.read().clone();
        let mut inner = self.inner.lock();
        if let Some(last) = inner.service_slots.get(service)
            && now - *last < duration_delta(self.engine.min_poll_interval.as_std())
        {
            return None;
        }

        let mut candidates: BTreeMap<NodeKey, (bool, DateTime<Utc>, Vec<PointKey>)> =
            BTreeMap::new();
        for point in compiled.points_for_service(service) {
            if !point.enabled || point.request.is_none() {
                continue;
            }
            let key = &point.key;
            let Some(runtime) = inner.points.get(key) else {
                continue;
            };
            if runtime.in_flight.is_some() {
                continue;
            }
            let manual = inner.manual.contains(key);
            let due = runtime.next_due.is_some_and(|due| due <= now);
            if !manual && !due {
                continue;
            }
            let node = NodeKey {
                state_id: key.state_id.clone(),
                target_id: key.target_id.clone(),
                device: key.device.clone(),
            };
            let entry = candidates.entry(node).or_insert((false, now, Vec::new()));
            entry.0 |= manual;
            if let Some(next_due) = runtime.next_due {
                entry.1 = entry.1.min(next_due);
            }
            entry.2.push(key.clone());
        }
        let (node, (manual, _, mut keys)) =
            candidates
                .into_iter()
                .min_by_key(|(node, (manual, due, _))| {
                    (
                        !*manual,
                        *due,
                        node.state_id.clone(),
                        node.target_id.clone(),
                        node.device.clone(),
                    )
                })?;
        keys.sort_by(|left, right| left.probe_id.cmp(&right.probe_id));
        for key in &keys {
            inner.manual.remove(key);
        }
        inner.service_slots.insert(service.clone(), now);
        Some(StateSelection {
            service: service.clone(),
            node,
            keys,
            manual,
        })
    }

    pub fn point_request(&self, key: &PointKey) -> Option<StateRequest> {
        self.compiled.read().points.get(key)?.request.clone()
    }

    pub fn poll(
        &self,
        state_id: &str,
        target_ids: &[String],
        probe_ids: &[String],
        devices: &[String],
    ) -> u32 {
        let compiled = self.compiled.read().clone();
        let mut inner = self.inner.lock();
        let mut queued = 0;
        for point in compiled.points.values() {
            if point.key.state_id != state_id
                || (!target_ids.is_empty() && !target_ids.contains(&point.key.target_id))
                || (!probe_ids.is_empty() && !probe_ids.contains(&point.key.probe_id))
                || (!devices.is_empty() && !devices.contains(&point.key.device))
                || point.request.is_none()
            {
                continue;
            }
            if inner
                .points
                .get(&point.key)
                .is_some_and(|state| state.in_flight.is_some())
            {
                continue;
            }
            inner.manual.insert(point.key.clone());
            queued += 1;
        }
        drop(inner);
        if queued > 0 {
            self.wake();
        }
        queued
    }

    pub fn purge(&self, state_id: &str) {
        let mut inner = self.inner.lock();
        inner.latest.retain(|key, _| key.state_id != state_id);
        inner.manual.retain(|key| key.state_id != state_id);
    }

    pub fn latest(
        &self,
        params: &hodeco_contract::api::payloads::StatesLatestParams,
    ) -> Vec<StateLatestPoint> {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        let now = Utc::now();
        let mut points = Vec::new();
        for (key, point) in &compiled.points {
            if (!params.state_ids.is_empty() && !params.state_ids.contains(&key.state_id))
                || (!params.target_ids.is_empty() && !params.target_ids.contains(&key.target_id))
                || (!params.probe_ids.is_empty() && !params.probe_ids.contains(&key.probe_id))
                || (!params.devices.is_empty() && !params.devices.contains(&key.device))
            {
                continue;
            }
            let record = inner.latest.get(key).cloned();
            if !params.sources.is_empty()
                && record
                    .as_ref()
                    .is_none_or(|record| !params.sources.contains(&record.source))
            {
                continue;
            }
            let runtime = inner.points.get(key);
            let age_seconds = record
                .as_ref()
                .map(|record| (now - record.time).num_seconds().max(0) as u64)
                .unwrap_or(0);
            points.push(StateLatestPoint {
                state_id: key.state_id.clone(),
                target_id: key.target_id.clone(),
                probe_id: key.probe_id.clone(),
                device: key.device.clone(),
                service: ServiceRef::from(&point.service),
                record,
                age_seconds,
                interval_seconds: point.interval.as_secs(),
                next_poll: runtime.and_then(|state| state.next_due),
                last_error: runtime.and_then(|state| state.last_error.clone()),
            });
        }
        // `compiled.points` is a BTreeMap keyed by the same fields, so the
        // result is already sorted.
        points
    }

    pub fn state_info(&self, state: &StateDefinition) -> StateInfo {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        state_info_for(&compiled, &inner, state)
    }

    pub fn state_detail(&self, state: &StateDefinition) -> StateDetail {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        let mut points = Vec::new();
        for key in compiled.points.keys() {
            if key.state_id != state.id {
                continue;
            }
            let runtime = inner.points.get(key);
            points.push(StatePointInfo {
                target_id: key.target_id.clone(),
                probe_id: key.probe_id.clone(),
                device: key.device.clone(),
                last_observed: runtime.and_then(|state| state.last_observed),
                last_polled: runtime.and_then(|state| state.last_polled),
                next_poll: runtime.and_then(|state| state.next_due),
                in_flight: runtime.and_then(|state| state.in_flight.as_ref()).is_some(),
                timeout_count: runtime.map_or(0, |state| state.timeout_count),
                last_error: runtime.and_then(|state| state.last_error.clone()),
                last_poll_reason: runtime.and_then(|state| state.last_poll_reason),
            });
        }
        StateDetail {
            state: state_info_for(&compiled, &inner, state),
            points,
        }
    }
}

fn state_info_for(
    compiled: &CompiledStates,
    inner: &RuntimeInner,
    state: &StateDefinition,
) -> StateInfo {
    let mut point_count = 0;
    let mut error_count = u32::from(compiled.state_errors.contains_key(&state.id));
    let mut last_observed: Option<DateTime<Utc>> = None;
    let mut next_poll: Option<DateTime<Utc>> = None;
    for key in compiled.points.keys() {
        if key.state_id != state.id {
            continue;
        }
        point_count += 1;
        if let Some(runtime) = inner.points.get(key) {
            if runtime.last_error.is_some() {
                error_count += 1;
            }
            if let Some(observed) = runtime.last_observed {
                last_observed = Some(last_observed.map_or(observed, |time| time.max(observed)));
            }
            if let Some(next) = runtime.next_due {
                next_poll = Some(next_poll.map_or(next, |time| time.min(next)));
            }
        }
    }
    StateInfo {
        state: state.clone(),
        point_count,
        error_count,
        last_observed,
        next_poll,
        rows: 0,
        bytes: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::domain::{
        StateDefinition, StateRequest, StateResponse, StateZWaveCommand, StateZWaveResponse,
    };
    use hodeco_contract::utils::Base64Bytes;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn service() -> ServiceKey {
        ServiceKey {
            protocol: "zwave".to_string(),
            transport: "serial".to_string(),
            entry: "TEST".to_string(),
        }
    }

    fn compiled() -> CompiledStates {
        let service = service();
        let point = CompiledPoint {
            key: PointKey::new("dashboard", "switches", "switch", "5"),
            node: 5,
            service: service.clone(),
            interval: Duration::from_secs(15),
            enabled: true,
            request: Some(StateRequest::ZWave(StateZWaveCommand {
                endpoint: None,
                command_class: 0x25,
                command: 0x02,
                params: Base64Bytes::default(),
                mask: Base64Bytes::default(),
            })),
            responses: vec![StateResponse::ZWave(StateZWaveResponse {
                endpoint: None,
                command_class: 0x25,
                command: 0x03,
                params: None,
            })],
            updates: vec![StateRequest::ZWave(StateZWaveCommand {
                endpoint: None,
                command_class: 0x25,
                command: 0x01,
                params: Base64Bytes::default(),
                mask: Base64Bytes::default(),
            })],
            update_masks: vec![Vec::new()],
        };
        let key = point.key.clone();
        CompiledStates {
            points: BTreeMap::from([(key.clone(), point)]),
            points_by_service: BTreeMap::from([(service, vec![key])]),
            state_errors: BTreeMap::new(),
        }
    }

    fn runtime() -> StateRuntime {
        StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(compiled()),
            Vec::new(),
        )
    }

    fn incoming(payload: Vec<u8>) -> Message {
        Message::from_key(
            Uuid::new_v4(),
            Utc::now(),
            &service(),
            MessageState::Incoming,
            payload,
        )
    }

    fn switch_report(node: u8, value: u8) -> Vec<u8> {
        let mut frame = vec![0x01, 0x09, 0x00, 0x04, 0x00, node, 0x03, 0x25, 0x03, value];
        frame.push(crate::services::zwave::checksum(&frame[1..]));
        frame
    }

    #[test]
    fn reconfigure_keeps_new_polling_points_due() {
        let runtime = StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(CompiledStates::default()),
            Vec::new(),
        );
        runtime.reconfigure(Arc::new(compiled()));
        let selection = runtime
            .select_node(Utc::now(), &service())
            .expect("new polling point should be due immediately");
        assert_eq!(selection.node.device, "5");
    }

    #[test]
    fn unsolicited_report_updates_latest() {
        let runtime = runtime();
        let message = incoming(switch_report(5, 0xff));
        let records = runtime.observe_incoming(&service(), &message);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source, StateSource::Unsolicited);
        let params = hodeco_contract::api::payloads::StatesLatestParams {
            state_ids: vec!["dashboard".to_string()],
            ..hodeco_contract::api::payloads::StatesLatestParams::default()
        };
        let latest = runtime.latest(&params);
        assert_eq!(latest.len(), 1);
        assert!(latest[0].record.is_some());
    }

    #[test]
    fn state_detail_reports_points_without_reentering_the_lock() {
        let runtime = runtime();
        let detail = runtime.state_detail(&StateDefinition {
            id: "dashboard".to_string(),
            ..StateDefinition::default()
        });
        assert_eq!(detail.state.point_count, 1);
        assert_eq!(detail.points.len(), 1);
        assert_eq!(detail.points[0].device, "5");
    }

    #[test]
    fn compile_update_mask_trims_trailing_zero_bytes() {
        let update = StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x20,
            command: 0x01,
            params: Base64Bytes::from(vec![0xff, 0x00]),
            mask: Base64Bytes::from(vec![0xff, 0x00]),
        });
        assert_eq!(compile_update_mask(&update), vec![0xff]);
    }

    #[test]
    fn in_flight_report_is_polled_and_optimistic_set_updates_latest() {
        let runtime = runtime();
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        runtime.mark_sent(
            &key,
            StatePollReason::Scheduled,
            Utc::now(),
            Duration::from_secs(5),
        );
        let message = incoming(switch_report(5, 0xff));
        let records = runtime.observe_incoming(&service(), &message);
        assert_eq!(records[0].source, StateSource::Polled);

        let set = crate::states::zwave::build_send_data(5, 0x25, 0x01, &[0xff], None, 2)
            .expect("send data");
        let outgoing = Message::from_key(
            Uuid::new_v4(),
            Utc::now(),
            &service(),
            MessageState::Outgoing,
            set,
        );
        let records = runtime.observe_outgoing(&service(), &outgoing);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source, StateSource::Optimistic);
    }
}
