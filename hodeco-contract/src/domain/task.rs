//! Tasks, triggers, actions, next rules, and run history DTOs.
//!
//! The same types are used by the YAML catalogs, the JSON API, and the
//! UI. Optional fields are omitted on the wire so the shapes stay compact.

use crate::domain::{MessageDirection, MessageState, PayloadExpr, ServiceRef, StateSource};
use crate::utils::{Base64Bytes, HumanDuration, Size, is_false, is_zero_u64};
use chrono::{DateTime, Utc};
use serde::de;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use uuid::Uuid;

pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub const DEFAULT_MAX_RUNS_PER_MINUTE: u32 = 60;
pub const DEFAULT_HISTORY_SIZE: u64 = 100 * 1024;
/// History is opt-in. Zero rows keeps completed runs out of the history file
/// until a task explicitly enables history.
pub const DEFAULT_HISTORY_ROWS: u32 = 0;

/// Upper bound for a task's delay action and its jitter.
pub const MAX_ACTION_DELAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Maximum number of labels a task may carry.
pub const MAX_TASK_LABELS: usize = 32;
/// Maximum length of a single task label, in characters.
pub const MAX_TASK_LABEL_LEN: usize = 32;

pub fn default_run_timeout() -> HumanDuration {
    HumanDuration::from_std(DEFAULT_RUN_TIMEOUT)
}

