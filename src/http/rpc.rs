use crate::app::AppState;
use crate::automation::engine::{self, FireError};
use crate::config::{
    ConfigError, validate, validate_catalog_id, validate_command, validate_schedule,
    validate_state, validate_task,
};
use crate::events::Topic;
use crate::logging::warn;
use crate::messages::MessageFilter;
use crate::paging::page_limit;
use crate::services::{ServiceError, catalog};
use crate::states::PointKey;
use hodeco_contract::api::envelope::empty_object;
use hodeco_contract::api::models::{
    CommandDefinition as ApiCommandDefinition, MessageActionListRow, MessageTriggerListRow,
    ServiceDefinition, StateDefinition as ApiStateDefinition, StateHistoryDefinition, StateListRow,
    StateTargetListRow, TaskActionDefinition as ApiTaskActionDefinition, TaskActionListRow,
    TaskDefinition as ApiTaskDefinition, TaskListRow, TaskRun as ApiTaskRun, TaskTriggerListRow,
};
use hodeco_contract::api::payloads::{
    CatalogProtocol, CatalogProtocolTransport, CatalogTransport, CommandsGetParams,
    CommandsListResult, CommandsRemoveParams, CommandsStatusParams, CommandsStatusResult,
    ConfigUpdateParams, ConfigUpdateResult, DiscoveryCancelParams, DiscoveryGetParams,
    DiscoveryStartParams, DiscoveryStartResult, Empty, EventsResult, EventsSubscribeParams,
    EventsUnsubscribeParams, MessagesFindParams, MessagesFindResult, MessagesGetParams,
    MessagesListParams, MessagesListResult, ProtocolsCatalogParams, ProtocolsCatalogResult,
    SchedulesGetParams, SchedulesListResult, SchedulesPreviewParams, SchedulesPreviewResult,
    SchedulesRemoveParams, SchedulesSetDefaultsParams, SchedulesSolarPreviewParams,
    SchedulesSolarPreviewResult, SchedulesStatusParams, SchedulesStatusResult, ServerInfoResult,
    ServicesAddParams, ServicesAliasParams, ServicesListResult, ServicesParamsParams,
    ServicesRemoveParams, ServicesSendParams, ServicesSendResult, ServicesStatusParams,
    SolarPreviewEvent, StatesFindRecordParams, StatesFindRecordResult, StatesGetParams,
    StatesLatestParams, StatesLatestResult, StatesListResult, StatesLogParams, StatesLogResult,
    StatesPollParams, StatesPollResult, StatesPurgeLogParams, StatesRemoveParams,
    StatesStatusParams, StatesStatusResult, TasksCancelRunParams, TasksFireParams, TasksFireResult,
    TasksGetParams, TasksGetRunParams, TasksHistoryParams, TasksHistoryResult, TasksListResult,
    TasksPurgeHistoryParams, TasksRemoveParams, TasksRunFeedParams, TasksStatusParams,
    TasksStatusResult,
};
use hodeco_contract::api::rows::{
    CommandStatusRow, InvalidFilters, MessageFilters, MessageRow, ProbeRow, ScheduleDefaults,
    ScheduleStatusRow, StateLatestPointRow, StateLogRow, StateRow, StateStatusRow, TaskStatusRow,
};
use hodeco_contract::api::things::{
    InvalidThingInfo, InvalidThingRow, NetworkRow, NetworksGetParams, NetworksGetResult,
    NetworksListResult, ProtocolCodecs, ThingGetResult, ThingListRow, ThingLogRecord, ThingPollRow,
    ThingsCatalogResult, ThingsGetParams, ThingsInvokeParams, ThingsLatestParams,
    ThingsLatestResult, ThingsListParams, ThingsListResult, ThingsLogParams, ThingsLogResult,
    ThingsPollParams, ThingsPollResult, ThingsPurgeLogParams, ThingsRemoveParams,
    ThingsStatusParams, ThingsWriteManyParams, ThingsWriteManyResult, ThingsWriteParams,
};
use hodeco_contract::api::{ApiError, ErrorCode, Method};
use hodeco_contract::catalog::{PROTOCOL_ZIGBEE, PROTOCOL_ZWAVE, TRANSPORT_SERIAL};
use hodeco_contract::config::{SchedulesFile, ServiceConfig};
use hodeco_contract::domain::{
    CommandDefinition, Message, MessageOrder, ParamDef, ParamValues, ServiceKey, ServiceRef,
    ServiceState, StateDefinition, StateRecord, TaskDefinition, TaskInfo,
};
use hodeco_contract::utils::{generated_id, id_from_name};
use hodeco_schedule::{self as schedule, ScheduleContext};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

const MAX_MESSAGE_IDS: usize = 10_000;

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRequest {
    #[serde(rename = "i")]
    pub id: String,
    #[serde(rename = "q")]
    pub method: String,
    #[serde(rename = "p", default = "empty_object")]
    pub params: Value,
}

/// One typed RPC outcome. Results stay as domain values until the HTTP or
/// WebSocket boundary serializes them; no JSON tree is used internally.
pub struct Reply {
    pub id: String,
    pub query: String,
    pub result: Result<Box<dyn erased_serde::Serialize + Send>, ApiError>,
    pub restart: bool,
}

struct Erased<'a>(&'a (dyn erased_serde::Serialize + Send));

impl Serialize for Erased<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        erased_serde::serialize(self.0, serializer)
    }
}

#[derive(Serialize)]
struct ErrorReply {
    i: String,
    q: String,
    e: ApiError,
}

/// Serializes one typed reply. This is the only backend JSON encoding for API
/// responses.
pub fn encode_reply(reply: &Reply) -> Result<Vec<u8>, serde_json::Error> {
    match &reply.result {
        Ok(result) => {
            // Serialize directly into the response buffer; if the payload is
            // the empty object, drop the staged `,"p":{}` suffix in place.
            let mut out = Vec::with_capacity(128);
            out.extend_from_slice(b"{\"i\":");
            serde_json::to_writer(&mut out, &reply.id)?;
            out.extend_from_slice(b",\"q\":");
            serde_json::to_writer(&mut out, &reply.query)?;
            let payload_start = out.len();
            out.extend_from_slice(b",\"p\":");
            serde_json::to_writer(&mut out, &Erased(result.as_ref()))?;
            if &out[payload_start + 5..] == b"{}" {
                out.truncate(payload_start);
            }
            out.push(b'}');
            Ok(out)
        }
        Err(error) => serde_json::to_vec(&ErrorReply {
            i: reply.id.clone(),
            q: reply.query.clone(),
            e: error.clone(),
        }),
    }
}

/// Serializes an API error before a request produced a typed reply.
pub fn encode_error(
    id: impl Into<String>,
    query: impl Into<String>,
    error: ApiError,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&ErrorReply {
        i: id.into(),
        q: query.into(),
        e: error,
    })
}

/// Subscription state for one WebSocket connection. HTTP requests use a
/// throwaway session because they cannot receive notifications.
#[derive(Debug, Default)]
pub struct Session {
    topics: HashSet<Topic>,
}

impl Session {
    pub fn is_subscribed(&self, topic: Topic) -> bool {
        self.topics.contains(&topic)
    }

    fn subscribe(&mut self, topics: &[String]) -> Vec<String> {
        let mut invalid = Vec::new();
        for topic in topics {
            match topic_from_name(topic) {
                Some(topic) => {
                    self.topics.insert(topic);
                }
                None => invalid.push(topic.clone()),
            }
        }
        invalid
    }

    fn unsubscribe(&mut self, topics: &[String]) -> Vec<String> {
        let mut invalid = Vec::new();
        for topic in topics {
            match topic_from_name(topic) {
                Some(topic) => {
                    self.topics.remove(&topic);
                }
                None => invalid.push(topic.clone()),
            }
        }
        invalid
    }
}

struct DispatchOutcome {
    result: Box<dyn erased_serde::Serialize + Send>,
    restart: bool,
}

pub async fn execute(state: &AppState, session: &mut Session, request: RawRequest) -> Reply {
    let id = request.id;
    let query = request.method.clone();
    if state.is_shutting_down() {
        return Reply {
            id,
            query,
            result: Err(ApiError::new(
                ErrorCode::ServerShuttingDown,
                "server is shutting down",
            )),
            restart: false,
        };
    }
    match request.method.parse::<Method>() {
        Ok(method) => match dispatch(state, session, method, request.params).await {
            Ok(outcome) => Reply {
                id,
                query,
                result: Ok(outcome.result),
                restart: outcome.restart,
            },
            Err(error) => Reply {
                id,
                query,
                result: Err(error),
                restart: false,
            },
        },
        Err(error) => Reply {
            id,
            query,
            result: Err(error),
            restart: false,
        },
    }
}

