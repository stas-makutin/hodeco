//! Compact response rows and response-local tables.
//!
//! Large list responses use short keys and index into tables that are shared by
//! the whole response. Single-object responses use the inline compact form
//! instead (for example [`crate::domain::Message`]).

use crate::domain::{
    MessageDirection, MessageOrder, MessageState, RunOutcome, StateSource, TriggerType,
};
use crate::utils::{Base64Bytes, is_false, is_zero_u64};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageRow {
    #[serde(rename = "i")]
    pub id: Uuid,
    #[serde(rename = "t")]
    pub time: DateTime<Utc>,
    /// Index into the response `services` table.
    #[serde(rename = "f")]
    pub service: usize,
    #[serde(rename = "s")]
    pub state: MessageState,
    #[serde(rename = "p")]
    pub payload: Base64Bytes,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct InvalidFilters {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

impl InvalidFilters {
    pub fn is_empty(&self) -> bool {
        self.target_ids.is_empty() && self.probe_ids.is_empty() && self.devices.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProbeRow {
    /// Index into the response `states` table.
    pub state: usize,
    pub target_id: String,
    /// Index into the response `services` table.
    pub service: usize,
    pub probe_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateLogRow {
    #[serde(rename = "i")]
    pub id: Uuid,
    #[serde(rename = "t")]
    pub time: DateTime<Utc>,
    /// Index into the response `probes` table.
    #[serde(rename = "p")]
    pub probe: usize,
    #[serde(rename = "d")]
    pub device: String,
    #[serde(rename = "s")]
    pub source: StateSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "m")]
    pub message_id: Option<Uuid>,
    #[serde(rename = "b")]
    pub payload: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateLatestPointRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// Index into the response `probes` table.
    pub probe: usize,
    pub device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<StateSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Base64Bytes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateStatusRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    pub probes: u32,
    pub error_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerRow {
    /// Index into the response `triggers` table.
    #[serde(rename = "ti")]
    pub trigger: usize,
    pub id: String,
    #[serde(rename = "type")]
    pub kind: TriggerType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRow {
    #[serde(rename = "i")]
    pub id: Uuid,
    #[serde(rename = "t")]
    pub time: DateTime<Utc>,
    #[serde(rename = "s")]
    pub started_at: DateTime<Utc>,
    #[serde(rename = "e")]
    pub finished_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "d")]
    pub delayed_until: Option<DateTime<Utc>>,
    /// Index into the response `tasks` table.
    #[serde(rename = "ti")]
    pub task: usize,
    /// Index into the response `triggers` table.
    #[serde(rename = "tg")]
    pub trigger: usize,
    #[serde(rename = "o")]
    pub outcome: RunOutcome,
    #[serde(rename = "a")]
    pub action_count: u32,
    #[serde(rename = "n")]
    pub next_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "x")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskStatusRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_run_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<crate::domain::RunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<crate::domain::NextFire>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub suppressed_runs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_suppressed_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScheduleStatusRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<crate::domain::ScheduleOccurrence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CommandStatusRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScheduleDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<crate::domain::Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_timezone: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "is_default_message_order")]
    pub order: MessageOrder,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<MessageState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directions: Vec<MessageDirection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<crate::catalog::ProtocolId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transports: Vec<crate::catalog::TransportId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<crate::domain::ServiceRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<crate::domain::PayloadExpr>,
}

pub(crate) fn is_default_message_order(order: &MessageOrder) -> bool {
    *order == MessageOrder::default()
}
