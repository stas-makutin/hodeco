//! Live automation catalog store.
//!
//! Tasks, schedules, and commands share one mutation lock. CRUD applies to
//! memory and the relevant YAML file; callers validate cross-file references
//! before replacing a catalog.

use crate::config::store::SaveGate;
use crate::config::{CatalogPaths, ConfigError, save_yaml};
use crate::things::InvalidThingEntry;
use hodeco_contract::config::{CommandsFile, SchedulesFile, StatesFile, TasksFile};
#[cfg(test)]
use hodeco_contract::domain::ServiceRef;
use hodeco_contract::domain::{
    ActionKind, CommandDefinition, Location, ScheduleDefinition, StateDefinition,
    StateHistoryConfig, TaskDefinition, TaskTrigger, ThingDefinition,
};
use hodeco_schedule::ScheduleContext;
use parking_lot::RwLock;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutomationSnapshot {
    pub tasks: BTreeMap<String, TaskDefinition>,
    pub schedules: BTreeMap<String, ScheduleDefinition>,
    pub commands: BTreeMap<String, CommandDefinition>,
    pub states: BTreeMap<String, StateDefinition>,
    pub things: BTreeMap<String, ThingDefinition>,
    pub invalid_things: Vec<InvalidThingEntry>,
    pub location: Option<Location>,
    pub timezone: Option<String>,
}

impl AutomationSnapshot {
    pub fn schedule_ids(&self) -> BTreeSet<String> {
        self.schedules.keys().cloned().collect()
    }

    pub fn command_ids(&self) -> BTreeSet<String> {
        self.commands.keys().cloned().collect()
    }

    pub fn used_by_schedule(&self, schedule_id: &str) -> Vec<String> {
        self.tasks
            .values()
            .filter(|task| {
                task.schedule_triggers()
                    .any(|trigger| trigger.schedule == schedule_id)
            })
            .map(|task| task.id.clone())
            .collect()
    }

    pub fn used_by_command(&self, command_id: &str) -> Vec<String> {
        self.tasks
            .values()
            .filter(|task| task.uses_command(command_id))
            .map(|task| task.id.clone())
            .collect()
    }

    /// History retention limits for user state collectors and thing-owned
    /// collectors (`things/<thing-id>`). Collectors without logging enabled get
    /// zero limits so no records are written.
    pub fn state_history_limits(&self) -> BTreeMap<String, StateHistoryConfig> {
        let mut limits: BTreeMap<String, StateHistoryConfig> = self
            .states
            .values()
            .map(|definition| (definition.id.clone(), definition.history.clone()))
            .collect();
        for thing in self.things.values() {
            let history = thing
                .effective_history()
                .map(|history| StateHistoryConfig {
                    max_size: history.max_size,
                    max_rows: history.max_rows,
                })
                .unwrap_or_else(|| StateHistoryConfig {
                    max_size: hodeco_contract::utils::Size::from_bytes(0),
                    max_rows: 0,
                });
            limits.insert(crate::things::collector_id(&thing.id), history);
        }
        limits
    }

    /// Resolves the shared schedule location and timezone. The configured
    /// default wins, then the cached host timezone. Fall back to UTC instead of
    /// detecting the host timezone again: schedule calculations run in async
    /// request handlers and the scheduler loop, and platform timezone lookup can
    /// read files or scan every IANA zone.
    pub fn schedule_context(&self, system_timezone: Option<&str>) -> ScheduleContext {
        ScheduleContext {
            default_location: self.location,
            default_timezone: self
                .timezone
                .as_deref()
                .and_then(|timezone| timezone.parse().ok())
                .or_else(|| system_timezone.and_then(|timezone| timezone.parse().ok()))
                .or(Some(chrono_tz::UTC)),
        }
    }

    /// Returns states that reference a service accepted by `matches`.
    #[cfg(test)]
    pub fn states_using_service(
        &self,
        mut matches: impl FnMut(&ServiceRef) -> bool,
    ) -> Vec<String> {
        self.states
            .values()
            .filter(|state| state.targets.iter().any(|target| matches(&target.service)))
            .map(|state| state.id.clone())
            .collect()
    }