async fn dispatch(
    state: &AppState,
    session: &mut Session,
    method: Method,
    params: Value,
) -> Result<DispatchOutcome, ApiError> {
    match method {
        Method::SystemRestart => {
            parse_params::<Empty>(method, params)?;
            Ok(DispatchOutcome {
                result: Box::new(Empty::default()),
                restart: true,
            })
        }
        Method::ServerInfo => ok(ServerInfoResult {
            version: env!("CARGO_PKG_VERSION").to_string(),
            api_version: hodeco_contract::api::API_VERSION.to_string(),
            started_at: state.started_at,
        }),
        Method::ConfigGet => ok(state.config_store.snapshot()),
        Method::ConfigUpdate => {
            let params: ConfigUpdateParams = parse_params(method, params)?;
            let _guard = state.config_store.lock().await;
            let previous = state.config_store.snapshot();
            let config = params.config;
            validate(&config).map_err(config_validation_error)?;
            let restart_required =
                hodeco_contract::config::Config::restart_required(state.config.as_ref(), &config)
                    .into_iter()
                    .map(str::to_string)
                    .collect();
            state.config_store.replace(config.clone());
            if let Err(error) = state.config_store.save().await {
                state.config_store.replace(previous);
                return Err(config_write_error(error));
            }
            ok(ConfigUpdateResult { restart_required })
        }
        Method::ProtocolsCatalog => {
            let params: ProtocolsCatalogParams = parse_params(method, params)?;
            ok(protocols_catalog(params))
        }
        Method::NetworksList => {
            let services = state.services_store.snapshot();
            let mut table = Vec::new();
            let mut networks = Vec::new();
            for service in &services {
                let key = ServiceKey {
                    protocol: service.protocol,
                    transport: service.transport,
                    entry: service.entry.clone(),
                };
                let index = if let Some(index) = table
                    .iter()
                    .position(|existing: &ServiceKey| existing == &key)
                {
                    index
                } else {
                    table.push(key.clone());
                    table.len() - 1
                };
                let service_state = state
                    .registry
                    .status(&ServiceRef::from(&key))
                    .map(|status| status.state)
                    .unwrap_or(ServiceState::Stopped);
                networks.push(NetworkRow {
                    id: crate::things::network_id(service),
                    service: index,
                    state: service_state,
                });
            }
            ok(NetworksListResult {
                services: table,
                networks,
            })
        }
        Method::NetworksGet => {
            let params: NetworksGetParams = parse_params(method, params)?;
            let services = state.services_store.snapshot();
            let Some(service) = crate::things::network_service(&services, &params.id) else {
                return Err(ApiError::new(
                    ErrorCode::NetworkNotFound,
                    format!("network '{}' was not found", params.id),
                )
                .with_details(json!({ "id": params.id })));
            };
            let key = ServiceKey {
                protocol: service.protocol,
                transport: service.transport,
                entry: service.entry.clone(),
            };
            let service_state = state
                .registry
                .status(&ServiceRef::from(&key))
                .map(|status| status.state)
                .unwrap_or(ServiceState::Stopped);
            ok(NetworksGetResult {
                id: params.id,
                service: key,
                state: service_state,
            })
        }
        Method::ThingsCatalog => {
            let mut protocols = Vec::new();
            let zwave = hodeco_zwave::codec_defs();
            if !zwave.is_empty() {
                protocols.push(ProtocolCodecs {
                    protocol: PROTOCOL_ZWAVE,
                    codecs: zwave.to_vec(),
                });
            }
            let zigbee = hodeco_zigbee::thing_codec_defs();
            if !zigbee.is_empty() {
                protocols.push(ProtocolCodecs {
                    protocol: PROTOCOL_ZIGBEE,
                    codecs: zigbee,
                });
            }
            ok(ThingsCatalogResult {
                units: hodeco_contract::domain::unit_defs(),
                protocols,
            })
        }
        Method::ThingsList => {
            let params: ThingsListParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let filtered = !params.scopes.is_empty() || params.network.is_some();
            let mut rows = Vec::new();
            for (id, definition) in &snapshot.things {
                if !params.scopes.is_empty()
                    && !definition
                        .scopes
                        .iter()
                        .any(|scope| params.scopes.contains(scope))
                {
                    continue;
                }
                if let Some(network) = &params.network
                    && !definition
                        .bindings
                        .values()
                        .any(|binding| &binding.network == network)
                {
                    continue;
                }
                rows.push(ThingListRow::Valid(hodeco_zwave::thing_summary(
                    id, definition,
                )));
            }
            if !filtered {
                for invalid in &snapshot.invalid_things {
                    rows.push(ThingListRow::Invalid(InvalidThingRow {
                        id: invalid.id.clone(),
                        title: invalid.title.clone(),
                        valid: false,
                        errors: invalid.errors.clone(),
                        index: invalid.id.is_none().then_some(invalid.index as u32),
                    }));
                }
            }
            ok(ThingsListResult { things: rows })
        }
        Method::ThingsGet => {
            let params: ThingsGetParams = parse_params(method, params)?;
            ok(thing_get_result(state, &params.id)?)
        }
        Method::ThingsAdd => {
            let params: hodeco_contract::api::things::ThingDefinition =
                parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            let mut definition = params.into_domain();
            if definition.id.is_empty() && !definition.title.trim().is_empty() {
                let existing_ids: Vec<String> = previous
                    .things
                    .keys()
                    .cloned()
                    .chain(
                        previous
                            .invalid_things
                            .iter()
                            .filter_map(|invalid| invalid.id.clone()),
                    )
                    .collect();
                definition.id = unique_id("thing", &definition.title, existing_ids.iter());
            }
            let services = state.services_store.snapshot();
            let errors = crate::things::validate_thing_definition(&definition, &services, false);
            if !errors.is_empty() {
                return Err(invalid_params(errors));
            }
            if previous.things.contains_key(&definition.id)
                || previous
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id.as_deref() == Some(definition.id.as_str()))
            {
                return Err(already_exists("thing", &definition.id));
            }
            let mut snapshot = (*previous).clone();
            snapshot
                .things
                .insert(definition.id.clone(), definition.clone());
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_things().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ThingsUpdate => {
            let params: hodeco_contract::api::things::ThingDefinition =
                parse_params(method, params)?;
            let definition = params.into_domain();
            if definition.id.trim().is_empty() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "a thing ID is required",
                ));
            }
            let services = state.services_store.snapshot();
            let errors = crate::things::validate_thing_definition(&definition, &services, false);
            if !errors.is_empty() {
                return Err(invalid_params(errors));
            }
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            if !previous.things.contains_key(&definition.id)
                && !previous
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id.as_deref() == Some(definition.id.as_str()))
            {
                return Err(thing_not_found(&definition.id));
            }
            if let Some(existing) = previous.things.get(&definition.id) {
                let mut used_by = Vec::new();
                for key in existing.properties.keys() {
                    if !definition.properties.contains_key(key) {
                        used_by.extend(previous.tasks_using_thing_capability(
                            &definition.id,
                            crate::automation::store::CapabilityKind::Property,
                            key,
                        ));
                    }
                }
                for key in existing.actions.keys() {
                    if !definition.actions.contains_key(key) {
                        used_by.extend(previous.tasks_using_thing_capability(
                            &definition.id,
                            crate::automation::store::CapabilityKind::Action,
                            key,
                        ));
                    }
                }
                for key in existing.events.keys() {
                    if !definition.events.contains_key(key) {
                        used_by.extend(previous.tasks_using_thing_capability(
                            &definition.id,
                            crate::automation::store::CapabilityKind::Event,
                            key,
                        ));
                    }
                }
                used_by.sort();
                used_by.dedup();
                if !used_by.is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::ThingInUse,
                        "thing capabilities are referenced by tasks",
                    )
                    .with_details(json!({ "id": definition.id, "usedBy": used_by })));
                }
            }
            let mut snapshot = (*previous).clone();
            snapshot
                .invalid_things
                .retain(|invalid| invalid.id.as_deref() != Some(definition.id.as_str()));
            snapshot
                .things
                .insert(definition.id.clone(), definition.clone());
            // A schema change may invalidate existing task conditions or action
            // values that reference this thing. Reject the update before
            // touching the saved catalog.
            let services_set = service_refs(state);
            let schedules = snapshot.schedule_ids();
            let commands = snapshot.command_ids();
            let all_tasks: Vec<&hodeco_contract::domain::TaskDefinition> =
                snapshot.tasks.values().collect();
            let mut task_errors = Vec::new();
            let used_tasks = snapshot.tasks_using_thing(&definition.id);
            for task in snapshot.tasks.values() {
                if used_tasks.contains(&task.id)
                    && let Err(error) = validate_task(
                        task,
                        &all_tasks,
                        &schedules,
                        &commands,
                        &services_set,
                        &snapshot.things,
                    )
                {
                    task_errors.push(format!("task '{}': {error}", task.id));
                }
            }
            if !task_errors.is_empty() {
                return Err(invalid_params(task_errors));
            }
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_things().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ThingsRemove => {
            let params: ThingsRemoveParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            let exists_valid = previous.things.contains_key(&params.id);
            let exists_invalid = previous
                .invalid_things
                .iter()
                .any(|invalid| invalid.id.as_deref() == Some(params.id.as_str()));
            if !exists_valid && !exists_invalid {
                return Err(thing_not_found(&params.id));
            }
            let used_by = previous.tasks_using_thing(&params.id);
            if !used_by.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::ThingInUse,
                    "the thing is referenced by tasks",
                )
                .with_details(json!({ "id": params.id, "usedBy": used_by })));
            }
            let mut snapshot = (*previous).clone();
            snapshot.things.remove(&params.id);
            snapshot
                .invalid_things
                .retain(|invalid| invalid.id.as_deref() != Some(params.id.as_str()));
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_things().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            let state_id = crate::things::collector_id(&params.id);
            remove_state_data(state, &state_id).await;
            state.state_runtime.purge(&state_id);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ThingsStatus => {
            let params: ThingsStatusParams = parse_params(method, params)?;
            ok(crate::things::runtime::things_status_result(
                state,
                &params.thing_ids,
            ))
        }
        Method::ThingsLatest => {
            let params: ThingsLatestParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let ids = if params.thing_ids.is_empty() {
                snapshot.things.keys().cloned().collect::<Vec<_>>()
            } else {
                params.thing_ids.clone()
            };
            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                if snapshot
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id.as_deref() == Some(id.as_str()))
                {
                    rows.push(hodeco_contract::api::things::ThingLatestRow {
                        id,
                        valid: Some(false),
                        properties: BTreeMap::new(),
                    });
                } else {
                    rows.push(crate::things::runtime::latest_row(
                        state,
                        &id,
                        &params.properties,
                        &params.sources,
                    ));
                }
            }
            ok(ThingsLatestResult { things: rows })
        }
        Method::ThingsPoll => {
            let params: ThingsPollParams = parse_params(method, params)?;
            let compiled = state.state_runtime.compiled();
            let snapshot = state.automation.snapshot();
            let Some(thing) = compiled.things.get(&params.id) else {
                if snapshot
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id.as_deref() == Some(params.id.as_str()))
                {
                    return Err(thing_unavailable_api(
                        &params.id,
                        "thing definition is invalid",
                    ));
                }
                return Err(thing_not_found(&params.id));
            };
            let properties: Vec<String> = if params.properties.is_empty() {
                thing.definition.properties.keys().cloned().collect()
            } else {
                params.properties.clone()
            };
            let mut rows = Vec::new();
            let mut availability: HashMap<String, bool> = HashMap::new();
            let mut poll_targets: Vec<(usize, PointKey)> = Vec::new();
            for property in properties {
                if !thing.definition.properties.contains_key(&property) {
                    rows.push(ThingPollRow {
                        property,
                        queued: None,
                        valid: Some(false),
                        e: None,
                    });
                    continue;
                }
                let Some(meta) = thing.properties.get(&property) else {
                    rows.push(ThingPollRow {
                        property: property.clone(),
                        queued: None,
                        valid: None,
                        e: Some(
                            thing_unavailable_api(&params.id, "thing property is not compiled")
                                .with_details(json!({
                                    "id": params.id,
                                    "property": property,
                                })),
                        ),
                    });
                    continue;
                };
                if !meta.ops.contains(&hodeco_contract::domain::CodecOp::Read) {
                    rows.push(ThingPollRow {
                        property: property.clone(),
                        queued: None,
                        valid: None,
                        e: Some(
                            ApiError::new(
                                ErrorCode::ThingOperationUnsupported,
                                "property is not readable",
                            )
                            .with_details(json!({
                                "id": params.id,
                                "property": property,
                            })),
                        ),
                    });
                    continue;
                }
                let available = *availability.entry(meta.binding.clone()).or_insert_with(|| {
                    thing
                        .bindings
                        .get(&meta.binding)
                        .and_then(|binding| binding.service.as_ref())
                        .is_some_and(|service| {
                            state
                                .registry
                                .status(&ServiceRef::from(service))
                                .is_ok_and(|status| status.state == ServiceState::Running)
                        })
                });
                if !available {
                    rows.push(ThingPollRow {
                        property: property.clone(),
                        queued: None,
                        valid: None,
                        e: Some(
                            thing_unavailable_api(&params.id, "thing binding is unavailable")
                                .with_details(json!({
                                    "id": params.id,
                                    "property": property,
                                })),
                        ),
                    });
                    continue;
                }
                poll_targets.push((
                    rows.len(),
                    crate::things::property_point_key(&params.id, meta),
                ));
                rows.push(ThingPollRow {
                    property,
                    queued: None,
                    valid: None,
                    e: None,
                });
            }
            let keys: Vec<PointKey> = poll_targets.iter().map(|(_, key)| key.clone()).collect();
            let queued = state.state_runtime.poll_keys(&keys);
            for ((row_index, _), accepted) in poll_targets.into_iter().zip(queued) {
                let row = &mut rows[row_index];
                row.queued = accepted.then_some(true);
                if !accepted {
                    row.e = Some(
                        thing_unavailable_api(&params.id, "no property poll could be queued")
                            .with_details(json!({
                                "id": params.id,
                                "property": row.property,
                            })),
                    );
                }
            }
            ok(ThingsPollResult { rows })
        }
        Method::ThingsWrite => {
            let params: ThingsWriteParams = parse_params(method, params)?;
            ok(crate::things::service::execute_write(
                state,
                &params.id,
                &params.property,
                params.value,
                params.wait,
            )
            .await?)
        }
        Method::ThingsWriteMany => {
            let params: ThingsWriteManyParams = parse_params(method, params)?;
            if params.writes.is_empty()
                || params.writes.len() > hodeco_contract::domain::MAX_THING_WRITES
            {
                let message = format!(
                    "writes must contain 1..{} entries",
                    hodeco_contract::domain::MAX_THING_WRITES
                );
                return Err(ApiError::new(ErrorCode::InvalidParams, message.clone())
                    .with_details(json!({ "errors": [message] })));
            }
            let mut seen = BTreeSet::new();
            for write in &params.writes {
                if !seen.insert((write.id.clone(), write.property.clone())) {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "duplicate thing/property pair in writes",
                    )
                    .with_details(json!({ "errors": ["duplicate thing/property pair"] })));
                }
            }
            let requests: Vec<crate::things::service::ThingWriteRequest> = params
                .writes
                .iter()
                .map(|write| crate::things::service::ThingWriteRequest {
                    thing: write.id.clone(),
                    property: write.property.clone(),
                    value: write.value.clone(),
                })
                .collect();
            let (batches, results) = crate::things::service::execute_writes(state, &requests).await;
            ok(ThingsWriteManyResult { batches, results })
        }
        Method::ThingsInvoke => {
            let params: ThingsInvokeParams = parse_params(method, params)?;
            ok(crate::things::service::execute_invoke(
                state,
                &params.id,
                &params.action,
                params.input,
                params.wait,
            )
            .await?)
        }
        Method::ThingsLog => {
            let params: ThingsLogParams = parse_params(method, params)?;
            let compiled = state.state_runtime.compiled();
            let snapshot = state.automation.snapshot();
            let Some(thing) = compiled.things.get(&params.id) else {
                if snapshot
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id.as_deref() == Some(params.id.as_str()))
                {
                    return Err(thing_unavailable_api(
                        &params.id,
                        "thing definition is invalid",
                    ));
                }
                return Err(thing_not_found(&params.id));
            };
            let log_params = StatesLogParams {
                state_id: crate::things::collector_id(&params.id),
                target_ids: Vec::new(),
                probe_ids: params.properties.clone(),
                devices: Vec::new(),
                sources: params.sources.clone(),
                from: params.from,
                until: params.until,
                order: params.order.unwrap_or_default(),
                limit: params.limit,
                offset: params.offset.unwrap_or(0),
                payload: None,
            };
            let filter = crate::history::StateRecordFilter {
                state_ids: vec![log_params.state_id.clone()],
                target_ids: Vec::new(),
                probe_ids: params.properties.clone(),
                devices: Vec::new(),
                sources: params.sources.clone(),
                payload: None,
            };
            let history = state.state_history.clone();
            let page = tokio::task::spawn_blocking(move || history.list(&log_params, &filter))
                .await
                .map_err(|error| {
                    ApiError::new(
                        ErrorCode::InternalError,
                        format!("thing log task failed: {error}"),
                    )
                })?
                .map_err(state_history_error)?;
            let mut records = Vec::new();
            for record in page.records {
                let Some(property) = thing.properties.get(&record.target_id) else {
                    continue;
                };
                let Some(value) = crate::things::runtime::decode_property(property, &record) else {
                    continue;
                };
                records.push(ThingLogRecord {
                    id: record.id,
                    time: record.time,
                    thing: params.id.clone(),
                    property: property.name.clone(),
                    value,
                    source: record.source,
                    message_id: record.message_id,
                });
            }
            ok(ThingsLogResult {
                total: page.total,
                records,
            })
        }
        Method::ThingsPurgeLog => {
            let params: ThingsPurgeLogParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            if snapshot
                .invalid_things
                .iter()
                .any(|invalid| invalid.id.as_deref() == Some(params.id.as_str()))
            {
                return Err(thing_unavailable_api(
                    &params.id,
                    "thing definition is invalid",
                ));
            }
            if !snapshot.things.contains_key(&params.id) {
                return Err(thing_not_found(&params.id));
            }
            let history = state.state_history.clone();
            let state_id = crate::things::collector_id(&params.id);
            tokio::task::spawn_blocking(move || history.purge_log_only(&state_id))
                .await
                .map_err(|error| {
                    ApiError::new(
                        ErrorCode::InternalError,
                        format!("thing purge task failed: {error}"),
                    )
                })?
                .map_err(state_history_error)?;
            ok(Empty::default())
        }
        Method::DiscoveryStart => {
            let params: DiscoveryStartParams = parse_params(method, params)?;
            let values = ParamValues::from(params.params);
            let info = state
                .discovery
                .start(params.protocol, params.transport, &values)
                .map_err(service_error)?;
            ok(DiscoveryStartResult { id: info.id })
        }
        Method::DiscoveryGet => {
            let params: DiscoveryGetParams = parse_params(method, params)?;
            let discovery = state.discovery.get(params.id).map_err(service_error)?;
            ok(discovery)
        }
        Method::DiscoveryCancel => {
            let params: DiscoveryCancelParams = parse_params(method, params)?;
            state.discovery.cancel(params.id).map_err(service_error)?;
            ok(Empty::default())
        }
        Method::ServicesList => {
            let services = state
                .registry
                .list()
                .into_iter()
                .map(|info| ServiceDefinition {
                    alias: info.alias,
                    protocol: info.protocol,
                    transport: info.transport,
                    params: api_service_params(info.protocol, info.transport, &info.params),
                    entry: info.entry,
                })
                .collect();
            ok(ServicesListResult { services })
        }
        Method::ServicesAdd => {
            let params: ServicesAddParams = parse_params(method, params)?;
            let key = ServiceKey {
                protocol: params.protocol,
                transport: params.transport,
                entry: params.entry,
            };
            let values = ParamValues::from(params.params);
            let values = normalize_service_overrides(key.protocol, key.transport, values)
                .map_err(service_error)?;
            let alias = params.alias;
            let _guard = state.services_store.lock().await;
            let previous = state.services_store.snapshot();
            if let Some(alias) = &alias
                && previous
                    .iter()
                    .any(|service| service.alias.as_deref() == Some(alias.as_str()))
            {
                return Err(service_error(ServiceError::AliasConflict));
            }
            let candidate = ServiceConfig {
                alias: alias.clone(),
                protocol: key.protocol,
                transport: key.transport,
                entry: key.entry.clone(),
                params: values.clone(),
            };
            validate_effective_network_ids(&previous, Some(candidate))?;
            state
                .registry
                .add(key.clone(), &values, alias.clone())
                .map_err(service_error)?;
            state.services_store.update(|services| {
                services.push(ServiceConfig {
                    alias: alias.clone(),
                    protocol: key.protocol,
                    transport: key.transport,
                    entry: key.entry.clone(),
                    params: values.clone(),
                });
            });
            if let Err(error) = state.services_store.save().await {
                state.services_store.replace(previous);
                if let Err(error) = state.registry.remove(&ServiceRef::from(&key)).await {
                    warn!(error = %error, "failed to roll back service after services write failure");
                }
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ServicesRemove => {
            let params: ServicesRemoveParams = parse_params(method, params)?;
            let _guard = state.services_store.lock().await;
            let key = state
                .registry
                .resolve(&params.service)
                .map_err(|error| service_ref_error(error, &params.service))?;
            let service_info = state.registry.info(&params.service).ok();
            let previous = state.services_store.snapshot();
            state
                .registry
                .remove(&params.service)
                .await
                .map_err(|error| service_ref_error(error, &params.service))?;
            state.services_store.update(|services| {
                services.retain(|service| !service_config_matches(service, &key));
            });
            if let Err(error) = state.services_store.save().await {
                state.services_store.replace(previous);
                if let Some(info) = service_info
                    && let Err(error) = state.registry.add(key, &info.params, info.alias)
                {
                    warn!(error = %error, "failed to roll back service removal after services write failure");
                }
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ServicesAlias => {
            let params: ServicesAliasParams = parse_params(method, params)?;
            let _guard = state.services_store.lock().await;
            let key = state
                .registry
                .resolve(&params.service)
                .map_err(|error| service_ref_error(error, &params.service))?;
            let old_alias = state
                .registry
                .info(&params.service)
                .ok()
                .and_then(|info| info.alias);
            let previous = state.services_store.snapshot();
            if let Some(alias) = &params.alias
                && previous.iter().any(|service| {
                    !service_config_matches(service, &key)
                        && service.alias.as_deref() == Some(alias.as_str())
                })
            {
                return Err(service_error(ServiceError::AliasConflict));
            }
            validate_effective_network_ids_for_alias(&previous, &key, params.alias.as_deref())?;
            let service = state
                .registry
                .alias(&params.service, params.alias)
                .map_err(|error| service_ref_error(error, &params.service))?;
            let new_alias = service.alias.clone();
            state.services_store.update(|services| {
                if let Some(entry) = services
                    .iter_mut()
                    .find(|entry| service_config_matches(entry, &key))
                {
                    entry.alias = new_alias;
                }
            });
            if let Err(error) = state.services_store.save().await {
                state.services_store.replace(previous);
                if let Err(error) = state.registry.alias(&ServiceRef::from(&key), old_alias) {
                    warn!(error = %error, "failed to roll back service alias after services write failure");
                }
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ServicesStatus => {
            let params: ServicesStatusParams = parse_params(method, params)?;
            let status = state
                .registry
                .status(&params.service)
                .map_err(|error| service_ref_error(error, &params.service))?;
            ok(status)
        }
        Method::ServicesParams => {
            let params: ServicesParamsParams = parse_params(method, params)?;
            let values = ParamValues::from(params.params);
            let _guard = state.services_store.lock().await;
            let key = state
                .registry
                .resolve(&params.service)
                .map_err(|error| service_ref_error(error, &params.service))?;
            let values = normalize_service_overrides(key.protocol, key.transport, values)
                .map_err(service_error)?;
            let previous_info = state.registry.info(&params.service).ok();
            let previous = state.services_store.snapshot();
            state
                .registry
                .update_params(&params.service, &values)
                .await
                .map_err(|error| service_ref_error(error, &params.service))?;
            state.services_store.update(|services| {
                if let Some(entry) = services
                    .iter_mut()
                    .find(|entry| service_config_matches(entry, &key))
                {
                    entry.params = values.clone();
                }
            });
            if let Err(error) = state.services_store.save().await {
                state.services_store.replace(previous);
                if let Some(info) = previous_info
                    && let Err(error) = state
                        .registry
                        .update_params(&params.service, &info.params)
                        .await
                {
                    warn!(error = %error, "failed to roll back service parameters after services write failure");
                }
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::ServicesSend => {
            let params: ServicesSendParams = parse_params(method, params)?;
            let ttl = params.ttl.map(std::time::Duration::from_millis);
            let message = state
                .registry
                .send(&params.service, params.payload.into_inner(), ttl)
                .await
                .map_err(|error| service_ref_error(error, &params.service))?;
            ok(ServicesSendResult {
                id: message.id,
                time: message.time,
                state: message.state,
            })
        }
        Method::MessagesGet => {
            let params: MessagesGetParams = parse_params(method, params)?;
            let message = match state.store.get(params.id) {
                Some(message) => Some(message),
                None => {
                    let history = state.message_history.clone();
                    let id = params.id;
                    tokio::task::spawn_blocking(move || history.get(id))
                        .await
                        .map_err(|error| {
                            ApiError::new(
                                ErrorCode::InternalError,
                                format!("message history task failed: {error}"),
                            )
                        })?
                        .map_err(message_history_error)?
                }
            }
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::MessageNotFound,
                    format!("message '{}' not found", params.id),
                )
                .with_details(json!({"id": params.id}))
            })?;
            ok(message)
        }
        Method::MessagesList => {
            let params: MessagesListParams = parse_params(method, params)?;
            if params.filters.ids.len() > MAX_MESSAGE_IDS {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    format!("ids may contain at most {MAX_MESSAGE_IDS} entries"),
                ));
            }
            if !params.filters.ids.is_empty() && params.offset != 0 {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "offset must be 0 when ids are provided",
                ));
            }
            let filter = build_message_filter(state, &params.filters)?;
            let limit = page_limit(params.limit);
            let history = state.message_history.clone();
            let store = state.store.clone();
            let from = params.filters.from;
            let until = params.filters.until;
            let order = params.filters.order;
            let offset = params.offset;
            let page = tokio::task::spawn_blocking(move || {
                let hot = store.snapshot_after(history.latest_time());
                history.list_window(from, until, order, limit, offset, &filter, &hot)
            })
            .await
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::InternalError,
                    format!("message query task failed: {error}"),
                )
            })?
            .map_err(message_history_error)?;
            let (services, messages) = message_rows(state, &page.messages)?;
            ok(MessagesListResult {
                services,
                messages,
                total: page.total,
                store_total: page.store_total,
            })
        }
        Method::MessagesFind => {
            let params: MessagesFindParams = parse_params(method, params)?;
            if params.filters.ids.len() > MAX_MESSAGE_IDS {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    format!("ids may contain at most {MAX_MESSAGE_IDS} entries"),
                ));
            }
            if params.id.is_some() && !params.filters.ids.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "id and ids cannot be used together",
                ));
            }
            let exact = params.id.is_some();
            let mut filter = build_message_filter(state, &params.filters)?;
            if let Some(id) = params.id {
                filter.ids = HashSet::from([id]);
            }
            let history = state.message_history.clone();
            let store = state.store.clone();
            let from = if exact { None } else { params.filters.from };
            let until = if exact { None } else { params.filters.until };
            let order = if exact {
                MessageOrder::OldestFirst
            } else {
                params.filters.order
            };
            let found = tokio::task::spawn_blocking(move || {
                let hot = store.snapshot_after(history.latest_time());
                history.find(from, until, order, &filter, &hot)
            })
            .await
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::InternalError,
                    format!("message find task failed: {error}"),
                )
            })?
            .map_err(message_history_error)?;
            ok(MessagesFindResult {
                message: found.message,
                index: found.position,
                total: found.total,
            })
        }
        Method::StatesList => {
            let snapshot = state.automation.snapshot();
            let mut table = ServiceTable::default();
            let mut states = Vec::with_capacity(snapshot.states.len());
            for definition in snapshot.states.values() {
                states.push(state_list_row(state, definition, &mut table)?);
            }
            ok(StatesListResult {
                services: table.services,
                states,
            })
        }
        Method::StatesGet => {
            let params: StatesGetParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let Some(definition) = snapshot.states.get(&params.id) else {
                return Err(state_not_found(&params.id));
            };
            ok(state_api_definition(state, definition)?)
        }
        Method::StatesAdd => {
            let params: ApiStateDefinition = parse_params(method, params)?;
            let mut definition = StateDefinition::from(params);
            normalize_state(&mut definition);
            validate_state_definition(state, &definition)?;
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            if previous.states.contains_key(&definition.id) {
                return Err(already_exists("state", &definition.id));
            }
            let mut snapshot = (*previous).clone();
            snapshot
                .states
                .insert(definition.id.clone(), definition.clone());
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_states().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::StatesUpdate => {
            let params: ApiStateDefinition = parse_params(method, params)?;
            let definition = StateDefinition::from(params);
            if definition.id.trim().is_empty() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "a state ID is required",
                ));
            }
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            if !previous.states.contains_key(&definition.id) {
                return Err(state_not_found(&definition.id));
            }
            let mut definition = definition;
            normalize_state(&mut definition);
            validate_state_definition(state, &definition)?;
            let mut snapshot = (*previous).clone();
            snapshot
                .states
                .insert(definition.id.clone(), definition.clone());
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_states().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::StatesRemove => {
            let params: StatesRemoveParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let previous = state.automation.snapshot();
            if !previous.states.contains_key(&params.id) {
                return Err(state_not_found(&params.id));
            }
            let mut snapshot = (*previous).clone();
            snapshot.states.remove(&params.id);
            state.automation.replace_snapshot(Arc::new(snapshot));
            if let Err(error) = state.automation.save_states().await {
                state.automation.replace_snapshot(previous);
                return Err(config_write_error(error));
            }
            drop(_guard);
            remove_state_data(state, &params.id).await;
            state.state_runtime.purge(&params.id);
            reconfigure_states(state).await;
            ok(Empty::default())
        }
        Method::StatesStatus => {
            let params: StatesStatusParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let ids = if params.state_ids.is_empty() {
                snapshot.states.keys().cloned().collect::<Vec<_>>()
            } else {
                params.state_ids
            };
            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                let definition = if let Some(definition) = snapshot.states.get(&id) {
                    definition.clone()
                } else if let Some(thing_id) = id.strip_prefix("things/")
                    && snapshot.things.contains_key(thing_id)
                {
                    StateDefinition {
                        id: crate::things::collector_id(thing_id),
                        ..StateDefinition::default()
                    }
                } else {
                    rows.push(StateStatusRow {
                        id,
                        valid: Some(false),
                        probes: 0,
                        error_count: 0,
                        last_observed: None,
                        next_poll: None,
                    });
                    continue;
                };
                let info = state.state_runtime.state_info(&definition);
                rows.push(StateStatusRow {
                    id,
                    valid: None,
                    probes: info.point_count,
                    error_count: info.error_count,
                    last_observed: info.last_observed,
                    next_poll: info.next_poll,
                });
            }
            ok(StatesStatusResult { states: rows })
        }
        Method::StatesLatest => {
            let params: StatesLatestParams = parse_params(method, params)?;
            let points = state.state_runtime.latest(&params);
            let known = if params.state_ids.is_empty() {
                BTreeSet::new()
            } else {
                state_collector_ids(state)
            };
            let mut tables = StateTableBuilder::new(&params.state_ids, &known);
            let mut rows = Vec::with_capacity(points.len());
            for point in &points {
                let probe = if let Some(record) = &point.record {
                    tables.probe(
                        state,
                        &record.state_id,
                        &record.target_id,
                        &record.probe_id,
                        &record.service,
                    )?
                } else {
                    tables.probe(
                        state,
                        &point.state_id,
                        &point.target_id,
                        &point.probe_id,
                        &point.service,
                    )?
                };
                rows.push(StateLatestPointRow {
                    id: point.record.as_ref().map(|record| record.id),
                    probe,
                    device: point.device.clone(),
                    time: point.record.as_ref().map(|record| record.time),
                    source: point.record.as_ref().map(|record| record.source),
                    message_id: point.record.as_ref().and_then(|record| record.message_id),
                    payload: point.record.as_ref().map(|record| record.payload.clone()),
                    next_poll: point.next_poll,
                    last_error: point.last_error.clone(),
                });
            }
            let invalid = invalid_state_filters(
                state,
                &params.target_ids,
                &params.probe_ids,
                &params.devices,
            );
            let (states, services, probes) = tables.finish();
            ok(StatesLatestResult {
                states,
                services,
                probes,
                points: rows,
                invalid,
            })
        }
        Method::StatesLog => {
            let params: StatesLogParams = parse_params(method, params)?;
            let filter = state_record_filter(&params);
            let history = state.state_history.clone();
            let state_params = params.clone();
            let page = tokio::task::spawn_blocking(move || history.list(&state_params, &filter))
                .await
                .map_err(|error| {
                    ApiError::new(
                        ErrorCode::InternalError,
                        format!("state log task failed: {error}"),
                    )
                })?
                .map_err(state_history_error)?;
            let known = state_collector_ids(state);
            let mut tables = StateTableBuilder::new(std::slice::from_ref(&params.state_id), &known);
            let mut rows = Vec::with_capacity(page.records.len());
            for record in &page.records {
                let probe = tables.probe(
                    state,
                    &record.state_id,
                    &record.target_id,
                    &record.probe_id,
                    &record.service,
                )?;
                rows.push(state_log_row(record, probe));
            }
            let invalid = invalid_state_filters(
                state,
                &params.target_ids,
                &params.probe_ids,
                &params.devices,
            );
            let (states, services, probes) = tables.finish();
            ok(StatesLogResult {
                states,
                services,
                probes,
                records: rows,
                total: page.total,
                invalid,
            })
        }
        Method::StatesFindRecord => {
            let params: StatesFindRecordParams = parse_params(method, params)?;
            let filter = state_record_filter(&params.filters);
            let history = state.state_history.clone();
            let id = params.id;
            let state_params = params.filters.clone();
            let found = tokio::task::spawn_blocking(move || {
                history.find_record(id, &state_params, &filter)
            })
            .await
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::InternalError,
                    format!("state record find task failed: {error}"),
                )
            })?
            .map_err(state_history_error)?;
            let known = state_collector_ids(state);
            let mut tables =
                StateTableBuilder::new(std::slice::from_ref(&params.filters.state_id), &known);
            let row = if let Some(record) = &found.record {
                let probe = tables.probe(
                    state,
                    &record.state_id,
                    &record.target_id,
                    &record.probe_id,
                    &record.service,
                )?;
                Some(state_log_row(record, probe))
            } else {
                None
            };
            let invalid = invalid_state_filters(
                state,
                &params.filters.target_ids,
                &params.filters.probe_ids,
                &params.filters.devices,
            );
            let (states, services, probes) = tables.finish();
            ok(StatesFindRecordResult {
                states,
                services,
                probes,
                record: row,
                index: found.index,
                total: found.total,
                invalid,
            })
        }
        Method::StatesPoll => {
            let params: StatesPollParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let Some(definition) = snapshot.states.get(&params.id) else {
                return Err(state_not_found(&params.id));
            };
            if !definition.enabled {
                return Err(ApiError::new(
                    ErrorCode::StateDisabled,
                    format!("state '{}' is disabled", params.id),
                ));
            }
            let invalid = validate_state_filters(definition, &params);
            let queued = state.state_runtime.poll(
                &params.id,
                &params.target_ids,
                &params.probe_ids,
                &params.devices,
            );
            ok(StatesPollResult {
                queued,
                invalid: (!invalid.is_empty()).then_some(invalid),
            })
        }
        Method::StatesPurgeLog => {
            let params: StatesPurgeLogParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            if !snapshot.states.contains_key(&params.id) {
                return Err(state_not_found(&params.id));
            }
            let history = state.state_history.clone();
            let state_id = params.id.clone();
            let store = state.latest_store.clone();
            let latest_state_id = params.id.clone();
            tokio::task::spawn_blocking(move || {
                history.purge(&state_id)?;
                store.remove(&latest_state_id)
            })
            .await
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::InternalError,
                    format!("state purge task failed: {error}"),
                )
            })?
            .map_err(state_history_error)?;
            state.state_runtime.purge(&params.id);
            ok(Empty::default())
        }
        Method::TasksList => {
            let snapshot = state.automation.snapshot();
            let mut table = ServiceTable::default();
            let mut tasks = Vec::with_capacity(snapshot.tasks.len());
            for task in snapshot.tasks.values() {
                tasks.push(task_list_row(state, task, &mut table)?);
            }
            ok(TasksListResult {
                services: table.services,
                tasks,
            })
        }
        Method::TasksGet => {
            let params: TasksGetParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let Some(task) = snapshot.tasks.get(&params.id) else {
                return Err(task_not_found(&params.id));
            };
            ok(task_api_definition(state, task)?)
        }
        Method::TasksGetRun => {
            let params: TasksGetRunParams = parse_params(method, params)?;
            let run = match state.run_feed.get(&params.task_id, params.run_id) {
                Some(run) => Some((*run).clone()),
                None => state
                    .history
                    .get(&params.task_id, params.run_id)
                    .await
                    .map_err(history_error)?,
            }
            .ok_or_else(|| {
                ApiError::new(ErrorCode::RunNotFound, "run not found").with_details(json!({
                    "taskId": params.task_id,
                    "runId": params.run_id,
                }))
            })?;
            let run = resolve_run_services(state, run)?;
            ok(ApiTaskRun::from(&run))
        }
        Method::TasksAdd => {
            let params: ApiTaskDefinition = parse_params(method, params)?;
            validate_task_actions(&params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let mut task = TaskDefinition::from(params);
            task.normalize_labels();
            if task.id.is_empty() {
                task.id = unique_id("task", &task.name, snapshot.tasks.keys());
            }
            validate_catalog_id(&task.id).map_err(validation_error)?;
            if snapshot.tasks.contains_key(&task.id) {
                return Err(already_exists("task", &task.id));
            }
            let services = service_refs(state);
            let others: Vec<&TaskDefinition> = snapshot.tasks.values().collect();
            validate_task(
                &task,
                &others,
                &snapshot.schedule_ids(),
                &snapshot.command_ids(),
                &services,
                &snapshot.things,
            )
            .map_err(validation_error)?;
            state.automation.update_tasks(|tasks| {
                tasks.insert(task.id.clone(), task.clone());
            });
            if let Err(error) = state.automation.save_tasks().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            drop(_guard);
            state.runtime.revive_task(&task.id);
            if let Err(error) = state
                .history
                .load_task_async(task.id.clone(), task.history.clone())
                .await
            {
                warn!(error = %error, task = %task.id, "unable to load task history");
            }
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::TasksUpdate => {
            let params: ApiTaskDefinition = parse_params(method, params)?;
            validate_task_actions(&params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let Some(previous) = snapshot.tasks.get(&params.id).cloned() else {
                return Err(task_not_found(&params.id));
            };
            let mut task = TaskDefinition::from(params);
            task.normalize_labels();
            if task.id.is_empty() {
                task.id = previous.id.clone();
            }
            if task.id != previous.id {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "a task ID cannot be changed",
                ));
            }
            let services = service_refs(state);
            let all_tasks: Vec<&TaskDefinition> = snapshot.tasks.values().collect();
            validate_task(
                &task,
                &all_tasks,
                &snapshot.schedule_ids(),
                &snapshot.command_ids(),
                &services,
                &snapshot.things,
            )
            .map_err(validation_error)?;
            let was_enabled = previous.enabled;
            state.automation.update_tasks(|tasks| {
                tasks.insert(task.id.clone(), task.clone());
            });
            if let Err(error) = state.automation.save_tasks().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            drop(_guard);
            state.thing_timers.cancel_task(&task.id);
            if !was_enabled && task.enabled {
                state.runtime.reset_suppressed(&task.id);
                state.runtime.reset_rate(&task.id);
                state.runtime.reset_trigger_runs(&task.id);
            }
            state.runtime.revive_task(&task.id);
            if let Err(error) = state
                .history
                .load_task_async(task.id.clone(), task.history.clone())
                .await
            {
                warn!(error = %error, task = %task.id, "unable to load task history");
            }
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::TasksRemove => {
            let params: TasksRemoveParams = parse_params(method, params)?;
            let guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            if !snapshot.tasks.contains_key(&params.id) {
                return Err(task_not_found(&params.id));
            }
            if state.runtime.running(&params.id) {
                return Err(ApiError::new(
                    ErrorCode::TaskBusy,
                    "the task is running; wait for it to finish before deleting it",
                ));
            }
            state.runtime.retire_task(&params.id);
            state.automation.update_tasks(|tasks| {
                tasks.remove(&params.id);
            });
            if let Err(error) = state.automation.save_tasks().await {
                state.automation.replace_snapshot(snapshot);
                state.runtime.revive_task(&params.id);
                return Err(catalog_write_error(error));
            }
            state.runtime.forget_task(&params.id);
            state.history.retire_task(&params.id);
            drop(guard);
            state.thing_timers.cancel_task(&params.id);
            if !state.automation.snapshot().tasks.contains_key(&params.id)
                && let Err(error) = state.history.purge(&params.id).await
            {
                warn!(error = %error, task = %params.id, "unable to remove task history");
            }
            drop_feed_runs(state, &params.id);
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::TasksFire => {
            let params: TasksFireParams = parse_params(method, params)?;
            let run_id = engine::fire_manual(
                state,
                &params.task_id,
                params.trigger_id,
                params.payload,
                params.metadata,
            )
            .map_err(fire_error)?;
            ok(TasksFireResult { id: run_id })
        }
        Method::TasksCancelRun => {
            let params: TasksCancelRunParams = parse_params(method, params)?;
            if state.run_feed.contains(&params.task_id, params.run_id)
                || !state.runtime.cancel_run(&params.task_id, params.run_id)
            {
                return Err(ApiError::new(ErrorCode::RunNotFound, "run is not active")
                    .with_details(json!({
                        "taskId": params.task_id,
                        "runId": params.run_id,
                    })));
            }
            ok(Empty::default())
        }
        Method::TasksStatus => {
            let params: TasksStatusParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let ids = if params.task_ids.is_empty() {
                snapshot.tasks.keys().cloned().collect::<Vec<_>>()
            } else {
                params.task_ids
            };
            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(task) = snapshot.tasks.get(&id) else {
                    rows.push(TaskStatusRow {
                        id,
                        valid: Some(false),
                        running: false,
                        running_run_id: None,
                        last_run: None,
                        next: None,
                        suppressed_runs: 0,
                        last_suppressed_reason: None,
                    });
                    continue;
                };
                let info = engine::task_info(state, task);
                rows.push(task_status_row(info));
            }
            ok(TasksStatusResult { tasks: rows })
        }
        Method::TasksHistory => {
            let params: TasksHistoryParams = parse_params(method, params)?;
            let feed_runs = if params.include_feed {
                state.run_feed.summaries(
                    &params.task_ids,
                    &params.trigger_ids,
                    &params.types,
                    &params.outcomes,
                )
            } else {
                Vec::new()
            };
            let page = state
                .history
                .list_with_feed(&params, feed_runs)
                .await
                .map_err(history_error)?;
            let (tasks, triggers, runs) = crate::history::compact::build_run_rows(
                &page.runs,
                &params.task_ids,
                &state
                    .automation
                    .snapshot()
                    .tasks
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            ok(TasksHistoryResult {
                tasks,
                triggers,
                runs,
                total: page.total,
            })
        }
        Method::TasksRunFeed => {
            let params: TasksRunFeedParams = parse_params(method, params)?;
            ok(state.run_feed.list(&params))
        }
        Method::TasksPurgeHistory => {
            let params: TasksPurgeHistoryParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            if !state.automation.snapshot().tasks.contains_key(&params.id) {
                return Err(task_not_found(&params.id));
            }
            if state.runtime.running(&params.id) {
                return Err(ApiError::new(
                    ErrorCode::TaskBusy,
                    "the task is running; wait for it to finish before purging history",
                ));
            }
            drop(_guard);
            state
                .history
                .purge(&params.id)
                .await
                .map_err(history_error)?;
            drop_feed_runs(state, &params.id);
            state.runtime.reset_rate(&params.id);
            state.runtime.reset_trigger_runs(&params.id);
            state.runtime.clear_last_run(&params.id);
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::SchedulesList => {
            let snapshot = state.automation.snapshot();
            ok(SchedulesListResult {
                defaults: ScheduleDefaults {
                    location: snapshot.location,
                    timezone: snapshot.timezone.clone(),
                    system_timezone: state.system_timezone.clone(),
                },
                schedules: snapshot.schedules.values().cloned().collect(),
            })
        }
        Method::SchedulesGet => {
            let params: SchedulesGetParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let Some(schedule) = snapshot.schedules.get(&params.id) else {
                return Err(schedule_not_found(&params.id));
            };
            ok(schedule.clone())
        }
        Method::SchedulesAdd => {
            let params: hodeco_contract::domain::ScheduleDefinition = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let mut schedule = params;
            if schedule.id.is_empty() {
                schedule.id = unique_id("schedule", &schedule.name, snapshot.schedules.keys());
            }
            validate_catalog_id(&schedule.id).map_err(validation_error)?;
            if snapshot.schedules.contains_key(&schedule.id) {
                return Err(already_exists("schedule", &schedule.id));
            }
            let defaults = schedule_defaults(&snapshot);
            validate_schedule(&schedule, &defaults).map_err(validation_error)?;
            state.automation.update_schedules(|schedules| {
                schedules.insert(schedule.id.clone(), schedule.clone());
            });
            if let Err(error) = state.automation.save_schedules().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            drop(_guard);
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::SchedulesUpdate => {
            let params: hodeco_contract::domain::ScheduleDefinition = parse_params(method, params)?;
            if params.id.trim().is_empty() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "a schedule ID is required",
                ));
            }
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let schedule = params;
            if !snapshot.schedules.contains_key(&schedule.id) {
                return Err(schedule_not_found(&schedule.id));
            }
            let defaults = schedule_defaults(&snapshot);
            validate_schedule(&schedule, &defaults).map_err(validation_error)?;
            state.automation.update_schedules(|schedules| {
                schedules.insert(schedule.id.clone(), schedule.clone());
            });
            if let Err(error) = state.automation.save_schedules().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            drop(_guard);
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::SchedulesRemove => {
            let params: SchedulesRemoveParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            if !snapshot.schedules.contains_key(&params.id) {
                return Err(schedule_not_found(&params.id));
            }
            let used_by = snapshot.used_by_schedule(&params.id);
            if !used_by.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::ScheduleInUse,
                    format!("schedule '{}' is used by tasks", params.id),
                )
                .with_details(json!({
                    "scheduleId": params.id,
                    "usedBy": used_by,
                })));
            }
            state.automation.update_schedules(|schedules| {
                schedules.remove(&params.id);
            });
            if let Err(error) = state.automation.save_schedules().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::SchedulesStatus => {
            let params: SchedulesStatusParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let ids = if params.schedule_ids.is_empty() {
                snapshot.schedules.keys().cloned().collect::<Vec<_>>()
            } else {
                params.schedule_ids
            };
            let inputs: Vec<(String, hodeco_contract::domain::ScheduleDefinition)> = ids
                .iter()
                .filter_map(|id| {
                    snapshot
                        .schedules
                        .get(id)
                        .map(|definition| (id.clone(), definition.clone()))
                })
                .collect();
            let context = schedule_context(state, &snapshot);
            let now = chrono::Utc::now();
            let occurrences = tokio::task::spawn_blocking(move || {
                inputs
                    .into_iter()
                    .map(|(id, definition)| {
                        let next = schedule::next_occurrence(&definition, context, now, true)
                            .ok()
                            .flatten();
                        (id, next)
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .await
            .map_err(|error| background_error("schedule status", error))?;

            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                if !snapshot.schedules.contains_key(&id) {
                    rows.push(ScheduleStatusRow {
                        id,
                        valid: Some(false),
                        next: None,
                        used_by: Vec::new(),
                    });
                    continue;
                }
                rows.push(ScheduleStatusRow {
                    next: occurrences.get(&id).cloned().flatten(),
                    used_by: snapshot.used_by_schedule(&id),
                    id,
                    valid: None,
                });
            }
            ok(SchedulesStatusResult { schedules: rows })
        }
        Method::SchedulesPreview => {
            let params: SchedulesPreviewParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let defaults = schedule_defaults(&snapshot);
            let mut schedule = params.schedule;
            if schedule.id.trim().is_empty() {
                schedule.id = "preview".to_string();
            }
            if schedule.name.trim().is_empty() {
                schedule.name = "Preview".to_string();
            }
            validate_schedule(&schedule, &defaults).map_err(validation_error)?;
            let limit = params.limit.unwrap_or(20).clamp(1, 100) as usize;
            let context = schedule_context(state, &snapshot);
            let occurrences = tokio::task::spawn_blocking(move || {
                schedule::preview(&schedule, context, chrono::Utc::now(), limit, true)
            })
            .await
            .map_err(|error| background_error("schedule preview", error))?
            .map_err(validation_error)?;
            ok(SchedulesPreviewResult { occurrences })
        }
        Method::SchedulesSetDefaults => {
            let params: SchedulesSetDefaultsParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let timezone = params
                .timezone
                .map(|timezone| timezone.trim().to_string())
                .filter(|timezone| !timezone.is_empty());
            if let Some(timezone) = &timezone
                && timezone.parse::<chrono_tz::Tz>().is_err()
            {
                return Err(validation_error(format!(
                    "timezone '{timezone}' is not an IANA timezone"
                )));
            }
            if let Some(location) = params.location
                && !location.is_valid()
            {
                return Err(validation_error(
                    "location must be latitude, longitude, and optional elevation in range"
                        .to_string(),
                ));
            }
            let defaults = SchedulesFile {
                location: params.location,
                timezone: timezone.clone(),
                schedules: Vec::new(),
            };
            for schedule in snapshot.schedules.values() {
                validate_schedule(schedule, &defaults).map_err(validation_error)?;
            }
            state
                .automation
                .set_schedule_defaults(params.location, timezone);
            if let Err(error) = state.automation.save_schedules().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            state.runtime.wake_scheduler();
            ok(Empty::default())
        }
        Method::SchedulesSolarPreview => {
            let params: SchedulesSolarPreviewParams = parse_params(method, params)?;
            if !params.location.is_valid() {
                return Err(validation_error(
                    "location must be latitude, longitude, and optional elevation in range"
                        .to_string(),
                ));
            }
            let snapshot = state.automation.snapshot();
            let timezone = match params
                .timezone
                .as_deref()
                .map(str::trim)
                .filter(|timezone| !timezone.is_empty())
            {
                Some(timezone) => timezone.parse::<chrono_tz::Tz>().map_err(|_| {
                    validation_error(format!("timezone '{timezone}' is not an IANA timezone"))
                })?,
                None => schedule_context(state, &snapshot)
                    .default_timezone
                    .ok_or_else(|| {
                        validation_error(
                            "unable to determine the system timezone; set schedules.timezone"
                                .to_string(),
                        )
                    })?,
            };
            let date = params.date;
            let location = params.location;
            let events = tokio::task::spawn_blocking(move || {
                let mut events = Vec::with_capacity(hodeco_contract::domain::SolarEvent::ALL.len());
                for event in hodeco_contract::domain::SolarEvent::ALL {
                    let at = schedule::solar_event(date, event, location, timezone, 0)
                        .map_err(validation_error)?;
                    events.push(match at {
                        Some(at) => SolarPreviewEvent {
                            event,
                            at: Some(at),
                            local: Some(at.with_timezone(&timezone).format("%H:%M:%S").to_string()),
                        },
                        None => SolarPreviewEvent {
                            event,
                            at: None,
                            local: None,
                        },
                    });
                }
                Ok::<_, ApiError>(events)
            })
            .await
            .map_err(|error| background_error("solar preview", error))??;
            ok(SchedulesSolarPreviewResult {
                date,
                timezone: timezone.name().to_string(),
                events,
            })
        }
        Method::CommandsList => {
            let snapshot = state.automation.snapshot();
            let commands = snapshot
                .commands
                .values()
                .map(ApiCommandDefinition::from)
                .collect();
            ok(CommandsListResult { commands })
        }
        Method::CommandsGet => {
            let params: CommandsGetParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let Some(command) = snapshot.commands.get(&params.id) else {
                return Err(command_not_found(&params.id));
            };
            ok(ApiCommandDefinition::from(command))
        }
        Method::CommandsAdd => {
            let params: ApiCommandDefinition = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            let mut command = CommandDefinition::from(params);
            if command.id.is_empty() {
                command.id = unique_id("command", &command.name, snapshot.commands.keys());
            }
            validate_catalog_id(&command.id).map_err(validation_error)?;
            if snapshot.commands.contains_key(&command.id) {
                return Err(already_exists("command", &command.id));
            }
            validate_command(&command).map_err(validation_error)?;
            state.automation.update_commands(|commands| {
                commands.insert(command.id.clone(), command.clone());
            });
            if let Err(error) = state.automation.save_commands().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            ok(Empty::default())
        }
        Method::CommandsUpdate => {
            let params: ApiCommandDefinition = parse_params(method, params)?;
            if params.id.trim().is_empty() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    "a command ID is required",
                ));
            }
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            if !snapshot.commands.contains_key(&params.id) {
                return Err(command_not_found(&params.id));
            }
            let command = CommandDefinition::from(params);
            validate_command(&command).map_err(validation_error)?;
            state.automation.update_commands(|commands| {
                commands.insert(command.id.clone(), command.clone());
            });
            if let Err(error) = state.automation.save_commands().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            ok(Empty::default())
        }
        Method::CommandsRemove => {
            let params: CommandsRemoveParams = parse_params(method, params)?;
            let _guard = state.automation.lock().await;
            let snapshot = state.automation.snapshot();
            if !snapshot.commands.contains_key(&params.id) {
                return Err(command_not_found(&params.id));
            }
            let used_by = snapshot.used_by_command(&params.id);
            if !used_by.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::CommandInUse,
                    format!("command '{}' is used by tasks", params.id),
                )
                .with_details(json!({
                    "commandId": params.id,
                    "usedBy": used_by,
                })));
            }
            state.automation.update_commands(|commands| {
                commands.remove(&params.id);
            });
            if let Err(error) = state.automation.save_commands().await {
                state.automation.replace_snapshot(snapshot);
                return Err(catalog_write_error(error));
            }
            ok(Empty::default())
        }
        Method::CommandsStatus => {
            let params: CommandsStatusParams = parse_params(method, params)?;
            let snapshot = state.automation.snapshot();
            let ids = if params.command_ids.is_empty() {
                snapshot.commands.keys().cloned().collect::<Vec<_>>()
            } else {
                params.command_ids
            };
            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                if snapshot.commands.contains_key(&id) {
                    rows.push(CommandStatusRow {
                        id: id.clone(),
                        valid: None,
                        used_by: snapshot.used_by_command(&id),
                    });
                } else {
                    rows.push(CommandStatusRow {
                        id,
                        valid: Some(false),
                        used_by: Vec::new(),
                    });
                }
            }
            ok(CommandsStatusResult { commands: rows })
        }
        Method::EventsSubscribe => {
            let params: EventsSubscribeParams = parse_params(method, params)?;
            let invalid = session.subscribe(&params.topics);
            ok(EventsResult { invalid })
        }
        Method::EventsUnsubscribe => {
            let params: EventsUnsubscribeParams = parse_params(method, params)?;
            let invalid = session.unsubscribe(&params.topics);
            ok(EventsResult { invalid })
        }
    }
}

