//! Compiled state definitions, target poll queues, freshness tracking, latest
//! values, and the in-memory manual poll queue.

use crate::automation::AutomationSnapshot;
use crate::services::registry::ServiceRegistry;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::config::StateEngineConfig;
use hodeco_contract::domain::{
    CodecKind, CodecOp, MessageState, StateDefinition, StateInfo, StateLatestPoint,
    StatePollReason, StateRecord, StateRequest, StateResponse, StateSource, StateTarget,
    StateUpdate, ThingDefinition, ValueSchema,
};
use hodeco_contract::domain::{Message, ServiceKey, ServiceRef};
use hodeco_contract::utils::Base64Bytes;
use hodeco_zwave::state as zwave;
use parking_lot::{Mutex, RwLock};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use uuid::Uuid;

/// Fallback poll interval when a compiled target has no explicit interval.
const DEFAULT_TARGET_INTERVAL: Duration = Duration::from_secs(60);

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

fn latest_for_state<'a>(
    latest: &'a BTreeMap<PointKey, StateRecord>,
    state_id: &str,
) -> impl Iterator<Item = &'a StateRecord> + 'a {
    let start = PointKey::new(state_id, "", "", "");
    let state_id = state_id.to_string();
    latest
        .range(start..)
        .take_while(move |(key, _)| key.state_id == state_id)
        .map(|(_, record)| record)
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
    /// Whether records for this point are appended to the collector log.
    pub log: bool,
}

#[derive(Debug, Clone)]
pub struct CompiledTarget {
    pub key: TargetKey,
    pub service: ServiceKey,
    pub interval: Duration,
    /// Whether this target participates in scheduled polling. False targets
    /// are manual-poll-only (for example Thing properties without `poll`).
    pub scheduled: bool,
    pub deprioritize_on_update: bool,
    /// Configured address order for polling nodes.
    pub addresses: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CompiledThingBinding {
    pub network: String,
    pub service: Option<ServiceKey>,
    pub protocol: Option<u16>,
    pub node: Option<u8>,
    pub eui64: Option<String>,
    pub endpoint: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct CompiledThingProperty {
    pub name: String,
    pub binding: String,
    pub codec_id: String,
    pub params: BTreeMap<String, Value>,
    pub resolved_params: BTreeMap<String, Value>,
    pub schema: Option<ValueSchema>,
    pub ops: Vec<CodecOp>,
    pub log: bool,
    pub poll: Option<Duration>,
    pub target_id: String,
    pub device: String,
}

#[derive(Debug, Clone, Default)]
pub struct CompiledThing {
    pub definition: ThingDefinition,
    pub bindings: BTreeMap<String, CompiledThingBinding>,
    pub properties: BTreeMap<String, CompiledThingProperty>,
}

#[derive(Debug, Clone)]
pub struct CompiledThingEvent {
    pub thing_id: String,
    pub event_name: String,
    pub codec_id: String,
    pub resolved_params: BTreeMap<String, Value>,
}

/// Keyed by service, node, source endpoint, command class, and command.
pub type ThingEventKey = (ServiceKey, u8, u8, u8, u8);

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
    /// State collector IDs configured in the catalog snapshot, including
    /// collectors whose targets are currently unresolved.
    pub configured_collectors: BTreeSet<String>,
    /// Pollable point keys grouped by target and node. Selection and next-poll
    /// estimates need one node's probes, not every point on the service.
    poll_points: BTreeMap<TargetKey, BTreeMap<String, Vec<PointKey>>>,
    pub state_errors: BTreeMap<String, String>,
    pub things: BTreeMap<String, CompiledThing>,
    pub thing_events: BTreeMap<ThingEventKey, Vec<CompiledThingEvent>>,
}

impl CompiledStates {
    pub fn compile(snapshot: &AutomationSnapshot, registry: &ServiceRegistry) -> Self {
        let mut compiled = Self::default();
        compiled
            .configured_collectors
            .extend(snapshot.states.keys().cloned());
        compiled.configured_collectors.extend(
            snapshot
                .things
                .keys()
                .map(|thing_id| crate::things::collector_id(thing_id)),
        );
        compiled.configured_collectors.extend(
            snapshot
                .invalid_things
                .iter()
                .filter_map(|invalid| invalid.id.as_deref())
                .map(crate::things::collector_id),
        );
        for state in snapshot.states.values() {
            for target in &state.targets {
                compile_target(&mut compiled, state, target, registry);
            }
        }
        compile_things(&mut compiled, snapshot, registry);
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

    /// Pollable point keys for one target node, in compiled order.
    fn poll_keys(&self, target: &TargetKey, node: &str) -> &[PointKey] {
        self.poll_points
            .get(target)
            .and_then(|nodes| nodes.get(node))
            .map_or(&[], Vec::as_slice)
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
        .unwrap_or(DEFAULT_TARGET_INTERVAL);
    let target_key = TargetKey::new(&state.id, &target.id);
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
            if state.enabled && probe.request.is_some() {
                compiled
                    .poll_points
                    .entry(target_key.clone())
                    .or_default()
                    .entry(address.clone())
                    .or_default()
                    .push(key.clone());
            }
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
                    log: probe.history,
                },
            );
        }
        if address_has_request && !pollable_addresses.contains(address) {
            pollable_addresses.push(address.clone());
        }
    }
    if state.enabled && !pollable_addresses.is_empty() {
        compiled
            .targets_by_service
            .entry(service.clone())
            .or_default()
            .push(target_key.clone());
        compiled.targets.insert(
            target_key.clone(),
            CompiledTarget {
                key: target_key,
                service,
                interval,
                scheduled: target.interval.is_some(),
                deprioritize_on_update: target.deprioritize_on_update,
                addresses: pollable_addresses,
            },
        );
    }
}

