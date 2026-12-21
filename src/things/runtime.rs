//! Thing runtime support: decoded values, live events, and availability status.

use crate::app::AppState;
use crate::states::{CompiledThing, CompiledThingBinding, CompiledThingProperty};
use chrono::{DateTime, Utc};
use hodeco_contract::api::notifications::{
    ThingEventNotification, ThingPropertyChangedNotification, ThingStatusBindingNotification,
    ThingStatusChangedNotification,
};
use hodeco_contract::api::things::{
    ThingBindingStatusRow, ThingLatestRow, ThingLatestValue, ThingPropertyStatusRow,
    ThingStatusRow, ThingsStatusResult,
};
use hodeco_contract::domain::{
    BindingState, ServiceKey, ServiceRef, ServiceState, StateRecord, StateSource, ThingState,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct ThingPropertyChange {
    pub thing: String,
    pub property: String,
    pub value: Value,
    pub previous: Option<Value>,
    pub source: StateSource,
    pub time: DateTime<Utc>,
    pub message_id: Option<uuid::Uuid>,
}

#[derive(Debug, Clone, PartialEq)]
struct StatusSnapshot {
    state: ThingState,
    bindings: Vec<(String, BindingState)>,
}

fn latest_decoded(
    state: &AppState,
    thing_id: &str,
    property: &CompiledThingProperty,
) -> Option<(StateRecord, Value)> {
    let key = crate::things::property_point_key(thing_id, property);
    let record = state.state_runtime.latest_record(&key)?;
    let value = decode_property(property, &record)?;
    Some((record, value))
}

#[derive(Default)]
pub struct ThingRuntime {
    values: Mutex<BTreeMap<String, BTreeMap<String, ThingLatestValue>>>,
    statuses: Mutex<BTreeMap<String, StatusSnapshot>>,
}

impl ThingRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuilds decoded latest values from the state runtime latest map without
    /// emitting events. Call after startup and after every recompile.
    pub fn seed_values(&self, state: &AppState) {
        let compiled = state.state_runtime.compiled();
        let mut values = BTreeMap::new();
        for (thing_id, thing) in &compiled.things {
            let mut thing_values = BTreeMap::new();
            for (property_name, property) in &thing.properties {
                let Some((record, value)) = latest_decoded(state, thing_id, property) else {
                    continue;
                };
                thing_values.insert(
                    property_name.clone(),
                    ThingLatestValue {
                        value,
                        time: record.time,
                        source: record.source,
                    },
                );
            }
            if !thing_values.is_empty() {
                values.insert(thing_id.clone(), thing_values);
            }
        }
        *self.values.lock() = values;
    }

    /// Establishes the status baseline without emitting notifications.
    pub fn seed_statuses(&self, state: &AppState) {
        let _ = self.refresh_statuses(state, false);
    }

    /// Decodes state records belonging to thing collectors, updates latest
    /// cache, and returns value changes (first observation or value change).
    pub fn observe_records(
        &self,
        state: &AppState,
        records: &[StateRecord],
    ) -> Vec<ThingPropertyChange> {
        if records.is_empty() {
            return Vec::new();
        }
        let compiled = state.state_runtime.compiled();
        if compiled.things.is_empty() {
            return Vec::new();
        }
        let decoded: Vec<_> = records
            .iter()
            .filter_map(|record| {
                let thing_id = record.state_id.strip_prefix("things/")?;
                let thing = compiled.things.get(thing_id)?;
                let property = thing.properties.get(&record.target_id)?;
                let value = decode_property(property, record)?;
                Some((thing_id, property.name.clone(), value, record))
            })
            .collect();
        let mut changes = Vec::new();
        let mut values = self.values.lock();
        for (thing_id, property_name, value, record) in decoded {
            let thing_values = values.entry(thing_id.to_string()).or_default();
            let previous = thing_values
                .get(&property_name)
                .map(|entry| entry.value.clone());
            thing_values.insert(
                property_name.clone(),
                ThingLatestValue {
                    value: value.clone(),
                    time: record.time,
                    source: record.source,
                },
            );
            if previous.as_ref() != Some(&value) {
                changes.push(ThingPropertyChange {
                    thing: thing_id.to_string(),
                    property: property_name,
                    value,
                    previous,
                    source: record.source,
                    time: record.time,
                    message_id: record.message_id,
                });
            }
        }
        changes
    }

    pub fn property_changed_notification(
        change: &ThingPropertyChange,
    ) -> ThingPropertyChangedNotification {
        ThingPropertyChangedNotification {
            thing: change.thing.clone(),
            property: change.property.clone(),
            value: change.value.clone(),
            previous: change.previous.clone(),
            source: change.source,
            time: change.time,
        }
    }

    /// Decodes Thing events from incoming messages.
    pub fn observe_incoming_messages(
        &self,
        state: &AppState,
        events: &[crate::messages::StoreEvent],
    ) -> Vec<ThingEventNotification> {
        if events.is_empty() {
            return Vec::new();
        }
        let compiled = state.state_runtime.compiled();
        if compiled.thing_events.is_empty() {
            return Vec::new();
        }
        let mut notifications = Vec::new();
        for event in events {
            let crate::messages::StoreEvent::New { key, message } = event else {
                continue;
            };
            if message.state != hodeco_contract::domain::MessageState::Incoming {
                continue;
            }
            if key.protocol != hodeco_contract::catalog::PROTOCOL_ZWAVE {
                continue;
            }
            let Some((node, source_endpoint, command)) =
                hodeco_zwave::incoming_command_with_source(message.payload.as_slice())
            else {
                continue;
            };
            let source_endpoint = source_endpoint.unwrap_or(0);
            let Some(handlers) = compiled.thing_events.get(&(
                key.clone(),
                node,
                source_endpoint,
                command.command_class,
                command.command,
            )) else {
                continue;
            };
            for handler in handlers {
                let Some(data) = hodeco_zwave::decode_event(
                    &handler.codec_id,
                    &handler.resolved_params,
                    &command,
                ) else {
                    continue;
                };
                notifications.push(ThingEventNotification {
                    thing: handler.thing_id.clone(),
                    event: handler.event_name.clone(),
                    data,
                    time: message.time,
                    message_id: message.id,
                });
            }
        }
        notifications
    }

    pub fn latest_value(&self, thing_id: &str, property: &str) -> Option<ThingLatestValue> {
        self.values
            .lock()
            .get(thing_id)
            .and_then(|values| values.get(property))
            .cloned()
    }

    /// Recomputes thing availability and returns notifications for transitions.
    /// With `emit = false` only the baseline is established.
    pub fn refresh_statuses(
        &self,
        state: &AppState,
        emit: bool,
    ) -> Vec<ThingStatusChangedNotification> {
        let compiled = state.state_runtime.compiled();
        let snapshots: Vec<_> = compiled
            .things
            .iter()
            .map(|(thing_id, thing)| (thing_id.clone(), status_snapshot(state, thing)))
            .collect();
        let mut notifications = Vec::new();
        let mut statuses = self.statuses.lock();
        let mut seen = std::collections::BTreeSet::new();
        for (thing_id, snapshot) in snapshots {
            seen.insert(thing_id.clone());
            let previous = statuses.get(&thing_id).cloned();
            if emit
                && let Some(previous) = &previous
                && previous != &snapshot
            {
                notifications.push(ThingStatusChangedNotification {
                    thing: thing_id.clone(),
                    state: snapshot.state,
                    bindings: snapshot
                        .bindings
                        .iter()
                        .map(|(name, state)| ThingStatusBindingNotification {
                            name: name.clone(),
                            state: *state,
                        })
                        .collect(),
                });
            }
            statuses.insert(thing_id, snapshot);
        }
        statuses.retain(|thing_id, _| seen.contains(thing_id));
        notifications
    }

    pub fn current_status_snapshot(
        &self,
        thing_id: &str,
    ) -> Option<(ThingState, Vec<(String, BindingState)>)> {
        self.statuses
            .lock()
            .get(thing_id)
            .map(|snapshot| (snapshot.state, snapshot.bindings.clone()))
    }
}