fn parse_params<T>(method: Method, params: Value) -> Result<T, ApiError>
where
    T: DeserializeOwned,
{
    serde_json::from_value(params).map_err(|error| {
        ApiError::new(
            ErrorCode::InvalidParams,
            format!("invalid params for '{method}': {error}"),
        )
    })
}

fn build_message_filter(
    state: &AppState,
    filters: &MessageFilters,
) -> Result<MessageFilter, ApiError> {
    let mut resolved_services = Vec::with_capacity(filters.services.len());
    for service in &filters.services {
        resolved_services.push(
            state
                .registry
                .resolve(service)
                .map_err(|error| service_ref_error(error, service))?,
        );
    }
    Ok(MessageFilter {
        states: filters.states.clone(),
        directions: filters.directions.clone(),
        protocols: filters.protocols.clone(),
        transports: filters.transports.clone(),
        services: resolved_services,
        ids: filters.ids.iter().copied().collect(),
        payload: filters.payload.clone(),
    })
}

fn ok<T>(result: T) -> Result<DispatchOutcome, ApiError>
where
    T: Serialize + Send + 'static,
{
    Ok(DispatchOutcome {
        result: Box::new(result),
        restart: false,
    })
}

fn topic_from_name(topic: &str) -> Option<Topic> {
    match topic {
        "messages" => Some(Topic::Messages),
        "discovery" => Some(Topic::Discovery),
        "services" => Some(Topic::Services),
        "tasks" => Some(Topic::Tasks),
        "states" => Some(Topic::States),
        "things" => Some(Topic::Things),
        _ => None,
    }
}

