//! Thing and network API DTOs.

use crate::api::error::ApiError;
use crate::catalog::ProtocolId;
use crate::domain::{
    BindingState, CodecDef, CodecOp, MessageOrder, MessageState, ServiceKey, ServiceState,
    StateSource, ThingHistoryConfig, ThingMetadata, ThingState, UnitDef, ValueSchema,
};
use crate::utils::{Size, is_false};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Networks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NetworksListResult {
    pub services: Vec<ServiceKey>,
    pub networks: Vec<NetworkRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NetworkRow {
    pub id: String,
    /// Index into the response `services` table.
    pub service: usize,
    pub state: ServiceState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NetworksGetParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NetworksGetResult {
    pub id: String,
    pub service: ServiceKey,
    pub state: ServiceState,
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProtocolCodecs {
    pub protocol: ProtocolId,
    pub codecs: Vec<CodecDef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsCatalogResult {
    pub units: BTreeMap<String, UnitDef>,
    pub protocols: Vec<ProtocolCodecs>,
}

// ---------------------------------------------------------------------------
// Thing definitions (input and output)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingHistoryDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u32>,
}

impl ThingHistoryDefinition {
    pub fn to_domain(&self) -> ThingHistoryConfig {
        let default = ThingHistoryConfig::default();
        ThingHistoryConfig {
            max_size: self
                .max_bytes
                .map(Size::from_bytes)
                .unwrap_or(default.max_size),
            max_rows: self.max_rows.unwrap_or(default.max_rows),
        }
    }

    pub fn from_domain(history: &ThingHistoryConfig) -> Self {
        Self {
            max_bytes: Some(history.max_size.as_bytes()),
            max_rows: Some(history.max_rows),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingBindingDefinition {
    pub network: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eui64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub history: bool,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingActionDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingEventDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingDefinition {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "ThingMetadata::is_empty")]
    pub metadata: ThingMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<ThingHistoryDefinition>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, ThingBindingDefinition>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ThingPropertyDefinition>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, ThingActionDefinition>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, ThingEventDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_order: Vec<String>,
}

// ---- input conversions -----------------------------------------------------

impl ThingDefinition {
    pub fn ordered_property_keys(&self) -> Vec<String> {
        crate::domain::thing::ordered_keys(&self.property_order, self.properties.keys())
    }

    pub fn ordered_action_keys(&self) -> Vec<String> {
        crate::domain::thing::ordered_keys(&self.action_order, self.actions.keys())
    }

    pub fn ordered_event_keys(&self) -> Vec<String> {
        crate::domain::thing::ordered_keys(&self.event_order, self.events.keys())
    }

    pub fn into_domain(self) -> crate::domain::ThingDefinition {
        crate::domain::ThingDefinition {
            id: self.id,
            title: self.title,
            description: self.description,
            location: self.location,
            scopes: self.scopes,
            metadata: self.metadata,
            history: self.history.map(|h| h.to_domain()),
            bindings: self
                .bindings
                .into_iter()
                .map(|(name, b)| {
                    (
                        name,
                        crate::domain::ThingBinding {
                            network: b.network,
                            node: b.node,
                            eui64: b.eui64,
                            endpoint: b.endpoint,
                        },
                    )
                })
                .collect(),
            properties: self
                .properties
                .into_iter()
                .map(|(name, p)| {
                    (
                        name,
                        crate::domain::ThingPropertyDef {
                            title: p.title,
                            description: p.description,
                            poll: p.poll.map(crate::utils::HumanDuration::from_millis),
                            history: p.history,
                            binding: p.binding,
                            codec: p.codec,
                            params: p.params,
                        },
                    )
                })
                .collect(),
            actions: self
                .actions
                .into_iter()
                .map(|(name, a)| {
                    (
                        name,
                        crate::domain::ThingActionDef {
                            title: a.title,
                            description: a.description,
                            binding: a.binding,
                            codec: a.codec,
                            params: a.params,
                        },
                    )
                })
                .collect(),
            events: self
                .events
                .into_iter()
                .map(|(name, e)| {
                    (
                        name,
                        crate::domain::ThingEventDef {
                            title: e.title,
                            description: e.description,
                            binding: e.binding,
                            codec: e.codec,
                            params: e.params,
                        },
                    )
                })
                .collect(),
            property_order: self.property_order,
            action_order: self.action_order,
            event_order: self.event_order,
        }
    }
}

// ---- compiled output -------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub history: bool,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    pub schema: ValueSchema,
    pub ops: Vec<CodecOp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingActionInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ValueSchema>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingEventInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ValueSchema>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingInfo {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "ThingMetadata::is_empty")]
    pub metadata: ThingMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<ThingHistoryDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, ThingBindingDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ThingPropertyInfo>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, ThingActionInfo>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, ThingEventInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct InvalidThingInfo {
    pub id: String,
    pub valid: bool,
    pub errors: Vec<String>,
    pub definition: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum ThingGetResult {
    Valid(ThingInfo),
    Invalid(InvalidThingInfo),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsGetParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsRemoveParams {
    pub id: String,
}

// ---------------------------------------------------------------------------
// things.list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsListParams {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingSummary {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "ThingMetadata::is_empty")]
    pub metadata: ThingMetadata,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct InvalidThingRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub valid: bool,
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ThingListRow {
    Valid(ThingSummary),
    Invalid(InvalidThingRow),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsListResult {
    pub things: Vec<ThingListRow>,
}

// ---------------------------------------------------------------------------
// things.status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsStatusParams {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thing_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingBindingStatusRow {
    pub name: String,
    pub network: String,
    pub protocol: ProtocolId,
    /// Index into the response `services` table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<usize>,
    pub state: BindingState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyStatusRow {
    pub name: String,
    pub binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingStatusRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThingState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<ThingBindingStatusRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<ThingPropertyStatusRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsStatusResult {
    pub services: Vec<ServiceKey>,
    pub things: Vec<ThingStatusRow>,
}

// ---------------------------------------------------------------------------
// things.latest
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsLatestParams {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thing_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<StateSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingLatestValue {
    pub value: Value,
    pub time: DateTime<Utc>,
    pub source: StateSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingLatestRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ThingLatestValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsLatestResult {
    pub things: Vec<ThingLatestRow>,
}

// ---------------------------------------------------------------------------
// things.poll
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsPollParams {
    pub id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPollRow {
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<ApiError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsPollResult {
    pub rows: Vec<ThingPollRow>,
}

// ---------------------------------------------------------------------------
// things.write / writeMany / invoke
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsWriteParams {
    pub id: String,
    pub property: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsWriteResult {
    pub id: String,
    pub property: String,
    pub value: Value,
    pub message_id: Uuid,
    pub time: DateTime<Utc>,
    pub state: MessageState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingWriteEntry {
    pub id: String,
    pub property: String,
    pub value: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsWriteManyParams {
    pub writes: Vec<ThingWriteEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingWriteBatch {
    pub network: String,
    pub protocol: ProtocolId,
    pub mode: u8,
    pub count: u32,
    pub message_id: Uuid,
    pub time: DateTime<Utc>,
    pub state: MessageState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingWriteResultRow {
    pub id: String,
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<ApiError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsWriteManyResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<ThingWriteBatch>,
    pub results: Vec<ThingWriteResultRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsInvokeParams {
    pub id: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsInvokeResult {
    pub id: String,
    pub action: String,
    pub message_id: Uuid,
    pub time: DateTime<Utc>,
    pub state: MessageState,
}

// ---------------------------------------------------------------------------
// things.log / purgeLog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsLogParams {
    pub id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<StateSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<MessageOrder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingLogRecord {
    pub id: Uuid,
    pub time: DateTime<Utc>,
    pub thing: String,
    pub property: String,
    pub value: Value,
    pub source: StateSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsLogResult {
    pub total: u64,
    pub records: Vec<ThingLogRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingsPurgeLogParams {
    pub id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thing_input_round_trips() {
        let mut definition = ThingDefinition {
            id: "hallway-dimmer".into(),
            title: "Hallway dimmer".into(),
            location: Some("Hallway".into()),
            scopes: vec!["home".into(), "lighting".into()],
            history: Some(ThingHistoryDefinition {
                max_bytes: Some(100 * 1024 * 1024),
                max_rows: Some(500_000),
            }),
            ..ThingDefinition::default()
        };
        definition.bindings.insert(
            "main".into(),
            ThingBindingDefinition {
                network: "ZW".into(),
                node: Some(3),
                eui64: None,
                endpoint: None,
            },
        );
        definition.properties.insert(
            "level".into(),
            ThingPropertyDefinition {
                title: Some("Level".into()),
                description: None,
                poll: Some(30_000),
                history: false,
                binding: "main".into(),
                codec: "multilevelSwitch".into(),
                params: BTreeMap::new(),
            },
        );
        let json = serde_json::to_string(&definition).unwrap();
        let parsed: ThingDefinition = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, definition);
    }
}
