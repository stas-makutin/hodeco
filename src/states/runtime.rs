//! Compiled state definitions, target poll queues, freshness tracking, latest
//! values, and the in-memory manual poll queue.

use crate::automation::AutomationSnapshot;
use crate::services::registry::ServiceRegistry;
use crate::states::PROBE_REQUEST_GAP;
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
use tokio::sync::{Mutex as AsyncMutex, Notify};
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
pub struct TargetKey {
    pub state_id: String,
    pub target_id: String,
}

impl TargetKey {
    pub fn new(state_id: &str, target_id: &str) -> Self {
        Self {
            state_id: state_id.to_string(),
            target_id: target_id.to_string(),
        }
    }
}

fn target_key_for_point(key: &PointKey) -> TargetKey {
    TargetKey::new(&key.state_id, &key.target_id)
}

#[derive(Debug, Clone)]
pub struct CompiledPoint {
    pub key: PointKey,
    pub node: u8,
    pub service: ServiceKey,
    pub enabled: bool,
    pub request: Option<StateRequest>,
    pub responses: Vec<StateResponse>,
    pub updates: Vec<StateUpdate>,
    /// Bit masks aligned with `updates`; empty means exact `params` matching.
    pub update_masks: Vec<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct CompiledTarget {
    pub key: TargetKey,
    pub service: ServiceKey,
    pub interval: Duration,
    pub deprioritize_on_update: bool,
    /// Configured address order for polling nodes.
    pub addresses: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CompiledStates {
    pub points: BTreeMap<PointKey, CompiledPoint>,
    pub targets: BTreeMap<TargetKey, CompiledTarget>,
    /// Point keys grouped by service so message handling only scans one
    /// controller's points.
    pub points_by_service: BTreeMap<ServiceKey, Vec<PointKey>>,
    /// Target keys grouped by service so the scheduler only scans one
    /// controller's poll queues.
    pub targets_by_service: BTreeMap<ServiceKey, Vec<TargetKey>>,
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

    /// Iterates one collector's points without scanning unrelated states.
    fn points_for_state<'a>(
        &'a self,
        state_id: &'a str,
    ) -> impl Iterator<Item = &'a CompiledPoint> + 'a {
        let start = PointKey {
            state_id: state_id.to_string(),
            target_id: String::new(),
            probe_id: String::new(),
            device: String::new(),
        };
        self.points
            .range(start..)
            .take_while(move |(key, _)| key.state_id == state_id)
            .map(|(_, point)| point)
    }

    /// Iterates one collector's poll targets without scanning unrelated states.
    fn targets_for_state<'a>(
        &'a self,
        state_id: &'a str,
    ) -> impl Iterator<Item = &'a CompiledTarget> + 'a {
        let start = TargetKey {
            state_id: state_id.to_string(),
            target_id: String::new(),
        };
        self.targets
            .range(start..)
            .take_while(move |(key, _)| key.state_id == state_id)
            .map(|(_, target)| target)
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
    let mut pollable_addresses = Vec::new();
    for address in &target.addresses {
        let Ok(node) = address.parse::<u8>() else {
            continue;
        };
        if !(1..=232).contains(&node) {
            continue;
        }
        let mut address_has_request = false;
        for probe in &target.probes {
            if probe.request.is_none() && probe.responses.is_empty() && probe.updates.is_empty() {
                continue;
            }
            if probe.request.is_some() {
                address_has_request = true;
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
                    enabled: state.enabled,
                    request: probe.request.clone(),
                    responses: probe.responses.clone(),
                    updates: probe.updates.clone(),
                    update_masks: probe.updates.iter().map(compile_update_mask).collect(),
                },
            );
        }
        if address_has_request && !pollable_addresses.contains(address) {
            pollable_addresses.push(address.clone());
        }
    }
    if state.enabled && !pollable_addresses.is_empty() {
        let key = TargetKey::new(&state.id, &target.id);
        compiled
            .targets_by_service
            .entry(service.clone())
            .or_default()
            .push(key.clone());
        compiled.targets.insert(
            key.clone(),
            CompiledTarget {
                key,
                service,
                interval,
                deprioritize_on_update: target.deprioritize_on_update,
                addresses: pollable_addresses,
            },
        );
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

#[derive(Debug, Clone, Default)]
struct PointRuntime {
    last_observed: Option<DateTime<Utc>>,
    last_polled: Option<DateTime<Utc>>,
    last_error: Option<String>,
    timeout_count: u64,
    last_poll_reason: Option<StatePollReason>,
}

#[derive(Debug, Clone, Default)]
struct TargetRuntime {
    order: Vec<String>,
    next_slot: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct ActiveNodePoll {
    target: TargetKey,
    node: String,
    sent_keys: BTreeSet<PointKey>,
    last_request_sent: Option<DateTime<Utc>>,
    deadline: Option<DateTime<Utc>>,
    responded: bool,
}

fn duration_delta(duration: Duration) -> TimeDelta {
    TimeDelta::from_std(duration).unwrap_or_else(|_| TimeDelta::zero())
}

#[derive(Debug, Default)]
struct RuntimeInner {
    points: BTreeMap<PointKey, PointRuntime>,
    latest: BTreeMap<PointKey, StateRecord>,
    manual: BTreeSet<PointKey>,
    targets: BTreeMap<TargetKey, TargetRuntime>,
    active: BTreeMap<ServiceKey, ActiveNodePoll>,
    service_slots: BTreeMap<ServiceKey, DateTime<Utc>>,
    last_record_time: i64,
}

#[derive(Debug, Clone)]
pub struct StateSelection {
    pub service: ServiceKey,
    pub target: TargetKey,
    pub node: String,
    pub keys: Vec<PointKey>,
    pub manual: bool,
}

pub struct StateRuntime {
    engine: StateEngineConfig,
    compiled: RwLock<Arc<CompiledStates>>,
    inner: Mutex<RuntimeInner>,
    wake: Notify,
    /// Serializes full recompiles so a slower compile cannot install an older
    /// catalog snapshot after a newer one.
    reconfigure: AsyncMutex<()>,
}

impl StateRuntime {
    pub fn new(
        engine: StateEngineConfig,
        compiled: Arc<CompiledStates>,
        latest: Vec<StateRecord>,
    ) -> Self {
        let mut inner = RuntimeInner::default();
        let now = Utc::now();
        for key in compiled.points.keys() {
            inner.points.insert(key.clone(), PointRuntime::default());
        }
        for (key, target) in &compiled.targets {
            inner.targets.insert(
                key.clone(),
                TargetRuntime {
                    order: target.addresses.clone(),
                    next_slot: Some(now),
                },
            );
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
            reconfigure: AsyncMutex::new(()),
        }
    }

    pub fn compiled(&self) -> Arc<CompiledStates> {
        self.compiled.read().clone()
    }

    /// Starts one full catalog recompile. The guard serializes callers so each
    /// compile reads a snapshot only after the previous one was installed.
    pub async fn begin_reconfigure(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.reconfigure.lock().await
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
        for key in compiled.points.keys() {
            inner.points.entry(key.clone()).or_default();
        }
        inner
            .latest
            .retain(|key, _| compiled.points.contains_key(key));
        inner.manual.retain(|key| {
            compiled.points.contains_key(key)
                && compiled.targets.contains_key(&target_key_for_point(key))
        });
        inner
            .service_slots
            .retain(|service, _| compiled.points_by_service.contains_key(service));
        // Reconfiguration can change services, probes, and node sets. Cancel
        // active attempts rather than carrying a stale request across.
        inner.active.clear();

        let old_targets = std::mem::take(&mut inner.targets);
        for (key, target) in &compiled.targets {
            let mut order = Vec::new();
            if let Some(old) = old_targets.get(key) {
                for address in &old.order {
                    if target.addresses.contains(address) && !order.contains(address) {
                        order.push(address.clone());
                    }
                }
            }
            for address in &target.addresses {
                if !order.contains(address) {
                    order.push(address.clone());
                }
            }
            let next_slot = old_targets
                .get(key)
                .and_then(|target| target.next_slot)
                .or(Some(now));
            inner
                .targets
                .insert(key.clone(), TargetRuntime { order, next_slot });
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
        // Only an ApplicationCommandHandler can carry a state response. Link
        // bytes and unrelated Serial API commands can skip the point scan.
        let Some(node) = zwave::incoming_node(message.payload.as_slice()) else {
            return Vec::new();
        };
        let compiled = self.compiled.read().clone();
        let matched: Vec<&CompiledPoint> = compiled
            .points_for_service(key)
            .filter(|point| {
                point.node == node
                    && point.enabled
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
        let mut inner = self.inner.lock();
        let active = inner.active.get(key).cloned();
        let mut records = Vec::with_capacity(matched.len());
        let mut rotated = BTreeSet::new();
        for point in matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            let target = target_key_for_point(&point.key);
            let active_match = active
                .as_ref()
                .is_some_and(|active| active.target == target && active.node == point.key.device);
            let source = if active_match
                && active
                    .as_ref()
                    .is_some_and(|active| active.sent_keys.contains(&point.key))
            {
                StateSource::Polled
            } else {
                StateSource::Unsolicited
            };
            let record = Self::make_record(&mut inner, point, message, source, message.time);
            Self::observe_point(&mut inner, point, &record);
            records.push(record);
            rotated.insert((target, point.key.device.clone()));
        }
        for (target, node) in &rotated {
            rotate_node(&mut inner, target, node);
        }
        if let Some(active) = &active
            && rotated.contains(&(active.target.clone(), active.node.clone()))
            && let Some(current) = inner.active.get_mut(key)
        {
            current.responded = true;
        }
        drop(inner);
        self.wake();
        records
    }

    /// Observe an outgoing message only after it reaches the successful
    /// `Outgoing` state. Returns optimistic records.
    pub fn observe_outgoing(&self, key: &ServiceKey, message: &Message) -> Vec<StateRecord> {
        if message.state != MessageState::Outgoing {
            return Vec::new();
        }
        let payload = message.payload.as_slice();
        let multi = zwave::parse_send_data_multi(payload);
        let direct_node = zwave::send_data_node(payload);
        if multi.is_none() && direct_node.is_none() {
            return Vec::new();
        }
        let compiled = self.compiled.read().clone();
        let matched: Vec<&CompiledPoint> =
            compiled
                .points_for_service(key)
                .filter(|point| {
                    let addressed = multi.is_some_and(|multi| multi.nodes.contains(&point.node))
                        || direct_node == Some(point.node);
                    addressed
                        && point.enabled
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
                                    zwave::matches_multi_update(
                                        multi.command_data,
                                        class,
                                        command,
                                        Some(params),
                                        mask,
                                        endpoint,
                                    )
                                } else {
                                    zwave::matches_outgoing(
                                        payload,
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
        let mut inner = self.inner.lock();
        let active = inner.active.get(key).cloned();
        let mut records = Vec::with_capacity(matched.len());
        let mut rotated = BTreeSet::new();
        for point in &matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            let record = Self::make_record(
                &mut inner,
                point,
                message,
                StateSource::Optimistic,
                Utc::now(),
            );
            Self::observe_point(&mut inner, point, &record);
            records.push(record);
        }
        for point in matched {
            let target = target_key_for_point(&point.key);
            if compiled
                .targets
                .get(&target)
                .is_some_and(|target| target.deprioritize_on_update)
            {
                rotated.insert((target, point.key.device.clone()));
            }
        }
        for (target, node) in &rotated {
            rotate_node(&mut inner, target, node);
        }
        if let Some(active) = &active
            && rotated.contains(&(active.target.clone(), active.node.clone()))
            && let Some(current) = inner.active.get_mut(key)
        {
            current.responded = true;
        }
        drop(inner);
        if !rotated.is_empty() {
            self.wake();
        }
        records
    }

    fn make_record(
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

    fn observe_point(inner: &mut RuntimeInner, point: &CompiledPoint, record: &StateRecord) {
        let state = inner.points.entry(point.key.clone()).or_default();
        state.last_observed = Some(
            state
                .last_observed
                .map_or(record.time, |time| time.max(record.time)),
        );
        state.last_error = None;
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

    /// Finish responded attempts and expire attempts whose response deadline
    /// has passed.
    pub fn expire(&self, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        let services: Vec<ServiceKey> = inner.active.keys().cloned().collect();
        for service in services {
            let (responded, expired, sent_keys) = {
                let Some(active) = inner.active.get(&service) else {
                    continue;
                };
                (
                    active.responded,
                    active.deadline.is_some_and(|deadline| deadline <= now),
                    active.sent_keys.clone(),
                )
            };
            if !responded && !expired {
                continue;
            }
            if expired && !responded {
                for key in &sent_keys {
                    if let Some(point) = inner.points.get_mut(key) {
                        point.last_error = Some("response timeout".to_string());
                        point.timeout_count += 1;
                    }
                }
            }
            finish_active(&mut inner, &service, now);
        }
    }

    pub fn mark_sent(&self, key: &PointKey, reason: StatePollReason, now: DateTime<Utc>) {
        let compiled = self.compiled.read().clone();
        let Some(point) = compiled.points.get(key) else {
            return;
        };
        let mut inner = self.inner.lock();
        if let Some(active) = inner.active.get_mut(&point.service)
            && active.target == target_key_for_point(key)
            && active.node == key.device
        {
            active.sent_keys.insert(key.clone());
        }
        let state = inner.points.entry(key.clone()).or_default();
        state.last_polled = Some(now);
        state.last_poll_reason = Some(reason);
        state.last_error = None;
    }

    pub fn mark_failed(&self, key: &PointKey, error: String, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        let state = inner.points.entry(key.clone()).or_default();
        state.last_polled = Some(now);
        state.last_error = Some(error);
    }

    /// Mark the active attempt as waiting after all requests were sent.
    pub fn mark_wait_started(&self, service: &ServiceKey, now: DateTime<Utc>, timeout: Duration) {
        let mut inner = self.inner.lock();
        if let Some(active) = inner.active.get_mut(service) {
            active.last_request_sent = Some(now);
            active.deadline = Some(now + duration_delta(timeout));
        }
    }

    /// Finish the active attempt when no request could be sent.
    pub fn finish_attempt(&self, service: &ServiceKey, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        finish_active(&mut inner, service, now);
    }

    /// Earliest time this service can make progress, for scheduler wakeups.
    pub fn poll_deadline(&self, now: DateTime<Utc>, service: &ServiceKey) -> Option<DateTime<Utc>> {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        if let Some(active) = inner.active.get(service) {
            return active
                .deadline
                .or(Some(now + duration_delta(PROBE_REQUEST_GAP)));
        }
        let service_ready = inner
            .service_slots
            .get(service)
            .map(|last| *last + duration_delta(self.engine.min_poll_interval.as_std()))
            .unwrap_or(now);
        let target_slot = compiled
            .targets_by_service
            .get(service)
            .into_iter()
            .flatten()
            .filter_map(|key| inner.targets.get(key))
            .filter(|target| !target.order.is_empty())
            .filter_map(|target| target.next_slot)
            .min()?;
        Some(target_slot.max(service_ready))
    }

    /// Selects one node slot for a service. Manual points take precedence;
    /// otherwise the eligible target with the earliest next slot wins.
    pub fn select_node(&self, now: DateTime<Utc>, service: &ServiceKey) -> Option<StateSelection> {
        let compiled = self.compiled.read().clone();
        let mut inner = self.inner.lock();
        if inner.active.contains_key(service) {
            return None;
        }
        if let Some(last) = inner.service_slots.get(service)
            && now - *last < duration_delta(self.engine.min_poll_interval.as_std())
        {
            return None;
        }

        let target_keys = compiled.targets_by_service.get(service)?;
        let mut choice: Option<(TargetKey, String, Vec<PointKey>, bool)> = None;

        'manual: for target_key in target_keys {
            let Some(target) = inner.targets.get(target_key) else {
                continue;
            };
            for node in &target.order {
                let mut keys = request_keys_for_node(&compiled, service, target_key, node);
                keys.retain(|key| inner.manual.contains(key));
                if keys.is_empty() {
                    continue;
                }
                keys.sort_by(|left, right| left.probe_id.cmp(&right.probe_id));
                choice = Some((target_key.clone(), node.clone(), keys, true));
                break 'manual;
            }
        }

        if choice.is_none() {
            let mut best: Option<(DateTime<Utc>, TargetKey, String, Vec<PointKey>)> = None;
            for target_key in target_keys {
                let Some(target) = inner.targets.get(target_key) else {
                    continue;
                };
                let Some(next_slot) = target.next_slot else {
                    continue;
                };
                if next_slot > now {
                    continue;
                }
                let Some(node) = target.order.first() else {
                    continue;
                };
                let keys = request_keys_for_node(&compiled, service, target_key, node);
                if keys.is_empty() {
                    continue;
                }
                let candidate = (next_slot, target_key.clone(), node.clone(), keys);
                let replace = match &best {
                    Some((slot, key, _, _)) => {
                        candidate.0 < *slot || (candidate.0 == *slot && candidate.1 < *key)
                    }
                    None => true,
                };
                if replace {
                    best = Some(candidate);
                }
            }
            if let Some((_, target_key, node, keys)) = best {
                choice = Some((target_key, node, keys, false));
            }
        }

        let (target_key, node, mut keys, manual) = choice?;
        if manual {
            for key in &keys {
                inner.manual.remove(key);
            }
        }
        keys.sort_by(|left, right| left.probe_id.cmp(&right.probe_id));
        rotate_node(&mut inner, &target_key, &node);
        if let Some(target) = compiled.targets.get(&target_key)
            && let Some(runtime) = inner.targets.get_mut(&target_key)
        {
            runtime.next_slot = Some(now + duration_delta(target.interval));
        }
        inner.service_slots.insert(service.clone(), now);
        inner.active.insert(
            service.clone(),
            ActiveNodePoll {
                target: target_key.clone(),
                node: node.clone(),
                sent_keys: BTreeSet::new(),
                last_request_sent: None,
                deadline: None,
                responded: false,
            },
        );
        Some(StateSelection {
            service: service.clone(),
            target: target_key,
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
        for point in compiled.points_for_state(state_id) {
            if (!target_ids.is_empty() && !target_ids.contains(&point.key.target_id))
                || (!probe_ids.is_empty() && !probe_ids.contains(&point.key.probe_id))
                || (!devices.is_empty() && !devices.contains(&point.key.device))
                || point.request.is_none()
                || !compiled
                    .targets
                    .contains_key(&target_key_for_point(&point.key))
            {
                continue;
            }
            if inner.active.get(&point.service).is_some_and(|active| {
                active.target == target_key_for_point(&point.key) && active.node == point.key.device
            }) {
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
        let matching: Box<dyn Iterator<Item = &CompiledPoint> + '_> =
            if let [state_id] = params.state_ids.as_slice() {
                Box::new(compiled.points_for_state(state_id))
            } else {
                Box::new(compiled.points.values())
            };
        for point in matching {
            let key = &point.key;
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
            let target_key = target_key_for_point(key);
            let interval_seconds = compiled
                .targets
                .get(&target_key)
                .zip(inner.targets.get(&target_key))
                .map(|(target, runtime)| effective_interval_seconds(target, runtime, &key.device))
                .unwrap_or(0);
            points.push(StateLatestPoint {
                state_id: key.state_id.clone(),
                target_id: key.target_id.clone(),
                probe_id: key.probe_id.clone(),
                device: key.device.clone(),
                service: ServiceRef::from(&point.service),
                record,
                age_seconds,
                interval_seconds,
                next_poll: compiled
                    .targets
                    .get(&target_key)
                    .zip(inner.targets.get(&target_key))
                    .and_then(|(target, runtime)| next_poll_for(target, runtime, &key.device)),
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
        for point in compiled.points_for_state(&state.id) {
            let key = &point.key;
            let runtime = inner.points.get(key);
            let target_key = target_key_for_point(key);
            points.push(StatePointInfo {
                target_id: key.target_id.clone(),
                probe_id: key.probe_id.clone(),
                device: key.device.clone(),
                last_observed: runtime.and_then(|state| state.last_observed),
                last_polled: runtime.and_then(|state| state.last_polled),
                next_poll: compiled
                    .targets
                    .get(&target_key)
                    .zip(inner.targets.get(&target_key))
                    .and_then(|(target, runtime)| next_poll_for(target, runtime, &key.device)),
                in_flight: inner
                    .active
                    .get(&point.service)
                    .is_some_and(|active| active.sent_keys.contains(key)),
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

fn finish_active(inner: &mut RuntimeInner, service: &ServiceKey, now: DateTime<Utc>) {
    let Some(active) = inner.active.remove(service) else {
        return;
    };
    let end = active.last_request_sent.map_or(now, |last| {
        now.max(last + duration_delta(PROBE_REQUEST_GAP))
    });
    if let Some(target) = inner.targets.get_mut(&active.target) {
        target.next_slot = Some(target.next_slot.map_or(end, |slot| slot.max(end)));
    }
}

fn rotate_node(inner: &mut RuntimeInner, target_key: &TargetKey, node: &str) {
    if let Some(target) = inner.targets.get_mut(target_key)
        && let Some(index) = target.order.iter().position(|address| address == node)
    {
        let address = target.order.remove(index);
        target.order.push(address);
    }
}

fn request_keys_for_node(
    compiled: &CompiledStates,
    service: &ServiceKey,
    target_key: &TargetKey,
    node: &str,
) -> Vec<PointKey> {
    compiled
        .points_for_service(service)
        .filter(|point| {
            point.enabled
                && point.request.is_some()
                && point.key.state_id == target_key.state_id
                && point.key.target_id == target_key.target_id
                && point.key.device == node
        })
        .map(|point| point.key.clone())
        .collect()
}

fn queue_position(target: &CompiledTarget, runtime: &TargetRuntime, device: &str) -> Option<usize> {
    if !target.addresses.iter().any(|address| address == device) {
        return None;
    }
    runtime.order.iter().position(|address| address == device)
}

fn next_poll_for(
    target: &CompiledTarget,
    runtime: &TargetRuntime,
    device: &str,
) -> Option<DateTime<Utc>> {
    let position = queue_position(target, runtime, device)?;
    let offset = duration_delta(target.interval).checked_mul(i32::try_from(position).ok()?)?;
    runtime.next_slot?.checked_add_signed(offset)
}

fn effective_interval_seconds(
    target: &CompiledTarget,
    runtime: &TargetRuntime,
    device: &str,
) -> u64 {
    if queue_position(target, runtime, device).is_none() {
        return 0;
    }
    target
        .interval
        .as_secs()
        .saturating_mul(u64::try_from(runtime.order.len()).unwrap_or(u64::MAX))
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
    for point in compiled.points_for_state(&state.id) {
        point_count += 1;
        if let Some(runtime) = inner.points.get(&point.key) {
            if runtime.last_error.is_some() {
                error_count += 1;
            }
            if let Some(observed) = runtime.last_observed {
                last_observed = Some(last_observed.map_or(observed, |time| time.max(observed)));
            }
        }
    }
    for target in compiled.targets_for_state(&state.id) {
        if let Some(runtime) = inner.targets.get(&target.key)
            && !runtime.order.is_empty()
            && let Some(slot) = runtime.next_slot
        {
            next_poll = Some(next_poll.map_or(slot, |time| time.min(slot)));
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

    fn compiled_for(addresses: &[&str], deprioritize: bool) -> CompiledStates {
        let service = service();
        let mut points = BTreeMap::new();
        let mut keys = Vec::new();
        for address in addresses {
            let point = CompiledPoint {
                key: PointKey::new("dashboard", "switches", "switch", address),
                node: address.parse().unwrap(),
                service: service.clone(),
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
            keys.push(key.clone());
            points.insert(key, point);
        }
        let target_key = TargetKey::new("dashboard", "switches");
        CompiledStates {
            points,
            targets: BTreeMap::from([(
                target_key.clone(),
                CompiledTarget {
                    key: target_key.clone(),
                    service: service.clone(),
                    interval: Duration::from_secs(15),
                    deprioritize_on_update: deprioritize,
                    addresses: addresses
                        .iter()
                        .map(|address| address.to_string())
                        .collect(),
                },
            )]),
            points_by_service: BTreeMap::from([(service.clone(), keys)]),
            targets_by_service: BTreeMap::from([(service, vec![target_key])]),
            state_errors: BTreeMap::new(),
        }
    }

    fn runtime_for(addresses: &[&str], deprioritize: bool) -> StateRuntime {
        StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(compiled_for(addresses, deprioritize)),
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

    fn queue(runtime: &StateRuntime) -> Vec<String> {
        runtime
            .inner
            .lock()
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .order
            .clone()
    }

    #[test]
    fn reconfigure_keeps_new_polling_points_due() {
        let runtime = StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(CompiledStates::default()),
            Vec::new(),
        );
        runtime.reconfigure(Arc::new(compiled_for(&["5"], false)));
        assert_eq!(queue(&runtime), vec!["5"]);
        let selection = runtime
            .select_node(Utc::now(), &service())
            .expect("new polling point should be due immediately");
        assert_eq!(selection.node, "5");
    }

    #[test]
    fn reconfigure_accepts_reports_for_new_points() {
        let runtime = StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(CompiledStates::default()),
            Vec::new(),
        );
        runtime.reconfigure(Arc::new(compiled_for(&["5"], false)));
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].device, "5");
        assert_eq!(records[0].source, StateSource::Unsolicited);
    }

    #[test]
    fn manual_poll_can_target_one_point() {
        let runtime = runtime_for(&["5", "6"], false);
        let queued = runtime.poll(
            "dashboard",
            &["switches".to_string()],
            &["switch".to_string()],
            &["6".to_string()],
        );
        assert_eq!(queued, 1);

        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        assert!(selection.manual);
        assert_eq!(selection.node, "6");
        assert_eq!(selection.keys.len(), 1);
        assert_eq!(selection.keys[0].device, "6");
    }

    #[test]
    fn reconfigure_drops_manual_polls_for_removed_probes() {
        let runtime = runtime_for(&["5"], false);
        runtime.poll(
            "dashboard",
            &["switches".to_string()],
            &["switch".to_string()],
            &["5".to_string()],
        );
        assert!(!runtime.inner.lock().manual.is_empty());

        let mut compiled = compiled_for(&["5"], false);
        compiled.points.clear();
        compiled.points_by_service.clear();
        runtime.reconfigure(Arc::new(compiled));

        assert!(runtime.inner.lock().manual.is_empty());
    }

    #[test]
    fn poll_queue_rotates_after_each_attempt() {
        let runtime = runtime_for(&["5", "6", "7"], false);
        let now = Utc::now();
        assert_eq!(queue(&runtime), vec!["5", "6", "7"]);
        let selection = runtime.select_node(now, &service()).unwrap();
        assert_eq!(selection.node, "5");
        assert_eq!(queue(&runtime), vec!["6", "7", "5"]);
        runtime.finish_attempt(&service(), now);
        let selection = runtime
            .select_node(now + TimeDelta::seconds(15), &service())
            .unwrap();
        assert_eq!(selection.node, "6");
        assert_eq!(queue(&runtime), vec!["7", "5", "6"]);
    }

    #[test]
    fn target_interval_delays_the_next_attempt() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        runtime.select_node(now, &service()).unwrap();
        runtime.finish_attempt(&service(), now);
        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(14), &service())
                .is_none()
        );
        let selection = runtime
            .select_node(now + TimeDelta::seconds(15), &service())
            .unwrap();
        assert_eq!(selection.node, "6");
    }

    #[test]
    fn reconfigure_preserves_queue_tail_and_appends_new_nodes() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        runtime.select_node(now, &service()).unwrap();
        runtime.finish_attempt(&service(), now);
        assert_eq!(queue(&runtime), vec!["6", "5"]);
        runtime.reconfigure(Arc::new(compiled_for(&["6", "5", "7"], false)));
        assert_eq!(queue(&runtime), vec!["6", "5", "7"]);
    }

    #[test]
    fn latest_reports_the_effective_node_interval() {
        let runtime = runtime_for(&["5", "6"], false);
        let params = hodeco_contract::api::payloads::StatesLatestParams {
            state_ids: vec!["dashboard".to_string()],
            ..hodeco_contract::api::payloads::StatesLatestParams::default()
        };
        let latest = runtime.latest(&params);
        assert_eq!(latest.len(), 2);
        assert!(latest.iter().all(|point| point.interval_seconds == 30));
        let first = latest.iter().find(|point| point.device == "5").unwrap();
        let second = latest.iter().find(|point| point.device == "6").unwrap();
        assert!(first.next_poll < second.next_poll);
    }

    #[test]
    fn unsolicited_report_moves_node_to_end() {
        let runtime = runtime_for(&["5", "6", "7"], false);
        let message = incoming(switch_report(6, 0xff));
        let records = runtime.observe_incoming(&service(), &message);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source, StateSource::Unsolicited);
        assert_eq!(queue(&runtime), vec!["5", "7", "6"]);
    }

    #[test]
    fn active_report_completes_the_attempt_and_is_polled() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        runtime.mark_wait_started(&service(), now, Duration::from_secs(5));
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records[0].source, StateSource::Polled);
        assert_eq!(queue(&runtime), vec!["6", "5"]);
        runtime.expire(now + TimeDelta::milliseconds(250));
        assert!(runtime.inner.lock().active.is_empty());
    }

    #[test]
    fn optimistic_update_does_not_rotate_when_disabled() {
        let runtime = runtime_for(&["5", "6"], false);
        let set =
            crate::states::zwave::build_send_data(5, 0x25, 0x01, &[0xff], None).expect("send data");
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
        assert_eq!(queue(&runtime), vec!["5", "6"]);
    }

    #[test]
    fn optimistic_update_rotates_when_enabled() {
        let runtime = runtime_for(&["5", "6"], true);
        let set =
            crate::states::zwave::build_send_data(5, 0x25, 0x01, &[0xff], None).expect("send data");
        let outgoing = Message::from_key(
            Uuid::new_v4(),
            Utc::now(),
            &service(),
            MessageState::Outgoing,
            set,
        );
        runtime.observe_outgoing(&service(), &outgoing);
        assert_eq!(queue(&runtime), vec!["6", "5"]);
    }

    #[test]
    fn service_min_interval_caps_short_target_intervals() {
        let mut compiled = compiled_for(&["5", "6"], false);
        compiled
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .interval = Duration::from_millis(100);
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let now = Utc::now();
        runtime.select_node(now, &service()).unwrap();
        runtime.finish_attempt(&service(), now);
        assert!(
            runtime
                .select_node(now + TimeDelta::milliseconds(500), &service())
                .is_none()
        );
        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(3), &service())
                .is_some()
        );
    }

    #[test]
    fn final_request_gap_delays_the_next_slot() {
        let mut compiled = compiled_for(&["5", "6"], false);
        compiled
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .interval = Duration::from_millis(100);
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        runtime.mark_wait_started(&service(), now, Duration::from_secs(5));
        runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        runtime.expire(now + TimeDelta::milliseconds(10));
        let target = runtime
            .inner
            .lock()
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .next_slot
            .unwrap();
        assert_eq!(target, now + TimeDelta::milliseconds(250));
    }

    #[test]
    fn timeout_marks_sent_probes_and_rotates_normally() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        runtime.mark_wait_started(&service(), now, Duration::from_secs(5));
        runtime.expire(now + TimeDelta::seconds(5));
        let detail = runtime.state_detail(&StateDefinition {
            id: "dashboard".to_string(),
            ..StateDefinition::default()
        });
        assert_eq!(detail.points[0].timeout_count, 1);
        assert_eq!(
            detail.points[0].last_error.as_deref(),
            Some("response timeout")
        );
        assert_eq!(queue(&runtime), vec!["6", "5"]);
    }

    #[test]
    fn state_detail_reports_points_without_reentering_the_lock() {
        let runtime = runtime_for(&["5"], false);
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
        let runtime = runtime_for(&["5"], false);
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        runtime.mark_wait_started(&service(), now, Duration::from_secs(5));
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records[0].source, StateSource::Polled);

        let set =
            crate::states::zwave::build_send_data(5, 0x25, 0x01, &[0xff], None).expect("send data");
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
        assert!(runtime.inner.lock().latest.contains_key(&key));
    }
}