fn drop_feed_runs(state: &AppState, task_id: &str) {
    let dropped = state.run_feed.remove_task(task_id);
    if !dropped.is_empty() {
        let _ = state
            .events
            .send(crate::events::Event::TaskRunDropped { run_ids: dropped });
    }
}

fn service_refs(state: &AppState) -> BTreeSet<ServiceRef> {
    let services = state.services_store.snapshot();
    crate::config::validate::service_references(&services).0
}

fn schedule_defaults(snapshot: &crate::automation::AutomationSnapshot) -> SchedulesFile {
    SchedulesFile {
        location: snapshot.location,
        timezone: snapshot.timezone.clone(),
        schedules: Vec::new(),
    }
}

fn schedule_context(
    state: &AppState,
    snapshot: &crate::automation::AutomationSnapshot,
) -> ScheduleContext {
    snapshot.schedule_context(state.system_timezone.as_deref())
}

fn unique_id<'a>(prefix: &str, name: &str, existing: impl Iterator<Item = &'a String>) -> String {
    let existing: BTreeSet<&str> = existing.map(String::as_str).collect();
    let base = id_from_name(prefix, name);
    if !existing.contains(base.as_str()) {
        return base;
    }
    loop {
        let candidate = generated_id(prefix);
        if !existing.contains(candidate.as_str()) {
            return candidate;
        }
    }
}