pub fn default_max_runs_per_minute() -> u32 {
    DEFAULT_MAX_RUNS_PER_MINUTE
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskHistoryConfig {
    pub max_size: Size,
    pub max_rows: u32,
}

impl Default for TaskHistoryConfig {
    fn default() -> Self {
        Self {
            max_size: Size::from_bytes(DEFAULT_HISTORY_SIZE),
            max_rows: DEFAULT_HISTORY_ROWS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub enabled: bool,
    pub fail_fast: bool,
    pub run_timeout: HumanDuration,
    pub max_runs_per_minute: u32,
    pub history: TaskHistoryConfig,
    pub triggers: Vec<TaskTrigger>,
    pub actions: Vec<TaskAction>,
    pub next: Vec<NextRule>,
}

impl Default for TaskDefinition {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            labels: Vec::new(),
            enabled: true,
            fail_fast: true,
            run_timeout: default_run_timeout(),
            max_runs_per_minute: default_max_runs_per_minute(),
            history: TaskHistoryConfig::default(),
            triggers: Vec::new(),
            actions: Vec::new(),
            next: Vec::new(),
        }
    }
}

impl TaskDefinition {
    /// Trims and sorts labels in place. Callers should validate afterwards so
    /// empty labels are rejected rather than silently dropped.
    pub fn normalize_labels(&mut self) {
        for label in &mut self.labels {
            *label = label.trim().to_string();
        }
        self.labels.sort_by_key(|label| label.to_lowercase());
    }

    pub fn trigger(&self, id: &str) -> Option<&TaskTrigger> {
        self.triggers.iter().find(|trigger| trigger.id() == id)
    }

    pub fn http_trigger(&self) -> Option<&HttpTrigger> {
        self.triggers.iter().find_map(|trigger| match trigger {
            TaskTrigger::Http(trigger) => Some(trigger),
            _ => None,
        })
    }

    pub fn schedule_triggers(&self) -> impl Iterator<Item = &ScheduleTrigger> {
        self.triggers.iter().filter_map(|trigger| match trigger {
            TaskTrigger::Schedule(trigger) => Some(trigger),
            _ => None,
        })
    }

    pub fn message_triggers(&self) -> impl Iterator<Item = &MessageTrigger> {
        self.triggers.iter().filter_map(|trigger| match trigger {
            TaskTrigger::Message(trigger) => Some(trigger),
            _ => None,
        })
    }

    /// True when an action or a next rule references the command catalog ID.
    pub fn uses_command(&self, command_id: &str) -> bool {
        self.actions.iter().any(|action| {
            matches!(
                &action.kind,
                ActionKind::Command(command) if command.command == command_id
            )
        }) || self
            .next
            .iter()
            .any(|rule| rule.command.as_deref() == Some(command_id))
    }
}

/// Validates task labels after [`TaskDefinition::normalize_labels`] has run.
///
/// Labels are a case-insensitive set within a task. They are shared across
/// tasks, so there is no global uniqueness rule.
pub fn validate_task_labels(labels: &[String]) -> Result<(), String> {
    if labels.len() > MAX_TASK_LABELS {
        return Err(format!("a task can have at most {MAX_TASK_LABELS} labels"));
    }
    let mut seen = BTreeSet::new();
    for (index, label) in labels.iter().enumerate() {
        let label = label.trim();
        if label.is_empty() {
            return Err(format!("label {} must not be empty", index + 1));
        }
        if label.chars().count() > MAX_TASK_LABEL_LEN {
            return Err(format!(
                "label '{label}' must be at most {MAX_TASK_LABEL_LEN} characters"
            ));
        }
        if label.chars().any(char::is_control) {
            return Err(format!(
                "label '{label}' must not contain control characters"
            ));
        }
        if !seen.insert(label.to_lowercase()) {
            return Err(format!(
                "duplicate label '{label}' (labels are case-insensitive)"
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Triggers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum TriggerType {
    Message = 0,
    Schedule = 1,
    Http = 2,
    Manual = 3,
    Task = 4,
    Thing = 5,
}

impl From<TriggerType> for u8 {
    fn from(kind: TriggerType) -> Self {
        kind as Self
    }
}

impl TryFrom<u8> for TriggerType {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Message),
            1 => Ok(Self::Schedule),
            2 => Ok(Self::Http),
            3 => Ok(Self::Manual),
            4 => Ok(Self::Task),
            5 => Ok(Self::Thing),
            other => Err(format!("invalid trigger type code {other}")),
        }
    }
}

impl TriggerType {
    pub const ALL: [Self; 6] = [
        Self::Message,
        Self::Schedule,
        Self::Http,
        Self::Manual,
        Self::Task,
        Self::Thing,
    ];

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Message => "Message",
            Self::Schedule => "Schedule",
            Self::Http => "HTTP",
            Self::Manual => "Manual",
            Self::Task => "Task",
            Self::Thing => "Thing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TaskTrigger {
    Message(MessageTrigger),
    Schedule(ScheduleTrigger),
    Http(HttpTrigger),
    Thing(ThingTrigger),
}

impl TaskTrigger {
    pub fn id(&self) -> &str {
        match self {
            Self::Message(trigger) => &trigger.id,
            Self::Schedule(trigger) => &trigger.id,
            Self::Http(trigger) => &trigger.id,
            Self::Thing(trigger) => &trigger.id,
        }
    }

    pub const fn kind(&self) -> TriggerType {
        match self {
            Self::Message(_) => TriggerType::Message,
            Self::Schedule(_) => TriggerType::Schedule,
            Self::Http(_) => TriggerType::Http,
            Self::Thing(_) => TriggerType::Thing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThingTriggerMode {
    Enter,
    Match,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThingConditionOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingCondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub op: ThingConditionOp,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingTrigger {
    pub id: String,
    pub thing: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ThingCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ThingTriggerMode>,
    #[serde(default, rename = "for", skip_serializing_if = "Option::is_none")]
    pub for_duration: Option<HumanDuration>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageTriggerWhen {
    #[default]
    Settled,
    New,
    StateChanged,
}

impl MessageTriggerWhen {
    pub const ALL: [Self; 3] = [Self::Settled, Self::New, Self::StateChanged];

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Settled => "When settled",
            Self::New => "On registration",
            Self::StateChanged => "On every state change",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageTrigger {
    pub id: String,
    pub when: MessageTriggerWhen,
    pub states: Vec<MessageState>,
    pub directions: Vec<MessageDirection>,
    #[serde(deserialize_with = "deserialize_protocol_names")]
    pub protocols: Vec<String>,
    #[serde(deserialize_with = "deserialize_transport_names")]
    pub transports: Vec<String>,
    #[serde(serialize_with = "crate::domain::service::serialize_service_refs")]
    pub services: Vec<ServiceRef>,
    pub payload: Option<PayloadExpr>,
}

/// YAML accepts protocol/transport names or numeric IDs; the in-memory form
/// keeps the readable name so matching and write-back stay consistent.
fn deserialize_protocol_names<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_component_names(deserializer, true)
}

fn deserialize_transport_names<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_component_names(deserializer, false)
}

fn deserialize_component_names<'de, D>(
    deserializer: D,
    protocol: bool,
) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ComponentName {
        Name(String),
        Id(u16),
    }

    let values = Vec::<ComponentName>::deserialize(deserializer)?;
    Ok(values
        .into_iter()
        .map(|value| match value {
            ComponentName::Name(name) => name,
            ComponentName::Id(id) => {
                let name = if protocol {
                    crate::catalog::protocol_name(id)
                } else {
                    crate::catalog::transport_name(id)
                };
                name.map_or_else(|| id.to_string(), str::to_string)
            }
        })
        .collect())
}

impl Default for MessageTrigger {
    fn default() -> Self {
        Self {
            id: String::new(),
            when: MessageTriggerWhen::Settled,
            states: Vec::new(),
            directions: Vec::new(),
            protocols: Vec::new(),
            transports: Vec::new(),
            services: Vec::new(),
            payload: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScheduleTrigger {
    pub id: String,
    pub schedule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpTrigger {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<HttpMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

impl HttpTrigger {
    pub fn allows(&self, method: HttpMethod) -> bool {
        self.methods.is_empty() || self.methods.contains(&method)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    pub const ALL: [Self; 2] = [Self::Get, Self::Post];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }

    pub const fn code(self) -> HttpMethodCode {
        match self {
            Self::Get => HttpMethodCode::Get,
            Self::Post => HttpMethodCode::Post,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum HttpMethodCode {
    Get = 0,
    Post = 1,
}

impl From<HttpMethodCode> for u8 {
    fn from(method: HttpMethodCode) -> Self {
        method as Self
    }
}

impl TryFrom<u8> for HttpMethodCode {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Get),
            1 => Ok(Self::Post),
            other => Err(format!("invalid HTTP method code {other}")),
        }
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputMode {
    #[default]
    Ignore,
    Capture,
}

impl OutputMode {
    pub const ALL: [Self; 2] = [Self::Ignore, Self::Capture];

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ignore => "Ignore",
            Self::Capture => "Capture (up to 8 KiB per run)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CommandAction {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    pub output: OutputMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageAction {
    pub message: MessageActionPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageActionPayload {
    #[serde(serialize_with = "crate::domain::service::serialize_service_ref")]
    pub service: ServiceRef,
    pub payload: Base64Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<HumanDuration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DelayAction {
    pub delay: HumanDuration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<HumanDuration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskEnabledAction {
    pub task: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingWriteEntry {
    pub thing: String,
    pub property: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingInvokeAction {
    pub thing: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskAction {
    pub id: String,
    pub kind: ActionKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    Command(CommandAction),
    Message(MessageAction),
    Delay(DelayAction),
    TaskEnabled(TaskEnabledAction),
    ThingWrite(Vec<ThingWriteEntry>),
    ThingInvoke(ThingInvokeAction),
}

impl TaskAction {
    pub fn command(&self) -> Option<&CommandAction> {
        match &self.kind {
            ActionKind::Command(action) => Some(action),
            _ => None,
        }
    }
}

impl Serialize for TaskAction {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        match &self.kind {
            ActionKind::Command(action) => {
                map.serialize_entry("command", &action.command)?;
                if !action.args.is_empty() {
                    map.serialize_entry("args", &action.args)?;
                }
                map.serialize_entry("output", &action.output)?;
            }
            ActionKind::Message(action) => {
                map.serialize_entry("message", &action.message)?;
            }
            ActionKind::Delay(action) => {
                map.serialize_entry("delay", &action.delay)?;
                if let Some(jitter) = action.jitter {
                    map.serialize_entry("jitter", &jitter)?;
                }
            }
            ActionKind::TaskEnabled(action) => {
                map.serialize_entry("taskEnabled", action)?;
            }
            ActionKind::ThingWrite(writes) => {
                map.serialize_entry("thingWrite", writes)?;
            }
            ActionKind::ThingInvoke(action) => {
                map.serialize_entry("thingInvoke", action)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for TaskAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Repr {
            id: String,
            command: Option<String>,
            #[serde(default)]
            args: Vec<String>,
            #[serde(default)]
            output: OutputMode,
            message: Option<MessageActionPayload>,
            delay: Option<HumanDuration>,
            jitter: Option<HumanDuration>,
            task_enabled: Option<TaskEnabledAction>,
            thing_write: Option<Vec<ThingWriteEntry>>,
            thing_invoke: Option<ThingInvokeAction>,
        }

        let repr = Repr::deserialize(deserializer)?;
        let kinds = [
            repr.command.is_some(),
            repr.message.is_some(),
            repr.delay.is_some(),
            repr.task_enabled.is_some(),
            repr.thing_write.is_some(),
            repr.thing_invoke.is_some(),
        ];
        if kinds.iter().filter(|present| **present).count() != 1 {
            return Err(de::Error::custom(
                "an action must contain exactly one of 'command', 'message', 'delay', 'taskEnabled', 'thingWrite', or 'thingInvoke'",
            ));
        }
        if (!repr.args.is_empty() || repr.output != OutputMode::Ignore) && repr.command.is_none() {
            return Err(de::Error::custom(
                "'args' and 'output' require a command action",
            ));
        }
        if repr.jitter.is_some() && repr.delay.is_none() {
            return Err(de::Error::custom("'jitter' requires a delay action"));
        }
        if let Some(command) = repr.command {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::Command(CommandAction {
                    command,
                    args: repr.args,
                    output: repr.output,
                }),
            })
        } else if let Some(message) = repr.message {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::Message(MessageAction { message }),
            })
        } else if let Some(delay) = repr.delay {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::Delay(DelayAction {
                    delay,
                    jitter: repr.jitter,
                }),
            })
        } else if let Some(task_enabled) = repr.task_enabled {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::TaskEnabled(task_enabled),
            })
        } else if let Some(writes) = repr.thing_write {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::ThingWrite(writes),
            })
        } else if let Some(action) = repr.thing_invoke {
            Ok(Self {
                id: repr.id,
                kind: ActionKind::ThingInvoke(action),
            })
        } else {
            Err(de::Error::custom(
                "an action must contain exactly one of 'command', 'message', 'delay', 'taskEnabled', 'thingWrite', or 'thingInvoke'",
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Next rules
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NextCondition {
    #[serde(rename = "always")]
    Always,
    #[serde(rename = "allSucceeded")]
    AllSucceeded,
    #[serde(rename = "anyFailed")]
    AnyFailed,
    #[serde(rename = "allFailed")]
    AllFailed,
    #[serde(rename = "command-result")]
    CommandResult,
}

impl NextCondition {
    pub const ALL: [Self; 5] = [
        Self::Always,
        Self::AllSucceeded,
        Self::AnyFailed,
        Self::AllFailed,
        Self::CommandResult,
    ];

    pub const fn code(self) -> NextConditionCode {
        match self {
            Self::Always => NextConditionCode::Always,
            Self::AllSucceeded => NextConditionCode::AllSucceeded,
            Self::AnyFailed => NextConditionCode::AnyFailed,
            Self::AllFailed => NextConditionCode::AllFailed,
            Self::CommandResult => NextConditionCode::CommandResult,
        }
    }

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Always => "Always",
            Self::AllSucceeded => "All actions succeeded",
            Self::AnyFailed => "Any action failed",
            Self::AllFailed => "All actions failed",
            Self::CommandResult => "Command result",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum NextConditionCode {
    Always = 0,
    AllSucceeded = 1,
    AnyFailed = 2,
    AllFailed = 3,
    CommandResult = 4,
}

impl From<NextConditionCode> for u8 {
    fn from(condition: NextConditionCode) -> Self {
        condition as Self
    }
}

impl TryFrom<u8> for NextConditionCode {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Always),
            1 => Ok(Self::AllSucceeded),
            2 => Ok(Self::AnyFailed),
            3 => Ok(Self::AllFailed),
            4 => Ok(Self::CommandResult),
            other => Err(format!("invalid next condition code {other}")),
        }
    }
}

/// A single value or an array of values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl<T> OneOrMany<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        match self {
            Self::One(value) => std::slice::from_ref(value).iter(),
            Self::Many(values) => values.iter(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::One(_) => false,
            Self::Many(values) => values.is_empty(),
        }
    }

    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        }
    }
}

impl<T> From<Vec<T>> for OneOrMany<T> {
    fn from(values: Vec<T>) -> Self {
        Self::Many(values)
    }
}

impl<T> From<T> for OneOrMany<T> {
    fn from(value: T) -> Self {
        Self::One(value)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct NextRule {
    pub when: NextCondition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "OneOrMany::is_empty")]
    pub tasks: OneOrMany<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cases: BTreeMap<u8, OneOrMany<String>>,
}

impl Default for NextRule {
    fn default() -> Self {
        Self {
            when: NextCondition::Always,
            command: None,
            args: Vec::new(),
            tasks: OneOrMany::Many(Vec::new()),
            cases: BTreeMap::new(),
        }
    }
}

impl NextRule {
    pub fn targets(&self) -> Vec<&str> {
        self.tasks.iter().map(String::as_str).collect()
    }

    pub fn case_targets(&self, code: u8) -> Vec<&str> {
        self.cases
            .get(&code)
            .map(|targets| targets.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Runtime and history
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NextFire {
    pub at: DateTime<Utc>,
    pub trigger_id: String,
    pub trigger_type: TriggerType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskInfo {
    pub task: TaskDefinition,
    #[serde(default, skip_serializing_if = "is_false")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_run_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<RunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<NextFire>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub suppressed_runs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_suppressed_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TriggerRef {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: TriggerType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum RunOutcome {
    Succeeded = 0,
    Failed = 1,
    Cancelled = 2,
}

impl From<RunOutcome> for u8 {
    fn from(outcome: RunOutcome) -> Self {
        outcome as Self
    }
}

impl TryFrom<u8> for RunOutcome {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Succeeded),
            1 => Ok(Self::Failed),
            2 => Ok(Self::Cancelled),
            other => Err(format!("invalid run outcome code {other}")),
        }
    }
}

impl RunOutcome {
    pub const ALL: [Self; 3] = [Self::Succeeded, Self::Failed, Self::Cancelled];

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunSummary {
    pub id: Uuid,
    pub task_id: String,
    /// Monotonic history timestamp used for paging.
    pub time: DateTime<Utc>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delayed_until: Option<DateTime<Utc>>,
    pub finished_at: DateTime<Utc>,
    pub trigger: TriggerRef,
    pub outcome: RunOutcome,
    pub action_count: u32,
    pub next_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunChain {
    pub chain_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<Uuid>,
    pub depth: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunTrigger {
    Message(MessageRunTrigger),
    Schedule(ScheduleRunTrigger),
    Http(HttpRunTrigger),
    Manual(ManualRunTrigger),
    Task(TaskRunTrigger),
    ThingProperty(ThingPropertyRunTrigger),
    ThingEvent(ThingEventRunTrigger),
}

impl Serialize for RunTrigger {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", &u8::from(self.kind()))?;
        match self {
            Self::Message(value) => serialize_fields(&mut map, value)?,
            Self::Schedule(value) => serialize_fields(&mut map, value)?,
            Self::Http(value) => serialize_fields(&mut map, value)?,
            Self::Manual(value) => serialize_fields(&mut map, value)?,
            Self::Task(value) => serialize_fields(&mut map, value)?,
            Self::ThingProperty(value) => serialize_fields(&mut map, value)?,
            Self::ThingEvent(value) => serialize_fields(&mut map, value)?,
        }
        map.end()
    }
}

/// Flattens a trigger payload's object fields into the tagged trigger map.
fn serialize_fields<M>(map: &mut M, value: &impl Serialize) -> Result<(), M::Error>
where
    M: serde::ser::SerializeMap,
{
    let fields = serde_json::to_value(value).map_err(serde::ser::Error::custom)?;
    if let serde_json::Value::Object(fields) = fields {
        for (key, value) in fields {
            map.serialize_entry(&key, &value)?;
        }
    }
    Ok(())
}

impl<'de> Deserialize<'de> for RunTrigger {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| serde::de::Error::custom("run trigger must be an object"))?;
        let kind = object
            .remove("type")
            .ok_or_else(|| serde::de::Error::missing_field("type"))?;
        let kind: u8 = serde_json::from_value(kind).map_err(serde::de::Error::custom)?;
        match TriggerType::try_from(kind).map_err(serde::de::Error::custom)? {
            TriggerType::Message => serde_json::from_value(value)
                .map(Self::Message)
                .map_err(serde::de::Error::custom),
            TriggerType::Schedule => serde_json::from_value(value)
                .map(Self::Schedule)
                .map_err(serde::de::Error::custom),
            TriggerType::Http => serde_json::from_value(value)
                .map(Self::Http)
                .map_err(serde::de::Error::custom),
            TriggerType::Manual => serde_json::from_value(value)
                .map(Self::Manual)
                .map_err(serde::de::Error::custom),
            TriggerType::Task => serde_json::from_value(value)
                .map(Self::Task)
                .map_err(serde::de::Error::custom),
            TriggerType::Thing => {
                if value.get("property").is_some() {
                    serde_json::from_value(value)
                        .map(Self::ThingProperty)
                        .map_err(serde::de::Error::custom)
                } else {
                    serde_json::from_value(value)
                        .map(Self::ThingEvent)
                        .map_err(serde::de::Error::custom)
                }
            }
        }
    }
}

impl RunTrigger {
    pub fn id(&self) -> &str {
        match self {
            Self::Message(trigger) => &trigger.id,
            Self::Schedule(trigger) => &trigger.id,
            Self::Http(trigger) => &trigger.id,
            Self::Manual(trigger) => &trigger.id,
            Self::Task(trigger) => &trigger.id,
            Self::ThingProperty(trigger) => &trigger.id,
            Self::ThingEvent(trigger) => &trigger.id,
        }
    }

    pub const fn kind(&self) -> TriggerType {
        match self {
            Self::Message(_) => TriggerType::Message,
            Self::Schedule(_) => TriggerType::Schedule,
            Self::Http(_) => TriggerType::Http,
            Self::Manual(_) => TriggerType::Manual,
            Self::Task(_) => TriggerType::Task,
            Self::ThingProperty(_) | Self::ThingEvent(_) => TriggerType::Thing,
        }
    }

    pub fn payload(&self) -> Option<&Base64Bytes> {
        match self {
            Self::Message(trigger) => trigger.payload.as_ref(),
            Self::Http(trigger) => trigger.payload.as_ref(),
            Self::Manual(trigger) => trigger.payload.as_ref(),
            Self::Task(trigger) => trigger.payload.as_ref(),
            Self::Schedule(_) | Self::ThingProperty(_) | Self::ThingEvent(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageRunTrigger {
    pub id: String,
    #[serde(rename = "m")]
    pub message_id: Uuid,
    #[serde(rename = "at")]
    pub time: DateTime<Utc>,
    pub service: ServiceRef,
    #[serde(rename = "s")]
    pub state: MessageState,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Base64Bytes>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScheduleRunTrigger {
    pub id: String,
    #[serde(rename = "schedule")]
    pub schedule_id: String,
    #[serde(rename = "at")]
    pub occurrence_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpRunTrigger {
    pub id: String,
    pub method: HttpMethodCode,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Base64Bytes>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ManualRunTrigger {
    pub id: String,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Base64Bytes>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRunTrigger {
    pub id: String,
    pub rule: NextConditionCode,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Base64Bytes>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyRunTrigger {
    pub id: String,
    pub thing: String,
    pub property: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Value>,
    pub source: StateSource,
    pub time: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingEventRunTrigger {
    pub id: String,
    pub thing: String,
    pub event: String,
    pub data: Value,
    pub time: DateTime<Utc>,
    pub message_id: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum ActionOutcome {
    Succeeded = 0,
    Failed = 1,
}

impl From<ActionOutcome> for u8 {
    fn from(outcome: ActionOutcome) -> Self {
        outcome as Self
    }
}

impl TryFrom<u8> for ActionOutcome {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Succeeded),
            1 => Ok(Self::Failed),
            other => Err(format!("invalid action outcome code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunAction {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub status: ActionOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<RunCommandAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<RunMessageAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<RunDelayAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_enabled: Option<RunTaskEnabledAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_write: Option<RunThingWriteAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_invoke: Option<RunThingInvokeAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RunAction {
    pub fn succeeded(&self) -> bool {
        self.status == ActionOutcome::Succeeded
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunCommandAction {
    pub command_id: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Captured stdout bytes; may contain arbitrary non-UTF-8 data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<Base64Bytes>,
    #[serde(default)]
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunMessageAction {
    pub service: ServiceRef,
    pub payload: Base64Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<HumanDuration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunDelayAction {
    pub duration: HumanDuration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<HumanDuration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunTaskEnabledAction {
    pub task_id: String,
    pub enabled: bool,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunThingWrite {
    pub thing: String,
    pub property: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunThingWriteBatch {
    pub network: String,
    pub protocol: u16,
    pub mode: u8,
    pub count: u32,
    pub message_id: Uuid,
    pub time: DateTime<Utc>,
    pub state: MessageState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunThingWriteAction {
    pub writes: Vec<RunThingWrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<RunThingWriteBatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunThingInvokeAction {
    pub thing: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum SelectorOutcome {
    Matched = 0,
    NoMatch = 1,
    Error = 2,
}

impl From<SelectorOutcome> for u8 {
    fn from(outcome: SelectorOutcome) -> Self {
        outcome as Self
    }
}

impl TryFrom<u8> for SelectorOutcome {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, String> {
        match value {
            0 => Ok(Self::Matched),
            1 => Ok(Self::NoMatch),
            2 => Ok(Self::Error),
            other => Err(format!("invalid selector outcome code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SelectorResult {
    pub command_id: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub outcome: SelectorOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NextTaskRecord {
    pub task_id: String,
    pub run_id: Uuid,
    pub rule: NextConditionCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector_exit_code: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum NextSkipReason {
    TaskMissing = 0,
    TaskDisabled = 1,
    FanOutLimit = 2,
    ChainDepth = 3,
    TaskBusy = 4,
    RateLimited = 5,
    TaskLimitExceeded = 6,
    PayloadTooLarge = 7,
    TriggerNotFound = 8,
}

impl From<NextSkipReason> for u8 {
    fn from(reason: NextSkipReason) -> Self {
        reason as Self
    }
}

impl TryFrom<u8> for NextSkipReason {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::TaskMissing),
            1 => Ok(Self::TaskDisabled),
            2 => Ok(Self::FanOutLimit),
            3 => Ok(Self::ChainDepth),
            4 => Ok(Self::TaskBusy),
            5 => Ok(Self::RateLimited),
            6 => Ok(Self::TaskLimitExceeded),
            7 => Ok(Self::PayloadTooLarge),
            8 => Ok(Self::TriggerNotFound),
            other => Err(format!("invalid next skip reason code {other}")),
        }
    }
}

impl NextSkipReason {
    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TaskMissing => "task no longer exists",
            Self::TaskDisabled => "task is disabled",
            Self::FanOutLimit => "fan-out limit reached",
            Self::ChainDepth => "chain depth limit reached",
            Self::TaskBusy => "task is already running",
            Self::RateLimited => "task rate limit reached",
            Self::TaskLimitExceeded => "global run limit reached",
            Self::PayloadTooLarge => "trigger payload too large",
            Self::TriggerNotFound => "trigger not found",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NextSkipRecord {
    pub task_id: String,
    pub rule: NextConditionCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector_exit_code: Option<u8>,
    pub reason: NextSkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum RunStage {
    Trigger = 0,
    Actions = 1,
    Selector = 2,
    Internal = 3,
}

impl From<RunStage> for u8 {
    fn from(stage: RunStage) -> Self {
        stage as Self
    }
}

impl TryFrom<u8> for RunStage {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Trigger),
            1 => Ok(Self::Actions),
            2 => Ok(Self::Selector),
            3 => Ok(Self::Internal),
            other => Err(format!("invalid run stage code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunError {
    pub stage: RunStage,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRun {
    pub summary: RunSummary,
    pub trigger: RunTrigger,
    #[serde(default)]
    pub actions: Vec<RunAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<SelectorResult>,
    #[serde(default)]
    pub next_tasks: Vec<NextTaskRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_next: Vec<NextSkipRecord>,
    pub chain: RunChain,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RunError>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_runtime_only_triggers_in_task_definitions() {
        for value in [
            r#"{"type":"task","id":"from-parent"}"#,
            r#"{"type":"manual","id":"manual"}"#,
        ] {
            let error = serde_json::from_str::<TaskTrigger>(value).unwrap_err();
            assert!(error.to_string().contains("unknown variant"), "{error}");
        }
    }

    #[test]
    fn parses_task_yaml() {
        let yaml = r#"
id: evening-lights
name: Evening lights
description: Turn on the porch lights
labels: [automated, lighting]
enabled: true
failFast: true
runTimeout: 10m
maxRunsPerMinute: 60
history:
  maxSize: 100 KiB
  maxRows: 1000
triggers:
  - id: porch-motion
    type: message
    when: settled
    states: [incoming]
    protocols: [1, zigbee]
    transports: [serial]
  - id: sunset
    type: schedule
    schedule: before-sunset
    maxRuns: 365
  - id: hook
    type: http
    methods: [POST]
actions:
  - id: lights
    command: lights-on
    args: ["--porch"]
    output: ignore
  - id: notify
    message:
      service: { alias: ZW }
      payload: "AQID"
      ttl: 30s
  - id: settle
    delay: 5s
    jitter: 500ms
  - id: enable-retry
    taskEnabled:
      task: retry
      enabled: true
next:
  - when: allSucceeded
    tasks: log-success
  - when: command-result
    command: classify
    args: ["--json"]
    cases:
      0: success-task
      1: [notify, retry]
"#;
        let task: TaskDefinition = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(task.id, "evening-lights");
        assert_eq!(task.labels, vec!["automated", "lighting"]);
        assert_eq!(task.triggers.len(), 3);
        assert_eq!(task.triggers[0].kind(), TriggerType::Message);
        let TaskTrigger::Message(trigger) = &task.triggers[0] else {
            panic!("first trigger must be a message trigger");
        };
        assert_eq!(trigger.protocols, vec!["zwave", "zigbee"]);
        assert_eq!(trigger.transports, vec!["serial"]);
        assert_eq!(task.triggers[1].kind(), TriggerType::Schedule);
        assert_eq!(task.triggers[2].kind(), TriggerType::Http);
        assert_eq!(task.actions.len(), 4);
        assert_eq!(task.actions[0].command().unwrap().command, "lights-on");
        let ActionKind::Message(action) = &task.actions[1].kind else {
            panic!("second action must be a message action");
        };
        assert_eq!(action.message.payload, Base64Bytes::from(vec![1, 2, 3]));
        let ActionKind::Delay(action) = &task.actions[2].kind else {
            panic!("third action must be a delay action");
        };
        assert_eq!(
            action.delay,
            HumanDuration::from_std(Duration::from_secs(5))
        );
        assert_eq!(
            action.jitter,
            Some(HumanDuration::from_std(Duration::from_millis(500)))
        );
        let ActionKind::TaskEnabled(action) = &task.actions[3].kind else {
            panic!("fourth action must be a task-enabled action");
        };
        assert_eq!(action.task, "retry");
        assert!(action.enabled);
        assert_eq!(task.next[0].when, NextCondition::AllSucceeded);
        assert_eq!(task.next[0].targets(), vec!["log-success"]);
        assert_eq!(task.next[1].case_targets(1), vec!["notify", "retry"]);
    }

    #[test]
    fn parses_alias_and_key_service_refs() {
        let yaml = r#"
id: legacy-refs
name: Legacy refs
triggers:
  - id: alias
    type: message
    services:
      - alias: ZW
  - id: key
    type: message
    services:
      - protocol: zigbee
        transport: serial
        entry: COM5
actions:
  - id: alias
    message:
      service: { alias: ZW }
      payload: AQID
  - id: key
    message:
      service:
        protocol: zwave
        transport: serial
        entry: COM4
      payload: AQID
"#;
        let task: TaskDefinition = serde_yaml_ng::from_str(yaml).unwrap();
        let TaskTrigger::Message(alias) = &task.triggers[0] else {
            panic!("first trigger must be a message trigger");
        };
        assert_eq!(
            alias.services,
            vec![ServiceRef::Alias {
                alias: "ZW".to_string()
            }]
        );
        let TaskTrigger::Message(key) = &task.triggers[1] else {
            panic!("second trigger must be a message trigger");
        };
        assert_eq!(
            key.services,
            vec![ServiceRef::Key {
                protocol: crate::catalog::PROTOCOL_ZIGBEE,
                transport: crate::catalog::TRANSPORT_SERIAL,
                entry: "COM5".to_string()
            }]
        );
    }

    #[test]
    fn task_history_is_disabled_by_default() {
        let task: TaskDefinition = serde_yaml_ng::from_str("id: quiet\nname: Quiet\n").unwrap();
        assert_eq!(task.history.max_rows, 0);
        assert!(task.labels.is_empty());
    }

    #[test]
    fn validates_and_normalizes_task_labels() {
        let mut task = TaskDefinition {
            labels: vec![
                " automated ".to_string(),
                "lighting".to_string(),
                "Lighting".to_string(),
            ],
            ..TaskDefinition::default()
        };
        task.normalize_labels();
        assert_eq!(task.labels[0], "automated");
        let error = validate_task_labels(&task.labels).unwrap_err();
        assert!(error.contains("duplicate label"), "{error}");

        task.labels = vec![String::new()];
        let error = validate_task_labels(&task.labels).unwrap_err();
        assert!(error.contains("must not be empty"), "{error}");

        task.labels = vec!["x".repeat(MAX_TASK_LABEL_LEN + 1)];
        let error = validate_task_labels(&task.labels).unwrap_err();
        assert!(error.contains("at most"), "{error}");

        task.labels = (0..=MAX_TASK_LABELS)
            .map(|index| format!("label-{index}"))
            .collect();
        let error = validate_task_labels(&task.labels).unwrap_err();
        assert!(error.contains("at most"), "{error}");

        task.labels = vec!["automated".to_string(), "lighting".to_string()];
        validate_task_labels(&task.labels).unwrap();
    }

    #[test]
    fn empty_labels_are_omitted_from_serialization() {
        let task = TaskDefinition::default();
        let value = serde_json::to_value(&task).unwrap();
        assert!(value.get("labels").is_none());
    }

    #[test]
    fn serializes_catalog_service_keys_with_names() {
        let key = ServiceRef::Key {
            protocol: crate::catalog::PROTOCOL_ZWAVE,
            transport: crate::catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        let task = TaskDefinition {
            id: "legacy".to_string(),
            name: "Legacy".to_string(),
            triggers: vec![TaskTrigger::Message(MessageTrigger {
                id: "motion".to_string(),
                services: vec![key.clone()],
                ..MessageTrigger::default()
            })],
            actions: vec![TaskAction {
                id: "notify".to_string(),
                kind: ActionKind::Message(MessageAction {
                    message: MessageActionPayload {
                        service: key,
                        payload: Base64Bytes::from(vec![1, 2, 3]),
                        ttl: None,
                    },
                }),
            }],
            ..TaskDefinition::default()
        };

        let yaml = serde_yaml_ng::to_string(&task).unwrap();
        assert!(yaml.contains("protocol: zwave"), "{yaml}");
        assert!(yaml.contains("transport: serial"), "{yaml}");
        assert!(!yaml.contains("protocol: 1"), "{yaml}");
        let parsed: TaskDefinition = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed, task);
    }

    #[test]
    fn round_trips_actions() {
        let actions = vec![
            TaskAction {
                id: "meter".to_string(),
                kind: ActionKind::Command(CommandAction {
                    command: "meter".to_string(),
                    args: vec!["--json".to_string()],
                    output: OutputMode::Capture,
                }),
            },
            TaskAction {
                id: "notify".to_string(),
                kind: ActionKind::Message(MessageAction {
                    message: MessageActionPayload {
                        service: ServiceRef::Alias {
                            alias: "ZW".to_string(),
                        },
                        payload: Base64Bytes::from(b"hello".to_vec()),
                        ttl: Some(HumanDuration::from_std(Duration::from_secs(30))),
                    },
                }),
            },
            TaskAction {
                id: "settle".to_string(),
                kind: ActionKind::Delay(DelayAction {
                    delay: HumanDuration::from_std(Duration::from_secs(5)),
                    jitter: Some(HumanDuration::from_std(Duration::from_millis(500))),
                }),
            },
            TaskAction {
                id: "pause-pump".to_string(),
                kind: ActionKind::TaskEnabled(TaskEnabledAction {
                    task: "pump".to_string(),
                    enabled: false,
                }),
            },
        ];
        let yaml = serde_yaml_ng::to_string(&actions).unwrap();
        assert!(!yaml.contains("options:"), "{yaml}");
        let parsed: Vec<TaskAction> = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed, actions);
    }

    #[test]
    fn rejects_invalid_action_shapes() {
        let none: Result<TaskAction, _> = serde_yaml_ng::from_str("id: x\nargs: []\n");
        assert!(none.is_err());

        let both: Result<TaskAction, _> = serde_yaml_ng::from_str(
            "id: x\ncommand: meter\nmessage:\n  service: {alias: ZW}\n  payload: AQID\n",
        );
        assert!(both.is_err());

        let jitter_without_delay: Result<TaskAction, _> =
            serde_yaml_ng::from_str("id: x\njitter: 1s\n");
        assert!(jitter_without_delay.is_err());

        let args_on_delay: Result<TaskAction, _> =
            serde_yaml_ng::from_str("id: x\ndelay: 1s\nargs: [--flag]\n");
        assert!(args_on_delay.is_err());
    }

    #[test]
    fn serializes_run_summaries() {
        let now = DateTime::parse_from_rfc3339("2026-11-17T16:42:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let summary = RunSummary {
            id: Uuid::nil(),
            task_id: "task".to_string(),
            time: now,
            started_at: now,
            delayed_until: Some(now + chrono::TimeDelta::seconds(30)),
            finished_at: now,
            trigger: TriggerRef {
                id: "sunset".to_string(),
                kind: TriggerType::Schedule,
            },
            outcome: RunOutcome::Succeeded,
            action_count: 2,
            next_count: 1,
            error: None,
        };
        let value = serde_json::to_value(&summary).unwrap();
        assert_eq!(value["trigger"]["type"], 1);
        assert_eq!(value["outcome"], 0);
        assert!(value.get("delayedUntil").is_some());
        assert!(value.get("error").is_none());
    }
}

#[cfg(test)]
mod serialization_tests {
    use super::*;

    #[test]
    fn deserializes_json_case_keys_as_exit_codes() {
        let rule: NextRule = serde_json::from_value(serde_json::json!({
            "when": "command-result",
            "command": "classify",
            "cases": {"0": "ok", "1": ["notify", "retry"]}
        }))
        .unwrap();
        assert_eq!(rule.case_targets(0), vec!["ok"]);
        assert_eq!(rule.case_targets(1), vec!["notify", "retry"]);
    }

    #[test]
    fn serializes_compact_run_triggers() {
        let trigger = RunTrigger::Message(MessageRunTrigger {
            id: "motion".to_string(),
            message_id: Uuid::nil(),
            time: DateTime::parse_from_rfc3339("2026-12-11T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            service: ServiceRef::Key {
                protocol: crate::catalog::PROTOCOL_ZWAVE,
                transport: crate::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
            },
            state: MessageState::Incoming,
            payload: Some(crate::utils::Base64Bytes::from(vec![1, 2])),
        });
        let value = serde_json::to_value(&trigger).unwrap();
        assert_eq!(value["type"], 0);
        assert_eq!(value["id"], "motion");
        assert_eq!(value["m"], Uuid::nil().to_string());
        assert_eq!(value["s"], 0);
        assert_eq!(value["p"], "AQI=");
        assert_eq!(value["service"]["protocol"], 1);
        assert!(value.get("messageId").is_none());
        assert!(value.get("time").is_none());
    }
}
