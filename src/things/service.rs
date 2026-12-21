//! Thing write/invoke execution, optimistic updates, and bulk planning.

use crate::app::AppState;
use crate::automation::engine;
use crate::services::zwave::{TrackedSend, TxOutcome};
use crate::states::PointKey;
use crate::things::runtime::ThingRuntime;
use hodeco_contract::api::error::{ApiError, ErrorCode};
use hodeco_contract::api::things::{
    ThingWriteBatch, ThingWriteResultRow, ThingsInvokeResult, ThingsWriteResult,
};
use hodeco_contract::domain::{
    CodecKind, CodecOp, MAX_THING_WRITES, MessageState, ServiceRef, StateRecord, ThingWriteEntry,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

const THING_CALLBACK_ID: u8 = 0xF0;

#[derive(Debug, Clone)]
pub struct ThingWriteRequest {
    pub thing: String,
    pub property: String,
    pub value: Value,
}

impl From<ThingWriteEntry> for ThingWriteRequest {
    fn from(entry: ThingWriteEntry) -> Self {
        Self {
            thing: entry.thing,
            property: entry.property,
            value: entry.value,
        }
    }
}

#[derive(Debug, Clone)]
struct PreparedWrite {
    index: usize,
    thing: String,
    property: String,
    value: Value,
    network: String,
    service: hodeco_contract::domain::ServiceKey,
    node: u8,
    endpoint: Option<u8>,
    command: hodeco_zwave::ZWaveCommand,
    point_key: PointKey,
}

#[derive(Clone)]
struct BatchGroup {
    network: String,
    service: hodeco_contract::domain::ServiceKey,
    endpoint: Option<u8>,
    command: hodeco_zwave::ZWaveCommand,
    items: Vec<PreparedWrite>,
}

fn thing_error(code: ErrorCode, message: impl Into<String>, details: Value) -> ApiError {
    ApiError::new(code, message).with_details(details)
}

pub(crate) fn thing_not_found(id: &str) -> ApiError {
    thing_error(
        ErrorCode::ThingNotFound,
        format!("thing '{id}' was not found"),
        json!({ "id": id }),
    )
}

fn capability_not_found(id: &str, property: Option<&str>, action: Option<&str>) -> ApiError {
    let mut details = json!({ "id": id });
    if let Some(property) = property {
        details["property"] = json!(property);
    }
    if let Some(action) = action {
        details["action"] = json!(action);
    }
    thing_error(
        ErrorCode::ThingCapabilityNotFound,
        "thing capability was not found",
        details,
    )
}

pub(crate) fn thing_unavailable(id: &str, message: impl Into<String>) -> ApiError {
    thing_error(ErrorCode::ThingUnavailable, message, json!({ "id": id }))
}

fn map_service_error(error: crate::services::ServiceError, id: &str) -> ApiError {
    match error {
        crate::services::ServiceError::NotReady => {
            thing_unavailable(id, "thing's service is not ready")
        }
        crate::services::ServiceError::SendFailed => thing_error(
            ErrorCode::ServiceSendFailed,
            "service send failed",
            json!({ "id": id }),
        ),
        crate::services::ServiceError::InvalidPayload => thing_error(
            ErrorCode::InvalidParams,
            "unable to encode thing frame",
            json!({ "id": id }),
        ),
        crate::services::ServiceError::NotFound => {
            thing_unavailable(id, "thing's network service is not available")
        }
        other => thing_error(
            ErrorCode::ServiceSendFailed,
            other.to_string(),
            json!({ "id": id }),
        ),
    }
}

fn compiled_thing(
    state: &AppState,
    id: &str,
) -> Result<std::sync::Arc<crate::states::CompiledStates>, ApiError> {
    let compiled = state.state_runtime.compiled();
    if compiled.things.contains_key(id) {
        return Ok(compiled);
    }
    drop(compiled);
    let snapshot = state.automation.snapshot();
    if snapshot
        .invalid_things
        .iter()
        .any(|invalid| invalid.id.as_deref() == Some(id))
    {
        return Err(thing_unavailable(id, "thing definition is invalid"));
    }
    Err(thing_not_found(id))
}

fn validate_property_value(
    codec_id: &str,
    params: &std::collections::BTreeMap<String, Value>,
    value: &Value,
    id: &str,
    property: &str,
) -> Result<(), ApiError> {
    if let Err(message) = hodeco_zwave::validate_property_value(codec_id, params, value) {
        return Err(thing_error(
            ErrorCode::InvalidParams,
            format!("invalid value for property '{property}': {message}"),
            json!({ "id": id, "property": property, "errors": [message] }),
        ));
    }
    Ok(())
}

fn prepare_write(
    state: &AppState,
    id: &str,
    property: &str,
    value: &Value,
) -> Result<PreparedWrite, ApiError> {
    let compiled = compiled_thing(state, id)?;
    let Some(thing) = compiled.things.get(id) else {
        return Err(thing_not_found(id));
    };
    let property_def = thing
        .definition
        .properties
        .get(property)
        .ok_or_else(|| capability_not_found(id, Some(property), None))?;
    let meta = thing
        .properties
        .get(property)
        .ok_or_else(|| thing_unavailable(id, "thing property is not compiled"))?;
    if !meta.ops.contains(&CodecOp::Write) {
        return Err(thing_error(
            ErrorCode::ThingOperationUnsupported,
            format!("property '{property}' is not writable"),
            json!({ "id": id, "property": property }),
        ));
    }
    validate_property_value(&meta.codec_id, &meta.params, value, id, property)?;
    let binding = thing
        .bindings
        .get(&property_def.binding)
        .ok_or_else(|| thing_unavailable(id, "thing binding is unresolved"))?;
    let service = binding
        .service
        .clone()
        .ok_or_else(|| thing_unavailable(id, "thing network is unresolved"))?;
    let node = binding
        .node
        .ok_or_else(|| thing_unavailable(id, "thing binding has no Z-Wave node"))?;
    let command = hodeco_zwave::encode_property_write(&meta.codec_id, &meta.resolved_params, value)
        .map_err(|message| {
            thing_error(
                ErrorCode::InvalidParams,
                message,
                json!({ "id": id, "property": property }),
            )
        })?;
    Ok(PreparedWrite {
        index: 0,
        thing: id.to_string(),
        property: property.to_string(),
        value: value.clone(),
        network: binding.network.clone(),
        service,
        node,
        endpoint: binding.endpoint,
        command,
        point_key: crate::things::property_point_key(id, meta),
    })
}

fn frame_for_single(item: &PreparedWrite) -> Option<Vec<u8>> {
    hodeco_zwave::build_send_data(
        item.node,
        item.command.command_class,
        item.command.command,
        &item.command.params,
        item.endpoint,
        THING_CALLBACK_ID,
    )
}

fn frame_for_multi(group: &BatchGroup, nodes: &[u8]) -> Option<Vec<u8>> {
    hodeco_zwave::build_send_data_multi(
        nodes,
        group.command.command_class,
        group.command.command,
        &group.command.params,
        group.endpoint,
        THING_CALLBACK_ID,
    )
}

fn multicast_limit(
    profile: crate::services::zwave::ControllerProfile,
    endpoint: Option<u8>,
    command: &hodeco_zwave::ZWaveCommand,
) -> usize {
    let mut data_len = 2 + command.params.len();
    if endpoint.is_some() {
        data_len += 4;
    }
    profile.multicast_limit(data_len)
}

async fn send_frame(
    state: &AppState,
    service: &hodeco_contract::domain::ServiceKey,
    payload: Vec<u8>,
    id: &str,
) -> Result<hodeco_contract::domain::Message, ApiError> {
    let service_ref = ServiceRef::from(service);
    state
        .registry
        .send(&service_ref, payload, None)
        .await
        .map_err(|error| map_service_error(error, id))
}

async fn send_tracked_frame(
    state: &AppState,
    service: &hodeco_contract::domain::ServiceKey,
    payload: Vec<u8>,
    id: &str,
) -> Result<TrackedSend, ApiError> {
    let service_ref = ServiceRef::from(service);
    state
        .registry
        .send_tracked(&service_ref, payload, None)
        .await
        .map_err(|error| map_service_error(error, id))
}

async fn wait_for_tracked_state(
    state: &AppState,
    tracked: TrackedSend,
    wait_ms: Option<u64>,
) -> MessageState {
    let message_id = tracked.message.id;
    let initial = tracked.message.state;
    let current = || {
        state
            .store
            .get(message_id)
            .map(|message| message.state)
            .unwrap_or(initial)
    };
    let Some(wait_ms) = wait_ms else {
        drop(tracked);
        return current();
    };
    if wait_ms == 0 {
        drop(tracked);
        return current();
    }
    let outcome = tracked.wait_until(Duration::from_millis(wait_ms)).await;
    let current = current();
    match outcome {
        Some(outcome) if current == MessageState::OutgoingPending => match outcome {
            TxOutcome::Complete => MessageState::Outgoing,
            TxOutcome::Expired | TxOutcome::Timeout => MessageState::OutgoingTimedOut,
            TxOutcome::Cancelled
            | TxOutcome::NoAck
            | TxOutcome::Fail
            | TxOutcome::NotIdle
            | TxOutcome::NoRoute
            | TxOutcome::Unknown(_) => MessageState::OutgoingFailed,
        },
        _ => current,
    }
}

async fn apply_optimistic_records(state: &AppState, records: Vec<StateRecord>) {
    if records.is_empty() {
        return;
    }
    crate::states::engine::publish_state_records(state, &records).await;
    let changes = state.thing_runtime.observe_records(state, &records);
    for change in &changes {
        let _ = state
            .events
            .send(crate::events::Event::ThingPropertyChanged(
                ThingRuntime::property_changed_notification(change),
            ));
    }
    if !changes.is_empty() {
        engine::handle_thing_property_changes(state, &changes, &[]);
    }
}

/// Executes a list of thing writes using the bulk/multicast planner.
pub async fn execute_writes(
    state: &AppState,
    writes: &[ThingWriteRequest],
) -> (Vec<ThingWriteBatch>, Vec<ThingWriteResultRow>) {
    if writes.is_empty() || writes.len() > MAX_THING_WRITES {
        let message = format!("writes must contain 1..{MAX_THING_WRITES} entries");
        return (
            Vec::new(),
            writes
                .iter()
                .map(|write| ThingWriteResultRow {
                    id: write.thing.clone(),
                    property: write.property.clone(),
                    value: None,
                    batch: None,
                    valid: None,
                    e: Some(ApiError::new(ErrorCode::InvalidParams, message.clone())),
                })
                .collect(),
        );
    }
    let mut seen = BTreeSet::new();
    let mut results: Vec<Option<ThingWriteResultRow>> = vec![None; writes.len()];
    let mut prepared: Vec<PreparedWrite> = Vec::new();
    for (index, write) in writes.iter().enumerate() {
        if !seen.insert((write.thing.clone(), write.property.clone())) {
            results[index] = Some(ThingWriteResultRow {
                id: write.thing.clone(),
                property: write.property.clone(),
                value: None,
                batch: None,
                valid: None,
                e: Some(ApiError::new(
                    ErrorCode::InvalidParams,
                    "duplicate thing/property pair in writes",
                )),
            });
            continue;
        }
        match prepare_write(state, &write.thing, &write.property, &write.value) {
            Ok(mut item) => {
                item.index = index;
                prepared.push(item);
            }
            Err(error) => {
                let is_unknown = error.code == ErrorCode::ThingNotFound
                    || error.code == ErrorCode::ThingCapabilityNotFound;
                results[index] = Some(ThingWriteResultRow {
                    id: write.thing.clone(),
                    property: write.property.clone(),
                    value: None,
                    batch: None,
                    valid: is_unknown.then_some(false),
                    e: (!is_unknown).then_some(error),
                });
            }
        }
    }

    // Group by identical network/service/endpoint/command payload, preserving
    // first-occurrence order.
    let mut groups: Vec<BatchGroup> = Vec::new();
    for item in prepared {
        let found = groups.iter_mut().find(|group| {
            group.network == item.network
                && group.service == item.service
                && group.endpoint == item.endpoint
                && group.command == item.command
        });
        match found {
            Some(group) => group.items.push(item),
            None => groups.push(BatchGroup {
                network: item.network.clone(),
                service: item.service.clone(),
                endpoint: item.endpoint,
                command: item.command.clone(),
                items: vec![item],
            }),
        }
    }

    let mut batches = Vec::new();
    let mut optimistic = Vec::new();
    for group in groups {
        let is_zwave = group.service.protocol == hodeco_contract::catalog::PROTOCOL_ZWAVE;
        let limit = if is_zwave && group.items.len() >= 2 {
            let profile = state
                .registry
                .controller_profile(&ServiceRef::from(&group.service))
                .unwrap_or_default();
            multicast_limit(profile, group.endpoint, &group.command)
        } else {
            0
        };
        if is_zwave && limit >= 2 && group.items.len() >= 2 {
            for chunk in group.items.chunks(limit) {
                let mut unique_nodes = BTreeSet::new();
                let nodes: Vec<u8> = chunk
                    .iter()
                    .map(|item| item.node)
                    .filter(|node| unique_nodes.insert(*node))
                    .collect();
                if nodes.len() < 2 {
                    for item in chunk {
                        send_unicast(
                            state,
                            &group,
                            item,
                            &mut batches,
                            &mut results,
                            &mut optimistic,
                        )
                        .await;
                    }
                    continue;
                }
                let Some(frame) = frame_for_multi(&group, &nodes) else {
                    for item in chunk {
                        results[item.index] = Some(ThingWriteResultRow {
                            id: item.thing.clone(),
                            property: item.property.clone(),
                            value: Some(item.value.clone()),
                            batch: None,
                            valid: None,
                            e: Some(ApiError::new(
                                ErrorCode::InvalidParams,
                                "unable to build multicast frame",
                            )),
                        });
                    }
                    continue;
                };
                match send_frame(state, &group.service, frame.clone(), &chunk[0].thing).await {
                    Ok(message) => {
                        let batch_index = batches.len();
                        batches.push(ThingWriteBatch {
                            network: group.network.clone(),
                            protocol: group.service.protocol,
                            mode: 1,
                            count: chunk.len() as u32,
                            message_id: message.id,
                            time: message.time,
                            state: message.state,
                        });
                        for item in chunk {
                            results[item.index] = Some(ThingWriteResultRow {
                                id: item.thing.clone(),
                                property: item.property.clone(),
                                value: Some(item.value.clone()),
                                batch: Some(batch_index),
                                valid: None,
                                e: None,
                            });
                            if let Some(record) = state.state_runtime.apply_optimistic(
                                &item.point_key,
                                frame.clone(),
                                Some(message.id),
                            ) {
                                optimistic.push(record);
                            }
                        }
                    }
                    Err(error) => {
                        for item in chunk {
                            results[item.index] = Some(ThingWriteResultRow {
                                id: item.thing.clone(),
                                property: item.property.clone(),
                                value: Some(item.value.clone()),
                                batch: None,
                                valid: None,
                                e: Some(error.clone()),
                            });
                        }
                    }
                }
            }
        } else {
            for item in &group.items {
                send_unicast(
                    state,
                    &group,
                    item,
                    &mut batches,
                    &mut results,
                    &mut optimistic,
                )
                .await;
            }
        }
    }
    apply_optimistic_records(state, optimistic).await;
    let results = results.into_iter().enumerate().map(|(index, row)| {
        row.unwrap_or_else(|| ThingWriteResultRow {
            id: writes[index].thing.clone(),
            property: writes[index].property.clone(),
            value: None,
            batch: None,
            valid: None,
            e: Some(ApiError::new(
                ErrorCode::InternalError,
                "write was not processed",
            )),
        })
    });
    (batches, results.collect())
}

async fn send_unicast(
    state: &AppState,
    group: &BatchGroup,
    item: &PreparedWrite,
    batches: &mut Vec<ThingWriteBatch>,
    results: &mut [Option<ThingWriteResultRow>],
    optimistic: &mut Vec<StateRecord>,
) {
    let Some(frame) = frame_for_single(item) else {
        results[item.index] = Some(ThingWriteResultRow {
            id: item.thing.clone(),
            property: item.property.clone(),
            value: None,
            batch: None,
            valid: None,
            e: Some(ApiError::new(
                ErrorCode::InvalidParams,
                "unable to build SendData frame",
            )),
        });
        return;
    };
    match send_frame(state, &group.service, frame.clone(), &item.thing).await {
        Ok(message) => {
            let batch_index = batches.len();
            batches.push(ThingWriteBatch {
                network: group.network.clone(),
                protocol: group.service.protocol,
                mode: 0,
                count: 1,
                message_id: message.id,
                time: message.time,
                state: message.state,
            });
            results[item.index] = Some(ThingWriteResultRow {
                id: item.thing.clone(),
                property: item.property.clone(),
                value: Some(item.value.clone()),
                batch: Some(batch_index),
                valid: None,
                e: None,
            });
            if let Some(record) =
                state
                    .state_runtime
                    .apply_optimistic(&item.point_key, frame, Some(message.id))
            {
                optimistic.push(record);
            }
        }
        Err(error) => {
            results[item.index] = Some(ThingWriteResultRow {
                id: item.thing.clone(),
                property: item.property.clone(),
                value: Some(item.value.clone()),
                batch: None,
                valid: None,
                e: Some(error),
            });
        }
    }
}

/// Handles single `things.write`.
pub async fn execute_write(
    state: &AppState,
    id: &str,
    property: &str,
    value: Value,
    wait_ms: Option<u64>,
) -> Result<ThingsWriteResult, ApiError> {
    let item = prepare_write(state, id, property, &value)?;
    let frame = frame_for_single(&item).ok_or_else(|| {
        thing_error(
            ErrorCode::InvalidParams,
            "unable to build SendData frame",
            json!({ "id": id, "property": property }),
        )
    })?;
    let tracked = send_tracked_frame(state, &item.service, frame.clone(), id).await?;
    let message = tracked.message.clone();
    if let Some(record) =
        state
            .state_runtime
            .apply_optimistic(&item.point_key, frame, Some(message.id))
    {
        apply_optimistic_records(state, vec![record]).await;
    }
    let final_state = wait_for_tracked_state(state, tracked, wait_ms).await;
    Ok(ThingsWriteResult {
        id: id.to_string(),
        property: property.to_string(),
        value,
        message_id: message.id,
        time: message.time,
        state: final_state,
    })
}

/// Handles `things.invoke`.
pub async fn execute_invoke(
    state: &AppState,
    id: &str,
    action: &str,
    input: Option<Value>,
    wait_ms: Option<u64>,
) -> Result<ThingsInvokeResult, ApiError> {
    let compiled = compiled_thing(state, id)?;
    let Some(thing) = compiled.things.get(id) else {
        return Err(thing_not_found(id));
    };
    let action_def = thing
        .definition
        .actions
        .get(action)
        .ok_or_else(|| capability_not_found(id, None, Some(action)))?;
    let binding = thing
        .bindings
        .get(&action_def.binding)
        .ok_or_else(|| thing_unavailable(id, "thing binding is unresolved"))?;
    let service = binding
        .service
        .clone()
        .ok_or_else(|| thing_unavailable(id, "thing network is unresolved"))?;
    let node = binding
        .node
        .ok_or_else(|| thing_unavailable(id, "thing binding has no Z-Wave node"))?;
    let resolved =
        hodeco_zwave::resolve_codec(&action_def.codec, &action_def.params, CodecKind::Action)
            .map_err(|message| {
                thing_error(
                    ErrorCode::InvalidParams,
                    message,
                    json!({ "id": id, "action": action }),
                )
            })?;
    if let Err(message) =
        hodeco_zwave::validate_action_input(&action_def.codec, &action_def.params, input.as_ref())
    {
        return Err(thing_error(
            ErrorCode::InvalidParams,
            message,
            json!({ "id": id, "action": action }),
        ));
    }
    let command = hodeco_zwave::encode_action(&action_def.codec, &resolved.params, input.as_ref())
        .map_err(|message| {
            thing_error(
                ErrorCode::ThingOperationUnsupported,
                message,
                json!({ "id": id, "action": action }),
            )
        })?;
    let frame = hodeco_zwave::build_send_data(
        node,
        command.command_class,
        command.command,
        &command.params,
        binding.endpoint,
        THING_CALLBACK_ID,
    )
    .ok_or_else(|| {
        thing_error(
            ErrorCode::InvalidParams,
            "unable to build action frame",
            json!({ "id": id, "action": action }),
        )
    })?;
    drop(compiled);
    let tracked = send_tracked_frame(state, &service, frame, id).await?;
    let message = tracked.message.clone();
    let final_state = wait_for_tracked_state(state, tracked, wait_ms).await;
    Ok(ThingsInvokeResult {
        id: id.to_string(),
        action: action.to_string(),
        message_id: message.id,
        time: message.time,
        state: final_state,
    })
}

fn write_not_found_error(state: &AppState, write: &ThingWriteEntry) -> (ErrorCode, String) {
    let compiled = state.state_runtime.compiled();
    let snapshot = state.automation.snapshot();
    if let Some(thing) = compiled.things.get(&write.thing) {
        if thing.definition.properties.contains_key(&write.property) {
            (
                ErrorCode::ThingUnavailable,
                "write was rejected".to_string(),
            )
        } else {
            (
                ErrorCode::ThingCapabilityNotFound,
                format!("property '{}' was not found", write.property),
            )
        }
    } else if snapshot
        .invalid_things
        .iter()
        .any(|invalid| invalid.id.as_deref() == Some(write.thing.as_str()))
    {
        (
            ErrorCode::ThingUnavailable,
            format!("thing '{}' is unavailable", write.thing),
        )
    } else {
        (
            ErrorCode::ThingNotFound,
            format!("thing '{}' was not found", write.thing),
        )
    }
}

/// Executes a task `thingWrite` action, returning its run record and success.
pub async fn execute_task_write(
    state: &AppState,
    writes: &[ThingWriteEntry],
) -> (hodeco_contract::domain::RunThingWriteAction, bool) {
    let requests: Vec<ThingWriteRequest> = writes.iter().cloned().map(Into::into).collect();
    let (batches, results) = execute_writes(state, &requests).await;
    let run_batches: Vec<hodeco_contract::domain::RunThingWriteBatch> = batches
        .iter()
        .map(|batch| hodeco_contract::domain::RunThingWriteBatch {
            network: batch.network.clone(),
            protocol: batch.protocol,
            mode: batch.mode,
            count: batch.count,
            message_id: batch.message_id,
            time: batch.time,
            state: batch.state,
        })
        .collect();
    let mut run_writes = Vec::with_capacity(writes.len());
    let mut succeeded = true;
    for (index, write) in writes.iter().enumerate() {
        let result = results.get(index);
        let accepted =
            result.is_some_and(|row| row.e.is_none() && row.valid.is_none() && row.batch.is_some());
        if !accepted {
            succeeded = false;
        }
        let batch = result.and_then(|row| row.batch);
        let message_id =
            batch.and_then(|batch_index| batches.get(batch_index).map(|batch| batch.message_id));
        let (error_code, error) = match result {
            Some(row) if row.e.is_some() => {
                let error = row.e.as_ref().unwrap();
                (Some(u16::from(error.code)), Some(error.message.clone()))
            }
            Some(row) if row.valid == Some(false) => {
                let (code, message) = write_not_found_error(state, write);
                (Some(u16::from(code)), Some(message))
            }
            _ if !accepted => (
                Some(u16::from(ErrorCode::InternalError)),
                Some("write was not accepted".to_string()),
            ),
            _ => (None, None),
        };
        run_writes.push(hodeco_contract::domain::RunThingWrite {
            thing: write.thing.clone(),
            property: write.property.clone(),
            value: write.value.clone(),
            batch,
            message_id,
            error_code,
            error,
        });
    }
    (
        hodeco_contract::domain::RunThingWriteAction {
            writes: run_writes,
            batches: run_batches,
        },
        succeeded,
    )
}

/// Executes a task `thingInvoke` action, returning its run record.
pub async fn execute_task_invoke(
    state: &AppState,
    thing: &str,
    action: &str,
    input: Option<Value>,
) -> hodeco_contract::domain::RunThingInvokeAction {
    match execute_invoke(state, thing, action, input.clone(), None).await {
        Ok(result) => hodeco_contract::domain::RunThingInvokeAction {
            thing: thing.to_string(),
            action: action.to_string(),
            input,
            message_id: Some(result.message_id),
            error_code: None,
            error: None,
        },
        Err(error) => hodeco_contract::domain::RunThingInvokeAction {
            thing: thing.to_string(),
            action: action.to_string(),
            input,
            message_id: None,
            error_code: Some(u16::from(error.code)),
            error: Some(error.message),
        },
    }
}