fn validation_error(message: String) -> ApiError {
    let errors: Vec<String> = message.split("; ").map(str::to_string).collect();
    ApiError::new(ErrorCode::InvalidParams, message).with_details(json!({"errors": errors}))
}

fn already_exists(resource: &str, id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::AlreadyExists,
        format!("{resource} '{id}' already exists"),
    )
    .with_details(json!({"resource": resource, "id": id}))
}

fn state_not_found(state_id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::StateNotFound,
        format!("state '{state_id}' not found"),
    )
    .with_details(json!({"id": state_id}))
}

fn state_history_error(error: crate::history::HistoryError) -> ApiError {
    warn!(error = %error, "state history operation failed");
    ApiError::new(ErrorCode::InternalError, "state history operation failed")
}

fn normalize_state(state: &mut StateDefinition) {
    if state.id.trim().is_empty() {
        state.id = id_from_name("state", &state.name);
    }
    for index in 0..state.targets.len() {
        if !state.targets[index].id.trim().is_empty() {
            continue;
        }
        let existing: Vec<String> = state
            .targets
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, target)| target.id.clone())
            .collect();
        state.targets[index].id = unique_id("target", &state.targets[index].name, existing.iter());
    }
    for target_index in 0..state.targets.len() {
        for probe_index in 0..state.targets[target_index].probes.len() {
            if !state.targets[target_index].probes[probe_index]
                .id
                .trim()
                .is_empty()
            {
                continue;
            }
            let existing: Vec<String> = state.targets[target_index]
                .probes
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != probe_index)
                .map(|(_, probe)| probe.id.clone())
                .collect();
            let name = state.targets[target_index].probes[probe_index].name.clone();
            state.targets[target_index].probes[probe_index].id =
                unique_id("probe", &name, existing.iter());
        }
    }
}