fn compile_things(
    compiled: &mut CompiledStates,
    snapshot: &AutomationSnapshot,
    registry: &ServiceRegistry,
) {
    for (thing_id, definition) in &snapshot.things {
        let state_id = crate::things::collector_id(thing_id);
        let mut compiled_thing = CompiledThing {
            definition: definition.clone(),
            ..CompiledThing::default()
        };
        for (name, binding) in &definition.bindings {
            let service = crate::things::resolve_network(registry, &binding.network);
            let protocol = service.as_ref().map(|key| key.protocol);
            compiled_thing.bindings.insert(
                name.clone(),
                CompiledThingBinding {
                    network: binding.network.clone(),
                    service,
                    protocol,
                    node: binding.node,
                    eui64: binding.eui64.clone(),
                    // Endpoint 0 is the root device; omit Multi Channel
                    // encapsulation for it.
                    endpoint: binding.endpoint.filter(|endpoint| *endpoint != 0),
                },
            );
        }
        for (property_name, property) in &definition.properties {
            let Some(binding_def) = definition.bindings.get(&property.binding) else {
                continue;
            };
            let Some(binding) = compiled_thing.bindings.get(&property.binding) else {
                continue;
            };
            let Ok(resolved) =
                hodeco_zwave::resolve_codec(&property.codec, &property.params, CodecKind::Property)
            else {
                continue;
            };
            let address = binding_def
                .node
                .map(|node| node.to_string())
                .or_else(|| binding_def.eui64.clone())
                .unwrap_or_default();
            let target_id = property_name.clone();
            let mut plan = None;
            if binding.service.is_some()
                && matches!(
                    binding.protocol,
                    Some(crate::services::catalog::PROTOCOL_ZWAVE)
                )
                && let Ok(mut compiled_plan) =
                    hodeco_zwave::compile_property(&property.codec, &property.params)
            {
                if let Some(endpoint) = binding.endpoint {
                    if let Some(StateRequest::ZWave(command)) = compiled_plan.request.as_mut() {
                        command.endpoint = Some(endpoint);
                    }
                    for update in &mut compiled_plan.updates {
                        let StateRequest::ZWave(command) = update;
                        command.endpoint = Some(endpoint);
                    }
                    for response in &mut compiled_plan.responses {
                        let StateResponse::ZWave(response) = response;
                        response.endpoint = Some(endpoint);
                    }
                }
                plan = Some(compiled_plan);
            }
            if let (Some(plan), Some(service)) = (plan, binding.service.as_ref()) {
                let target = StateTarget {
                    id: target_id.clone(),
                    name: property
                        .title
                        .clone()
                        .unwrap_or_else(|| property_name.clone()),
                    service: ServiceRef::from(service),
                    addresses: vec![address.clone()],
                    interval: property.poll,
                    deprioritize_on_update: false,
                    probes: vec![hodeco_contract::domain::StateProbe {
                        id: property_name.clone(),
                        name: property
                            .title
                            .clone()
                            .unwrap_or_else(|| property_name.clone()),
                        history: property.history,
                        request: plan.request,
                        responses: plan.responses,
                        updates: plan.updates,
                    }],
                };
                let synthetic = StateDefinition {
                    id: state_id.clone(),
                    name: definition.title.clone(),
                    description: definition.description.clone(),
                    enabled: true,
                    history: hodeco_contract::domain::StateHistoryConfig::default(),
                    targets: vec![target.clone()],
                };
                compile_target(compiled, &synthetic, &target, registry);
            }
            compiled_thing.properties.insert(
                property_name.clone(),
                CompiledThingProperty {
                    name: property_name.clone(),
                    binding: property.binding.clone(),
                    codec_id: property.codec.clone(),
                    params: property.params.clone(),
                    resolved_params: resolved.params.clone(),
                    schema: resolved.schema.clone(),
                    ops: resolved.def.ops.clone(),
                    log: property.history,
                    poll: property.poll.map(|poll| poll.as_std()),
                    target_id,
                    device: address,
                },
            );
        }
        for (event_name, event) in &definition.events {
            let Some(binding) = compiled_thing.bindings.get(&event.binding) else {
                continue;
            };
            let Some(service) = binding.service.as_ref() else {
                continue;
            };
            let Some(node) = binding.node else {
                continue;
            };
            let Some((command_class, command)) = hodeco_zwave::event_command(&event.codec) else {
                continue;
            };
            let Ok(resolved) =
                hodeco_zwave::resolve_codec(&event.codec, &event.params, CodecKind::Event)
            else {
                continue;
            };
            let endpoint = binding.endpoint.unwrap_or(0);
            compiled
                .thing_events
                .entry((service.clone(), node, endpoint, command_class, command))
                .or_default()
                .push(CompiledThingEvent {
                    thing_id: thing_id.clone(),
                    event_name: event_name.clone(),
                    codec_id: event.codec.clone(),
                    resolved_params: resolved.params,
                });
        }
        compiled.things.insert(thing_id.clone(), compiled_thing);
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
    report_failures: u32,
    not_before: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
struct NodeRuntime {
    tx_failures: u32,
    report_failures: u32,
    tx_not_before: Option<DateTime<Utc>>,
    report_not_before: Option<DateTime<Utc>>,
}

impl NodeRuntime {
    fn not_before(&self) -> Option<DateTime<Utc>> {
        match (self.tx_not_before, self.report_not_before) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (left, right) => left.or(right),
        }
    }
}

#[derive(Debug, Clone)]
struct TargetRuntime {
    order: Vec<String>,
    next_slot: Option<DateTime<Utc>>,
    interval: Duration,
    nodes: BTreeMap<String, NodeRuntime>,
}

#[derive(Debug, Clone)]
struct ActiveNodePoll {
    target: TargetKey,
    node: String,
    attempt_id: u64,
    started: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
struct ServiceHealth {
    failure_streak: u32,
    blocked_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct ExpectedReport {
    attempt_id: u64,
    deadline: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct AttemptReports {
    target: TargetKey,
    node: String,
    pending: usize,
    responded: bool,
    closed: bool,
    track_health: bool,
    timed_out: Vec<PointKey>,
}

/// Outcome of one service transmit attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxAttemptOutcome {
    Success,
    NodeFailure,
    ControllerBusy,
    Cancelled,
}

fn duration_delta(duration: Duration) -> TimeDelta {
    TimeDelta::from_std(duration).unwrap_or_else(|_| TimeDelta::zero())
}

#[derive(Debug, Default)]
struct RuntimeInner {
    points: BTreeMap<PointKey, PointRuntime>,
    latest: BTreeMap<PointKey, StateRecord>,
    dirty_states: BTreeSet<String>,
    manual: BTreeSet<PointKey>,
    manual_optimistic: BTreeMap<PointKey, Uuid>,
    targets: BTreeMap<TargetKey, TargetRuntime>,
    active: BTreeMap<ServiceKey, ActiveNodePoll>,
    service_slots: BTreeMap<ServiceKey, DateTime<Utc>>,
    service_health: BTreeMap<ServiceKey, ServiceHealth>,
    expected: BTreeMap<PointKey, ExpectedReport>,
    attempts: BTreeMap<u64, AttemptReports>,
    next_attempt_id: u64,
    last_record_time: i64,
}

#[derive(Debug, Clone)]
pub struct StateSelection {
    pub service: ServiceKey,
    pub node: String,
    pub keys: Vec<PointKey>,
    pub manual: bool,
    pub attempt_id: u64,
}

/// Runtime health for one compiled point, read under one lock.
#[derive(Debug, Clone, Default)]
pub struct PointStatus {
    pub last_observed: Option<DateTime<Utc>>,
    pub next_poll: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

pub struct StateRuntime {
    engine: StateEngineConfig,
    compiled: RwLock<Arc<CompiledStates>>,
    inner: Mutex<RuntimeInner>,
    wake: Notify,
    /// Serializes full recompiles so a slower compile cannot install an older
    /// catalog snapshot after a newer one.
    reconfigure: Arc<AsyncMutex<()>>,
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
            let nodes = target
                .addresses
                .iter()
                .map(|address| (address.clone(), NodeRuntime::default()))
                .collect();
            inner.targets.insert(
                key.clone(),
                TargetRuntime {
                    order: target.addresses.clone(),
                    next_slot: Some(now),
                    interval: target.interval,
                    nodes,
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
            inner.last_record_time = inner
                .last_record_time
                .max(record.time.timestamp_nanos_opt().unwrap_or_default());
            if let Some(point) = inner.points.get_mut(&key) {
                point.last_observed = Some(record.time);
            }
            // Keep restored values for configured collectors whose service is
            // unresolved at startup so they revive when the service returns.
            inner.latest.insert(key, record);
        }
        Self {
            engine,
            compiled: RwLock::new(compiled),
            inner: Mutex::new(inner),
            wake: Notify::new(),
            reconfigure: Arc::new(AsyncMutex::new(())),
        }
    }

    pub fn compiled(&self) -> Arc<CompiledStates> {
        self.compiled.read().clone()
    }

    /// Starts one full catalog recompile. The owned guard can move into the
    /// blocking compile closure, so cancelling the async caller cannot release
    /// serialization while an older compile is still running.
    pub async fn begin_reconfigure_owned(self: &Arc<Self>) -> tokio::sync::OwnedMutexGuard<()> {
        self.reconfigure.clone().lock_owned().await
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
        // Only collectors with compiled points are rewritten. Collectors that
        // are temporarily unresolved or have no points keep their on-disk
        // latest snapshot and in-memory values untouched, so restoring the
        // service later revives the last known values until a new report
        // replaces them.
        let affected_states: BTreeSet<String> = compiled
            .points
            .keys()
            .map(|key| key.state_id.clone())
            .collect();
        for key in compiled.points.keys() {
            let last_observed = inner.latest.get(key).map(|record| record.time);
            let point = inner.points.entry(key.clone()).or_default();
            if point.last_observed.is_none() {
                point.last_observed = last_observed;
            }
        }
        // Keep snapshots for configured collectors whose service is currently
        // unresolved, but drop runtime state for collectors removed from the
        // catalog so a stale value cannot be persisted again.
        let keep_runtime = |key: &PointKey| {
            compiled.points.contains_key(key)
                || (compiled.configured_collectors.contains(&key.state_id)
                    && !affected_states.contains(&key.state_id))
        };
        let mut removed_latest_states = BTreeSet::new();
        inner.latest.retain(|key, _| {
            let keep = keep_runtime(key);
            if !keep {
                removed_latest_states.insert(key.state_id.clone());
            }
            keep
        });
        inner.manual_optimistic.retain(|key, _| keep_runtime(key));
        inner.dirty_states.extend(removed_latest_states);
        inner.manual.retain(|key| {
            compiled.points.contains_key(key)
                && compiled.targets.contains_key(&target_key_for_point(key))
        });
        inner
            .service_slots
            .retain(|service, _| compiled.points_by_service.contains_key(service));
        inner
            .service_health
            .retain(|service, _| compiled.points_by_service.contains_key(service));
        // Reconfiguration can change services, probes, and node sets. Cancel
        // active attempts and in-flight report expectations rather than
        // carrying a stale request across.
        inner.active.clear();
        inner.expected.clear();
        inner.attempts.clear();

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
            let mut nodes = BTreeMap::new();
            for address in &target.addresses {
                let node = old_targets
                    .get(key)
                    .and_then(|old| old.nodes.get(address))
                    .cloned()
                    .unwrap_or_default();
                nodes.insert(address.clone(), node);
            }
            inner.targets.insert(
                key.clone(),
                TargetRuntime {
                    order,
                    next_slot,
                    interval: target.interval,
                    nodes,
                },
            );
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
        let now = Utc::now();
        // Classify the report by the time it was recorded, not by the time the
        // gateway drains its event batch. A frame that arrived inside its window
        // must stay `polled` even when disk I/O delayed the event.
        expire_reports(&mut inner, message.time, self.max_backoff());
        let mut records = Vec::with_capacity(matched.len());
        let mut rotated = BTreeSet::new();
        for point in matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            let target = target_key_for_point(&point.key);
            mark_report_received(&mut inner, &target, &point.key.device, &point.key);
            let expected = take_expected_report(&mut inner, &point.key, now, self.max_backoff());
            let source = if expected {
                StateSource::Polled
            } else {
                StateSource::Unsolicited
            };
            reset_node_report_health(&mut inner, &target, &point.key.device);
            if let Some(state) = inner.points.get_mut(&point.key) {
                state.report_failures = 0;
                state.not_before = None;
            }
            let record = Self::make_record(&mut inner, point, message, source, message.time);
            Self::observe_point(&mut inner, point, &record);
            records.push(record);
            if !expected {
                rotated.insert((target, point.key.device.clone()));
            }
        }
        for (target, node) in &rotated {
            rotate_node(&mut inner, target, node);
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
        let mut records = Vec::with_capacity(matched.len());
        let mut rotated = BTreeSet::new();
        for point in &matched {
            if !inner.points.contains_key(&point.key) {
                continue;
            }
            if inner
                .manual_optimistic
                .get(&point.key)
                .is_some_and(|id| *id == message.id)
            {
                inner.manual_optimistic.remove(&point.key);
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
        drop(inner);
        if !rotated.is_empty() {
            self.wake();
        }
        records
    }

    /// Applies a validated optimistic value synchronously for one point.
    /// Returns the optimistic state record when the point exists.
    pub fn apply_optimistic(
        &self,
        key: &PointKey,
        payload: Vec<u8>,
        message_id: Option<Uuid>,
    ) -> Option<StateRecord> {
        let compiled = self.compiled.read().clone();
        let point = compiled.points.get(key)?;
        let mut inner = self.inner.lock();
        // A recompile can remove the point between the compiled read and this
        // lock. Never resurrect runtime state for a point that no longer exists.
        if !inner.points.contains_key(key) {
            return None;
        }
        let now = Utc::now();
        let base_nanos = now.timestamp_nanos_opt().unwrap_or_default();
        let time = if base_nanos > inner.last_record_time {
            base_nanos
        } else {
            inner.last_record_time.saturating_add(1)
        };
        inner.last_record_time = time;
        let record = StateRecord {
            id: Uuid::new_v4(),
            time: DateTime::from_timestamp_nanos(time),
            state_id: point.key.state_id.clone(),
            target_id: point.key.target_id.clone(),
            probe_id: point.key.probe_id.clone(),
            device: point.key.device.clone(),
            service: ServiceRef::from(&point.service),
            source: StateSource::Optimistic,
            message_id,
            payload: Base64Bytes::from(payload),
        };
        if let Some(id) = message_id {
            inner.manual_optimistic.insert(point.key.clone(), id);
        }
        Self::observe_point(&mut inner, point, &record);
        Some(record)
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
        let Some(state) = inner.points.get_mut(&point.key) else {
            return;
        };
        state.last_observed = Some(
            state
                .last_observed
                .map_or(record.time, |time| time.max(record.time)),
        );
        state.last_error = None;
        inner.dirty_states.insert(record.state_id.clone());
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

    fn max_backoff(&self) -> Duration {
        self.engine.effective_max_backoff()
    }

    /// Expire report windows whose deadlines have passed.
    pub fn expire(&self, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        expire_reports(&mut inner, now, self.max_backoff());
    }

    pub fn mark_sent(&self, key: &PointKey, reason: StatePollReason, now: DateTime<Utc>) {
        let compiled = self.compiled.read().clone();
        let Some(point) = compiled.points.get(key) else {
            return;
        };
        let mut inner = self.inner.lock();
        // A recompile can remove the point between the compiled read and this
        // lock. Never resurrect runtime state for a point that no longer exists.
        if !inner.points.contains_key(key) {
            return;
        }
        let active = inner.active.get(&point.service).cloned();
        if let Some(active) = active
            && active.target == target_key_for_point(key)
            && active.node == key.device
            && !inner.expected.contains_key(key)
        {
            inner.expected.insert(
                key.clone(),
                ExpectedReport {
                    attempt_id: active.attempt_id,
                    deadline: None,
                },
            );
            inner
                .attempts
                .entry(active.attempt_id)
                .or_insert_with(|| AttemptReports {
                    target: active.target.clone(),
                    node: active.node.clone(),
                    pending: 0,
                    responded: false,
                    closed: false,
                    track_health: true,
                    timed_out: Vec::new(),
                })
                .pending += 1;
        }
        let state = inner.points.get_mut(key).expect("point was checked above");
        state.last_polled = Some(now);
        state.last_poll_reason = Some(reason);
        state.last_error = None;
    }

    pub fn mark_failed(&self, key: &PointKey, error: String, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        if let Some(expected) = inner.expected.remove(key)
            && pending_report_finished(&mut inner, expected.attempt_id)
        {
            finalize_attempt_reports(&mut inner, expected.attempt_id, now, self.max_backoff());
        }
        if let Some(state) = inner.points.get_mut(key) {
            state.last_polled = Some(now);
            state.last_error = Some(error);
        }
    }

    pub fn attempt_is_active(&self, service: &ServiceKey, attempt_id: u64) -> bool {
        self.inner
            .lock()
            .active
            .get(service)
            .is_some_and(|active| active.attempt_id == attempt_id)
    }

    /// Finish one TX attempt and close its report windows.
    pub fn finish_attempt(
        &self,
        service: &ServiceKey,
        attempt_id: u64,
        outcome: TxAttemptOutcome,
        now: DateTime<Utc>,
    ) {
        let mut inner = self.inner.lock();
        let Some(active) = inner.active.get(service).cloned() else {
            return;
        };
        if active.attempt_id != attempt_id {
            return;
        }
        inner.active.remove(service);
        // Pace from attempt end, not attempt start. A slow node therefore
        // cannot cause the next target to start immediately after its callback.
        inner.service_slots.insert(service.clone(), now);

        let target_interval = inner
            .targets
            .get(&active.target)
            .map(|target| target.interval)
            .unwrap_or_else(|| DEFAULT_TARGET_INTERVAL);
        let next_slot = if outcome == TxAttemptOutcome::Success {
            let duration = (now - active.started).to_std().unwrap_or_default();
            let penalty = duration.min(target_interval);
            (active.started + duration_delta(target_interval)).max(now + duration_delta(penalty))
        } else {
            (active.started + duration_delta(target_interval)).max(now)
        };
        if let Some(target) = inner.targets.get_mut(&active.target) {
            target.next_slot = Some(next_slot);
        }

        if inner.attempts.contains_key(&attempt_id) {
            let deadline = now + duration_delta(self.engine.response_timeout.as_std());
            for expected in inner
                .expected
                .values_mut()
                .filter(|expected| expected.attempt_id == attempt_id)
            {
                expected.deadline.get_or_insert(deadline);
            }
            if let Some(attempt) = inner.attempts.get_mut(&attempt_id) {
                attempt.closed = true;
                attempt.track_health = outcome == TxAttemptOutcome::Success;
            }
            if inner
                .attempts
                .get(&attempt_id)
                .is_some_and(|attempt| attempt.pending == 0)
            {
                finalize_attempt_reports(&mut inner, attempt_id, now, self.max_backoff());
            }
        }

        apply_attempt_health(
            &mut inner,
            service,
            &active.target,
            &active.node,
            outcome,
            now,
            target_interval,
            self.engine.response_timeout.as_std(),
            self.max_backoff(),
        );
        drop(inner);
        self.wake();
    }

    /// Earliest time this service can make progress, for scheduler wakeups.
    pub fn poll_deadline(&self, now: DateTime<Utc>, service: &ServiceKey) -> Option<DateTime<Utc>> {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        if inner.active.contains_key(service) {
            // The task that finishes the active attempt calls `wake()`, so no
            // polling deadline is needed while a frame is in flight.
            return None;
        }
        let service_ready = inner
            .service_slots
            .get(service)
            .map(|last| *last + duration_delta(self.engine.min_poll_interval.as_std()))
            .unwrap_or(now);
        let service_block = inner
            .service_health
            .get(service)
            .and_then(|health| health.blocked_until)
            .filter(|until| *until > now);
        let mut target_progress: Option<DateTime<Utc>> = None;
        for target_key in compiled
            .targets_by_service
            .get(service)
            .into_iter()
            .flatten()
        {
            if let Some(progress) = target_progress_at(&compiled, &inner, target_key, now) {
                target_progress =
                    Some(target_progress.map_or(progress, |current| current.min(progress)));
            }
        }
        let progress = target_progress?;
        let ready = service_block.map_or(service_ready, |block| service_ready.max(block));
        Some(progress.max(ready))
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
        if inner
            .service_health
            .get(service)
            .and_then(|health| health.blocked_until)
            .is_some_and(|until| until > now)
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
                let keys = ready_keys(&compiled, &inner, target_key, node, now, true);
                if keys.is_empty() {
                    continue;
                }
                choice = Some((target_key.clone(), node.clone(), keys, true));
                break 'manual;
            }
        }

        if choice.is_none() {
            let mut best: Option<(DateTime<Utc>, TargetKey, String, Vec<PointKey>)> = None;
            for target_key in target_keys {
                let Some(compiled_target) = compiled.targets.get(target_key) else {
                    continue;
                };
                if !compiled_target.scheduled {
                    continue;
                }
                let Some(target) = inner.targets.get(target_key) else {
                    continue;
                };
                let Some(next_slot) = target.next_slot else {
                    continue;
                };
                if next_slot > now {
                    continue;
                }
                let mut found = None;
                for node in &target.order {
                    if target
                        .nodes
                        .get(node)
                        .and_then(NodeRuntime::not_before)
                        .is_some_and(|not_before| not_before > now)
                    {
                        continue;
                    }
                    let keys = ready_keys(&compiled, &inner, target_key, node, now, false);
                    if keys.is_empty() {
                        continue;
                    }
                    found = Some((node.clone(), keys));
                    break;
                }
                let Some((node, keys)) = found else {
                    continue;
                };
                let candidate = (next_slot, target_key.clone(), node, keys);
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

        let (target_key, node, keys, manual) = choice?;
        let had_manual = keys.iter().any(|key| inner.manual.contains(key));
        for key in &keys {
            inner.manual.remove(key);
        }
        rotate_node(&mut inner, &target_key, &node);
        let interval = inner
            .targets
            .get(&target_key)
            .map(|target| target.interval)
            .unwrap_or_else(|| DEFAULT_TARGET_INTERVAL);
        if let Some(target) = inner.targets.get_mut(&target_key) {
            target.next_slot = Some(now + duration_delta(interval));
        }
        inner.service_slots.insert(service.clone(), now);
        inner.next_attempt_id = inner.next_attempt_id.wrapping_add(1);
        if inner.next_attempt_id == 0 {
            inner.next_attempt_id = 1;
        }
        let attempt_id = inner.next_attempt_id;
        inner.active.insert(
            service.clone(),
            ActiveNodePoll {
                target: target_key.clone(),
                node: node.clone(),
                attempt_id,
                started: now,
            },
        );
        Some(StateSelection {
            service: service.clone(),
            node,
            keys,
            manual: manual || had_manual,
            attempt_id,
        })
    }

    pub fn point_request(&self, key: &PointKey) -> Option<StateRequest> {
        self.compiled.read().points.get(key)?.request.clone()
    }

    /// Queues manual polls for explicit points and reports whether each point
    /// was accepted. Used by the Things API to poll many properties in one call.
    pub fn poll_keys(&self, keys: &[PointKey]) -> Vec<bool> {
        if keys.is_empty() {
            return Vec::new();
        }
        let compiled = self.compiled.read().clone();
        let mut inner = self.inner.lock();
        let mut queued = false;
        let results = keys
            .iter()
            .map(|key| {
                let Some(point) = compiled.points.get(key) else {
                    return false;
                };
                let target_key = target_key_for_point(key);
                if point.request.is_none()
                    || !compiled.targets.contains_key(&target_key)
                    || !inner.points.contains_key(key)
                    || inner.active.get(&point.service).is_some_and(|active| {
                        active.target == target_key && active.node == key.device
                    })
                {
                    return false;
                }
                inner.manual.insert(key.clone());
                queued = true;
                true
            })
            .collect();
        drop(inner);
        if queued {
            self.wake();
        }
        results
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
            if !inner.points.contains_key(&point.key) {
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

    pub fn record_is_logged(&self, record: &StateRecord) -> bool {
        let key = PointKey::new(
            &record.state_id,
            &record.target_id,
            &record.probe_id,
            &record.device,
        );
        self.compiled
            .read()
            .points
            .get(&key)
            .is_some_and(|point| point.log)
    }

    /// Returns latest records for every collector changed since the last call.
    pub fn drain_dirty_latest(&self) -> Vec<(String, Vec<StateRecord>)> {
        let mut inner = self.inner.lock();
        let ids: Vec<String> = inner.dirty_states.iter().cloned().collect();
        inner.dirty_states.clear();
        ids.into_iter()
            .map(|state_id| {
                let records = latest_for_state(&inner.latest, &state_id)
                    .cloned()
                    .collect();
                (state_id, records)
            })
            .collect()
    }

    pub fn mark_dirty_states(&self, state_ids: impl IntoIterator<Item = String>) {
        let mut inner = self.inner.lock();
        inner.dirty_states.extend(state_ids);
    }

    pub fn latest_record(&self, key: &PointKey) -> Option<StateRecord> {
        self.inner.lock().latest.get(key).cloned()
    }

    pub fn last_observed(&self, key: &PointKey) -> Option<DateTime<Utc>> {
        self.inner
            .lock()
            .points
            .get(key)
            .and_then(|point| point.last_observed)
    }

    pub fn last_error(&self, key: &PointKey) -> Option<String> {
        self.inner
            .lock()
            .points
            .get(key)
            .and_then(|point| point.last_error.clone())
    }

    pub fn next_poll(&self, key: &PointKey) -> Option<DateTime<Utc>> {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        let target_key = target_key_for_point(key);
        compiled
            .targets
            .get(&target_key)
            .zip(inner.targets.get(&target_key))
            .and_then(|(target, runtime)| next_poll_for(target, runtime, key, &inner, Utc::now()))
    }

    pub fn point_status(&self, key: &PointKey) -> PointStatus {
        let compiled = self.compiled.read().clone();
        let inner = self.inner.lock();
        let target_key = target_key_for_point(key);
        let next_poll = compiled
            .targets
            .get(&target_key)
            .zip(inner.targets.get(&target_key))
            .and_then(|(target, runtime)| next_poll_for(target, runtime, key, &inner, Utc::now()));
        let point = inner.points.get(key);
        PointStatus {
            last_observed: point.and_then(|point| point.last_observed),
            next_poll,
            last_error: point.and_then(|point| point.last_error.clone()),
        }
    }

    pub fn purge(&self, state_id: &str) {
        let mut inner = self.inner.lock();
        inner.latest.retain(|key, _| key.state_id != state_id);
        inner.expected.retain(|key, _| key.state_id != state_id);
        inner
            .manual_optimistic
            .retain(|key, _| key.state_id != state_id);
        inner.dirty_states.remove(state_id);
        inner.manual.retain(|key| key.state_id != state_id);
    }

    pub fn latest(
        &self,
        params: &hodeco_contract::api::payloads::StatesLatestParams,
    ) -> Vec<StateLatestPoint> {
        let compiled = self.compiled.read().clone();
        let matching: Vec<&CompiledPoint> = if let [state_id] = params.state_ids.as_slice() {
            compiled.points_for_state(state_id).collect()
        } else {
            compiled.points.values().collect()
        };
        let inner = self.inner.lock();
        let now = Utc::now();
        let mut points = Vec::with_capacity(matching.len());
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
            let target_key = target_key_for_point(key);
            let next_poll = compiled
                .targets
                .get(&target_key)
                .zip(inner.targets.get(&target_key))
                .and_then(|(target, runtime)| next_poll_for(target, runtime, key, &inner, now));
            let last_error = inner
                .points
                .get(key)
                .and_then(|state| state.last_error.clone());
            points.push(StateLatestPoint {
                state_id: key.state_id.clone(),
                target_id: key.target_id.clone(),
                probe_id: key.probe_id.clone(),
                device: key.device.clone(),
                service: ServiceRef::from(&point.service),
                record,
                next_poll,
                last_error,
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
}

fn backoff_duration(base: Duration, failures: u32, cap: Duration) -> Duration {
    let factor = 1u32 << failures.min(16);
    base.saturating_mul(factor).min(cap)
}

fn key_ready(inner: &RuntimeInner, key: &PointKey, now: DateTime<Utc>, manual: bool) -> bool {
    if inner.expected.contains_key(key) {
        return false;
    }
    let Some(point) = inner.points.get(key) else {
        return false;
    };
    manual || point.not_before.is_none_or(|not_before| not_before <= now)
}

/// Clones only the pollable point keys for one node that may run now. Manual
/// selection additionally requires a queued manual poll.
fn ready_keys(
    compiled: &CompiledStates,
    inner: &RuntimeInner,
    target_key: &TargetKey,
    node: &str,
    now: DateTime<Utc>,
    manual: bool,
) -> Vec<PointKey> {
    let mut keys: Vec<PointKey> = compiled
        .poll_keys(target_key, node)
        .iter()
        .filter(|key| {
            (!manual || inner.manual.contains(*key)) && key_ready(inner, key, now, manual)
        })
        .cloned()
        .collect();
    keys.sort_unstable_by(|left, right| left.probe_id.cmp(&right.probe_id));
    keys
}

/// `None` means the point is ready now; `Some(time)` is the next eligibility.
fn key_ready_at(inner: &RuntimeInner, key: &PointKey, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let mut ready_at = None;
    if let Some(expected) = inner.expected.get(key) {
        let deadline = expected
            .deadline
            .unwrap_or(now + TimeDelta::milliseconds(1));
        ready_at = Some(deadline.max(now));
    }
    if let Some(point) = inner.points.get(key)
        && let Some(not_before) = point.not_before
        && not_before > now
    {
        ready_at = Some(ready_at.map_or(not_before, |current| current.max(not_before)));
    }
    ready_at
}

fn target_progress_at(
    compiled: &CompiledStates,
    inner: &RuntimeInner,
    target_key: &TargetKey,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !compiled
        .targets
        .get(target_key)
        .is_some_and(|target| target.scheduled)
    {
        return None;
    }
    let target = inner.targets.get(target_key)?;
    if target.order.is_empty() {
        return None;
    }
    let next_slot = target.next_slot?;
    if next_slot > now {
        return Some(next_slot);
    }
    let mut earliest = None;
    for node in &target.order {
        if let Some(not_before) = target
            .nodes
            .get(node)
            .and_then(NodeRuntime::not_before)
            .filter(|not_before| *not_before > now)
        {
            earliest =
                Some(earliest.map_or(not_before, |current: DateTime<Utc>| current.min(not_before)));
            continue;
        }
        let keys = compiled.poll_keys(target_key, node);
        if keys.is_empty() {
            continue;
        }
        let mut node_earliest = None;
        for key in keys {
            if let Some(ready_at) = key_ready_at(inner, key, now) {
                node_earliest = Some(
                    node_earliest.map_or(ready_at, |current: DateTime<Utc>| current.min(ready_at)),
                );
            } else {
                return Some(now);
            }
        }
        if let Some(node_earliest) = node_earliest {
            earliest = Some(earliest.map_or(node_earliest, |current: DateTime<Utc>| {
                current.min(node_earliest)
            }));
        }
    }
    earliest
}

fn reset_node_report_health(inner: &mut RuntimeInner, target_key: &TargetKey, node: &str) {
    if let Some(node) = inner
        .targets
        .get_mut(target_key)
        .and_then(|target| target.nodes.get_mut(node))
    {
        node.report_failures = 0;
        node.report_not_before = None;
    }
}

fn mark_report_received(
    inner: &mut RuntimeInner,
    target_key: &TargetKey,
    node: &str,
    key: &PointKey,
) {
    for attempt in inner.attempts.values_mut() {
        if attempt.target == *target_key && attempt.node == node {
            attempt.responded = true;
        }
        attempt.timed_out.retain(|timed_out| timed_out != key);
    }
}

fn finalize_attempt_reports(
    inner: &mut RuntimeInner,
    attempt_id: u64,
    now: DateTime<Utc>,
    max_backoff: Duration,
) {
    let Some(attempt) = inner.attempts.remove(&attempt_id) else {
        return;
    };
    if attempt.timed_out.is_empty() || !attempt.track_health {
        return;
    }
    let target_interval = inner
        .targets
        .get(&attempt.target)
        .map(|target| target.interval)
        .unwrap_or_else(|| DEFAULT_TARGET_INTERVAL);
    if attempt.responded {
        for key in attempt.timed_out {
            if let Some(point) = inner.points.get_mut(&key) {
                point.report_failures = point.report_failures.saturating_add(1);
                let not_before = now
                    + duration_delta(backoff_duration(
                        target_interval,
                        point.report_failures,
                        max_backoff,
                    ));
                point.not_before = Some(
                    point
                        .not_before
                        .map_or(not_before, |current| current.max(not_before)),
                );
            }
        }
    } else if let Some(node) = inner
        .targets
        .get_mut(&attempt.target)
        .and_then(|target| target.nodes.get_mut(&attempt.node))
    {
        node.report_failures = node.report_failures.saturating_add(1);
        let not_before = now
            + duration_delta(backoff_duration(
                target_interval,
                node.report_failures,
                max_backoff,
            ));
        node.report_not_before = Some(
            node.report_not_before
                .map_or(not_before, |current| current.max(not_before)),
        );
    }
}

fn expire_reports(inner: &mut RuntimeInner, now: DateTime<Utc>, max_backoff: Duration) {
    let expired: Vec<(PointKey, u64)> = inner
        .expected
        .iter()
        .filter_map(|(key, expected)| {
            expected
                .deadline
                .filter(|deadline| *deadline <= now)
                .map(|_| (key.clone(), expected.attempt_id))
        })
        .collect();
    for (key, attempt_id) in expired {
        if inner.expected.remove(&key).is_none() {
            continue;
        }
        if let Some(point) = inner.points.get_mut(&key) {
            point.last_error = Some("response timeout".to_string());
            point.timeout_count += 1;
        }
        if let Some(attempt) = inner.attempts.get_mut(&attempt_id) {
            attempt.timed_out.push(key);
        }
        if pending_report_finished(inner, attempt_id) {
            finalize_attempt_reports(inner, attempt_id, now, max_backoff);
        }
    }
}

/// Decrements an attempt's outstanding report count and reports whether the
/// attempt has closed and can now apply its health outcome.
fn pending_report_finished(inner: &mut RuntimeInner, attempt_id: u64) -> bool {
    inner.attempts.get_mut(&attempt_id).is_some_and(|attempt| {
        attempt.pending = attempt.pending.saturating_sub(1);
        attempt.closed && attempt.pending == 0
    })
}

fn take_expected_report(
    inner: &mut RuntimeInner,
    key: &PointKey,
    now: DateTime<Utc>,
    max_backoff: Duration,
) -> bool {
    let Some(expected) = inner.expected.remove(key) else {
        return false;
    };
    if let Some(attempt) = inner.attempts.get_mut(&expected.attempt_id) {
        attempt.responded = true;
    }
    if pending_report_finished(inner, expected.attempt_id) {
        finalize_attempt_reports(inner, expected.attempt_id, now, max_backoff);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn apply_attempt_health(
    inner: &mut RuntimeInner,
    service: &ServiceKey,
    target_key: &TargetKey,
    node: &str,
    outcome: TxAttemptOutcome,
    now: DateTime<Utc>,
    target_interval: Duration,
    response_timeout: Duration,
    max_backoff: Duration,
) {
    let health = inner.service_health.entry(service.clone()).or_default();
    match outcome {
        TxAttemptOutcome::Success => {
            health.failure_streak = 0;
            health.blocked_until = None;
        }
        TxAttemptOutcome::NodeFailure => {
            // A dead or unreachable node is not a controller failure: the
            // controller completed the transaction, so it also acts as a
            // successful controller canary. Node-level backoff is applied below.
            health.failure_streak = 0;
            health.blocked_until = None;
        }
        TxAttemptOutcome::ControllerBusy => {
            health.failure_streak = health.failure_streak.saturating_add(1);
            let exponent = health.failure_streak.saturating_sub(1).min(4);
            let factor = 1u32 << exponent;
            let cooldown = response_timeout
                .saturating_mul(2)
                .saturating_mul(factor)
                .min(Duration::from_secs(5 * 60));
            health.blocked_until = Some(now + duration_delta(cooldown));
        }
        TxAttemptOutcome::Cancelled => {}
    }

    if let Some(node) = inner
        .targets
        .get_mut(target_key)
        .and_then(|target| target.nodes.get_mut(node))
    {
        match outcome {
            TxAttemptOutcome::Success => {
                node.tx_failures = 0;
                node.tx_not_before = None;
            }
            TxAttemptOutcome::NodeFailure => {
                node.tx_failures = node.tx_failures.saturating_add(1);
                let not_before = now
                    + duration_delta(backoff_duration(
                        target_interval,
                        node.tx_failures,
                        max_backoff,
                    ));
                node.tx_not_before = Some(
                    node.tx_not_before
                        .map_or(not_before, |current| current.max(not_before)),
                );
            }
            TxAttemptOutcome::ControllerBusy | TxAttemptOutcome::Cancelled => {}
        }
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

fn queue_position(target: &CompiledTarget, runtime: &TargetRuntime, device: &str) -> Option<usize> {
    if !target.addresses.iter().any(|address| address == device) {
        return None;
    }
    runtime.order.iter().position(|address| address == device)
}

fn next_poll_for(
    target: &CompiledTarget,
    runtime: &TargetRuntime,
    key: &PointKey,
    inner: &RuntimeInner,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !target.scheduled {
        return None;
    }
    let position = queue_position(target, runtime, &key.device)?;
    let offset = duration_delta(target.interval).checked_mul(i32::try_from(position).ok()?)?;
    let mut next = runtime.next_slot?.checked_add_signed(offset)?;
    if let Some(node) = runtime.nodes.get(&key.device) {
        for not_before in [node.tx_not_before, node.report_not_before]
            .into_iter()
            .flatten()
        {
            next = next.max(not_before);
        }
    }
    if let Some(point) = inner.points.get(key)
        && let Some(not_before) = point.not_before
    {
        next = next.max(not_before);
    }
    if let Some(expected) = inner.expected.get(key)
        && let Some(deadline) = expected.deadline
    {
        next = next.max(deadline);
    } else if inner.expected.contains_key(key) && next < now {
        next = now;
    }
    if let Some(blocked_until) = inner
        .service_health
        .get(&target.service)
        .and_then(|health| health.blocked_until)
    {
        next = next.max(blocked_until);
    }
    Some(next)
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
    let now = Utc::now();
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
        let target_key = target_key_for_point(&point.key);
        if let Some(target) = compiled.targets.get(&target_key)
            && let Some(runtime) = inner.targets.get(&target_key)
            && let Some(slot) = next_poll_for(target, runtime, &point.key, inner, now)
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::domain::{
        StateRequest, StateResponse, StateZWaveCommand, StateZWaveResponse,
    };
    use hodeco_contract::utils::Base64Bytes;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn service() -> ServiceKey {
        ServiceKey {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "TEST".to_string(),
        }
    }

    fn compiled_for(addresses: &[&str], deprioritize: bool) -> CompiledStates {
        let service = service();
        let target_key = TargetKey::new("dashboard", "switches");
        let mut points = BTreeMap::new();
        let mut poll_points: BTreeMap<TargetKey, BTreeMap<String, Vec<PointKey>>> = BTreeMap::new();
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
                log: true,
            };
            let key = point.key.clone();
            keys.push(key.clone());
            poll_points
                .entry(target_key.clone())
                .or_default()
                .entry((*address).to_string())
                .or_default()
                .push(key.clone());
            points.insert(key, point);
        }
        CompiledStates {
            points,
            targets: BTreeMap::from([(
                target_key.clone(),
                CompiledTarget {
                    key: target_key.clone(),
                    service: service.clone(),
                    interval: Duration::from_secs(15),
                    scheduled: true,
                    deprioritize_on_update: deprioritize,
                    addresses: addresses
                        .iter()
                        .map(|address| address.to_string())
                        .collect(),
                },
            )]),
            points_by_service: BTreeMap::from([(service.clone(), keys)]),
            targets_by_service: BTreeMap::from([(service, vec![target_key])]),
            configured_collectors: BTreeSet::from(["dashboard".to_string()]),
            poll_points,
            state_errors: BTreeMap::new(),
            things: BTreeMap::new(),
            thing_events: BTreeMap::new(),
        }
    }

    fn runtime_for(addresses: &[&str], deprioritize: bool) -> StateRuntime {
        StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(compiled_for(addresses, deprioritize)),
            Vec::new(),
        )
    }

    fn runtime_for_intervals(
        addresses: &[&str],
        deprioritize: bool,
        interval: Duration,
        min_poll_interval: Duration,
    ) -> StateRuntime {
        let mut compiled = compiled_for(addresses, deprioritize);
        compiled
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .interval = interval;
        let engine = StateEngineConfig {
            min_poll_interval: hodeco_contract::utils::HumanDuration::from_std(min_poll_interval),
            ..StateEngineConfig::default()
        };
        StateRuntime::new(engine, Arc::new(compiled), Vec::new())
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
    fn reconfigure_preserves_latest_for_unresolved_collectors() {
        let runtime = runtime_for(&["5"], false);
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records.len(), 1);
        let key = records[0].target_id.clone();
        let point = PointKey::new(&records[0].state_id, &key, "switch", "5");
        assert!(runtime.latest_record(&point).is_some());
        runtime.drain_dirty_latest();

        // Service removal drops all compiled points for the collector. The
        // in-memory latest value is kept so restoring the service revives it.
        let unresolved = CompiledStates {
            configured_collectors: BTreeSet::from(["dashboard".to_string()]),
            ..CompiledStates::default()
        };
        runtime.reconfigure(Arc::new(unresolved));
        assert!(runtime.latest_record(&point).is_some());
        assert!(runtime.drain_dirty_latest().is_empty());

        let mut compiled = compiled_for(&["5"], false);
        compiled.points.get_mut(&point).unwrap().log = false;
        runtime.reconfigure(Arc::new(compiled));
        let record = runtime.latest_record(&point).expect("restored latest");
        assert_eq!(runtime.last_observed(&point), Some(record.time));
        assert!(!runtime.record_is_logged(&record));
        // The snapshot did not change, so no rewrite is scheduled.
        assert!(runtime.drain_dirty_latest().is_empty());
    }

    #[test]
    fn reconfigure_drops_latest_for_removed_collectors() {
        let runtime = runtime_for(&["5"], false);
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records.len(), 1);
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        assert!(runtime.latest_record(&key).is_some());
        runtime.drain_dirty_latest();

        runtime.reconfigure(Arc::new(CompiledStates::default()));
        assert!(runtime.latest_record(&key).is_none());
        let dirty = runtime.drain_dirty_latest();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].0, "dashboard");
        assert!(dirty[0].1.is_empty());
    }

    #[test]
    fn startup_latest_restores_when_unresolved_collector_compiles() {
        let source = runtime_for(&["5"], false);
        let records = source.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        let record = records[0].clone();
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        let runtime = StateRuntime::new(
            StateEngineConfig::default(),
            Arc::new(CompiledStates::default()),
            records,
        );
        assert!(runtime.latest_record(&key).is_some());
        assert!(runtime.drain_dirty_latest().is_empty());

        runtime.reconfigure(Arc::new(compiled_for(&["5"], false)));
        assert!(runtime.latest_record(&key).is_some());
        assert_eq!(runtime.last_observed(&key), Some(record.time));
        let params = hodeco_contract::api::payloads::StatesLatestParams {
            state_ids: vec!["dashboard".to_string()],
            ..hodeco_contract::api::payloads::StatesLatestParams::default()
        };
        let latest = runtime.latest(&params);
        assert_eq!(latest.len(), 1);
        assert!(latest[0].record.is_some());
        assert!(runtime.drain_dirty_latest().is_empty());
    }

    #[test]
    fn probe_history_flag_filters_logged_records() {
        let mut compiled = compiled_for(&["5"], false);
        let point_key = PointKey::new("dashboard", "switches", "switch", "5");
        compiled.points.get_mut(&point_key).unwrap().log = false;
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let record = runtime
            .observe_incoming(&service(), &incoming(switch_report(5, 0xff)))
            .into_iter()
            .next()
            .expect("report record");
        assert!(!runtime.record_is_logged(&record));
        let mut compiled = compiled_for(&["5"], false);
        compiled.points.get_mut(&point_key).unwrap().log = true;
        runtime.reconfigure(Arc::new(compiled));
        assert!(runtime.record_is_logged(&record));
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
    fn late_attempt_callbacks_do_not_resurrect_removed_points() {
        let runtime = runtime_for(&["5"], false);
        let selection = runtime.select_node(Utc::now(), &service()).unwrap();
        let compiled = CompiledStates::default();
        runtime.reconfigure(Arc::new(compiled));

        let key = &selection.keys[0];
        runtime.mark_failed(key, "late failure".to_string(), Utc::now());
        runtime.mark_sent(key, StatePollReason::Scheduled, Utc::now());
        assert!(
            runtime
                .apply_optimistic(key, vec![0x26, 0x03, 0x00], None)
                .is_none()
        );
        assert!(!runtime.inner.lock().points.contains_key(key));
    }

    fn finish(
        runtime: &StateRuntime,
        selection: &StateSelection,
        outcome: TxAttemptOutcome,
        now: DateTime<Utc>,
    ) {
        runtime.finish_attempt(&selection.service, selection.attempt_id, outcome, now);
    }

    #[test]
    fn poll_queue_rotates_after_each_attempt() {
        let runtime = runtime_for(&["5", "6", "7"], false);
        let now = Utc::now();
        assert_eq!(queue(&runtime), vec!["5", "6", "7"]);
        let selection = runtime.select_node(now, &service()).unwrap();
        assert_eq!(selection.node, "5");
        assert_eq!(queue(&runtime), vec!["6", "7", "5"]);
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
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
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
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
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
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
        let first = latest.iter().find(|point| point.device == "5").unwrap();
        let second = latest.iter().find(|point| point.device == "6").unwrap();
        assert!(first.next_poll.is_some() && second.next_poll.is_some());
        assert!(first.next_poll < second.next_poll);
    }

    #[test]
    fn unscheduled_targets_report_no_next_poll_but_still_allow_manual_polls() {
        let mut compiled = compiled_for(&["5"], false);
        compiled
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .scheduled = false;
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        assert!(runtime.next_poll(&key).is_none());
        let params = hodeco_contract::api::payloads::StatesLatestParams {
            state_ids: vec!["dashboard".to_string()],
            ..hodeco_contract::api::payloads::StatesLatestParams::default()
        };
        assert!(
            runtime
                .latest(&params)
                .iter()
                .all(|point| point.next_poll.is_none())
        );

        let queued = runtime.poll("dashboard", &[], &[], &[]);
        assert_eq!(queued, 1);
        let selection = runtime
            .select_node(Utc::now(), &service())
            .expect("manual poll should still select the unscheduled target");
        assert!(selection.manual);
        assert_eq!(selection.node, "5");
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
    fn expected_report_is_polled_without_completing_tx_attempt() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records[0].source, StateSource::Polled);
        assert_eq!(queue(&runtime), vec!["6", "5"]);
        assert!(runtime.inner.lock().active.contains_key(&service()));
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
        assert!(runtime.inner.lock().active.is_empty());
    }

    #[test]
    fn late_batch_keeps_a_report_inside_its_window_polled() {
        let runtime = runtime_for(&["5"], false);
        let started = Utc::now() - TimeDelta::seconds(10);
        runtime
            .inner
            .lock()
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .next_slot = Some(started);
        let selection = runtime.select_node(started, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, started);
        finish(&runtime, &selection, TxAttemptOutcome::Success, started);

        let recorded = started + TimeDelta::seconds(4);
        let message = Message::from_key(
            Uuid::new_v4(),
            recorded,
            &service(),
            MessageState::Incoming,
            switch_report(5, 0xff),
        );
        let records = runtime.observe_incoming(&service(), &message);
        assert_eq!(records[0].source, StateSource::Polled);
    }

    #[test]
    fn optimistic_update_does_not_rotate_when_disabled() {
        let runtime = runtime_for(&["5", "6"], false);
        let set =
            hodeco_zwave::build_send_data(5, 0x25, 0x01, &[0xff], None, 1).expect("send data");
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
            hodeco_zwave::build_send_data(5, 0x25, 0x01, &[0xff], None, 1).expect("send data");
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
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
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
    fn timeout_marks_sent_probes_and_rotates_normally() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
        runtime.expire(now + TimeDelta::seconds(5));
        let inner = runtime.inner.lock();
        assert!(inner.points.values().any(|point| {
            point.timeout_count == 1 && point.last_error.as_deref() == Some("response timeout")
        }));
        drop(inner);
        assert_eq!(queue(&runtime), vec!["6", "5"]);
    }

    #[test]
    fn slow_attempt_extends_the_next_target_slot() {
        let mut compiled = compiled_for(&["5"], false);
        compiled
            .targets
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .interval = Duration::from_secs(1);
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(
            &runtime,
            &selection,
            TxAttemptOutcome::Success,
            now + TimeDelta::seconds(3),
        );
        let target = runtime
            .inner
            .lock()
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .next_slot
            .unwrap();
        assert_eq!(target, now + TimeDelta::seconds(4));
    }

    #[test]
    fn report_window_blocks_same_point_but_not_other_nodes() {
        let runtime = runtime_for_intervals(
            &["5", "6"],
            false,
            Duration::from_secs(1),
            Duration::from_millis(100),
        );
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        assert_eq!(selection.node, "5");
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);

        let next = runtime
            .select_node(now + TimeDelta::seconds(1), &service())
            .expect("node 6 should use the slot while node 5 waits for its report");
        assert_eq!(next.node, "6");
        runtime.mark_sent(
            &next.keys[0],
            StatePollReason::Scheduled,
            now + TimeDelta::seconds(1),
        );
        finish(
            &runtime,
            &next,
            TxAttemptOutcome::Success,
            now + TimeDelta::seconds(1),
        );

        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(2), &service())
                .is_none(),
            "node 5 is still inside its report window"
        );
        runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        runtime.expire(now + TimeDelta::seconds(5));
        let retry = runtime
            .select_node(now + TimeDelta::seconds(5), &service())
            .expect("node 5 should be eligible when its window expires");
        assert_eq!(retry.node, "5");
    }

    #[test]
    fn node_tx_failure_backs_off_with_a_cap_and_is_retried() {
        let runtime = runtime_for(&["5", "6"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(&runtime, &selection, TxAttemptOutcome::NodeFailure, now);
        let node = runtime
            .inner
            .lock()
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .nodes
            .get("5")
            .cloned()
            .unwrap();
        assert_eq!(node.tx_failures, 1);
        assert_eq!(node.tx_not_before, Some(now + TimeDelta::seconds(30)));

        let next = runtime
            .select_node(now + TimeDelta::seconds(15), &service())
            .expect("node 6 should be polled while node 5 is backed off");
        assert_eq!(next.node, "6");
    }

    #[test]
    fn controller_busy_opens_the_service_circuit() {
        let runtime = runtime_for_intervals(
            &["5", "6"],
            false,
            Duration::from_secs(1),
            Duration::from_millis(100),
        );
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        finish(&runtime, &selection, TxAttemptOutcome::ControllerBusy, now);
        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(9), &service())
                .is_none()
        );
        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(10), &service())
                .is_some()
        );
    }

    #[test]
    fn node_tx_failures_do_not_open_the_service_circuit() {
        let runtime = runtime_for_intervals(
            &["5", "6", "7"],
            false,
            Duration::from_secs(1),
            Duration::from_millis(100),
        );
        let now = Utc::now();
        for (index, offset) in [0, 1, 2].into_iter().enumerate() {
            let at = now + TimeDelta::seconds(offset);
            let selection = runtime.select_node(at, &service()).unwrap();
            assert_eq!(selection.node, (5usize + index).to_string());
            finish(&runtime, &selection, TxAttemptOutcome::NodeFailure, at);
            assert!(
                runtime
                    .inner
                    .lock()
                    .service_health
                    .get(&service())
                    .and_then(|health| health.blocked_until)
                    .is_none()
            );
        }
    }

    #[test]
    fn partial_report_silence_backs_off_the_point_only() {
        let mut compiled = compiled_for(&["5"], false);
        let service_key = service();
        let extra_key = PointKey::new("dashboard", "switches", "extra", "5");
        let mut point = compiled
            .points
            .get(&PointKey::new("dashboard", "switches", "switch", "5"))
            .cloned()
            .unwrap();
        point.key = extra_key.clone();
        point.responses = vec![StateResponse::ZWave(StateZWaveResponse {
            endpoint: None,
            command_class: 0x26,
            command: 0x03,
            params: None,
        })];
        compiled.points.insert(extra_key.clone(), point);
        compiled
            .points_by_service
            .get_mut(&service_key)
            .unwrap()
            .push(extra_key.clone());
        compiled
            .poll_points
            .get_mut(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .get_mut("5")
            .unwrap()
            .push(extra_key.clone());
        let runtime =
            StateRuntime::new(StateEngineConfig::default(), Arc::new(compiled), Vec::new());
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        for key in &selection.keys {
            runtime.mark_sent(key, StatePollReason::Scheduled, now);
        }
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
        runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        runtime.expire(now + TimeDelta::seconds(5));
        let inner = runtime.inner.lock();
        let node = inner
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .nodes
            .get("5")
            .unwrap();
        assert_eq!(node.report_failures, 0);
        let extra = inner.points.get(&extra_key).unwrap();
        assert_eq!(extra.report_failures, 1);
        assert!(extra.not_before.is_some());
    }

    #[test]
    fn controller_failure_does_not_apply_report_backoff() {
        let runtime = runtime_for(&["5"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        finish(&runtime, &selection, TxAttemptOutcome::ControllerBusy, now);
        runtime.expire(now + TimeDelta::seconds(5));
        let inner = runtime.inner.lock();
        let node = inner
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .nodes
            .get("5")
            .unwrap();
        assert_eq!(node.report_failures, 0);
        assert!(node.report_not_before.is_none());
    }

    #[test]
    fn total_report_silence_backs_off_the_node() {
        let runtime = runtime_for(&["5"], false);
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
        runtime.expire(now + TimeDelta::seconds(5));
        let inner = runtime.inner.lock();
        let node = inner
            .targets
            .get(&TargetKey::new("dashboard", "switches"))
            .unwrap()
            .nodes
            .get("5")
            .unwrap();
        assert_eq!(node.report_failures, 1);
        assert!(node.report_not_before.is_some());
    }

    #[test]
    fn manual_poll_waits_for_window_and_bypasses_backoff() {
        let runtime = runtime_for_intervals(
            &["5"],
            false,
            Duration::from_secs(1),
            Duration::from_millis(100),
        );
        let now = Utc::now();
        let selection = runtime.select_node(now, &service()).unwrap();
        runtime.mark_sent(&selection.keys[0], StatePollReason::Scheduled, now);
        finish(&runtime, &selection, TxAttemptOutcome::Success, now);
        assert_eq!(
            runtime.poll(
                "dashboard",
                &["switches".to_string()],
                &["switch".to_string()],
                &["5".to_string()],
            ),
            1
        );
        assert!(
            runtime
                .select_node(now + TimeDelta::seconds(1), &service())
                .is_none(),
            "manual poll must wait for the open report window"
        );

        runtime.expire(now + TimeDelta::seconds(5));
        let key = PointKey::new("dashboard", "switches", "switch", "5");
        runtime
            .inner
            .lock()
            .points
            .get_mut(&key)
            .unwrap()
            .not_before = Some(now + TimeDelta::seconds(30));
        let manual = runtime
            .select_node(now + TimeDelta::seconds(5), &service())
            .expect("manual poll should bypass node/point backoff");
        assert!(manual.manual);
    }

    #[test]
    fn backoff_respects_the_effective_cap() {
        assert_eq!(
            backoff_duration(Duration::from_secs(15), 1, Duration::from_secs(5 * 60)),
            Duration::from_secs(30)
        );
        assert_eq!(
            backoff_duration(Duration::from_secs(15), 10, Duration::from_secs(5 * 60)),
            Duration::from_secs(5 * 60)
        );
        let engine = StateEngineConfig {
            max_backoff: hodeco_contract::utils::HumanDuration::from_std(Duration::from_secs(1)),
            ..StateEngineConfig::default()
        };
        let runtime = StateRuntime::new(engine, Arc::new(CompiledStates::default()), Vec::new());
        assert_eq!(runtime.max_backoff(), Duration::from_secs(10));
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
        let records = runtime.observe_incoming(&service(), &incoming(switch_report(5, 0xff)));
        assert_eq!(records[0].source, StateSource::Polled);

        let set =
            hodeco_zwave::build_send_data(5, 0x25, 0x01, &[0xff], None, 1).expect("send data");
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