fn status_snapshot(state: &AppState, thing: &CompiledThing) -> StatusSnapshot {
    let mut bindings = Vec::new();
    for (name, binding) in &thing.bindings {
        bindings.push((name.clone(), binding_state(state, binding)));
    }
    let overall = if !bindings.is_empty()
        && bindings
            .iter()
            .all(|(_, state)| *state == BindingState::Ready)
    {
        ThingState::Ready
    } else if bindings
        .iter()
        .any(|(_, state)| *state == BindingState::Ready)
    {
        ThingState::Partial
    } else {
        ThingState::Unavailable
    };
    StatusSnapshot {
        state: overall,
        bindings,
    }
}

fn binding_state(state: &AppState, binding: &CompiledThingBinding) -> BindingState {
    match &binding.service {
        None => BindingState::Unresolved,
        Some(service) => {
            let status = state.registry.status(&ServiceRef::from(service));
            if status.is_ok_and(|status| status.state == ServiceState::Running) {
                BindingState::Ready
            } else {
                BindingState::Unavailable
            }
        }
    }
}

pub fn decode_property(property: &CompiledThingProperty, record: &StateRecord) -> Option<Value> {
    let command = match record.source {
        StateSource::Optimistic => {
            let (_, command) = hodeco_zwave::outgoing_command(record.payload.as_slice())?;
            command
        }
        StateSource::Polled | StateSource::Unsolicited => {
            let (_, command) = hodeco_zwave::incoming_command(record.payload.as_slice())?;
            command
        }
    };
    hodeco_zwave::decode_property(&property.codec_id, &property.resolved_params, &command)
}