fn validate_state_definition(
    state: &AppState,
    definition: &StateDefinition,
) -> Result<(), ApiError> {
    let services = state.services_store.snapshot();
    let (refs, protocols) = crate::config::validate::service_references(&services);
    validate_state(definition, &refs, &protocols).map_err(validation_error)
}

/// The API flattens action kinds into optional fields. Reject a combination
/// that the YAML/domain parser would reject instead of silently dropping the
/// unused fields during conversion.
fn validate_task_actions(task: &ApiTaskDefinition) -> Result<(), ApiError> {
    for (index, action) in task.actions.iter().enumerate() {
        if action_kind_count(action) != 1 {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!(
                    "tasks.actions[{index}] must contain exactly one of command, message, delay, taskEnabled, thingWrite, or thingInvoke"
                ),
            ));
        }
        if action.command.is_none()
            && (!action.args.is_empty()
                || action.output != hodeco_contract::domain::OutputMode::Ignore)
        {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("tasks.actions[{index}]: args and output require a command action"),
            ));
        }
        if action.jitter.is_some() && action.delay.is_none() {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("tasks.actions[{index}]: jitter requires a delay action"),
            ));
        }
    }
    Ok(())
}

fn action_kind_count(action: &ApiTaskActionDefinition) -> usize {
    [
        action.command.is_some(),
        action.message.is_some(),
        action.delay.is_some(),
        action.task_enabled.is_some(),
        action.thing_write.is_some(),
        action.thing_invoke.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count()
}

fn invalid_params(errors: Vec<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidParams, "invalid parameters")
        .with_details(json!({ "errors": errors }))
}

fn thing_not_found(id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::ThingNotFound,
        format!("thing '{id}' was not found"),
    )
    .with_details(json!({ "id": id }))
}

fn thing_unavailable_api(id: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::ThingUnavailable, message).with_details(json!({ "id": id }))
}

fn thing_get_result(state: &AppState, id: &str) -> Result<ThingGetResult, ApiError> {
    let snapshot = state.automation.snapshot();
    if let Some(invalid) = snapshot
        .invalid_things
        .iter()
        .find(|invalid| invalid.id.as_deref() == Some(id))
    {
        return Ok(ThingGetResult::Invalid(InvalidThingInfo {
            id: id.to_string(),
            valid: false,
            errors: invalid.errors.clone(),
            definition: invalid.raw_json.clone(),
        }));
    }
    let compiled = state.state_runtime.compiled();
    let Some(thing) = compiled.things.get(id) else {
        return Err(thing_not_found(id));
    };
    Ok(ThingGetResult::Valid(hodeco_zwave::thing_info(
        id,
        &thing.definition,
    )))
}

async fn remove_state_data(state: &AppState, state_id: &str) {
    let history = state.state_history.clone();
    let store = state.latest_store.clone();
    let history_state_id = state_id.to_string();
    let latest_state_id = state_id.to_string();
    match tokio::task::spawn_blocking(move || {
        history.remove(&history_state_id)?;
        store.remove(&latest_state_id)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            warn!(error = %error, state = state_id, "unable to remove state history");
        }
        Err(error) => {
            warn!(error = %error, state = state_id, "state history removal task failed");
        }
    }
}

async fn reconfigure_states(state: &AppState) {
    let _guard = state.state_runtime.begin_reconfigure().await;
    let snapshot = state.automation.snapshot();
    let limits = snapshot.state_history_limits();
    let registry = state.registry.clone();
    let runtime = state.state_runtime.clone();
    let history = state.state_history.clone();
    let thing_timers = state.thing_timers.clone();
    let thing_runtime = state.thing_runtime.clone();
    let background_state = state.clone();
    // Compiling, installing, and seeding a catalog walk every point and Thing
    // property, so keep the whole pass off the Tokio workers.
    let notifications = match tokio::task::spawn_blocking(move || {
        let compiled = Arc::new(crate::states::CompiledStates::compile(&snapshot, &registry));
        runtime.reconfigure(compiled);
        history.set_limits(limits);
        thing_timers.clear();
        thing_runtime.seed_values(&background_state);
        thing_runtime.refresh_statuses(&background_state, true)
    })
    .await
    {
        Ok(notifications) => notifications,
        Err(error) => {
            warn!(error = %error, "state reconfigure task failed");
            return;
        }
    };
    for notification in notifications {
        let _ = state
            .events
            .send(crate::events::Event::ThingStatusChanged(notification));
    }
}

fn validate_state_filters(
    definition: &StateDefinition,
    params: &StatesPollParams,
) -> InvalidFilters {
    if params.target_ids.is_empty() && params.probe_ids.is_empty() && params.devices.is_empty() {
        return InvalidFilters::default();
    }
    let target_ids: BTreeSet<&str> = definition
        .targets
        .iter()
        .map(|target| target.id.as_str())
        .collect();
    let probe_ids: BTreeSet<&str> = definition
        .targets
        .iter()
        .flat_map(|target| target.probes.iter().map(|probe| probe.id.as_str()))
        .collect();
    let devices: BTreeSet<&str> = definition
        .targets
        .iter()
        .flat_map(|target| target.addresses.iter().map(String::as_str))
        .collect();
    InvalidFilters {
        target_ids: params
            .target_ids
            .iter()
            .filter(|id| !target_ids.contains(id.as_str()))
            .cloned()
            .collect(),
        probe_ids: params
            .probe_ids
            .iter()
            .filter(|id| !probe_ids.contains(id.as_str()))
            .cloned()
            .collect(),
        devices: params
            .devices
            .iter()
            .filter(|device| !devices.contains(device.as_str()))
            .cloned()
            .collect(),
    }
}

fn invalid_state_filters(
    state: &AppState,
    target_ids: &[String],
    probe_ids: &[String],
    devices: &[String],
) -> Option<InvalidFilters> {
    if target_ids.is_empty() && probe_ids.is_empty() && devices.is_empty() {
        return None;
    }
    let snapshot = state.automation.snapshot();
    let mut targets: BTreeSet<String> = snapshot
        .states
        .values()
        .flat_map(|state| state.targets.iter().map(|target| target.id.clone()))
        .collect();
    let mut probes: BTreeSet<String> = snapshot
        .states
        .values()
        .flat_map(|state| {
            state
                .targets
                .iter()
                .flat_map(|target| target.probes.iter().map(|probe| probe.id.clone()))
        })
        .collect();
    let mut known_devices: BTreeSet<String> = snapshot
        .states
        .values()
        .flat_map(|state| {
            state
                .targets
                .iter()
                .flat_map(|target| target.addresses.iter().cloned())
        })
        .collect();
    // Raw state APIs accept thing collector IDs (`things/<thing-id>`); their
    // property/target/probe IDs are the property keys and their devices are
    // the bound node IDs or EUI-64 addresses.
    for thing in snapshot.things.values() {
        for (name, property) in &thing.properties {
            targets.insert(name.clone());
            probes.insert(name.clone());
            if let Some(binding) = thing.bindings.get(&property.binding) {
                if let Some(node) = binding.node {
                    known_devices.insert(node.to_string());
                }
                if let Some(eui64) = &binding.eui64 {
                    known_devices.insert(eui64.clone());
                }
            }
        }
    }
    let invalid = InvalidFilters {
        target_ids: target_ids
            .iter()
            .filter(|id| !targets.contains(id.as_str()))
            .cloned()
            .collect(),
        probe_ids: probe_ids
            .iter()
            .filter(|id| !probes.contains(id.as_str()))
            .cloned()
            .collect(),
        devices: devices
            .iter()
            .filter(|device| !known_devices.contains(device.as_str()))
            .cloned()
            .collect(),
    };
    (!invalid.is_empty()).then_some(invalid)
}

fn state_record_filter(params: &StatesLogParams) -> crate::history::StateRecordFilter {
    crate::history::StateRecordFilter {
        state_ids: vec![params.state_id.clone()],
        target_ids: params.target_ids.clone(),
        probe_ids: params.probe_ids.clone(),
        devices: params.devices.clone(),
        sources: params.sources.clone(),
        payload: params.payload.clone(),
    }
}

fn state_log_row(record: &StateRecord, probe: usize) -> StateLogRow {
    StateLogRow {
        id: record.id,
        time: record.time,
        probe,
        device: record.device.clone(),
        source: record.source,
        message_id: record.message_id,
        payload: record.payload.clone(),
    }
}

