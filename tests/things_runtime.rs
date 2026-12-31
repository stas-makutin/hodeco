//! Thing write/invoke/bulk runtime tests using a scripted serial port.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use hodeco::app::AppState;
use hodeco::automation::engine::ThingTriggerTimers;
use hodeco::automation::runtime::TaskRuntime;
use hodeco::automation::store::{AutomationSnapshot, AutomationStore};
use hodeco::config::{CatalogPaths, ConfigStore, ServicesStore};
use hodeco::events;
use hodeco::history::{LatestStore, MessageHistory, StateHistory, TaskHistory};
use hodeco::messages::MessageStore;
use hodeco::services::ServiceError;
use hodeco::services::discovery::{DiscoveryBackend, DiscoveryRegistry};
use hodeco::services::registry::ServiceRegistry;
use hodeco::services::serial::{Port, PortOpener, SerialSettings};
use hodeco::states::{CompiledStates, StateRuntime};
use hodeco::things::runtime::ThingRuntime;
use hodeco_contract::config::Config;
use hodeco_contract::domain::{
    ActionKind, DiscoveryEntry, MessageState, ParamValues, RunOutcome, ServiceKey, ServiceRef,
    StateSource, TaskAction, TaskDefinition, TaskTrigger, ThingBinding, ThingCondition,
    ThingConditionOp, ThingDefinition, ThingInvokeAction, ThingPropertyDef, ThingTrigger,
    ThingTriggerMode, ThingWriteEntry,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ScriptedOpener {
    port: Mutex<Option<Port>>,
}

impl PortOpener for ScriptedOpener {
    fn open(
        &self,
        _entry: String,
        _settings: SerialSettings,
    ) -> Pin<Box<dyn Future<Output = io::Result<Port>> + Send + 'static>> {
        let port = self.port.lock().unwrap().take();
        Box::pin(
            async move { port.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no port")) },
        )
    }

    fn probe_on_connect(&self) -> bool {
        false
    }
}

struct NoDiscovery;

impl DiscoveryBackend for NoDiscovery {
    fn discover(
        &self,
        _protocol: hodeco_contract::catalog::ProtocolId,
        _transport: hodeco_contract::catalog::TransportId,
        _params: ParamValues,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<DiscoveryEntry>, ServiceError>> + Send + 'static>>
    {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn thing(id: &str, node: u8) -> ThingDefinition {
    ThingDefinition {
        id: id.to_string(),
        title: id.to_string(),
        description: String::new(),
        location: None,
        scopes: Vec::new(),
        metadata: Default::default(),
        history: None,
        bindings: BTreeMap::from([(
            "main".to_string(),
            ThingBinding {
                network: "ZW".to_string(),
                node: Some(node),
                eui64: None,
                endpoint: None,
            },
        )]),
        properties: BTreeMap::from([(
            "level".to_string(),
            ThingPropertyDef {
                title: None,
                description: None,
                poll: None,
                history: false,
                binding: "main".to_string(),
                codec: "multilevelSwitch".to_string(),
                params: BTreeMap::new(),
            },
        )]),
        actions: BTreeMap::from([(
            "toggle".to_string(),
            hodeco_contract::domain::ThingActionDef {
                title: None,
                description: None,
                binding: "main".to_string(),
                codec: "multilevelSwitchToggle".to_string(),
                params: BTreeMap::new(),
            },
        )]),
        events: BTreeMap::new(),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    }
}

fn test_tasks() -> BTreeMap<String, TaskDefinition> {
    BTreeMap::from([
        (
            "sync-level".to_string(),
            TaskDefinition {
                id: "sync-level".to_string(),
                name: "Sync level".to_string(),
                triggers: vec![TaskTrigger::Thing(ThingTrigger {
                    id: "level-high".to_string(),
                    thing: "lamp-a".to_string(),
                    property: Some("level".to_string()),
                    event: None,
                    conditions: vec![ThingCondition {
                        field: None,
                        op: ThingConditionOp::Gt,
                        value: json!(20),
                    }],
                    mode: Some(ThingTriggerMode::Match),
                    for_duration: None,
                })],
                actions: vec![TaskAction {
                    id: "write-b".to_string(),
                    kind: ActionKind::ThingWrite(vec![ThingWriteEntry {
                        thing: "lamp-b".to_string(),
                        property: "level".to_string(),
                        value: json!(10),
                    }]),
                }],
                ..TaskDefinition::default()
            },
        ),
        (
            "toggle-lamp".to_string(),
            TaskDefinition {
                id: "toggle-lamp".to_string(),
                name: "Toggle lamp".to_string(),
                triggers: Vec::new(),
                actions: vec![TaskAction {
                    id: "toggle".to_string(),
                    kind: ActionKind::ThingInvoke(ThingInvokeAction {
                        thing: "lamp-a".to_string(),
                        action: "toggle".to_string(),
                        input: None,
                    }),
                }],
                ..TaskDefinition::default()
            },
        ),
        (
            "mixed-write".to_string(),
            TaskDefinition {
                id: "mixed-write".to_string(),
                name: "Mixed write".to_string(),
                triggers: Vec::new(),
                actions: vec![TaskAction {
                    id: "writes".to_string(),
                    kind: ActionKind::ThingWrite(vec![
                        ThingWriteEntry {
                            thing: "lamp-a".to_string(),
                            property: "level".to_string(),
                            value: json!(15),
                        },
                        ThingWriteEntry {
                            thing: "missing".to_string(),
                            property: "level".to_string(),
                            value: json!(1),
                        },
                    ]),
                }],
                ..TaskDefinition::default()
            },
        ),
    ])
}

fn default_things() -> BTreeMap<String, ThingDefinition> {
    BTreeMap::from([
        ("lamp-a".to_string(), thing("lamp-a", 5)),
        ("lamp-b".to_string(), thing("lamp-b", 6)),
        (
            "empty".to_string(),
            ThingDefinition {
                id: "empty".to_string(),
                title: "Empty".to_string(),
                ..ThingDefinition::default()
            },
        ),
    ])
}

async fn test_state(device: Port) -> (AppState, ServiceKey, CancellationToken) {
    test_state_with_tasks(device, BTreeMap::new()).await
}

async fn test_state_with_tasks(
    device: Port,
    tasks: BTreeMap<String, TaskDefinition>,
) -> (AppState, ServiceKey, CancellationToken) {
    test_state_with_catalog(device, tasks, default_things()).await
}

async fn test_state_with_catalog(
    device: Port,
    tasks: BTreeMap<String, TaskDefinition>,
    things: BTreeMap<String, ThingDefinition>,
) -> (AppState, ServiceKey, CancellationToken) {
    let dir = std::env::temp_dir().join(format!("hodeco-things-runtime-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let cancel = CancellationToken::new();
    let opener = Arc::new(ScriptedOpener {
        port: Mutex::new(Some(device)),
    });
    let store = Arc::new(MessageStore::new(1024 * 1024));
    let registry = Arc::new(ServiceRegistry::new(store.clone(), opener, &cancel));
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "TEST".to_string(),
    };
    registry
        .add(key.clone(), &ParamValues::new(), Some("ZW".to_string()))
        .unwrap();
    let reference = ServiceRef::from(&key);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let running = registry
            .status(&reference)
            .is_ok_and(|status| status.state == hodeco_contract::domain::ServiceState::Running);
        if running {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "service did not start"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let config = Config::default();
    let snapshot = AutomationSnapshot {
        tasks,
        schedules: BTreeMap::new(),
        commands: BTreeMap::new(),
        states: BTreeMap::new(),
        things,
        invalid_things: Vec::new(),
        location: None,
        timezone: None,
    };
    let catalogs = dir.join("catalogs");
    let paths = CatalogPaths {
        services: catalogs.join("services.yaml"),
        tasks: catalogs.join("tasks.yaml"),
        schedules: catalogs.join("schedules.yaml"),
        commands: catalogs.join("commands.yaml"),
        states: catalogs.join("states.yaml"),
        things: catalogs.join("things.yaml"),
    };
    let automation = Arc::new(AutomationStore::new(snapshot.clone(), paths));
    let mut message_config = config.history.messages.clone();
    message_config.dir = dir.join("messages");
    let message_history =
        Arc::new(MessageHistory::open(&message_config, None, config.history.on_corrupt).unwrap());
    let (history, _) = TaskHistory::open(
        dir.join("tasks"),
        1024,
        None,
        config.history.on_corrupt,
        &Default::default(),
    );
    let (state_history, _) = StateHistory::open(
        dir.join("states"),
        1024,
        None,
        config.history.on_corrupt,
        &Default::default(),
    );
    let compiled = Arc::new(CompiledStates::compile(&snapshot, &registry));
    let state_runtime = Arc::new(StateRuntime::new(
        config.state_engine.clone(),
        compiled,
        Vec::new(),
    ));
    let events = events::channel();
    let resync = tokio::sync::broadcast::channel(1).0;
    let state = AppState {
        config: Arc::new(config.clone()),
        config_store: Arc::new(ConfigStore::new(None, config.clone())),
        services_store: Arc::new(ServicesStore::new(None, Vec::new())),
        automation,
        runtime: Arc::new(TaskRuntime::new(config.task_engine.max_concurrent_runs)),
        history: Arc::new(history),
        message_history,
        state_history: Arc::new(state_history),
        latest_store: Arc::new(LatestStore::new(
            dir.join("states"),
            dir.join("things"),
            None,
        )),
        state_runtime,
        thing_runtime: Arc::new(ThingRuntime::new()),
        thing_timers: Arc::new(ThingTriggerTimers::default()),
        run_feed: Arc::new(hodeco::automation::feed::RunFeed::new(
            &config.task_engine.run_feed,
        )),
        registry,
        discovery: Arc::new(DiscoveryRegistry::new(Arc::new(NoDiscovery), &cancel)),
        store,
        events,
        resync,
        cancel: cancel.clone(),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        restart_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        started_at: Utc::now(),
        system_timezone: None,
    };
    state.thing_runtime.seed_values(&state);
    state.thing_runtime.seed_statuses(&state);
    (state, key, cancel)
}

async fn read_frame(host: &mut tokio::io::DuplexStream) -> Vec<u8> {
    let mut header = [0_u8; 2];
    tokio::time::timeout(Duration::from_secs(1), host.read_exact(&mut header))
        .await
        .expect("frame header timeout")
        .expect("frame header");
    assert_eq!(header[0], 0x01, "SOF");
    let mut body = vec![0_u8; header[1] as usize];
    tokio::time::timeout(Duration::from_secs(1), host.read_exact(&mut body))
        .await
        .expect("frame body timeout")
        .expect("frame body");
    let mut frame = header.to_vec();
    frame.extend_from_slice(&body);
    frame
}

fn send_data_callback(callback_id: u8, status: u8) -> Vec<u8> {
    hodeco_zwave::framing::request(&[hodeco_zwave::framing::SERIAL_SEND_DATA, callback_id, status])
}

#[tokio::test]
async fn thing_without_bindings_is_unavailable() {
    let (device, _host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state(Box::new(device)).await;
    let (overall, bindings) = state
        .thing_runtime
        .current_status_snapshot("empty")
        .expect("empty thing status");
    assert_eq!(overall, hodeco_contract::domain::ThingState::Unavailable);
    assert!(bindings.is_empty());
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn tracked_thing_write_waits_for_callback_and_applies_optimistic_value() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state(Box::new(device)).await;
    let writer = state.clone();
    let task = tokio::spawn(async move {
        hodeco::things::service::execute_write(&writer, "lamp-a", "level", json!(42), Some(1000))
            .await
    });
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[2], 0x00);
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 5);
    assert_eq!(frame[5], 3);
    assert_eq!(frame[6], 0x26);
    assert_eq!(frame[7], 0x01);
    assert_eq!(frame[8], 42);
    assert_eq!(frame[frame.len() - 2], 0xF0);
    host.write_all(&[0x06]).await.unwrap();
    host.write_all(&send_data_callback(0xF0, 0)).await.unwrap();
    let result = task.await.unwrap().expect("write succeeds");
    assert_eq!(result.state, MessageState::Outgoing);
    assert_eq!(result.value, json!(42));
    let latest = state
        .thing_runtime
        .latest_value("lamp-a", "level")
        .expect("optimistic latest");
    assert_eq!(latest.value, json!(42));
    assert_eq!(latest.source, StateSource::Optimistic);
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn binding_endpoint_zero_uses_root_frame_without_multichannel_encapsulation() {
    let mut lamp = thing("lamp-a", 5);
    lamp.bindings
        .get_mut("main")
        .expect("main binding")
        .endpoint = Some(0);
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state_with_catalog(
        Box::new(device),
        BTreeMap::new(),
        BTreeMap::from([("lamp-a".to_string(), lamp)]),
    )
    .await;
    assert_eq!(
        state.state_runtime.compiled().things["lamp-a"].bindings["main"].endpoint,
        None
    );
    let writer = state.clone();
    let task = tokio::spawn(async move {
        hodeco::things::service::execute_write(&writer, "lamp-a", "level", json!(42), Some(1000))
            .await
    });
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 5);
    assert_eq!(frame[5], 3, "command data has no Multi Channel header");
    assert_eq!(&frame[6..9], &[0x26, 0x01, 42]);
    host.write_all(&[0x06]).await.unwrap();
    host.write_all(&send_data_callback(0xF0, 0)).await.unwrap();
    let result = task.await.unwrap().expect("write succeeds");
    assert_eq!(result.state, MessageState::Outgoing);
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn failed_send_callback_keeps_optimistic_value_and_reports_failed_state() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state(Box::new(device)).await;
    let writer = state.clone();
    let task = tokio::spawn(async move {
        hodeco::things::service::execute_write(&writer, "lamp-a", "level", json!(17), Some(1000))
            .await
    });
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[8], 17);
    host.write_all(&[0x06]).await.unwrap();
    host.write_all(&send_data_callback(0xF0, 1)).await.unwrap();
    let result = task.await.unwrap().expect("write queued");
    assert_eq!(result.state, MessageState::OutgoingFailed);
    let latest = state.thing_runtime.latest_value("lamp-a", "level").unwrap();
    assert_eq!(latest.value, json!(17));
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn invoke_switches_the_multilevel_toggle_action() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state(Box::new(device)).await;
    let invoker = state.clone();
    let task = tokio::spawn(async move {
        hodeco::things::service::execute_invoke(&invoker, "lamp-a", "toggle", None, Some(1000))
            .await
    });
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 5);
    assert_eq!(frame[5], 2);
    assert_eq!(frame[6], 0x29);
    assert_eq!(frame[7], 0x01);
    assert_eq!(frame[frame.len() - 2], 0xF0);
    host.write_all(&[0x06]).await.unwrap();
    host.write_all(&send_data_callback(0xF0, 0)).await.unwrap();
    let result = task.await.unwrap().expect("invoke succeeds");
    assert_eq!(result.state, MessageState::Outgoing);
    assert_eq!(result.action, "toggle");
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn bulk_write_uses_multicast_for_matching_targets() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state(Box::new(device)).await;
    let writes = vec![
        hodeco::things::service::ThingWriteRequest {
            thing: "lamp-a".to_string(),
            property: "level".to_string(),
            value: json!(33),
        },
        hodeco::things::service::ThingWriteRequest {
            thing: "lamp-b".to_string(),
            property: "level".to_string(),
            value: json!(33),
        },
    ];
    let executor = state.clone();
    let task =
        tokio::spawn(
            async move { hodeco::things::service::execute_writes(&executor, &writes).await },
        );
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x14, "SendDataMulti");
    assert_eq!(frame[4], 2);
    assert_eq!(frame[5], 5);
    assert_eq!(frame[6], 6);
    assert_eq!(frame[frame.len() - 2], 0xF0);
    let (batches, results) = task.await.unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].mode, 1);
    assert_eq!(batches[0].count, 2);
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .all(|row| row.batch == Some(0) && row.e.is_none())
    );
    assert_eq!(
        state
            .thing_runtime
            .latest_value("lamp-a", "level")
            .unwrap()
            .value,
        json!(33)
    );
    assert_eq!(
        state
            .thing_runtime
            .latest_value("lamp-b", "level")
            .unwrap()
            .value,
        json!(33)
    );
    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn thing_property_trigger_runs_thing_write_and_applies_optimistic_state() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state_with_tasks(Box::new(device), test_tasks()).await;
    let mut events = state.events.subscribe();
    let change = hodeco::things::runtime::ThingPropertyChange {
        thing: "lamp-a".to_string(),
        property: "level".to_string(),
        value: json!(42),
        previous: Some(json!(10)),
        source: StateSource::Optimistic,
        time: Utc::now(),
        message_id: None,
    };
    hodeco::automation::engine::handle_thing_property_changes(&state, &[change], &[]);
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 6);
    assert_eq!(frame[5], 3);
    assert_eq!(frame[6], 0x26);
    assert_eq!(frame[7], 0x01);
    assert_eq!(frame[8], 10);

    let finished = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(hodeco::events::Event::TaskRunFinished(notification))
                    if notification.task_id == "sync-level" =>
                {
                    break notification;
                }
                Ok(_) => {}
                Err(error) => panic!("event stream ended: {error}"),
            }
        }
    })
    .await
    .expect("task run finished");
    assert_eq!(finished.outcome, RunOutcome::Succeeded);
    assert_eq!(
        finished.trigger.kind,
        hodeco_contract::domain::TriggerType::Thing
    );
    let run = state
        .run_feed
        .get("sync-level", finished.id)
        .expect("run detail");
    let write = run.actions[0]
        .thing_write
        .as_ref()
        .expect("thing write record");
    assert_eq!(write.writes.len(), 1);
    assert_eq!(write.writes[0].thing, "lamp-b");
    assert_eq!(write.writes[0].property, "level");
    assert_eq!(write.writes[0].batch, Some(0));
    assert_eq!(
        write.writes[0].message_id,
        Some(write.batches[0].message_id)
    );
    assert_eq!(write.batches[0].mode, 0);
    let latest = state
        .thing_runtime
        .latest_value("lamp-b", "level")
        .expect("optimistic latest");
    assert_eq!(latest.value, json!(10));
    assert_eq!(latest.source, StateSource::Optimistic);

    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn manual_task_invokes_thing_action_on_enqueue() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state_with_tasks(Box::new(device), test_tasks()).await;
    let mut events = state.events.subscribe();
    let run_id =
        hodeco::automation::engine::fire_manual(&state, "toggle-lamp", None, None, BTreeMap::new())
            .expect("fire manual task");
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 5);
    assert_eq!(frame[6], 0x29);
    assert_eq!(frame[7], 0x01);
    let finished = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(hodeco::events::Event::TaskRunFinished(notification))
                    if notification.task_id == "toggle-lamp" =>
                {
                    break notification;
                }
                Ok(_) => {}
                Err(error) => panic!("event stream ended: {error}"),
            }
        }
    })
    .await
    .expect("task run finished");
    assert_eq!(finished.id, run_id);
    assert_eq!(finished.outcome, RunOutcome::Succeeded);
    let run = state
        .run_feed
        .get("toggle-lamp", run_id)
        .expect("run detail");
    let invoke = run.actions[0]
        .thing_invoke
        .as_ref()
        .expect("thing invoke record");
    assert_eq!(invoke.thing, "lamp-a");
    assert_eq!(invoke.action, "toggle");
    assert!(invoke.message_id.is_some());
    assert!(invoke.error.is_none());
    assert!(
        state
            .thing_runtime
            .latest_value("lamp-a", "level")
            .is_none(),
        "invoke must not apply a synchronous optimistic property update"
    );

    cancel.cancel();
    state.registry.shutdown().await;
}