// ---------------------------------------------------------------------------
// API helpers
// ---------------------------------------------------------------------------

fn binding_status_row(
    name: &str,
    binding: &CompiledThingBinding,
    binding_state: BindingState,
    services: &mut Vec<ServiceKey>,
) -> ThingBindingStatusRow {
    let service = binding.service.as_ref().map(|key| {
        if let Some(index) = services.iter().position(|existing| existing == key) {
            index
        } else {
            services.push(key.clone());
            services.len() - 1
        }
    });
    ThingBindingStatusRow {
        name: name.to_string(),
        network: binding.network.clone(),
        protocol: binding.protocol.unwrap_or(0),
        service,
        state: binding_state,
    }
}

fn thing_status_row(
    state: &AppState,
    thing_id: &str,
    thing: &CompiledThing,
    services: &mut Vec<ServiceKey>,
) -> ThingStatusRow {
    let snapshot = status_snapshot(state, thing);
    let mut bindings = Vec::with_capacity(snapshot.bindings.len());
    for (name, binding_state) in &snapshot.bindings {
        if let Some(binding) = thing.bindings.get(name) {
            bindings.push(binding_status_row(name, binding, *binding_state, services));
        }
    }
    let properties = thing
        .definition
        .properties
        .iter()
        .map(|(name, definition)| {
            let meta = thing.properties.get(name);
            let key = meta.map(|meta| crate::things::property_point_key(thing_id, meta));
            let last_observed = key
                .as_ref()
                .and_then(|key| state.state_runtime.last_observed(key));
            let next_poll = key
                .as_ref()
                .and_then(|key| state.state_runtime.next_poll(key));
            let last_error = key
                .as_ref()
                .and_then(|key| state.state_runtime.last_error(key));
            ThingPropertyStatusRow {
                name: name.clone(),
                binding: definition.binding.clone(),
                poll: definition.poll.map(|p| p.as_millis()),
                last_observed,
                next_poll,
                last_error,
            }
        })
        .collect();
    ThingStatusRow {
        id: thing_id.to_string(),
        valid: None,
        state: Some(snapshot.state),
        bindings,
        properties,
    }
}

fn invalid_status_row(id: &str) -> ThingStatusRow {
    ThingStatusRow {
        id: id.to_string(),
        valid: Some(false),
        state: None,
        bindings: Vec::new(),
        properties: Vec::new(),
    }
}

pub fn things_status_result(state: &AppState, thing_ids: &[String]) -> ThingsStatusResult {
    let compiled = state.state_runtime.compiled();
    let snapshot = state.automation.snapshot();
    let mut services = Vec::new();
    let mut rows = Vec::new();
    if thing_ids.is_empty() {
        for (id, thing) in &compiled.things {
            rows.push(thing_status_row(state, id, thing, &mut services));
        }
        for invalid in &snapshot.invalid_things {
            if let Some(id) = &invalid.id {
                rows.push(invalid_status_row(id));
            }
        }
    } else {
        for id in thing_ids {
            if let Some(thing) = compiled.things.get(id) {
                rows.push(thing_status_row(state, id, thing, &mut services));
            } else if snapshot
                .invalid_things
                .iter()
                .any(|invalid| invalid.id.as_deref() == Some(id.as_str()))
            {
                rows.push(invalid_status_row(id));
            } else {
                rows.push(ThingStatusRow {
                    id: id.clone(),
                    valid: Some(false),
                    state: None,
                    bindings: Vec::new(),
                    properties: Vec::new(),
                });
            }
        }
    }
    ThingsStatusResult {
        services,
        things: rows,
    }
}

pub fn latest_row(
    state: &AppState,
    thing_id: &str,
    properties: &[String],
    sources: &[StateSource],
) -> ThingLatestRow {
    let compiled = state.state_runtime.compiled();
    let Some(thing) = compiled.things.get(thing_id) else {
        return ThingLatestRow {
            id: thing_id.to_string(),
            valid: Some(false),
            properties: BTreeMap::new(),
        };
    };
    let mut values = BTreeMap::new();
    for (name, meta) in &thing.properties {
        if !properties.is_empty() && !properties.contains(name) {
            continue;
        }
        let Some((record, value)) = latest_decoded(state, thing_id, meta) else {
            continue;
        };
        if !sources.is_empty() && !sources.contains(&record.source) {
            continue;
        }
        values.insert(
            name.clone(),
            ThingLatestValue {
                value,
                time: record.time,
                source: record.source,
            },
        );
    }
    ThingLatestRow {
        id: thing_id.to_string(),
        valid: None,
        properties: values,
    }
}