fn task_not_found(task_id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::TaskNotFound,
        format!("task '{task_id}' not found"),
    )
    .with_details(json!({"taskId": task_id}))
}

fn schedule_not_found(schedule_id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::ScheduleNotFound,
        format!("schedule '{schedule_id}' not found"),
    )
    .with_details(json!({"scheduleId": schedule_id}))
}

fn command_not_found(command_id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::CommandNotFound,
        format!("command '{command_id}' not found"),
    )
    .with_details(json!({"commandId": command_id}))
}

fn fire_error(error: FireError) -> ApiError {
    let code = match error {
        FireError::TaskNotFound => ErrorCode::TaskNotFound,
        FireError::TaskDisabled => ErrorCode::TaskDisabled,
        FireError::TaskBusy => ErrorCode::TaskBusy,
        FireError::TaskLimitExceeded => ErrorCode::TaskLimitExceeded,
        FireError::RateLimited => ErrorCode::TaskRateLimited,
        FireError::TriggerNotFound => ErrorCode::TriggerNotFound,
        FireError::PayloadTooLarge => ErrorCode::PayloadTooLarge,
    };
    ApiError::new(code, error.reason())
}

fn message_history_error(error: crate::history::HistoryError) -> ApiError {
    warn!(error = %error, "message history operation failed");
    ApiError::new(ErrorCode::InternalError, "message history operation failed")
}

fn history_error(error: crate::history::HistoryError) -> ApiError {
    warn!(error = %error, "task history operation failed");
    ApiError::new(ErrorCode::InternalError, "task history operation failed")
}

fn catalog_write_error(error: ConfigError) -> ApiError {
    warn!(error = %error, "failed to write an automation catalog");
    ApiError::new(
        ErrorCode::ConfigWriteFailed,
        format!("failed to write the catalog: {error}"),
    )
}

fn service_error(error: ServiceError) -> ApiError {
    match error {
        ServiceError::NotFound => ApiError::new(ErrorCode::ServiceNotFound, "service not found"),
        ServiceError::AlreadyExists => {
            ApiError::new(ErrorCode::ServiceAlreadyExists, "service already exists")
        }
        ServiceError::AliasConflict => ApiError::new(
            ErrorCode::ServiceAliasConflict,
            "service alias already exists",
        ),
        ServiceError::InvalidKey => {
            ApiError::new(ErrorCode::InvalidParams, "the service key is not valid")
        }
        ServiceError::InvalidAlias => {
            ApiError::new(ErrorCode::InvalidParams, "the service alias is not valid")
        }
        ServiceError::NotReady => ApiError::new(ErrorCode::ServiceNotReady, "service is not ready"),
        ServiceError::SendFailed => {
            ApiError::new(ErrorCode::ServiceSendFailed, "service send failed")
        }
        ServiceError::InvalidPayload => {
            ApiError::new(ErrorCode::InvalidParams, "the payload is not valid")
        }
        ServiceError::UnknownProtocol(protocol) => ApiError::new(
            ErrorCode::UnknownProtocol,
            format!("unknown protocol {protocol}"),
        )
        .with_details(json!({"protocol": protocol})),
        ServiceError::UnknownTransport(transport) => ApiError::new(
            ErrorCode::UnknownTransport,
            format!("unknown transport {transport}"),
        )
        .with_details(json!({"transport": transport})),
        ServiceError::UnsupportedTransport {
            protocol,
            transport,
        } => ApiError::new(
            ErrorCode::UnsupportedTransport,
            format!("transport {transport} is not supported for protocol {protocol}"),
        )
        .with_details(json!({"protocol": protocol, "transport": transport})),
        ServiceError::Transport(message) => ApiError::new(ErrorCode::TransportError, message),
        ServiceError::InvalidParams(error) => {
            ApiError::new(ErrorCode::InvalidParams, error.to_string())
        }
        ServiceError::DiscoveryNotFound => {
            ApiError::new(ErrorCode::DiscoveryNotFound, "discovery not found")
        }
        ServiceError::DiscoveryBusy => {
            ApiError::new(ErrorCode::DiscoveryBusy, "discovery service is busy")
        }
    }
}

fn validate_effective_network_ids(
    services: &[ServiceConfig],
    candidate: Option<ServiceConfig>,
) -> Result<(), ApiError> {
    let mut seen = std::collections::BTreeSet::new();
    let all = services.iter().cloned().chain(candidate);
    for service in all {
        let id = crate::things::network_id(&service);
        if !seen.insert(id.clone()) {
            return Err(invalid_params(vec![format!(
                "duplicate effective network id '{id}'"
            )]));
        }
    }
    Ok(())
}

fn validate_effective_network_ids_for_alias(
    services: &[ServiceConfig],
    key: &ServiceKey,
    alias: Option<&str>,
) -> Result<(), ApiError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut found = false;
    for service in services {
        let mut service = service.clone();
        if service_config_matches(&service, key) {
            found = true;
            service.alias = alias.map(str::to_string);
        }
        let id = crate::things::network_id(&service);
        if !seen.insert(id.clone()) {
            return Err(invalid_params(vec![format!(
                "duplicate effective network id '{id}'"
            )]));
        }
    }
    if !found {
        return Err(service_ref_error(
            ServiceError::NotFound,
            &ServiceRef::from(key.clone()),
        ));
    }
    Ok(())
}

fn service_config_matches(service: &ServiceConfig, key: &ServiceKey) -> bool {
    service.protocol == key.protocol
        && service.transport == key.transport
        && service.entry == key.entry
}