#[tokio::test]
async fn partial_task_thing_write_fails_but_keeps_accepted_optimistic_write() {
    let (device, mut host) = tokio::io::duplex(4096);
    let (state, _key, cancel) = test_state_with_tasks(Box::new(device), test_tasks()).await;
    let mut events = state.events.subscribe();
    let run_id =
        hodeco::automation::engine::fire_manual(&state, "mixed-write", None, None, BTreeMap::new())
            .expect("fire mixed write");
    let frame = read_frame(&mut host).await;
    assert_eq!(frame[3], 0x13);
    assert_eq!(frame[4], 5);
    assert_eq!(frame[6], 0x26);
    assert_eq!(frame[7], 0x01);
    assert_eq!(frame[8], 15);
    let finished = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(hodeco::events::Event::TaskRunFinished(notification))
                    if notification.task_id == "mixed-write" =>
                {
                    break notification;
                }
                Ok(_) => {}
                Err(error) => panic!("event stream ended: {error}"),
            }
        }
    })
    .await
    .expect("task run finished");
    assert_eq!(finished.id, run_id);
    assert_eq!(finished.outcome, RunOutcome::Failed);
    let run = state
        .run_feed
        .get("mixed-write", run_id)
        .expect("run detail");
    let write = run.actions[0]
        .thing_write
        .as_ref()
        .expect("thing write record");
    assert_eq!(write.writes.len(), 2);
    assert!(write.writes[0].batch.is_some());
    assert!(write.writes[0].error.is_none());
    assert_eq!(write.writes[1].error_code, Some(36));
    assert!(write.writes[1].error.is_some());
    assert_eq!(write.batches.len(), 1);
    let latest = state
        .thing_runtime
        .latest_value("lamp-a", "level")
        .expect("accepted write stays optimistic");
    assert_eq!(latest.value, json!(15));

    cancel.cancel();
    state.registry.shutdown().await;
}
