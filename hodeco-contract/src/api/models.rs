//! API-facing definition DTOs.
//!
//! Runtime/internal definitions stay YAML-friendly: durations are human
//! strings and protocol/transport filters use names. API definitions use
//! integer milliseconds and numeric component IDs, so the two shapes are kept
//! separate and converted at the backend boundary.

use crate::catalog::{
    ProtocolId, TransportId, protocol_id, protocol_name, transport_id, transport_name,
};
use crate::domain::{
    ActionKind, DelayAction, HttpTrigger, MessageAction, MessageActionPayload, MessageTrigger,
    MessageTriggerWhen, NextRule, RunThingInvokeAction, RunThingWriteAction, ScheduleTrigger,
    ServiceRef, StateHistoryConfig, StateProbe, StateTarget, TaskAction, TaskEnabledAction,
    TaskHistoryConfig, TaskTrigger, ThingInvokeAction, ThingWriteEntry,
};
use crate::utils::{Base64Bytes, HumanDuration, Size, is_false};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Services
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub protocol: ProtocolId,
    pub transport: TransportId,
    pub entry: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
}

// ---------------------------------------------------------------------------
// State definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateHistoryDefinition {
    pub max_bytes: u64,
    pub max_rows: u32,
}

impl Default for StateHistoryDefinition {
    fn default() -> Self {
        let history = StateHistoryConfig::default();
        Self {
            max_bytes: history.max_size.as_bytes(),
            max_rows: history.max_rows,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskHistoryDefinition {
    pub max_bytes: u64,
    pub max_rows: u32,
}

impl Default for TaskHistoryDefinition {
    fn default() -> Self {
        let history = TaskHistoryConfig::default();
        Self {
            max_bytes: history.max_size.as_bytes(),
            max_rows: history.max_rows,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateTargetDefinition {
    pub id: String,
    pub name: String,
    pub service: ServiceRef,
    pub addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprioritize_on_update: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probes: Vec<StateProbe>,
}

impl Default for StateTargetDefinition {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            service: ServiceRef::Alias {
                alias: String::new(),
            },
            addresses: Vec::new(),
            interval: None,
            deprioritize_on_update: false,
            probes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub history: StateHistoryDefinition,
    pub targets: Vec<StateTargetDefinition>,
}

impl Default for StateDefinition {
    fn default() -> Self {
        let definition = crate::domain::StateDefinition::default();
        Self::from(&definition)
    }
}

impl From<&crate::domain::StateDefinition> for StateDefinition {
    fn from(definition: &crate::domain::StateDefinition) -> Self {
        Self {
            id: definition.id.clone(),
            name: definition.name.clone(),
            description: definition.description.clone(),
            enabled: definition.enabled,
            history: StateHistoryDefinition {
                max_bytes: definition.history.max_size.as_bytes(),
                max_rows: definition.history.max_rows,
            },
            targets: definition
                .targets
                .iter()
                .map(|target| StateTargetDefinition {
                    id: target.id.clone(),
                    name: target.name.clone(),
                    service: target.service.clone(),
                    addresses: target.addresses.clone(),
                    interval: target.interval.map(HumanDuration::as_millis),
                    deprioritize_on_update: target.deprioritize_on_update,
                    probes: target.probes.clone(),
                })
                .collect(),
        }
    }
}

impl From<StateDefinition> for crate::domain::StateDefinition {
    fn from(definition: StateDefinition) -> Self {
        Self {
            id: definition.id,
            name: definition.name,
            description: definition.description,
            enabled: definition.enabled,
            history: StateHistoryConfig {
                max_size: Size::from_bytes(definition.history.max_bytes),
                max_rows: definition.history.max_rows,
            },
            targets: definition
                .targets
                .into_iter()
                .map(|target| StateTarget {
                    id: target.id,
                    name: target.name,
                    service: target.service,
                    addresses: target.addresses,
                    interval: target.interval.map(HumanDuration::from_millis),
                    deprioritize_on_update: target.deprioritize_on_update,
                    probes: target.probes,
                })
                .collect(),
        }
    }
}

/// Definition row used by `states.list`, with targets indexing the response
/// service table instead of repeating inline service keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateListRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub history: StateHistoryDefinition,
    pub targets: Vec<StateTargetListRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateTargetListRow {
    pub id: String,
    pub name: String,
    /// Index into the response `services` table.
    pub service: usize,
    pub addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprioritize_on_update: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probes: Vec<StateProbe>,
}

// ---------------------------------------------------------------------------
// Task definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageTriggerDefinition {
    pub id: String,
    #[serde(default)]
    pub when: MessageTriggerWhen,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<crate::domain::MessageState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directions: Vec<crate::domain::MessageDirection>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::catalog::deserialize_protocol_list"
    )]
    pub protocols: Vec<ProtocolId>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::catalog::deserialize_transport_list"
    )]
    pub transports: Vec<TransportId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServiceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<crate::domain::PayloadExpr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingTriggerDefinition {
    pub id: String,
    pub thing: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<crate::domain::ThingCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::domain::ThingTriggerMode>,
    #[serde(default, rename = "for", skip_serializing_if = "Option::is_none")]
    pub for_ms: Option<u64>,
}

impl From<&crate::domain::ThingTrigger> for ThingTriggerDefinition {
    fn from(trigger: &crate::domain::ThingTrigger) -> Self {
        Self {
            id: trigger.id.clone(),
            thing: trigger.thing.clone(),
            property: trigger.property.clone(),
            event: trigger.event.clone(),
            conditions: trigger.conditions.clone(),
            mode: trigger.mode,
            for_ms: trigger.for_duration.map(HumanDuration::as_millis),
        }
    }
}

impl From<ThingTriggerDefinition> for crate::domain::ThingTrigger {
    fn from(trigger: ThingTriggerDefinition) -> Self {
        Self {
            id: trigger.id,
            thing: trigger.thing,
            property: trigger.property,
            event: trigger.event,
            conditions: trigger.conditions,
            mode: trigger.mode,
            for_duration: trigger.for_ms.map(HumanDuration::from_millis),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TaskTriggerDefinition {
    Message(MessageTriggerDefinition),
    Schedule(ScheduleTrigger),
    Http(HttpTrigger),
    Thing(ThingTriggerDefinition),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageActionDefinition {
    pub service: ServiceRef,
    pub payload: Base64Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskActionDefinition {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    pub output: crate::domain::OutputMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<MessageActionDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_enabled: Option<TaskEnabledAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_write: Option<Vec<ThingWriteEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_invoke: Option<ThingInvokeAction>,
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
    pub run_timeout: u64,
    pub max_runs_per_minute: u32,
    pub history: TaskHistoryDefinition,
    pub triggers: Vec<TaskTriggerDefinition>,
    pub actions: Vec<TaskActionDefinition>,
    pub next: Vec<NextRule>,
}

impl Default for TaskDefinition {
    fn default() -> Self {
        Self::from(&crate::domain::TaskDefinition::default())
    }
}

impl From<&crate::domain::TaskDefinition> for TaskDefinition {
    fn from(definition: &crate::domain::TaskDefinition) -> Self {
        Self {
            id: definition.id.clone(),
            name: definition.name.clone(),
            description: definition.description.clone(),
            labels: definition.labels.clone(),
            enabled: definition.enabled,
            fail_fast: definition.fail_fast,
            run_timeout: definition.run_timeout.as_millis(),
            max_runs_per_minute: definition.max_runs_per_minute,
            history: TaskHistoryDefinition {
                max_bytes: definition.history.max_size.as_bytes(),
                max_rows: definition.history.max_rows,
            },
            triggers: definition
                .triggers
                .iter()
                .map(|trigger| match trigger {
                    TaskTrigger::Message(trigger) => {
                        TaskTriggerDefinition::Message(MessageTriggerDefinition {
                            id: trigger.id.clone(),
                            when: trigger.when,
                            states: trigger.states.clone(),
                            directions: trigger.directions.clone(),
                            protocols: trigger
                                .protocols
                                .iter()
                                .filter_map(|name| protocol_id(name))
                                .collect(),
                            transports: trigger
                                .transports
                                .iter()
                                .filter_map(|name| transport_id(name))
                                .collect(),
                            services: trigger.services.clone(),
                            payload: trigger.payload.clone(),
                        })
                    }
                    TaskTrigger::Schedule(trigger) => {
                        TaskTriggerDefinition::Schedule(trigger.clone())
                    }
                    TaskTrigger::Http(trigger) => TaskTriggerDefinition::Http(trigger.clone()),
                    TaskTrigger::Thing(trigger) => TaskTriggerDefinition::Thing(trigger.into()),
                })
                .collect(),
            actions: definition
                .actions
                .iter()
                .map(TaskActionDefinition::from)
                .collect(),
            next: definition.next.clone(),
        }
    }
}

impl From<&TaskAction> for TaskActionDefinition {
    fn from(action: &TaskAction) -> Self {
        let mut definition = Self {
            id: action.id.clone(),
            command: None,
            args: Vec::new(),
            output: crate::domain::OutputMode::Ignore,
            message: None,
            delay: None,
            jitter: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
        };
        match &action.kind {
            ActionKind::Command(command) => {
                definition.command = Some(command.command.clone());
                definition.args = command.args.clone();
                definition.output = command.output;
            }
            ActionKind::Message(message) => {
                definition.message = Some(MessageActionDefinition {
                    service: message.message.service.clone(),
                    payload: message.message.payload.clone(),
                    ttl: message.message.ttl.map(HumanDuration::as_millis),
                });
            }
            ActionKind::Delay(delay) => {
                definition.delay = Some(delay.delay.as_millis());
                definition.jitter = delay.jitter.map(HumanDuration::as_millis);
            }
            ActionKind::TaskEnabled(task) => {
                definition.task_enabled = Some(task.clone());
            }
            ActionKind::ThingWrite(writes) => {
                definition.thing_write = Some(writes.clone());
            }
            ActionKind::ThingInvoke(action) => {
                definition.thing_invoke = Some(action.clone());
            }
        }
        definition
    }
}

impl From<TaskDefinition> for crate::domain::TaskDefinition {
    fn from(definition: TaskDefinition) -> Self {
        Self {
            id: definition.id,
            name: definition.name,
            description: definition.description,
            labels: definition.labels,
            enabled: definition.enabled,
            fail_fast: definition.fail_fast,
            run_timeout: HumanDuration::from_millis(definition.run_timeout),
            max_runs_per_minute: definition.max_runs_per_minute,
            history: TaskHistoryConfig {
                max_size: Size::from_bytes(definition.history.max_bytes),
                max_rows: definition.history.max_rows,
            },
            triggers: definition
                .triggers
                .into_iter()
                .map(|trigger| match trigger {
                    TaskTriggerDefinition::Message(trigger) => {
                        TaskTrigger::Message(MessageTrigger {
                            id: trigger.id,
                            when: trigger.when,
                            states: trigger.states,
                            directions: trigger.directions,
                            protocols: trigger
                                .protocols
                                .into_iter()
                                .map(|id| {
                                    protocol_name(id)
                                        .map(str::to_string)
                                        .unwrap_or_else(|| id.to_string())
                                })
                                .collect(),
                            transports: trigger
                                .transports
                                .into_iter()
                                .map(|id| {
                                    transport_name(id)
                                        .map(str::to_string)
                                        .unwrap_or_else(|| id.to_string())
                                })
                                .collect(),
                            services: trigger.services,
                            payload: trigger.payload,
                        })
                    }
                    TaskTriggerDefinition::Schedule(trigger) => TaskTrigger::Schedule(trigger),
                    TaskTriggerDefinition::Http(trigger) => TaskTrigger::Http(trigger),
                    TaskTriggerDefinition::Thing(trigger) => TaskTrigger::Thing(trigger.into()),
                })
                .collect(),
            actions: definition
                .actions
                .into_iter()
                .map(TaskAction::from)
                .collect(),
            next: definition.next,
        }
    }
}

impl From<TaskActionDefinition> for TaskAction {
    fn from(definition: TaskActionDefinition) -> Self {
        let kind = if let Some(command) = definition.command {
            ActionKind::Command(crate::domain::CommandAction {
                command,
                args: definition.args,
                output: definition.output,
            })
        } else if let Some(message) = definition.message {
            ActionKind::Message(MessageAction {
                message: MessageActionPayload {
                    service: message.service,
                    payload: message.payload,
                    ttl: message.ttl.map(HumanDuration::from_millis),
                },
            })
        } else if let Some(thing_write) = definition.thing_write {
            ActionKind::ThingWrite(thing_write)
        } else if let Some(thing_invoke) = definition.thing_invoke {
            ActionKind::ThingInvoke(thing_invoke)
        } else if let Some(delay) = definition.delay {
            ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_millis(delay),
                jitter: definition.jitter.map(HumanDuration::from_millis),
            })
        } else {
            ActionKind::TaskEnabled(definition.task_enabled.unwrap_or(TaskEnabledAction {
                task: String::new(),
                enabled: false,
            }))
        };
        Self {
            id: definition.id,
            kind,
        }
    }
}

/// Definition row used by `tasks.list`, with message services indexing the
/// response service table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskListRow {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub enabled: bool,
    pub fail_fast: bool,
    pub run_timeout: u64,
    pub max_runs_per_minute: u32,
    pub history: TaskHistoryDefinition,
    pub triggers: Vec<TaskTriggerListRow>,
    pub actions: Vec<TaskActionListRow>,
    pub next: Vec<NextRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TaskTriggerListRow {
    Message(MessageTriggerListRow),
    Schedule(ScheduleTrigger),
    Http(HttpTrigger),
    Thing(ThingTriggerDefinition),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageTriggerListRow {
    pub id: String,
    #[serde(default)]
    pub when: MessageTriggerWhen,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<crate::domain::MessageState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directions: Vec<crate::domain::MessageDirection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<ProtocolId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transports: Vec<TransportId>,
    /// Indexes into the response `services` table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<crate::domain::PayloadExpr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskActionListRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    pub output: crate::domain::OutputMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<MessageActionListRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_enabled: Option<TaskEnabledAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_write: Option<Vec<ThingWriteEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_invoke: Option<ThingInvokeAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageActionListRow {
    /// Index into the response `services` table.
    pub service: usize,
    pub payload: Base64Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u64>,
}

// ---------------------------------------------------------------------------
// Command definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CommandDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<PathBuf>,
    pub timeout: u64,
}

impl Default for CommandDefinition {
    fn default() -> Self {
        Self::from(&crate::domain::CommandDefinition::default())
    }
}

impl From<&crate::domain::CommandDefinition> for CommandDefinition {
    fn from(definition: &crate::domain::CommandDefinition) -> Self {
        Self {
            id: definition.id.clone(),
            name: definition.name.clone(),
            description: definition.description.clone(),
            executable: definition.executable.clone(),
            args: definition.args.clone(),
            working_dir: definition.working_dir.clone(),
            timeout: definition.timeout.as_millis(),
        }
    }
}

impl From<CommandDefinition> for crate::domain::CommandDefinition {
    fn from(definition: CommandDefinition) -> Self {
        Self {
            id: definition.id,
            name: definition.name,
            description: definition.description,
            executable: definition.executable,
            args: definition.args,
            working_dir: definition.working_dir,
            timeout: HumanDuration::from_millis(definition.timeout),
        }
    }
}

// ---------------------------------------------------------------------------
// Run detail
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunMessageAction {
    pub service: ServiceRef,
    pub payload: Base64Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunDelayAction {
    pub duration: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RunAction {
    pub id: String,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub finished_at: chrono::DateTime<chrono::Utc>,
    pub status: crate::domain::ActionOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<crate::domain::RunCommandAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<RunMessageAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<RunDelayAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_enabled: Option<crate::domain::RunTaskEnabledAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_write: Option<RunThingWriteAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing_invoke: Option<RunThingInvokeAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<&crate::domain::RunAction> for RunAction {
    fn from(action: &crate::domain::RunAction) -> Self {
        Self {
            id: action.id.clone(),
            started_at: action.started_at,
            finished_at: action.finished_at,
            status: action.status,
            command: action.command.clone(),
            message: action.message.as_ref().map(|message| RunMessageAction {
                service: message.service.clone(),
                payload: message.payload.clone(),
                message_id: message.message_id,
                ttl: message.ttl.map(HumanDuration::as_millis),
            }),
            delay: action.delay.as_ref().map(|delay| RunDelayAction {
                duration: delay.duration.as_millis(),
                jitter: delay.jitter.map(HumanDuration::as_millis),
            }),
            task_enabled: action.task_enabled.clone(),
            thing_write: action.thing_write.clone(),
            thing_invoke: action.thing_invoke.clone(),
            error: action.error.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRun {
    pub id: uuid::Uuid,
    pub task_id: String,
    pub time: chrono::DateTime<chrono::Utc>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delayed_until: Option<chrono::DateTime<chrono::Utc>>,
    pub finished_at: chrono::DateTime<chrono::Utc>,
    pub trigger: crate::domain::RunTrigger,
    pub outcome: crate::domain::RunOutcome,
    pub chain: crate::domain::RunChain,
    #[serde(default)]
    pub actions: Vec<RunAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<crate::domain::SelectorResult>,
    #[serde(default)]
    pub next_tasks: Vec<crate::domain::NextTaskRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_next: Vec<crate::domain::NextSkipRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::domain::RunError>,
}

impl From<&crate::domain::TaskRun> for TaskRun {
    fn from(run: &crate::domain::TaskRun) -> Self {
        Self {
            id: run.summary.id,
            task_id: run.summary.task_id.clone(),
            time: run.summary.time,
            started_at: run.summary.started_at,
            delayed_until: run.summary.delayed_until,
            finished_at: run.summary.finished_at,
            trigger: run.trigger.clone(),
            outcome: run.summary.outcome,
            chain: run.chain.clone(),
            actions: run.actions.iter().map(RunAction::from).collect(),
            selector: run.selector.clone(),
            next_tasks: run.next_tasks.clone(),
            skipped_next: run.skipped_next.clone(),
            error: run.error.clone(),
        }
    }
}