fn config_validation_error(error: ConfigError) -> ApiError {
    let errors: Vec<String> = match &error {
        ConfigError::Validation(errors) => errors.split("; ").map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let mut api = ApiError::new(ErrorCode::ConfigInvalid, error.to_string());
    if !errors.is_empty() {
        api = api.with_details(json!({ "errors": errors }));
    }
    api
}

fn background_error(operation: &str, error: tokio::task::JoinError) -> ApiError {
    warn!(error = %error, operation, "background request task failed");
    ApiError::new(
        ErrorCode::InternalError,
        format!("{operation} task failed: {error}"),
    )
}

fn config_write_error(error: ConfigError) -> ApiError {
    warn!(error = %error, "failed to write configuration");
    ApiError::new(
        ErrorCode::ConfigWriteFailed,
        format!("failed to write configuration: {error}"),
    )
}

fn service_ref_error(error: ServiceError, service: &ServiceRef) -> ApiError {
    let mut error = service_error(error);
    if error.code == ErrorCode::ServiceNotFound {
        error.details = Some(match service {
            ServiceRef::Alias { alias } => json!({"alias": alias}),
            ServiceRef::Key {
                protocol,
                transport,
                entry,
            } => json!({
                "protocol": protocol,
                "transport": transport,
                "entry": entry
            }),
        });
    }
    error
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

fn protocols_catalog(params: ProtocolsCatalogParams) -> ProtocolsCatalogResult {
    let transports = if params.transports.is_empty() {
        catalog::transport_infos()
            .into_iter()
            .map(|info| CatalogTransport {
                id: info.id,
                valid: None,
                name: Some(info.name),
                description: info.description,
            })
            .collect()
    } else {
        params
            .transports
            .iter()
            .map(|id| match catalog::transport_info(*id) {
                Some(info) => CatalogTransport {
                    id: *id,
                    valid: None,
                    name: Some(info.name),
                    description: info.description,
                },
                None => CatalogTransport {
                    id: *id,
                    valid: Some(false),
                    name: None,
                    description: None,
                },
            })
            .collect()
    };
    let protocol_ids = if params.protocols.is_empty() {
        vec![PROTOCOL_ZWAVE, PROTOCOL_ZIGBEE]
    } else {
        params.protocols.clone()
    };
    let transport_ids = if params.transports.is_empty() {
        vec![TRANSPORT_SERIAL]
    } else {
        params.transports.clone()
    };
    let protocols = protocol_ids
        .into_iter()
        .map(|id| match catalog::protocol_info(id) {
            Some(info) => CatalogProtocol {
                id,
                valid: None,
                name: Some(info.name),
                description: info.description,
                transports: transport_ids
                    .iter()
                    .map(|transport| {
                        if catalog::supports_transport(id, *transport) {
                            match catalog::protocol_transport_params(id, *transport) {
                                Ok(params) => CatalogProtocolTransport {
                                    id: *transport,
                                    valid: None,
                                    name: catalog::transport_info(*transport).map(|info| info.name),
                                    description: None,
                                    params: params.into_iter().map(api_param_def).collect(),
                                },
                                Err(_) => CatalogProtocolTransport {
                                    id: *transport,
                                    valid: Some(false),
                                    name: catalog::transport_info(*transport).map(|info| info.name),
                                    description: None,
                                    params: Vec::new(),
                                },
                            }
                        } else {
                            CatalogProtocolTransport {
                                id: *transport,
                                valid: Some(false),
                                name: catalog::transport_info(*transport).map(|info| info.name),
                                description: None,
                                params: Vec::new(),
                            }
                        }
                    })
                    .collect(),
            },
            None => CatalogProtocol {
                id,
                valid: Some(false),
                name: None,
                description: None,
                transports: Vec::new(),
            },
        })
        .collect();
    ProtocolsCatalogResult {
        transports,
        protocols,
    }
}

fn api_param_def(mut param: ParamDef) -> ParamDef {
    if param.kind == hodeco_contract::domain::ParamType::Duration {
        param.default = param.default.and_then(|value| duration_json(&value));
        param.min = param.min.and_then(|value| duration_json(&value));
        param.max = param.max.and_then(|value| duration_json(&value));
    } else if param.kind == hodeco_contract::domain::ParamType::Size {
        param.default = param.default.and_then(|value| size_json(&value));
        param.min = param.min.and_then(|value| size_json(&value));
        param.max = param.max.and_then(|value| size_json(&value));
    }
    param
}

fn normalize_service_overrides(
    protocol: hodeco_contract::catalog::ProtocolId,
    transport: hodeco_contract::catalog::TransportId,
    values: ParamValues,
) -> Result<ParamValues, ServiceError> {
    let effective = catalog::validate_service(protocol, transport, &values)?;
    Ok(values
        .keys()
        .filter_map(|name| {
            effective
                .get(name)
                .cloned()
                .map(|value| (name.clone(), value))
        })
        .collect())
}

fn api_service_params(
    protocol: hodeco_contract::catalog::ProtocolId,
    transport: hodeco_contract::catalog::TransportId,
    params: &ParamValues,
) -> BTreeMap<String, Value> {
    let definitions = catalog::protocol_transport_params(protocol, transport).unwrap_or_default();
    params
        .iter()
        .map(|(name, value)| {
            let value = match definitions
                .iter()
                .find(|definition| &definition.name == name)
                .map(|definition| definition.kind)
            {
                Some(hodeco_contract::domain::ParamType::Duration) => {
                    duration_json(value).unwrap_or_else(|| value.clone())
                }
                Some(hodeco_contract::domain::ParamType::Size) => {
                    size_json(value).unwrap_or_else(|| value.clone())
                }
                _ => value.clone(),
            };
            (name.clone(), value)
        })
        .collect()
}

fn duration_json(value: &Value) -> Option<Value> {
    if let Some(millis) = value.as_u64() {
        return Some(json!(millis));
    }
    value
        .as_str()
        .and_then(|text| text.parse::<hodeco_contract::utils::HumanDuration>().ok())
        .map(|duration| json!(duration.as_millis()))
}

fn size_json(value: &Value) -> Option<Value> {
    if let Some(bytes) = value.as_u64() {
        return Some(json!(bytes));
    }
    value
        .as_str()
        .and_then(|text| text.parse::<hodeco_contract::utils::Size>().ok())
        .map(|size| json!(size.as_bytes()))
}

// ---------------------------------------------------------------------------
// Service tables and definitions
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ServiceTable {
    services: Vec<ServiceKey>,
    index: HashMap<ServiceKey, usize>,
}

impl ServiceTable {
    fn insert(&mut self, state: &AppState, reference: &ServiceRef) -> Result<usize, ApiError> {
        let key = match reference {
            ServiceRef::Key {
                protocol,
                transport,
                entry,
            } => ServiceKey {
                protocol: *protocol,
                transport: *transport,
                entry: entry.clone(),
            },
            ServiceRef::Alias { .. } => match state.registry.resolve(reference) {
                Ok(key) => key,
                Err(_) => unresolved_alias_key(reference),
            },
        };
        if let Some(index) = self.index.get(&key) {
            return Ok(*index);
        }
        let index = self.services.len();
        self.services.push(key.clone());
        self.index.insert(key, index);
        Ok(index)
    }
}

/// Preserves an unresolved alias in response service tables using a synthetic
/// key with a zero protocol/transport and the alias as the entry. Definitions
/// (`states.get`, `tasks.get`) keep the original alias reference so it can be
/// fixed later.
fn unresolved_alias_key(reference: &ServiceRef) -> ServiceKey {
    let entry = match reference {
        ServiceRef::Alias { alias } => alias.clone(),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => {
            return ServiceKey {
                protocol: *protocol,
                transport: *transport,
                entry: entry.clone(),
            };
        }
    };
    ServiceKey {
        protocol: 0,
        transport: 0,
        entry,
    }
}

fn canonical_service_ref(state: &AppState, reference: &ServiceRef) -> Result<ServiceRef, ApiError> {
    match reference {
        ServiceRef::Key { .. } => Ok(reference.clone()),
        ServiceRef::Alias { .. } => Ok(match state.registry.resolve(reference) {
            Ok(key) => ServiceRef::from(key),
            Err(_) => reference.clone(),
        }),
    }
}

fn state_api_definition(
    state: &AppState,
    definition: &StateDefinition,
) -> Result<ApiStateDefinition, ApiError> {
    let mut definition = definition.clone();
    for target in &mut definition.targets {
        target.service = canonical_service_ref(state, &target.service)?;
    }
    Ok(ApiStateDefinition::from(&definition))
}

fn task_api_definition(
    state: &AppState,
    definition: &TaskDefinition,
) -> Result<ApiTaskDefinition, ApiError> {
    let mut definition = definition.clone();
    resolve_task_services(state, &mut definition)?;
    Ok(ApiTaskDefinition::from(&definition))
}

fn resolve_task_services(state: &AppState, task: &mut TaskDefinition) -> Result<(), ApiError> {
    for trigger in &mut task.triggers {
        if let hodeco_contract::domain::TaskTrigger::Message(trigger) = trigger {
            for service in &mut trigger.services {
                *service = canonical_service_ref(state, service)?;
            }
        }
    }
    for action in &mut task.actions {
        if let hodeco_contract::domain::ActionKind::Message(action) = &mut action.kind {
            action.message.service = canonical_service_ref(state, &action.message.service)?;
        }
    }
    Ok(())
}

fn resolve_run_services(
    state: &AppState,
    mut run: hodeco_contract::domain::TaskRun,
) -> Result<hodeco_contract::domain::TaskRun, ApiError> {
    if let hodeco_contract::domain::RunTrigger::Message(trigger) = &mut run.trigger {
        trigger.service = canonical_service_ref(state, &trigger.service)?;
    }
    for action in &mut run.actions {
        if let Some(message) = &mut action.message {
            message.service = canonical_service_ref(state, &message.service)?;
        }
    }
    Ok(run)
}

fn state_list_row(
    state: &AppState,
    definition: &StateDefinition,
    table: &mut ServiceTable,
) -> Result<StateListRow, ApiError> {
    let mut targets = Vec::with_capacity(definition.targets.len());
    for target in &definition.targets {
        targets.push(StateTargetListRow {
            id: target.id.clone(),
            name: target.name.clone(),
            service: table.insert(state, &target.service)?,
            addresses: target.addresses.clone(),
            interval: target
                .interval
                .map(hodeco_contract::utils::HumanDuration::as_millis),
            deprioritize_on_update: target.deprioritize_on_update,
            probes: target.probes.clone(),
        });
    }
    Ok(StateListRow {
        id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        enabled: definition.enabled,
        history: StateHistoryDefinition {
            max_bytes: definition.history.max_size.as_bytes(),
            max_rows: definition.history.max_rows,
        },
        targets,
    })
}

fn task_list_row(
    state: &AppState,
    definition: &TaskDefinition,
    table: &mut ServiceTable,
) -> Result<TaskListRow, ApiError> {
    let mut triggers = Vec::with_capacity(definition.triggers.len());
    for trigger in &definition.triggers {
        triggers.push(match trigger {
            hodeco_contract::domain::TaskTrigger::Message(trigger) => {
                let mut services = Vec::with_capacity(trigger.services.len());
                for service in &trigger.services {
                    services.push(table.insert(state, service)?);
                }
                TaskTriggerListRow::Message(MessageTriggerListRow {
                    id: trigger.id.clone(),
                    when: trigger.when,
                    states: trigger.states.clone(),
                    directions: trigger.directions.clone(),
                    protocols: trigger
                        .protocols
                        .iter()
                        .filter_map(|name| hodeco_contract::catalog::protocol_id(name))
                        .collect(),
                    transports: trigger
                        .transports
                        .iter()
                        .filter_map(|name| hodeco_contract::catalog::transport_id(name))
                        .collect(),
                    services,
                    payload: trigger.payload.clone(),
                })
            }
            hodeco_contract::domain::TaskTrigger::Schedule(trigger) => {
                TaskTriggerListRow::Schedule(trigger.clone())
            }
            hodeco_contract::domain::TaskTrigger::Http(trigger) => {
                TaskTriggerListRow::Http(trigger.clone())
            }
            hodeco_contract::domain::TaskTrigger::Thing(trigger) => {
                TaskTriggerListRow::Thing(trigger.into())
            }
        });
    }
    let mut actions = Vec::with_capacity(definition.actions.len());
    for action in &definition.actions {
        let mut row = TaskActionListRow {
            id: action.id.clone(),
            command: None,
            args: Vec::new(),
            output: hodeco_contract::domain::OutputMode::Ignore,
            message: None,
            delay: None,
            jitter: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
        };
        match &action.kind {
            hodeco_contract::domain::ActionKind::Command(command) => {
                row.command = Some(command.command.clone());
                row.args = command.args.clone();
                row.output = command.output;
            }
            hodeco_contract::domain::ActionKind::Message(message) => {
                row.message = Some(MessageActionListRow {
                    service: table.insert(state, &message.message.service)?,
                    payload: message.message.payload.clone(),
                    ttl: message
                        .message
                        .ttl
                        .map(hodeco_contract::utils::HumanDuration::as_millis),
                });
            }
            hodeco_contract::domain::ActionKind::Delay(delay) => {
                row.delay = Some(delay.delay.as_millis());
                row.jitter = delay
                    .jitter
                    .map(hodeco_contract::utils::HumanDuration::as_millis);
            }
            hodeco_contract::domain::ActionKind::TaskEnabled(task) => {
                row.task_enabled = Some(task.clone());
            }
            hodeco_contract::domain::ActionKind::ThingWrite(writes) => {
                row.thing_write = Some(writes.clone());
            }
            hodeco_contract::domain::ActionKind::ThingInvoke(action) => {
                row.thing_invoke = Some(action.clone());
            }
        }
        actions.push(row);
    }
    Ok(TaskListRow {
        id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        labels: definition.labels.clone(),
        enabled: definition.enabled,
        fail_fast: definition.fail_fast,
        run_timeout: definition.run_timeout.as_millis(),
        max_runs_per_minute: definition.max_runs_per_minute,
        history: hodeco_contract::api::models::TaskHistoryDefinition {
            max_bytes: definition.history.max_size.as_bytes(),
            max_rows: definition.history.max_rows,
        },
        triggers,
        actions,
        next: definition.next.clone(),
    })
}

fn message_rows(
    state: &AppState,
    messages: &[Message],
) -> Result<(Vec<ServiceKey>, Vec<MessageRow>), ApiError> {
    let mut table = ServiceTable::default();
    let mut rows = Vec::with_capacity(messages.len());
    for message in messages {
        let index = table.insert(state, &message.service)?;
        rows.push(MessageRow {
            id: message.id,
            time: message.time,
            service: index,
            state: message.state,
            payload: message.payload.clone(),
        });
    }
    Ok((table.services, rows))
}

fn task_status_row(info: TaskInfo) -> TaskStatusRow {
    TaskStatusRow {
        id: info.task.id,
        valid: None,
        running: info.running,
        running_run_id: info.running_run_id,
        last_run: info.last_run,
        next: info.next,
        suppressed_runs: info.suppressed_runs,
        last_suppressed_reason: info.last_suppressed_reason,
    }
}

// ---------------------------------------------------------------------------
// State tables
// ---------------------------------------------------------------------------

/// Public state collector IDs: user collectors and valid thing collectors
/// (`things/<thing-id>`).
fn state_collector_ids(state: &AppState) -> BTreeSet<String> {
    let snapshot = state.automation.snapshot();
    let mut ids: BTreeSet<String> = snapshot.states.keys().cloned().collect();
    ids.extend(
        snapshot
            .things
            .keys()
            .map(|thing_id| crate::things::collector_id(thing_id)),
    );
    ids
}

struct StateTableBuilder {
    state_index: HashMap<String, usize>,
    states: Vec<StateRow>,
    service_table: ServiceTable,
    probe_index: HashMap<(String, String, String), usize>,
    probes: Vec<ProbeRow>,
}

impl StateTableBuilder {
    fn new(requested: &[String], known: &BTreeSet<String>) -> Self {
        let mut builder = Self {
            state_index: HashMap::new(),
            states: Vec::new(),
            service_table: ServiceTable::default(),
            probe_index: HashMap::new(),
            probes: Vec::new(),
        };
        for id in requested {
            builder.state(id, known.contains(id));
        }
        builder
    }

    fn state(&mut self, id: &str, known: bool) -> usize {
        if let Some(index) = self.state_index.get(id) {
            if known && let Some(row) = self.states.get_mut(*index) {
                row.valid = None;
            }
            return *index;
        }
        let index = self.states.len();
        self.state_index.insert(id.to_string(), index);
        self.states.push(StateRow {
            id: id.to_string(),
            valid: (!known).then_some(false),
        });
        index
    }

    fn probe(
        &mut self,
        state: &AppState,
        state_id: &str,
        target_id: &str,
        probe_id: &str,
        service: &ServiceRef,
    ) -> Result<usize, ApiError> {
        let key = (
            state_id.to_string(),
            target_id.to_string(),
            probe_id.to_string(),
        );
        if let Some(index) = self.probe_index.get(&key) {
            return Ok(*index);
        }
        let state_index = self.state(state_id, true);
        let service_index = self.service_table.insert(state, service)?;
        let index = self.probes.len();
        self.probe_index.insert(key, index);
        self.probes.push(ProbeRow {
            state: state_index,
            target_id: target_id.to_string(),
            service: service_index,
            probe_id: probe_id.to_string(),
        });
        Ok(index)
    }

    fn finish(self) -> (Vec<StateRow>, Vec<ServiceKey>, Vec<ProbeRow>) {
        (self.states, self.service_table.services, self.probes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_service_errors_to_api_codes() {
        assert_eq!(
            service_error(ServiceError::NotFound).code,
            ErrorCode::ServiceNotFound
        );
        assert_eq!(
            service_error(ServiceError::AliasConflict).code,
            ErrorCode::ServiceAliasConflict
        );
        assert_eq!(
            service_error(ServiceError::UnknownProtocol(999)).code,
            ErrorCode::UnknownProtocol
        );
        assert_eq!(
            service_error(ServiceError::DiscoveryBusy).code,
            ErrorCode::DiscoveryBusy
        );
    }

    #[test]
    fn adds_service_details_to_not_found_errors() {
        let error = service_ref_error(
            ServiceError::NotFound,
            &ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
        );
        assert_eq!(error.details, Some(serde_json::json!({"alias": "ZW"})));
    }

    fn task_action() -> ApiTaskActionDefinition {
        ApiTaskActionDefinition {
            id: "a".to_string(),
            command: None,
            args: Vec::new(),
            output: hodeco_contract::domain::OutputMode::Ignore,
            message: None,
            delay: None,
            jitter: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
        }
    }

    #[test]
    fn validates_flattened_task_action_kinds() {
        let mut task = ApiTaskDefinition::default();

        task.actions.push(task_action());
        assert!(validate_task_actions(&task).is_err());

        let mut action = task_action();
        action.command = Some("meter".to_string());
        action.message = Some(hodeco_contract::api::models::MessageActionDefinition {
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            payload: hodeco_contract::utils::Base64Bytes::default(),
            ttl: None,
        });
        task.actions = vec![action];
        assert!(validate_task_actions(&task).is_err());

        let mut action = task_action();
        action.args = vec!["--json".to_string()];
        task.actions = vec![action];
        assert!(validate_task_actions(&task).is_err());

        let mut action = task_action();
        action.jitter = Some(10);
        task.actions = vec![action];
        assert!(validate_task_actions(&task).is_err());

        let mut action = task_action();
        action.delay = Some(1_000);
        action.jitter = Some(100);
        task.actions = vec![action];
        assert!(validate_task_actions(&task).is_ok());
    }

    #[test]
    fn encodes_replies_with_optional_payload_and_escaped_envelope_fields() {
        let empty = Reply {
            id: "a\"b".to_string(),
            query: "server.info".to_string(),
            result: Ok(Box::new(Empty::default())),
            restart: false,
        };
        let value: Value = serde_json::from_slice(&encode_reply(&empty).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"i": "a\"b", "q": "server.info"}));

        let result = Reply {
            id: "1".to_string(),
            query: "server.info".to_string(),
            result: Ok(Box::new(serde_json::json!({"ok": true}))),
            restart: false,
        };
        let value: Value = serde_json::from_slice(&encode_reply(&result).unwrap()).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"i": "1", "q": "server.info", "p": {"ok": true}})
        );
    }
}