    /// Returns tasks whose message triggers or message actions reference a
    /// service accepted by `matches`.
    #[cfg(test)]
    pub fn tasks_using_service(&self, mut matches: impl FnMut(&ServiceRef) -> bool) -> Vec<String> {
        self.tasks
            .values()
            .filter(|task| {
                task.triggers.iter().any(|trigger| match trigger {
                    TaskTrigger::Message(trigger) => trigger.services.iter().any(&mut matches),
                    _ => false,
                }) || task.actions.iter().any(|action| match &action.kind {
                    ActionKind::Message(action) => matches(&action.message.service),
                    ActionKind::Command(_)
                    | ActionKind::Delay(_)
                    | ActionKind::TaskEnabled(_)
                    | ActionKind::ThingWrite(_)
                    | ActionKind::ThingInvoke(_) => false,
                })
            })
            .map(|task| task.id.clone())
            .collect()
    }

    /// Tasks that reference a thing ID (thing triggers or thing actions).
    pub fn tasks_using_thing(&self, thing_id: &str) -> Vec<String> {
        self.tasks
            .values()
            .filter(|task| task_references_thing(task, thing_id))
            .map(|task| task.id.clone())
            .collect()
    }

    /// Tasks referencing a specific thing capability/property/action/event.
    pub fn tasks_using_thing_capability(
        &self,
        thing_id: &str,
        kind: CapabilityKind,
        key: &str,
    ) -> Vec<String> {
        self.tasks
            .values()
            .filter(|task| task_references_capability(task, thing_id, kind, key))
            .map(|task| task.id.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityKind {
    Property,
    Action,
    Event,
}

fn task_references_thing(task: &TaskDefinition, thing_id: &str) -> bool {
    task.triggers.iter().any(|trigger| match trigger {
        TaskTrigger::Thing(trigger) => trigger.thing == thing_id,
        _ => false,
    }) || task.actions.iter().any(|action| match &action.kind {
        ActionKind::ThingWrite(writes) => writes.iter().any(|write| write.thing == thing_id),
        ActionKind::ThingInvoke(action) => action.thing == thing_id,
        _ => false,
    })
}

pub fn task_references_capability(
    task: &TaskDefinition,
    thing_id: &str,
    kind: CapabilityKind,
    key: &str,
) -> bool {
    if task.triggers.iter().any(|trigger| match trigger {
        TaskTrigger::Thing(trigger) => {
            trigger.thing == thing_id
                && match kind {
                    CapabilityKind::Property => trigger.property.as_deref() == Some(key),
                    CapabilityKind::Event => trigger.event.as_deref() == Some(key),
                    CapabilityKind::Action => false,
                }
        }
        _ => false,
    }) {
        return true;
    }
    task.actions.iter().any(|action| match &action.kind {
        ActionKind::ThingWrite(writes) => {
            kind == CapabilityKind::Property
                && writes
                    .iter()
                    .any(|write| write.thing == thing_id && write.property == key)
        }
        ActionKind::ThingInvoke(action) => {
            kind == CapabilityKind::Action && action.thing == thing_id && action.action == key
        }
        _ => false,
    })
}

struct SaveGates {
    tasks: Arc<SaveGate>,
    schedules: Arc<SaveGate>,
    commands: Arc<SaveGate>,
    states: Arc<SaveGate>,
    things: Arc<SaveGate>,
}

impl SaveGates {
    fn new() -> Self {
        Self {
            tasks: SaveGate::new(),
            schedules: SaveGate::new(),
            commands: SaveGate::new(),
            states: SaveGate::new(),
            things: SaveGate::new(),
        }
    }
}

pub struct AutomationStore {
    paths: CatalogPaths,
    data: RwLock<Arc<AutomationSnapshot>>,
    mutation: AsyncMutex<()>,
    save_gates: SaveGates,
}

impl AutomationStore {
    pub fn new(snapshot: AutomationSnapshot, paths: CatalogPaths) -> Self {
        Self {
            paths,
            data: RwLock::new(Arc::new(snapshot)),
            mutation: AsyncMutex::new(()),
            save_gates: SaveGates::new(),
        }
    }

    /// Shares the current catalog without cloning it. Hot paths (message-trigger
    /// evaluation, scheduling, and list requests) read the catalog per event; a
    /// cheap `Arc` clone keeps them from paying a full catalog copy each time.
    pub fn snapshot(&self) -> Arc<AutomationSnapshot> {
        self.data.read().clone()
    }

    pub fn task(&self, id: &str) -> Option<TaskDefinition> {
        self.data.read().tasks.get(id).cloned()
    }

    pub fn replace_snapshot(&self, snapshot: Arc<AutomationSnapshot>) {
        *self.data.write() = snapshot;
    }

    /// Replaces the shared `location` / `timezone` defaults in `schedules.yaml`.
    pub fn set_schedule_defaults(&self, location: Option<Location>, timezone: Option<String>) {
        self.mutate(|data| {
            data.location = location;
            data.timezone = timezone;
        });
    }

    pub fn update_tasks(&self, update: impl FnOnce(&mut BTreeMap<String, TaskDefinition>)) {
        self.mutate(|data| update(&mut data.tasks));
    }

    pub fn update_schedules(&self, update: impl FnOnce(&mut BTreeMap<String, ScheduleDefinition>)) {
        self.mutate(|data| update(&mut data.schedules));
    }

    pub fn update_commands(&self, update: impl FnOnce(&mut BTreeMap<String, CommandDefinition>)) {
        self.mutate(|data| update(&mut data.commands));
    }

    /// Builds the replacement snapshot before taking the write lock. Catalog
    /// writers hold the async `mutation` lock for the whole API operation, so
    /// this keeps readers (message-trigger evaluation, schedules, lists) from
    /// waiting on a full catalog clone.
    fn mutate(&self, update: impl FnOnce(&mut AutomationSnapshot)) {
        let mut next = (*self.snapshot()).clone();
        update(&mut next);
        *self.data.write() = Arc::new(next);
    }

    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutation.lock().await
    }

    pub async fn save_tasks(&self) -> Result<(), ConfigError> {
        let file = TasksFile {
            tasks: self.snapshot().tasks.values().cloned().collect(),
        };
        save_catalog(
            self.save_gates.tasks.clone(),
            self.paths.tasks.clone(),
            file,
        )
        .await
    }

    pub async fn save_schedules(&self) -> Result<(), ConfigError> {
        let snapshot = self.snapshot();
        let file = SchedulesFile {
            location: snapshot.location,
            timezone: snapshot.timezone.clone(),
            schedules: snapshot.schedules.values().cloned().collect(),
        };
        save_catalog(
            self.save_gates.schedules.clone(),
            self.paths.schedules.clone(),
            file,
        )
        .await
    }

    pub async fn save_commands(&self) -> Result<(), ConfigError> {
        let file = CommandsFile {
            commands: self.snapshot().commands.values().cloned().collect(),
        };
        save_catalog(
            self.save_gates.commands.clone(),
            self.paths.commands.clone(),
            file,
        )
        .await
    }

    pub async fn save_states(&self) -> Result<(), ConfigError> {
        let file = StatesFile {
            states: self.snapshot().states.values().cloned().collect(),
        };
        save_catalog(
            self.save_gates.states.clone(),
            self.paths.states.clone(),
            file,
        )
        .await
    }

    pub async fn save_things(&self) -> Result<(), ConfigError> {
        let snapshot = self.snapshot();
        let value = crate::things::things_file_value(
            snapshot.things.values().cloned(),
            &snapshot.invalid_things,
        );
        save_catalog(
            self.save_gates.things.clone(),
            self.paths.things.clone(),
            value,
        )
        .await
    }
}

async fn save_catalog<T>(
    gate: Arc<SaveGate>,
    path: std::path::PathBuf,
    value: T,
) -> Result<(), ConfigError>
where
    T: serde::Serialize + Send + 'static,
{
    let revision = gate.next_revision();
    tokio::task::spawn_blocking(move || gate.write(revision, || save_yaml(&path, &value)))
        .await
        .map_err(|error| ConfigError::Task(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::domain::{
        MessageAction, MessageActionPayload, ScheduleTrigger, ServiceRef, StateTarget, TaskAction,
        TaskTrigger,
    };
    use hodeco_contract::utils::Base64Bytes;
    use std::path::PathBuf;

    fn paths() -> CatalogPaths {
        CatalogPaths {
            services: PathBuf::from("services.yaml"),
            tasks: PathBuf::from("tasks.yaml"),
            schedules: PathBuf::from("schedules.yaml"),
            commands: PathBuf::from("commands.yaml"),
            states: PathBuf::from("states.yaml"),
            things: PathBuf::from("things.yaml"),
        }
    }

    #[test]
    fn reports_catalog_usage() {
        let mut task = TaskDefinition {
            id: "evening".to_string(),
            name: "Evening".to_string(),
            ..TaskDefinition::default()
        };
        task.triggers.push(TaskTrigger::Schedule(ScheduleTrigger {
            id: "sunset".to_string(),
            schedule: "before-sunset".to_string(),
            max_runs: None,
        }));
        let snapshot = AutomationSnapshot {
            tasks: BTreeMap::from([(task.id.clone(), task)]),
            schedules: BTreeMap::new(),
            commands: BTreeMap::new(),
            states: BTreeMap::new(),
            things: BTreeMap::new(),
            invalid_things: Vec::new(),
            location: None,
            timezone: None,
        };
        let store = AutomationStore::new(snapshot, paths());
        let snapshot = store.snapshot();
        assert_eq!(snapshot.used_by_schedule("before-sunset"), vec!["evening"]);
        assert!(snapshot.used_by_command("meter").is_empty());
    }

    #[test]
    fn reports_service_usage_through_a_predicate() {
        let alias = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let task = TaskDefinition {
            id: "send".to_string(),
            name: "Send".to_string(),
            actions: vec![TaskAction {
                id: "send".to_string(),
                kind: ActionKind::Message(MessageAction {
                    message: MessageActionPayload {
                        service: alias.clone(),
                        payload: Base64Bytes::default(),
                        ttl: None,
                    },
                }),
            }],
            ..TaskDefinition::default()
        };
        let state = StateDefinition {
            id: "dashboard".to_string(),
            name: "Dashboard".to_string(),
            targets: vec![StateTarget {
                id: "switch".to_string(),
                name: "Switch".to_string(),
                service: alias.clone(),
                addresses: Vec::new(),
                interval: None,
                deprioritize_on_update: false,
                probes: Vec::new(),
            }],
            ..StateDefinition::default()
        };
        let store = AutomationStore::new(
            AutomationSnapshot {
                tasks: BTreeMap::from([(task.id.clone(), task)]),
                schedules: BTreeMap::new(),
                commands: BTreeMap::new(),
                states: BTreeMap::from([(state.id.clone(), state)]),
                things: BTreeMap::new(),
                invalid_things: Vec::new(),
                location: None,
                timezone: None,
            },
            paths(),
        );
        let snapshot = store.snapshot();
        let matches = |service: &ServiceRef| service == &alias;
        assert_eq!(snapshot.tasks_using_service(matches), vec!["send"]);
        assert_eq!(snapshot.states_using_service(matches), vec!["dashboard"]);
    }

    #[test]
    fn snapshots_keep_schedule_defaults() {
        let snapshot = AutomationSnapshot {
            tasks: BTreeMap::new(),
            schedules: BTreeMap::new(),
            commands: BTreeMap::new(),
            states: BTreeMap::new(),
            things: BTreeMap::new(),
            invalid_things: Vec::new(),
            location: None,
            timezone: Some("Europe/Berlin".to_string()),
        };
        let store = AutomationStore::new(snapshot, paths());
        assert_eq!(store.snapshot().timezone.as_deref(), Some("Europe/Berlin"));
    }

    #[test]
    fn schedule_context_uses_utc_when_no_timezone_is_available() {
        let store = AutomationStore::new(
            AutomationSnapshot {
                tasks: BTreeMap::new(),
                schedules: BTreeMap::new(),
                commands: BTreeMap::new(),
                states: BTreeMap::new(),
                things: BTreeMap::new(),
                invalid_things: Vec::new(),
                location: None,
                timezone: None,
            },
            paths(),
        );
        let context = store.snapshot().schedule_context(None);
        assert_eq!(context.default_timezone, Some(chrono_tz::UTC));
    }
}
