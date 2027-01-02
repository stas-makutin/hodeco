use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use hodeco::app::AppState;
use hodeco::automation::store::{AutomationSnapshot, AutomationStore};
use hodeco::automation::{engine as automation_engine, runtime::TaskRuntime};
use hodeco::config::{CatalogPaths, ConfigStore, ServicesStore};
use hodeco::events::{self, Event};
use hodeco::history::{MessageHistory, StateHistory, TaskHistory};
use hodeco::http;
use hodeco::messages::{MessageStore, StoreEvent};
use hodeco::services::ServiceError;
use hodeco::services::discovery::{DiscoveryBackend, DiscoveryRegistry};
use hodeco::services::registry::ServiceRegistry;
use hodeco::states::{CompiledStates, StateRuntime};
use hodeco_contract::config::{Config, ServicesFile};
use hodeco_contract::domain::{
    DiscoveryEntry, Message, MessageState, ParamValues, ServiceKey, ServiceRef, StateRecord,
    StateSource,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct EmptyDiscovery;

impl DiscoveryBackend for EmptyDiscovery {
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

fn app(config: Config) -> (AppState, CancellationToken) {
    app_with_config_store(ConfigStore::new(None, config))
}

fn app_with_config_path(config: Config, path: PathBuf) -> (AppState, CancellationToken) {
    let services_path = hodeco::config::catalog_path(&path, &config).services;
    app_with_state(ConfigStore::new(Some(path), config), Some(services_path))
}

fn app_with_config_store(config_store: ConfigStore) -> (AppState, CancellationToken) {
    app_with_state(config_store, None)
}

fn app_with_state(
    config_store: ConfigStore,
    services_path: Option<PathBuf>,
) -> (AppState, CancellationToken) {
    let catalog_dir = std::env::temp_dir().join(format!("hodeco-http-{}", uuid::Uuid::new_v4()));
    app_with_state_in(config_store, services_path, catalog_dir)
}

fn app_with_state_in(
    config_store: ConfigStore,
    services_path: Option<PathBuf>,
    catalog_dir: PathBuf,
) -> (AppState, CancellationToken) {
    let automation_snapshot = AutomationSnapshot::default();
    app_with_snapshot_in(
        config_store,
        services_path,
        catalog_dir,
        automation_snapshot,
    )
}

fn app_with_snapshot_in(
    config_store: ConfigStore,
    services_path: Option<PathBuf>,
    catalog_dir: PathBuf,
    automation_snapshot: AutomationSnapshot,
) -> (AppState, CancellationToken) {
    let cancel = CancellationToken::new();
    let store = Arc::new(MessageStore::new(1024 * 1024));
    let registry = Arc::new(ServiceRegistry::with_defaults(store.clone(), &cancel));
    let discovery = Arc::new(DiscoveryRegistry::new(Arc::new(EmptyDiscovery), &cancel));
    let events = events::channel();
    let resync = tokio::sync::broadcast::channel(1).0;
    let config = config_store.snapshot();
    let services_store = Arc::new(ServicesStore::new(services_path, Vec::new()));
    let automation = Arc::new(AutomationStore::new(
        automation_snapshot.clone(),
        CatalogPaths {
            services: catalog_dir.join("services.yaml"),
            tasks: catalog_dir.join("tasks.yaml"),
            schedules: catalog_dir.join("schedules.yaml"),
            commands: catalog_dir.join("commands.yaml"),
            states: catalog_dir.join("states.yaml"),
            things: catalog_dir.join("things.yaml"),
        },
    ));
    let history_dir = catalog_dir.join("task-history");
    let mut message_config = config.history.messages.clone();
    message_config.dir = catalog_dir.join("messages");
    let message_history =
        Arc::new(MessageHistory::open(&message_config, None, config.history.on_corrupt).unwrap());
    let (history, _) = TaskHistory::open(
        history_dir,
        config.history.tasks.segment_size.as_bytes(),
        None,
        config.history.on_corrupt,
        &Default::default(),
    );
    let history = Arc::new(history);
    let state_history_dir = catalog_dir.join("state-history");
    let (state_history, _) = StateHistory::open(
        state_history_dir.clone(),
        config.history.states.segment_size.as_bytes(),
        None,
        config.history.on_corrupt,
        &Default::default(),
    );
    let state_history = Arc::new(state_history);
    let compiled_states = Arc::new(CompiledStates::compile(&automation_snapshot, &registry));
    let state_runtime = Arc::new(StateRuntime::new(
        config.state_engine.clone(),
        compiled_states,
        Vec::new(),
    ));
    let latest_store = Arc::new(hodeco::history::LatestStore::new(
        state_history_dir.clone(),
        catalog_dir.join("thing-history"),
        None,
    ));
    let run_feed = Arc::new(hodeco::automation::feed::RunFeed::new(
        &config.task_engine.run_feed,
    ));
    let runtime = Arc::new(TaskRuntime::new(config.task_engine.max_concurrent_runs));
    let state = AppState {
        config: Arc::new(config),
        config_store: Arc::new(config_store),
        services_store,
        automation,
        runtime,
        history,
        message_history,
        state_history,
        latest_store,
        state_runtime,
        thing_runtime: Arc::new(hodeco::things::runtime::ThingRuntime::new()),
        thing_timers: Arc::new(hodeco::automation::engine::ThingTriggerTimers::default()),
        run_feed,
        registry,
        discovery,
        store,
        events,
        resync,
        cancel: cancel.clone(),
        shutting_down: Arc::new(AtomicBool::new(false)),
        restart_requested: Arc::new(AtomicBool::new(false)),
        started_at: Utc::now(),
        system_timezone: None,
    };
    (state, cancel)
}

async fn send(state: &AppState, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = http::router(state.clone())
        .oneshot(request)
        .await
        .expect("router is infallible");
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collection")
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

fn rpc_request(body: impl Into<Body>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/rpc")
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.into())
        .unwrap()
}

fn body_json(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("JSON response")
}

async fn rpc_json(state: &AppState, method: &str, params: Value) -> Value {
    // The catalog add/update methods take a definition directly. Keep old test
    // fixtures readable by unwrapping a single definition wrapper here.
    let mut params = if (method.ends_with(".add") || method.ends_with(".update"))
        && params.as_object().is_some_and(|object| object.len() == 1)
    {
        ["task", "state", "schedule", "command"]
            .into_iter()
            .find_map(|key| params.get(key).cloned())
            .unwrap_or(params)
    } else {
        params
    };
    if let Some(object) = params.as_object_mut() {
        let rename = match method {
            "tasks.get" | "tasks.remove" | "tasks.purgeHistory" => Some("taskId"),
            "states.remove" => Some("stateId"),
            "schedules.get" | "schedules.remove" => Some("scheduleId"),
            "commands.get" | "commands.remove" => Some("commandId"),
            "discovery.get" | "discovery.cancel" => Some("discoveryId"),
            _ => None,
        };
        if let Some(key) = rename
            && let Some(value) = object.remove(key)
        {
            object.insert("id".to_string(), value);
        }
    }
    let request = json!({ "i": "test", "q": method, "p": params });
    let (status, _headers, body) = send(state, rpc_request(request.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    body.get("p").cloned().unwrap_or_else(|| json!({}))
}

async fn poll_feed(state: &AppState, expected: usize) -> Vec<Value> {
    let mut runs = Vec::new();
    for _ in 0..80 {
        let result = rpc_json(state, "tasks.runFeed", json!({ "limit": 50 })).await;
        runs = result["runs"].as_array().cloned().unwrap_or_default();
        if runs.len() >= expected {
            return runs;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    runs
}

async fn poll_task_idle(state: &AppState, task_id: &str) {
    for _ in 0..80 {
        let result = rpc_json(state, "tasks.status", json!({ "taskIds": [task_id] })).await;
        if result["tasks"][0]["runningRunId"].is_null() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("task '{task_id}' stayed busy");
}

#[tokio::test]
async fn health_reports_ok() {
    let (state, _cancel) = app(Config::default());
    let request = Request::builder()
        .uri("/api/health")
        .body(Body::empty())
        .unwrap();

    let (status, _headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body), json!({"status": "ok"}));
}

#[tokio::test]
async fn state_collectors_crud_and_empty_views() {
    let (state, _cancel) = app(Config::default());
    let result = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(result["states"], json!([]));

    let added = rpc_json(
        &state,
        "states.add",
        json!({
            "id": "dashboard",
            "name": "Dashboard",
            "enabled": true,
            "targets": []
        }),
    )
    .await;
    assert_eq!(added, json!({}));

    let listed = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(listed["states"][0]["name"], "Dashboard");

    let status = rpc_json(
        &state,
        "states.status",
        json!({"stateIds": ["missing", "dashboard"]}),
    )
    .await;
    assert_eq!(status["states"][0]["id"], "missing");
    assert_eq!(status["states"][0]["valid"], false);
    assert_eq!(status["states"][1]["id"], "dashboard");
    assert!(status["states"][1].get("valid").is_none());

    let latest = rpc_json(&state, "states.latest", json!({"stateIds": ["dashboard"]})).await;
    assert_eq!(latest["points"], json!([]));

    let log = rpc_json(&state, "states.log", json!({"stateId": "dashboard"})).await;
    assert_eq!(log["records"], json!([]));

    rpc_json(&state, "states.remove", json!({"id": "dashboard"})).await;
    let listed = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(listed["states"], json!([]));
}

#[tokio::test]
async fn state_find_record_returns_log_index() {
    let (state, _cancel) = app(Config::default());
    let record = StateRecord {
        id: uuid::Uuid::new_v4(),
        time: Utc::now(),
        state_id: "dashboards".to_string(),
        target_id: "switches".to_string(),
        probe_id: "switch".to_string(),
        device: "5".to_string(),
        service: ServiceRef::Key {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "COM3".to_string(),
        },
        source: StateSource::Polled,
        message_id: None,
        payload: Base64Bytes::from(vec![1, 2, 3]),
    };
    state
        .state_history
        .set_limits(std::collections::BTreeMap::from([(
            "dashboards".to_string(),
            hodeco_contract::domain::StateHistoryConfig::default(),
        )]));
    state.state_history.append(&record).unwrap();
    state.state_history.flush().unwrap();

    let found = rpc_json(
        &state,
        "states.findRecord",
        json!({"id": record.id, "stateId": "dashboards"}),
    )
    .await;
    assert_eq!(found["index"], 0, "{found}");
    assert_eq!(found["total"], 1, "{found}");
    assert_eq!(found["record"]["i"], record.id.to_string(), "{found}");
    assert_eq!(found["record"]["b"], "AQID", "{found}");
    assert_eq!(found["states"][0]["id"], "dashboards", "{found}");
    assert_eq!(found["probes"][0]["probeId"], "switch", "{found}");
    assert_eq!(found["services"][0]["entry"], "COM3", "{found}");

    let missing = rpc_json(
        &state,
        "states.findRecord",
        json!({"id": uuid::Uuid::new_v4(), "stateId": "dashboards"}),
    )
    .await;
    assert_eq!(missing["total"], 1, "{missing}");
    assert!(missing.get("record").is_none(), "{missing}");
    assert!(missing.get("index").is_none(), "{missing}");
}

#[tokio::test]
async fn system_restart_marks_a_restart_and_stops_the_runtime() {
    let (state, cancel) = app(Config::default());
    let result = rpc_json(&state, "system.restart", json!({})).await;
    assert_eq!(result, json!({}));
    tokio::time::timeout(Duration::from_secs(1), cancel.cancelled())
        .await
        .expect("restart should cancel the runtime");
    assert!(state.restart_requested.load(Ordering::SeqCst));
}

#[tokio::test]
async fn malformed_json_returns_bad_request() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, _body) = send(&state, rpc_request("{not json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wrong_content_type_returns_unsupported_media_type() {
    let (state, _cancel) = app(Config::default());
    let request = Request::builder()
        .method("POST")
        .uri("/api/rpc")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(r#"{"i":"1","q":"server.info"}"#))
        .unwrap();

    let (status, _headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn oversized_body_returns_payload_too_large() {
    let (state, _cancel) = app(Config::default());
    let body = vec![b' '; http::RPC_BODY_LIMIT + 1];

    let (status, _headers, _body) = send(&state, rpc_request(body)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn invalid_envelope_returns_invalid_request_with_http_ok() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"6","q":"server.info","unknown":true}"#),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    let value = body_json(&body);
    assert_eq!(value["i"], "6");
    assert_eq!(value["e"]["c"], 1);
}

#[tokio::test]
async fn unknown_method_returns_an_rpc_error_with_http_ok() {
    let (state, _cancel) = app(Config::default());

    let (status, headers, body) =
        send(&state, rpc_request(r#"{"i":"1","q":"unknown.method"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let value = body_json(&body);
    assert_eq!(value["i"], "1");
    assert_eq!(value["e"]["c"], 2);
}

#[tokio::test]
async fn server_info_reports_version_and_start_time() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"2","q":"server.info"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["i"], "2");
    assert_eq!(value["p"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["p"]["apiVersion"], "1.0");
    assert!(value["p"]["startedAt"].is_string());
}

#[tokio::test]
async fn invalid_params_return_an_rpc_error() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"services.status","p":{}}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["e"]["c"], 3);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"messages.list","p":{"order":2}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["e"]["c"], 3);
    assert!(
        value["e"]["m"]
            .as_str()
            .unwrap()
            .contains("invalid message order code 2")
    );
}

#[tokio::test]
async fn missing_service_errors_include_the_reference() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"4","q":"services.send","p":{"service":{"alias":"MISSING"},"payload":"AQ=="}}"#,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["e"]["c"], 10);
    assert_eq!(value["e"]["p"]["alias"], "MISSING");
}

#[tokio::test]
async fn services_list_starts_empty() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"5","q":"services.list"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"], json!({"services": []}));
}

#[tokio::test]
async fn message_list_returns_windows_and_find_returns_position() {
    let (state, _cancel) = app(Config::default());
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM3".to_string(),
    };
    let first = state.store.register(&key, &[1], MessageState::Incoming);
    let second = state.store.register(&key, &[2], MessageState::Outgoing);
    let third = state.store.register(&key, &[3], MessageState::Incoming);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"20","q":"messages.list","p":{"order":0,"limit":2}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["storeTotal"], 3);
    assert_eq!(value["p"]["messages"][0]["i"], third.id.to_string());
    assert_eq!(value["p"]["messages"][0]["s"], serde_json::json!(0));
    assert_eq!(value["p"]["messages"][1]["i"], second.id.to_string());
    assert_eq!(value["p"]["messages"][1]["s"], serde_json::json!(1));
    assert_eq!(value["p"]["total"], 3);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"22","q":"messages.list","p":{"order":1,"limit":2,"offset":1}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["total"], 3);
    assert_eq!(value["p"]["messages"][0]["i"], second.id.to_string());
    assert_eq!(value["p"]["messages"][1]["i"], third.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"23","q":"messages.find","p":{"order":1}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["total"], 3);
    assert_eq!(value["p"]["index"], 0);
    assert_eq!(value["p"]["message"]["i"], first.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"24","q":"messages.find","p":{"order":0}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["total"], 3);
    assert_eq!(value["p"]["index"], 2);
    assert_eq!(value["p"]["message"]["i"], third.id.to_string());

    // Exact-ID mode ignores order for location and reports the absolute
    // oldest-first index, while the filter still applies.
    let (status, _headers, body) = send(
        &state,
        rpc_request(format!(
            r#"{{"i":"24b","q":"messages.find","p":{{"id":"{}","order":0}}}}"#,
            second.id
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["index"], 1);
    assert_eq!(value["p"]["total"], 3);
    assert_eq!(value["p"]["message"]["i"], second.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(format!(
            r#"{{"i":"24c","q":"messages.find","p":{{"id":"{}","directions":[0]}}}}"#,
            second.id
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["total"], 2);
    assert!(value["p"].get("message").is_none());
    assert!(value["p"].get("index").is_none());
}

#[tokio::test]
async fn message_list_filters_payload_and_metadata() {
    let (state, _cancel) = app(Config::default());
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM3".to_string(),
    };
    let incoming = state
        .store
        .register(&key, &[0x01, 0x0a, 0x00], MessageState::Incoming);
    state
        .store
        .register(&key, &[0x02, 0x03], MessageState::OutgoingPending);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"25","q":"messages.list","p":{
                "directions":[0],
                "protocols":[1],
                "transports":[1],
                "payload":{"offset":0,"bytes":"AQoA"}
            }}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["storeTotal"], 2);
    assert_eq!(value["p"]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(value["p"]["messages"][0]["i"], incoming.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(Body::from(format!(
            r#"{{"i":"26","q":"messages.list","p":{{"ids":["{}","00000000-0000-0000-0000-000000000000"]}}}}"#,
            incoming.id
        ))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["p"]["total"], 2,
        "ids restrict rows, not the matching total"
    );
    assert_eq!(value["p"]["messages"][0]["i"], incoming.id.to_string());
}

#[tokio::test]
async fn message_history_survives_restart() {
    let dir = std::env::temp_dir().join(format!("hodeco-http-messages-{}", uuid::Uuid::new_v4()));
    let config = Config::default();
    let (state, _cancel) =
        app_with_state_in(ConfigStore::new(None, config.clone()), None, dir.clone());
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM3".to_string(),
    };
    let message = Message::from_key(
        uuid::Uuid::new_v4(),
        Utc::now(),
        &key,
        MessageState::Incoming,
        vec![1, 2, 3],
    );
    state
        .message_history
        .append(&StoreEvent::New {
            key,
            message: message.clone(),
        })
        .unwrap();
    state.message_history.flush().unwrap();
    drop(state);

    let (state, _cancel) = app_with_state_in(ConfigStore::new(None, config), None, dir);
    let history = rpc_json(&state, "messages.list", json!({ "ids": [message.id] })).await;
    assert_eq!(history["storeTotal"], 1, "{history}");
    assert_eq!(
        history["messages"][0]["i"],
        message.id.to_string(),
        "{history}"
    );
    assert_eq!(history["messages"][0]["p"], "AQID", "{history}");
}

#[tokio::test]
async fn removed_snapshot_methods_are_unknown() {
    let (state, _cancel) = app(Config::default());
    for method in ["messages.snapshot", "messages.window", "messages.release"] {
        let (status, _headers, body) = send(
            &state,
            rpc_request(Body::from(format!(
                r#"{{"i":"30","q":"{method}","p":{{}}}}"#
            ))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body_json(&body)["e"]["c"], 2);
    }
}

#[tokio::test]
async fn read_only_methods_return_expected_shapes() {
    let (state, _cancel) = app(Config::default());

    let cases = [
        (
            r#"{"i":"10","q":"protocols.catalog"}"#,
            json!("Z-Wave"),
            json!("/p/protocols/0/name"),
        ),
        (
            r#"{"i":"11","q":"protocols.catalog"}"#,
            json!("Serial"),
            json!("/p/transports/0/name"),
        ),
        (
            r#"{"i":"15","q":"protocols.catalog"}"#,
            json!(1),
            json!("/p/protocols/0/transports/0/id"),
        ),
        (
            r#"{"i":"13","q":"config.get"}"#,
            json!(8180),
            json!("/p/httpServer/port"),
        ),
    ];

    for (request, expected, pointer) in cases {
        let (status, _headers, body) = send(&state, rpc_request(request)).await;
        assert_eq!(status, StatusCode::OK);
        let value = body_json(&body);
        assert_eq!(value.pointer(pointer.as_str().unwrap()).unwrap(), &expected);
    }

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"13b","q":"config.get"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body_json(&body)["p"]["stateEngine"]["maxBackoff"].is_string(),
        "config.get should include stateEngine.maxBackoff"
    );

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"14","q":"messages.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body_json(&body)["p"],
        json!({
            "services": [],
            "messages": [],
            "total": 0,
            "storeTotal": 0
        })
    );

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"15","q":"discovery.get"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 15);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"16","q":"messages.get","p":{"id":"3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 17);
}

#[tokio::test]
async fn exposes_zigbee_protocol_defaults() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"1","q":"protocols.catalog","p":{"protocols":[2]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["protocols"][0]["id"], 2);
    assert_eq!(
        value["p"]["protocols"][0]["description"],
        "Ember EZSP serial frame relay"
    );
    assert_eq!(value["p"]["protocols"][0]["transports"][0]["id"], 1);

    let params = value["p"]["protocols"][0]["transports"][0]["params"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        params
            .iter()
            .any(|param| { param["name"] == "baudRate" && param["default"] == json!(57_600) })
    );
    assert!(
        params
            .iter()
            .any(|param| { param["name"] == "flowControl" && param["default"] == json!("none") })
    );
    assert!(
        params
            .iter()
            .any(|param| { param["name"] == "ashAckTimeout" && param["default"] == json!(1600) })
    );
    assert!(params.iter().any(|param| param["name"] == "ashMaxRetries"));
}

#[tokio::test]
async fn serves_static_assets_spa_fallback_and_gzip() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(site.path().join("index.html"), "<html>index</html>").unwrap();
    std::fs::write(site.path().join("app.js"), "x".repeat(4096)).unwrap();

    let mut config = Config::default();
    config.http_server.static_assets.dir = site.path().to_path_buf();
    let (state, _cancel) = app(config);

    let request = Request::builder()
        .uri("/app.js")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), 4096);

    let request = Request::builder()
        .uri("/some/frontend/route")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"<html>index</html>");

    let request = Request::builder()
        .uri("/app.js")
        .header(header::ACCEPT_ENCODING, "gzip")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
}

#[tokio::test]
async fn static_assets_revalidate_by_modification_time() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(site.path().join("index.html"), "<html>index</html>").unwrap();
    std::fs::write(site.path().join("app.wasm"), b"\0asm\x01\0\0\0").unwrap();

    let mut config = Config::default();
    config.http_server.static_assets.dir = site.path().to_path_buf();
    let (state, _cancel) = app(config);

    let request = Request::builder()
        .uri("/app.wasm")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "application/wasm"
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=0, must-revalidate"
    );
    assert_eq!(
        headers
            .get(header::HeaderName::from_static(
                "cross-origin-opener-policy"
            ))
            .unwrap(),
        "same-origin"
    );
    assert_eq!(
        headers
            .get(header::HeaderName::from_static(
                "cross-origin-embedder-policy"
            ))
            .unwrap(),
        "require-corp"
    );
    let last_modified = headers.get(header::LAST_MODIFIED).unwrap().clone();

    let request = Request::builder()
        .uri("/app.wasm")
        .header(header::IF_MODIFIED_SINCE, last_modified)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(headers.get(header::LAST_MODIFIED).is_some());
    assert!(body.is_empty());

    let request = Request::builder()
        .uri("/missing.wasm")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let request = Request::builder()
        .uri("/some/frontend/route")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"<html>index</html>");
}

#[tokio::test]
async fn rejects_requests_with_oversized_headers() {
    let mut config = Config::default();
    config.http_server.max_header_bytes = 256;
    let (state, _cancel) = app(config);

    let request = Request::builder()
        .uri("/api/health")
        .header("x-large", "a".repeat(512))
        .body(Body::empty())
        .unwrap();
    let (status, _headers, _body) = send(&state, request).await;

    assert_eq!(status, StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
}

#[tokio::test]
async fn returns_server_shutting_down_for_new_requests() {
    let (state, _cancel) = app(Config::default());
    state.shutting_down.store(true, Ordering::SeqCst);

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"1","q":"server.info"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 31);
}

#[tokio::test]
async fn service_mutations_are_written_to_the_configuration_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path.clone());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let services_path = dir.path().join("services.yaml");
    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert_eq!(saved.services.len(), 1);
    assert_eq!(saved.services[0].alias.as_deref(), Some("ZW"));
    assert_eq!(saved.services[0].entry, "COM99");

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"2","q":"services.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"]["services"][0]["alias"], json!("ZW"));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"services.alias","p":{"service":{"alias":"ZW"},"alias":"NEW"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert_eq!(saved.services[0].alias.as_deref(), Some("NEW"));

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"4","q":"services.remove","p":{"service":{"alias":"NEW"}}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert!(saved.services.is_empty());
}

#[tokio::test]
async fn service_removal_by_key_detects_alias_references() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);

    let (status, _headers, _body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"2","q":"tasks.add","p":{"id":"uses-zw","name":"Uses ZW","actions":[{"id":"send","message":{"service":{"alias":"ZW"},"payload":"AQ=="}}]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"services.remove","p":{"service":{"protocol":1,"transport":1,"entry":"COM99"}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body_json(&body).get("e").is_none(),
        "service removal is allowed even when tasks reference it: {}",
        String::from_utf8_lossy(&body)
    );
}

#[tokio::test]
async fn exposes_pair_specific_parameter_definitions() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"1","q":"protocols.catalog","p":{"protocols":[1]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = body_json(&body);
    let params = response["p"]["protocols"][0]["transports"][0]["params"]
        .as_array()
        .expect("parameter definitions");
    let data_bits = params
        .iter()
        .find(|definition| definition["name"] == "dataBits")
        .expect("dataBits definition");
    assert!(data_bits.get("const").is_none());
    assert!(
        params
            .iter()
            .any(|definition| definition["name"] == "baudRate")
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"protocols.catalog","p":{"protocols":[999]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["protocols"][0]["id"], 999);
    assert_eq!(value["p"]["protocols"][0]["valid"], false);
}

#[tokio::test]
async fn updates_configuration_without_restarting_runtime_services() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path.clone());

    let mut next = Config::default();
    next.log.file = "updated.log".to_string();
    next.http_server.port = 9999;
    next.state_engine.max_backoff = HumanDuration::from_std(Duration::from_secs(120));
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "1", "q": "config.update",
                "p": {"config": next.clone()}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(
        body["p"]["restartRequired"],
        json!(["log", "httpServer", "stateEngine"])
    );

    let saved = hodeco::config::load(&path).unwrap();
    assert_eq!(saved.http_server.port, 9999);
    assert_eq!(saved.log.file, "updated.log");
    assert_eq!(
        saved.state_engine.max_backoff,
        next.state_engine.max_backoff
    );

    let (status, _headers, body) = send(&state, rpc_request(r#"{"i":"2","q":"config.get"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"]["httpServer"]["port"], 9999);

    let mut invalid = next;
    invalid.http_server.port = 0;
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "3", "q": "config.update",
                "p": {"config": invalid}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 5);
    assert_eq!(hodeco::config::load(&path).unwrap().http_server.port, 9999);
}

#[tokio::test]
async fn config_update_preserves_configured_services() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path.clone());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"protocol":"zwave","transport":"serial","entry":"COM98"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let mut next = Config::default();
    next.log.file = "updated.log".to_string();
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "2", "q": "config.update",
                "p": {"config": next}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(body["p"]["restartRequired"], json!(["log"]));

    let saved = hodeco::config::load(&path).unwrap();
    assert_eq!(saved.log.file, "updated.log");
    let services: ServicesFile =
        hodeco::config::read_yaml(&dir.path().join("services.yaml")).unwrap();
    assert_eq!(services.services.len(), 1);
    assert_eq!(services.services[0].entry, "COM98");
}

#[tokio::test]
async fn updates_service_parameter_overrides_and_writes_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path.clone());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM98","params":{"baudRate":57600}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"2","q":"services.params","p":{"service":{"alias":"ZW"},"params":{"baudRate":9600,"readTimeout":5000}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert!(body.get("p").is_none(), "{body}");

    let saved: ServicesFile = hodeco::config::read_yaml(&dir.path().join("services.yaml")).unwrap();
    assert_eq!(saved.services[0].params.get("baudRate"), Some(&json!(9600)));
    assert_eq!(
        saved.services[0].params.get("readTimeout"),
        Some(&json!("5 s"))
    );

    let listed = rpc_json(&state, "services.list", json!({})).await;
    assert_eq!(listed["services"][0]["params"]["readTimeout"], 5000);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"services.params","p":{"service":{"alias":"ZW"},"params":{}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert!(body.get("p").is_none(), "{body}");

    let saved: ServicesFile = hodeco::config::read_yaml(&dir.path().join("services.yaml")).unwrap();
    assert!(saved.services[0].params.is_empty());
}

#[tokio::test]
async fn rolls_back_service_add_when_config_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.files.services = PathBuf::from("blocked.yaml");
    std::fs::create_dir(dir.path().join("blocked.yaml")).unwrap();
    let (state, _cancel) = app_with_config_path(config, dir.path().join("config.yaml"));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":1,"transport":1,"entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 6);

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"2","q":"services.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"], json!({"services": []}));
}

#[tokio::test]
async fn serves_http_and_websocket_connections() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.bind = "127.0.0.1".to_string();
    config.http_server.port = port;
    let (state, _cancel) = app(config);
    let cancel = CancellationToken::new();
    let server = tokio::spawn(hodeco::http::serve(state, cancel.clone()));
    let address = format!("127.0.0.1:{port}");

    wait_for_listener(&address).await;

    let (mut socket, _) = connect_async(format!("ws://{address}/api/ws"))
        .await
        .expect("websocket connects");
    socket
        .send(WsMessage::Text(
            json!({"i":"1","q":"server.info"}).to_string().into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["i"], "1");
    assert_eq!(response["p"]["version"], env!("CARGO_PKG_VERSION"));

    let mut stream = tokio::net::TcpStream::connect(&address).await.unwrap();
    stream
        .write_all(
            format!("GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("\"status\":\"ok\""), "{response}");

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server shutdown timed out")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn rejects_websocket_connections_over_the_limit() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.bind = "127.0.0.1".to_string();
    config.http_server.port = port;
    config.http_server.max_connections = 1;
    let (state, _cancel) = app(config);
    let cancel = CancellationToken::new();
    let server = tokio::spawn(hodeco::http::serve(state, cancel.clone()));
    let address = format!("127.0.0.1:{port}");

    wait_for_listener(&address).await;

    let (socket, _) = connect_async(format!("ws://{address}/api/ws"))
        .await
        .expect("first websocket connects");

    let mut second = tokio::spawn(connect_async(format!("ws://{address}/api/ws")));
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut second)
            .await
            .is_err(),
        "second websocket must wait for a free connection slot"
    );

    drop(socket);
    let (second_socket, _) = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("second websocket did not connect after the first closed")
        .unwrap()
        .expect("second websocket connects");
    drop(second_socket);

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server shutdown timed out")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn enforces_the_header_read_timeout() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.port = port;
    config.http_server.read_header_timeout = HumanDuration::from_std(Duration::from_millis(100));
    let (address, cancel, server) = start_http_server(config);
    wait_for_listener(&address).await;

    let mut stream = tokio::net::TcpStream::connect(&address).await.unwrap();
    stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: ")
        .await
        .unwrap();

    let started = Instant::now();
    let mut buffer = [0_u8; 256];
    let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer)).await;
    assert!(
        result.is_ok(),
        "server did not enforce readHeaderTimeout: {result:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(50));

    drop(stream);
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server shutdown timed out")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn enforces_the_idle_timeout_on_keep_alive_connections() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.port = port;
    config.http_server.idle_timeout = HumanDuration::from_std(Duration::from_millis(150));
    let (address, cancel, server) = start_http_server(config);
    wait_for_listener(&address).await;

    let mut stream = tokio::net::TcpStream::connect(&address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: keep-alive\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();

    let mut response = Vec::new();
    let mut buffer = [0_u8; 256];
    loop {
        let count = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer))
            .await
            .expect("timed out waiting for the health response")
            .unwrap();
        assert!(count > 0, "connection closed before the response");
        response.extend_from_slice(&buffer[..count]);
        if response
            .windows(b"\"status\":\"ok\"".len())
            .any(|window| window == b"\"status\":\"ok\"")
        {
            break;
        }
    }

    let closed = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer)).await;
    assert!(
        closed.is_ok(),
        "server did not enforce idleTimeout on a keep-alive connection"
    );

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server shutdown timed out")
        .unwrap()
        .unwrap();
}

fn start_http_server(
    mut config: Config,
) -> (
    String,
    CancellationToken,
    tokio::task::JoinHandle<Result<(), hodeco::app::AppError>>,
) {
    let port = config.http_server.port;
    config.http_server.bind = "127.0.0.1".to_string();
    let (state, _cancel) = app(config);
    let cancel = CancellationToken::new();
    let server = tokio::spawn(hodeco::http::serve(state, cancel.clone()));
    (format!("127.0.0.1:{port}"), cancel, server)
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn wait_for_listener(address: &str) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("server did not start listening on {address}");
}

#[tokio::test]
async fn websocket_closes_when_a_resync_is_requested() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.bind = "127.0.0.1".to_string();
    config.http_server.port = port;
    let (state, _cancel) = app(config);
    let resync = state.resync.clone();
    let cancel = CancellationToken::new();
    let server = tokio::spawn(hodeco::http::serve(state, cancel.clone()));
    let address = format!("127.0.0.1:{port}");
    wait_for_listener(&address).await;

    let (mut socket, _) = connect_async(format!("ws://{address}/api/ws"))
        .await
        .expect("websocket connects");
    socket
        .send(WsMessage::Text(
            json!({"i":"1","q":"server.info"}).to_string().into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["i"], "1");

    resync.send(()).unwrap();
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timed out waiting for resync close")
        .expect("websocket stream ended")
        .expect("websocket receive failed");
    match message {
        WsMessage::Close(Some(frame)) => assert_eq!(
            frame.code,
            tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Again
        ),
        other => panic!("expected resync close frame, got {other:?}"),
    }

    cancel.cancel();
    server.abort();
}

#[tokio::test]
async fn websocket_notifications_follow_topic_subscriptions() {
    let port = free_port();
    let mut config = Config::default();
    config.http_server.bind = "127.0.0.1".to_string();
    config.http_server.port = port;
    let (state, _cancel) = app(config);
    let store = state.store.clone();
    let events = state.events.clone();
    let cancel = CancellationToken::new();
    let server = tokio::spawn(hodeco::http::serve(state, cancel.clone()));
    let address = format!("127.0.0.1:{port}");
    wait_for_listener(&address).await;

    let (mut socket, _) = connect_async(format!("ws://{address}/api/ws"))
        .await
        .expect("websocket connects");

    socket
        .send(WsMessage::Text(
            json!({
                "i": "1", "q": "events.subscribe",
                "p": {"topics": ["messages"]}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["i"], "1");
    assert!(response.get("p").is_none(), "{response}");

    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM3".to_string(),
    };
    let message = store.register(&key, &[1, 2, 3], MessageState::Incoming);
    events.send(Event::MessageNew(message.clone())).unwrap();

    let notification = next_json(&mut socket).await;
    assert_eq!(notification["q"], "events.messageNew");
    assert_eq!(notification["p"]["i"], message.id.to_string());

    socket
        .send(WsMessage::Text(
            json!({
                "i": "2", "q": "events.unsubscribe",
                "p": {"topics": ["messages"]}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["i"], "2");

    let message = store.register(&key, &[4, 5, 6], MessageState::Incoming);
    events.send(Event::MessageNew(message)).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), next_json(&mut socket))
            .await
            .is_err(),
        "unsubscribed connection must not receive notifications"
    );

    server.abort();
}

async fn next_json<S>(socket: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("websocket receive timed out")
            .expect("websocket stream ended")
            .expect("websocket receive failed");
        match message {
            WsMessage::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
            WsMessage::Ping(_) | WsMessage::Pong(_) => {}
            other => panic!("unexpected websocket message: {other:?}"),
        }
    }
}

#[tokio::test]
async fn task_crud_fire_and_history_round_trip() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"test-task","name":"Test task","history":{"maxBytes":102400,"maxRows":1000}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert!(body.get("p").is_none(), "{body}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"1b","q":"tasks.get","p":{"id":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(body["p"]["id"], "test-task");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"tasks.fire","p":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    let run_id = body["p"]["id"].as_str().unwrap().to_string();

    let mut runs = Vec::new();
    for _ in 0..40 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(r#"{"i":"3","q":"tasks.history","p":{"taskIds":["test-task"]}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        runs = body["p"]["runs"].as_array().cloned().unwrap_or_default();
        if !runs.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["o"], 0);
    assert_eq!(runs[0]["tg"], 0);

    let (status, _headers, body) = send(
        &state,
        rpc_request(format!(
            r#"{{"i":"4","q":"tasks.getRun","p":{{"taskId":"test-task","runId":"{run_id}"}}}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(body["p"]["id"], run_id);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"5","q":"tasks.update","p":{"id":"test-task","name":"Test task","enabled":false}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"6","q":"tasks.fire","p":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 21);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"7","q":"tasks.remove","p":{"id":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let (status, _headers, body) = send(&state, rpc_request(r#"{"i":"8","q":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"]["tasks"], json!([]));
}

#[tokio::test]
async fn task_labels_round_trip_and_validate() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"labeled","name":"Labeled","labels":[" automated ","Lighting"]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert!(body.get("p").is_none(), "{body}");

    let (status, _headers, body) = send(&state, rpc_request(r#"{"i":"2","q":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(
        body["p"]["tasks"][0]["labels"],
        json!(["automated", "Lighting"])
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"tasks.update","p":{"id":"labeled","name":"Labeled","labels":["n8n"]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"4","q":"tasks.update","p":{"id":"labeled","name":"Labeled","labels":["Automated","automated"]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["e"]["c"], 3);
    assert!(
        body["e"]["m"]
            .as_str()
            .is_some_and(|message| message.contains("duplicate label")),
        "{body}"
    );
}

#[tokio::test]
async fn services_send_rejects_the_removed_options_field() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, _body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let payload = Base64Bytes::from(hodeco::services::zwave::data_request(&[0x15]));
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "2",
                "q": "services.send",
                "p": {
                    "service": {"alias": "ZW"},
                    "payload": payload,
                    "options": {"autoCallbackId": true}
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert!(value.get("e").is_some(), "{value}");
}

#[tokio::test]
async fn task_message_payload_round_trips_without_options() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, _body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"services.add","p":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"2","q":"tasks.add","p":{"id":"send-task","name":"Send task","actions":[{"id":"send","message":{"service":{"alias":"ZW"},"payload":"AQID"}}]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.get","p":{"id":"send-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["p"]["actions"][0]["message"]["payload"], "AQID");
    assert!(value["p"]["actions"][0]["message"].get("options").is_none());

    let (status, _headers, body) = send(&state, rpc_request(r#"{"i":"4","q":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(
        value["p"]["tasks"][0]["actions"][0]["message"]["payload"],
        "AQID"
    );
    assert!(
        value["p"]["tasks"][0]["actions"][0]["message"]
            .get("options")
            .is_none()
    );
}

#[tokio::test]
async fn task_start_delay_is_applied_and_recorded() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"delayed-task","name":"Delayed","actions":[{"id":"wait","delay":150}],"history":{"maxBytes":102400,"maxRows":1000}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let fired_at = Instant::now();
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"tasks.fire","p":{"taskId":"delayed-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    let run_id = body["p"]["id"].as_str().unwrap().to_string();

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "i": "3", "q": "tasks.getRun",
                    "p": {"taskId": "delayed-task", "runId": run_id.clone()}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body.get("e").is_none() {
            run = body["p"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(fired_at.elapsed() >= Duration::from_millis(120), "{run}");
    assert_eq!(run["outcome"], 0, "{run}");
    assert_eq!(run["actions"].as_array().map(Vec::len), Some(1), "{run}");
    assert_eq!(run["actions"][0]["id"], "wait", "{run}");
    assert_eq!(run["actions"][0]["delay"]["duration"], 150, "{run}");

    let started_at =
        chrono::DateTime::parse_from_rfc3339(run["startedAt"].as_str().unwrap()).unwrap();
    let delayed_until =
        chrono::DateTime::parse_from_rfc3339(run["delayedUntil"].as_str().unwrap()).unwrap();
    let finished_at =
        chrono::DateTime::parse_from_rfc3339(run["finishedAt"].as_str().unwrap()).unwrap();
    assert!(delayed_until - started_at >= chrono::TimeDelta::milliseconds(145));
    assert!(finished_at >= delayed_until);
}

#[tokio::test]
async fn http_hook_starts_a_task_and_checks_the_secret() {
    let (state, _cancel) = app(Config::default());
    let task = hodeco_contract::domain::TaskDefinition {
        id: "hook-task".to_string(),
        name: "Hook task".to_string(),
        triggers: vec![hodeco_contract::domain::TaskTrigger::Http(
            hodeco_contract::domain::HttpTrigger {
                id: "hook".to_string(),
                methods: vec![hodeco_contract::domain::HttpMethod::Post],
                secret: Some("s3cret".to_string()),
            },
        )],
        ..Default::default()
    };
    let snapshot = {
        let mut snapshot = (*state.automation.snapshot()).clone();
        snapshot.tasks.insert(task.id.clone(), task);
        Arc::new(snapshot)
    };
    state.automation.replace_snapshot(snapshot);

    let request = Request::builder()
        .method("POST")
        .uri("/api/hooks/hook-task")
        .body(Body::from("hello"))
        .unwrap();
    let (status, _headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let request = Request::builder()
        .method("POST")
        .uri("/api/hooks/hook-task")
        .header("x-hodeco-secret", "s3cret")
        .body(Body::from("hello"))
        .unwrap();
    let (status, _headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(body_json(&body)["id"].is_string());

    let request = Request::builder()
        .method("GET")
        .uri("/api/hooks/hook-task")
        .header("x-hodeco-secret", "s3cret")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let request = Request::builder()
        .uri("/api/hooks/missing")
        .body(Body::empty())
        .unwrap();
    let (status, _headers, _body) = send(&state, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn schedule_crud_and_preview_round_trip() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"schedules.add","p":{"id":"morning","name":"Morning","timezone":"UTC","at":"09:00"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"2","q":"schedules.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["p"]["schedules"][0]["id"], "morning");
    assert!(body["p"]["defaults"].is_object());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"schedules.preview","p":{"schedule":{"id":"morning","name":"Morning","timezone":"UTC","at":"09:00"},"limit":3}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(body["p"]["occurrences"].as_array().unwrap().len(), 3);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"4","q":"schedules.remove","p":{"id":"morning"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());
}

#[tokio::test]
async fn schedule_defaults_round_trip_and_validate_timezone() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"schedules.setDefaults","p":{"timezone":"Europe/Berlin","location":[52.52,13.405,34]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert!(body.get("p").is_none(), "{body}");

    let (_status, _headers, body) =
        send(&state, rpc_request(r#"{"i":"2","q":"schedules.list"}"#)).await;
    let body = body_json(&body);
    assert_eq!(body["p"]["defaults"]["timezone"], "Europe/Berlin");
    assert_eq!(body["p"]["defaults"]["location"][0], 52.52);

    let (_status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"3","q":"schedules.setDefaults","p":{"timezone":"Mars/Olympus","location":null}}"#,
        ),
    )
    .await;
    let body = body_json(&body);
    assert_eq!(body["e"]["c"], 3);
}

#[tokio::test]
async fn solar_preview_reports_events_for_a_local_date() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"schedules.solarPreview","p":{"location":[52.52,13.405,34],"date":"2026-06-21","timezone":"Europe/Berlin"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    assert_eq!(body["p"]["timezone"], "Europe/Berlin");
    assert_eq!(body["p"]["date"], "2026-06-21");
    let events = body["p"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 6);
    assert_eq!(events[0]["event"], "sunrise");
    assert!(
        events.iter().all(|event| event["local"].is_string()),
        "{body}"
    );
}

#[tokio::test]
async fn cancelling_a_delayed_run_stops_it_and_reports_the_reason() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"delayed-cancel","name":"Delayed cancel","actions":[{"id":"wait","delay":30000}],"history":{"maxBytes":102400,"maxRows":1000}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"tasks.fire","p":{"taskId":"delayed-cancel"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    let run_id = body["p"]["id"].as_str().unwrap().to_string();

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "3", "q": "tasks.cancelRun",
                "p": {"taskId": "delayed-cancel", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "i": "4", "q": "tasks.getRun",
                    "p": {"taskId": "delayed-cancel", "runId": run_id}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body.get("e").is_none() {
            run = body["p"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["outcome"], 2, "{run}");
    assert!(
        run["error"]["message"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled by user")),
        "{run}"
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "5", "q": "tasks.cancelRun",
                "p": {"taskId": "delayed-cancel", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 30, "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "6", "q": "tasks.cancelRun",
                "p": {"taskId": "delayed-cancel", "runId": uuid::Uuid::new_v4()}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 30, "{body:?}");
}

#[tokio::test]
async fn task_enabled_action_persists_target_state() {
    let dir = std::env::temp_dir().join(format!("hodeco-toggle-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (state, _cancel) =
        app_with_state_in(ConfigStore::new(None, Config::default()), None, dir.clone());

    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {"id": "target-a", "name": "Target A"}}),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {"id": "target-b", "name": "Target B", "enabled": false}}),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {
            "id": "toggler",
            "name": "Toggler",
            "actions": [
                {"id": "disable-a", "taskEnabled": {"task": "target-a", "enabled": false}},
                {"id": "enable-b", "taskEnabled": {"task": "target-b", "enabled": true}}
            ]
        }}),
    )
    .await;

    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "toggler"})).await;
    let run_id = fired["id"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "toggler", "runId": run_id}),
    )
    .await;
    let actions = run["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2, "{run}");
    assert_eq!(actions[0]["taskEnabled"]["taskId"], "target-a", "{run}");
    assert_eq!(actions[0]["taskEnabled"]["enabled"], false, "{run}");
    assert_eq!(actions[0]["taskEnabled"]["changed"], true, "{run}");
    assert_eq!(actions[1]["taskEnabled"]["taskId"], "target-b", "{run}");
    assert_eq!(actions[1]["taskEnabled"]["enabled"], true, "{run}");
    assert_eq!(actions[1]["taskEnabled"]["changed"], true, "{run}");

    let target_a = rpc_json(&state, "tasks.get", json!({"taskId": "target-a"})).await;
    let target_b = rpc_json(&state, "tasks.get", json!({"taskId": "target-b"})).await;
    assert_eq!(target_a["enabled"], false, "{target_a}");
    assert_eq!(target_b["enabled"], true, "{target_b}");

    let yaml = std::fs::read_to_string(dir.join("tasks.yaml")).unwrap();
    let tasks: hodeco_contract::config::TasksFile = serde_yaml_ng::from_str(&yaml).unwrap();
    assert!(
        !tasks
            .tasks
            .iter()
            .find(|task| task.id == "target-a")
            .unwrap()
            .enabled
    );
    assert!(
        tasks
            .tasks
            .iter()
            .find(|task| task.id == "target-b")
            .unwrap()
            .enabled
    );
}

#[tokio::test]
async fn run_timeout_cancels_actions_waiting_on_the_automation_lock() {
    let (state, _cancel) = app(Config::default());
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {"id": "target", "name": "Target"}}),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {
            "id": "timeout-toggle",
            "name": "Timeout toggle",
            "runTimeout": 100,
            "actions": [{
                "id": "disable-target",
                "taskEnabled": {"task": "target", "enabled": false}
            }]
        }}),
    )
    .await;

    let guard = state.automation.lock().await;
    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "timeout-toggle"})).await;
    let run_id = fired["id"].as_str().unwrap().to_string();
    let runs = tokio::time::timeout(Duration::from_secs(3), poll_feed(&state, 1))
        .await
        .expect("timed-out run should finish while the automation lock is held");
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "timeout-toggle", "runId": run_id}),
    )
    .await;
    assert_eq!(run["outcome"], 2, "{run}");
    assert!(
        run["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("timed out")),
        "{run}"
    );
    drop(guard);
}

#[tokio::test]
async fn next_skips_record_disabled_targets() {
    let (state, _cancel) = app(Config::default());
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {"id": "disabled-target", "name": "Disabled target", "enabled": false}}),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {
            "id": "parent",
            "name": "Parent",
            "next": [{"when": "always", "tasks": ["disabled-target"]}]
        }}),
    )
    .await;

    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "parent"})).await;
    let run_id = fired["id"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "parent", "runId": run_id}),
    )
    .await;
    let run = &run;
    assert_eq!(run["nextTasks"].as_array().map(Vec::len), Some(0), "{run}");
    let skipped = run["skippedNext"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{run}");
    assert_eq!(skipped[0]["taskId"], "disabled-target", "{run}");
    assert_eq!(skipped[0]["reason"], 1, "{run}");
}

#[tokio::test]
async fn next_skips_record_fan_out_limits() {
    let mut config = Config::default();
    config.task_engine.max_fan_out = 1;
    let (state, _cancel) = app(config);
    for id in ["first-target", "second-target"] {
        rpc_json(&state, "tasks.add", json!({"task": {"id": id, "name": id}})).await;
    }
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {
            "id": "fan-parent",
            "name": "Fan parent",
            "next": [{"when": "always", "tasks": ["first-target", "second-target"]}]
        }}),
    )
    .await;
    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "fan-parent"})).await;
    let run_id = fired["id"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 2).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "fan-parent", "runId": run_id}),
    )
    .await;
    let run = &run;
    assert_eq!(run["nextTasks"].as_array().map(Vec::len), Some(1), "{run}");
    let skipped = run["skippedNext"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{run}");
    assert_eq!(skipped[0]["taskId"], "second-target", "{run}");
    assert_eq!(skipped[0]["reason"], 2, "{run}");
}

#[tokio::test]
async fn delay_action_between_commands_is_reflected_in_timestamps() {
    let (state, _cancel) = app(Config::default());
    #[cfg(windows)]
    let (executable, args) = ("cmd", vec!["/C", "exit 0"]);
    #[cfg(not(windows))]
    let (executable, args) = ("sh", vec!["-c", "exit 0"]);
    rpc_json(
        &state,
        "commands.add",
        json!({"command": {
            "id": "noop",
            "name": "Noop",
            "executable": executable,
            "args": args,
            "timeout": 5000
        }}),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({"task": {
            "id": "spaced",
            "name": "Spaced",
            "actions": [
                {"id": "first", "command": "noop"},
                {"id": "pause", "delay": 150},
                {"id": "second", "command": "noop"}
            ]
        }}),
    )
    .await;
    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "spaced"})).await;
    let run_id = fired["id"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "spaced", "runId": run_id}),
    )
    .await;
    let run = &run;
    assert!(run.get("delayedUntil").is_none(), "{run}");
    let actions = run["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 3, "{run}");
    let first_finished =
        chrono::DateTime::parse_from_rfc3339(actions[0]["finishedAt"].as_str().unwrap()).unwrap();
    let second_started =
        chrono::DateTime::parse_from_rfc3339(actions[2]["startedAt"].as_str().unwrap()).unwrap();
    assert!(
        second_started - first_finished >= chrono::TimeDelta::milliseconds(120),
        "{run}"
    );
}

#[tokio::test]
async fn next_rules_reject_direct_self_targets() {
    let (state, _cancel) = app(Config::default());
    let request = json!({
        "i": "1", "q": "tasks.add",
        "p": {
            "id": "self-target",
            "name": "Self target",
            "next": [{"when": "always", "tasks": ["self-target"]}]
        }
    });
    let (status, _headers, body) = send(&state, rpc_request(request.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["e"]["c"], 3, "{body}");
    assert!(
        body["e"]["m"]
            .as_str()
            .is_some_and(|message| message.contains("cannot target itself")),
        "{body}"
    );
}

#[tokio::test]
async fn cancelling_a_running_command_kills_it_and_skips_remaining_actions() {
    let (state, _cancel) = app(Config::default());
    #[cfg(windows)]
    let (executable, args) = ("ping", vec!["-n", "30", "127.0.0.1"]);
    #[cfg(not(windows))]
    let (executable, args) = ("sleep", vec!["30"]);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "1", "q": "commands.add",
                "p": {
                    "id": "slow-command",
                    "name": "Slow",
                    "executable": executable,
                    "args": args,
                    "timeout": 60000
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "2", "q": "tasks.add",
                "p": {"id": "child-task", "name": "Child"}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "2b", "q": "tasks.add",
                "p": {
                    "id": "slow-task",
                    "name": "Slow task",
                    "failFast": false,
                    "history": {"maxRows": 1000, "maxBytes": 102400},
                    "actions": [
                        {"id": "slow", "command": "slow-command"},
                        {"id": "unreachable", "command": "slow-command"}
                    ],
                    "next": [{"when": "always", "tasks": "child-task"}]
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let fired_at = Instant::now();
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.fire","p":{"taskId":"slow-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    let run_id = body["p"]["id"].as_str().unwrap().to_string();

    let mut running_run_id = None;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(r#"{"i":"4","q":"tasks.status","p":{"taskIds":["slow-task"]}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        running_run_id = body["p"]["tasks"]
            .as_array()
            .and_then(|tasks| tasks.iter().find(|task| task["id"] == "slow-task"))
            .and_then(|task| task["runningRunId"].as_str())
            .map(str::to_string);
        if running_run_id.as_deref() == Some(run_id.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(running_run_id.as_deref(), Some(run_id.as_str()));
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "5", "q": "tasks.cancelRun",
                "p": {"taskId": "slow-task", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let mut run = Value::Null;
    for _ in 0..120 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "i": "6", "q": "tasks.getRun",
                    "p": {"taskId": "slow-task", "runId": run_id}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body.get("e").is_none() {
            run = body["p"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["outcome"], 2, "{run}");
    assert_eq!(run["actions"].as_array().map(Vec::len), Some(1), "{run}");
    assert_eq!(run["nextTasks"].as_array().map(Vec::len), Some(0), "{run}");
    assert_eq!(run["nextTasks"], json!([]), "{run}");
    assert_eq!(run["actions"][0]["status"], 1, "{run}");
    assert!(
        run["actions"][0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled")),
        "{run}"
    );
    assert!(
        run["error"]["message"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled by user")),
        "{run}"
    );
    assert!(fired_at.elapsed() < Duration::from_secs(5), "{run}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"7","q":"tasks.history","p":{"taskIds":["child-task"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["p"]["runs"], json!([]), "{body}");
}

#[tokio::test]
async fn task_command_action_captures_output_and_history() {
    let (state, _cancel) = app(Config::default());
    #[cfg(windows)]
    let (executable, args) = ("cmd", vec!["/C", "echo hello"]);
    #[cfg(not(windows))]
    let (executable, args) = ("sh", vec!["-c", "echo hello"]);

    let command = json!({
        "id": "echo",
        "name": "Echo",
        "executable": executable,
        "args": args,
        "timeout": 5000
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"i": "1", "q": "commands.add", "p": command}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let task = json!({ "id": "echo-task", "name": "Echo task", "history": {"maxRows": 1000, "maxBytes": 102400}, "actions": [{"id": "run", "command": "echo", "output": "capture"}] });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"i": "2", "q": "tasks.add", "p": task}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.fire","p":{"taskId":"echo-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(r#"{"i":"4","q":"tasks.history","p":{"taskIds":["echo-task"]}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if let Some(first) = body["p"]["runs"].as_array().and_then(|runs| runs.first()) {
            let run_id = first["i"].as_str().unwrap();
            let (status, _headers, body) = send(
                &state,
                rpc_request(
                    json!({
                        "i": "5", "q": "tasks.getRun",
                        "p": {"taskId": "echo-task", "runId": run_id}
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let body = body_json(&body);
            if body.get("e").is_none() {
                run = body["p"].clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["outcome"], 0, "{run}");
    assert_eq!(run["actions"][0]["status"], 0, "{run}");
    let encoded = run["actions"][0]["command"]["stdout"]
        .as_str()
        .unwrap_or("");
    let stdout = encoded.parse::<Base64Bytes>().expect("base64 stdout");
    assert!(
        std::str::from_utf8(stdout.as_slice())
            .unwrap_or("")
            .contains("hello"),
        "{run}"
    );
}

#[tokio::test]
async fn next_rule_starts_a_child_task_and_records_the_chain() {
    let (state, _cancel) = app(Config::default());
    for (id, body) in [
        (
            "1",
            json!({
                "i": "child", "q": "tasks.add",
                "p": {
                    "id": "child-task",
                    "name": "Child",
                    "history": {"maxRows": 1000, "maxBytes": 102400}
                }
            }),
        ),
        (
            "2",
            json!({
                "i": "parent", "q": "tasks.add",
                "p": {
                    "id": "parent-task",
                    "name": "Parent",
                    "history": {"maxRows": 1000, "maxBytes": 102400},
                    "next": [{"when": "always", "tasks": "child-task"}]
                }
            }),
        ),
    ] {
        let (status, _headers, response) = send(&state, rpc_request(body.to_string())).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body_json(&response).get("e").is_none(),
            "{id}: {response:?}"
        );
    }

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.fire","p":{"taskId":"parent-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    let mut parent = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(r#"{"i":"4","q":"tasks.history","p":{"taskIds":["parent-task"]}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if let Some(first) = body["p"]["runs"].as_array().and_then(|runs| runs.first()) {
            let run_id = first["i"].as_str().unwrap();
            let (status, _headers, body) = send(
                &state,
                rpc_request(
                    json!({
                        "i": "5", "q": "tasks.getRun",
                        "p": {"taskId": "parent-task", "runId": run_id}
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let body = body_json(&body);
            if body.get("e").is_none() {
                parent = body["p"].clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        parent["nextTasks"].as_array().map(Vec::len),
        Some(1),
        "{parent}"
    );
    assert_eq!(parent["nextTasks"][0]["taskId"], "child-task", "{parent}");
    assert_eq!(parent["nextTasks"][0]["rule"], 0, "{parent}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"6","q":"tasks.history","p":{"taskIds":["child-task"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["p"]["triggers"][0]["type"], 4);
}

#[tokio::test]
async fn schedule_preview_exposes_repeat_occurrences() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"schedules.preview","p":{"schedule":{"id":"repeat","name":"Repeat","timezone":"UTC","at":"09:00","repeatAt":["30m","1h"]},"limit":3}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body.get("e").is_none(), "{body}");
    let occurrences = body["p"]["occurrences"].as_array().unwrap();
    assert_eq!(occurrences.len(), 3, "{body}");
    assert_eq!(occurrences[0]["kind"], 0, "{body}");
    assert_eq!(occurrences[1]["kind"], 1, "{body}");
    assert_eq!(occurrences[1]["repeatIndex"], 1, "{body}");
    assert!(
        occurrences[1]["local"]
            .as_str()
            .unwrap()
            .contains("09:30:00"),
        "{body}"
    );
    assert_eq!(occurrences[2]["repeatIndex"], 2, "{body}");
    assert!(
        occurrences[2]["local"]
            .as_str()
            .unwrap()
            .contains("10:00:00"),
        "{body}"
    );
}

#[tokio::test]
async fn scheduler_fires_a_second_interval_schedule() {
    let (state, _cancel) = app(Config::default());
    let from = (Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
    let schedule = json!({
        "id": "tick",
        "name": "Tick",
        "timezone": "UTC",
        "from": from,
        "every": "1s"
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"i":"1","q":"schedules.add","p":schedule}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let task = json!({ "id": "tick-task", "name": "Tick task", "history": {"maxRows": 1000, "maxBytes": 102400}, "triggers": [{"id": "tick-trigger", "type": "schedule", "schedule": "tick"}] });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"i":"2","q":"tasks.add","p":task}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let scheduler_cancel = CancellationToken::new();
    let scheduler = tokio::spawn(hodeco::automation::scheduler::run(
        state.clone(),
        scheduler_cancel.clone(),
    ));

    let mut seen = false;
    for _ in 0..120 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(r#"{"i":"3","q":"tasks.history","p":{"taskIds":["tick-task"]}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body["p"]["runs"]
            .as_array()
            .is_some_and(|runs| !runs.is_empty())
        {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    scheduler_cancel.cancel();
    scheduler.abort();
    assert!(seen, "scheduler did not fire the interval schedule");
}

#[tokio::test]
async fn task_history_can_be_disabled_with_max_rows_zero() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"no-history","name":"No history","history":{"maxBytes":0,"maxRows":0}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"tasks.fire","p":{"taskId":"no-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.history","p":{"taskIds":["no-history"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"]["runs"], json!([]));

    let live = rpc_json(
        &state,
        "tasks.history",
        json!({ "taskIds": ["no-history"], "includeFeed": true }),
    )
    .await;
    assert_eq!(
        live["runs"].as_array().map(Vec::len),
        Some(1),
        "recent in-memory run should be visible: {live}"
    );
    assert_eq!(live["runs"][0]["ti"], 0, "{live}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"4","q":"tasks.status","p":{"taskIds":["no-history"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body_json(&body)["p"]["tasks"][0]["lastRun"].is_object(),
        "runtime last run should still be visible"
    );
}

#[tokio::test]
async fn task_history_is_disabled_by_default() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"i":"1","q":"tasks.add","p":{"id":"default-history","name":"Default history"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"2","q":"tasks.get","p":{"id":"default-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["p"]["history"]["maxRows"], 0, "{body}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"3","q":"tasks.fire","p":{"taskId":"default-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body).get("e").is_none());

    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"4","q":"tasks.history","p":{"taskIds":["default-history"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["p"]["runs"], json!([]));

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"i":"5","q":"tasks.status","p":{"taskIds":["default-history"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["p"]["tasks"][0]["lastRun"].is_object());
}

#[tokio::test]
async fn run_feed_pages_and_serves_recent_detail() {
    let (state, _cancel) = app(Config::default());
    for task_id in ["feed-a", "feed-b", "feed-c"] {
        rpc_json(
            &state,
            "tasks.add",
            json!({ "id": task_id, "name": task_id }),
        )
        .await;
        rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
    }

    let runs = poll_feed(&state, 3).await;
    assert_eq!(runs.len(), 3, "{runs:?}");

    let newest = rpc_json(&state, "tasks.runFeed", json!({ "limit": 2 })).await;
    let newest_runs = newest["runs"].as_array().unwrap();
    assert_eq!(newest_runs.len(), 2, "{newest}");
    let next = newest["next"].clone();
    assert!(next.is_object(), "{newest}");

    let older = rpc_json(
        &state,
        "tasks.runFeed",
        json!({
            "from": next["from"],
            "until": next["until"],
            "limit": 2
        }),
    )
    .await;
    assert_eq!(older["runs"].as_array().unwrap().len(), 1, "{older}");

    let run = &newest_runs[0];
    let task_id = newest["tasks"][run["ti"].as_u64().unwrap() as usize]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let run_id = run["i"].as_str().unwrap();
    let detail = rpc_json(
        &state,
        "tasks.getRun",
        json!({ "taskId": task_id, "runId": run_id }),
    )
    .await;
    assert_eq!(detail["id"], run["i"], "{detail}");

    rpc_json(&state, "tasks.purgeHistory", json!({ "id": task_id })).await;
    let after = rpc_json(&state, "tasks.runFeed", json!({})).await;
    assert_eq!(after["runs"].as_array().unwrap().len(), 2, "{after}");
}

#[tokio::test]
async fn task_history_paging_matches_messages_list() {
    let (state, _cancel) = app(Config::default());
    for task_id in ["page-a", "page-b", "page-c"] {
        rpc_json(
            &state,
            "tasks.add",
            json!({ "task": {
                "id": task_id,
                "name": task_id,
                "history": { "maxRows": 1000, "maxBytes": 102400 }
            }}),
        )
        .await;
        rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
    }
    poll_feed(&state, 3).await;

    let mut history = Value::Null;
    for _ in 0..80 {
        history = rpc_json(&state, "tasks.history", json!({ "limit": 2 })).await;
        if history["runs"]
            .as_array()
            .is_some_and(|runs| runs.len() == 2)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        history["runs"].as_array().map(Vec::len),
        Some(2),
        "{history}"
    );
    assert_eq!(history["total"], 3, "{history}");

    let older = rpc_json(
        &state,
        "tasks.history",
        json!({ "order": 1, "offset": 2, "limit": 2 }),
    )
    .await;
    assert_eq!(older["runs"].as_array().map(Vec::len), Some(1), "{older}");
    assert_eq!(older["total"], 3, "{older}");

    let oldest = rpc_json(&state, "tasks.history", json!({ "order": 1, "limit": 2 })).await;
    assert_eq!(oldest["runs"].as_array().map(Vec::len), Some(2), "{oldest}");
    assert_eq!(oldest["total"], 3, "{oldest}");
}

#[tokio::test]
async fn task_history_keeps_the_newest_rows_within_max_rows() {
    let (state, _cancel) = app(Config::default());
    rpc_json(
        &state,
        "tasks.add",
        json!({ "task": {
            "id": "bounded-task",
            "name": "Bounded",
            "history": { "maxRows": 2, "maxBytes": 102400 }
        }}),
    )
    .await;
    let mut ids = Vec::new();
    for index in 0..5 {
        let fired = rpc_json(&state, "tasks.fire", json!({ "taskId": "bounded-task" })).await;
        ids.push(fired["id"].as_str().unwrap().to_string());
        poll_feed(&state, index + 1).await;
        poll_task_idle(&state, "bounded-task").await;
    }

    let mut history = Value::Null;
    for _ in 0..80 {
        history = rpc_json(
            &state,
            "tasks.history",
            json!({ "taskIds": ["bounded-task"] }),
        )
        .await;
        if history["runs"]
            .as_array()
            .is_some_and(|runs| runs.len() == 2)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let run_ids = history["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["i"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    let mut expected = ids[ids.len() - 2..].to_vec();
    expected.reverse();
    assert_eq!(run_ids, expected, "{history}");
}

#[tokio::test]
async fn run_feed_eviction_emits_dropped_event() {
    let mut config = Config::default();
    config.task_engine.run_feed.max_rows = 1;
    let (state, _cancel) = app(config);
    let mut events = state.events.subscribe();
    for task_id in ["evict-a", "evict-b"] {
        rpc_json(
            &state,
            "tasks.add",
            json!({ "id": task_id, "name": task_id }),
        )
        .await;
        rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
        if task_id == "evict-a" {
            poll_feed(&state, 1).await;
        }
    }

    for _ in 0..80 {
        let feed = rpc_json(&state, "tasks.runFeed", json!({})).await;
        if feed["runs"]
            .as_array()
            .and_then(|runs| runs.first())
            .is_some_and(|run| {
                feed["tasks"][run["ti"].as_u64().unwrap() as usize]["id"] == "evict-b"
            })
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let dropped = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let Ok(event) = events.recv().await else {
                return Vec::new();
            };
            if let hodeco::events::Event::TaskRunDropped { run_ids } = event {
                return run_ids;
            }
        }
    })
    .await
    .expect("dropped event timeout");
    assert_eq!(dropped.len(), 1, "{dropped:?}");
}

#[tokio::test]
async fn only_persistent_history_survives_restart() {
    let dir = std::env::temp_dir().join(format!("hodeco-http-restart-{}", uuid::Uuid::new_v4()));
    let config = Config::default();
    let (state, cancel) =
        app_with_state_in(ConfigStore::new(None, config.clone()), None, dir.clone());
    let mut fired = std::collections::HashMap::new();
    for (task_id, history) in [
        ("memory-task", json!({ "maxRows": 0, "maxBytes": 0 })),
        ("file-task", json!({ "maxRows": 1000, "maxBytes": 102400 })),
    ] {
        rpc_json(
            &state,
            "tasks.add",
            json!({
                "id": task_id,
                "name": task_id,
                "history": history
            }),
        )
        .await;
        let result = rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
        fired.insert(task_id, result["id"].clone());
    }
    let _runs = poll_feed(&state, 2).await;
    let memory_run = fired["memory-task"].as_str().unwrap().to_string();
    let file_run = fired["file-task"].as_str().unwrap().to_string();

    let live_memory = rpc_json(
        &state,
        "tasks.history",
        json!({ "taskIds": ["memory-task"], "includeFeed": true }),
    )
    .await;
    assert_eq!(
        live_memory["runs"].as_array().map(Vec::len),
        Some(1),
        "{live_memory}"
    );
    assert_eq!(live_memory["runs"][0]["i"], memory_run, "{live_memory}");

    for _ in 0..80 {
        let history = rpc_json(&state, "tasks.history", json!({ "taskIds": ["file-task"] })).await;
        if history["runs"]
            .as_array()
            .is_some_and(|runs| !runs.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    drop(state);

    let (state, _cancel) = app_with_state_in(ConfigStore::new(None, config), None, dir);
    for (task_id, history) in [
        ("memory-task", json!({ "maxRows": 0, "maxBytes": 0 })),
        ("file-task", json!({ "maxRows": 1000, "maxBytes": 102400 })),
    ] {
        rpc_json(
            &state,
            "tasks.add",
            json!({ "task": {
                "id": task_id,
                "name": task_id,
                "history": history
            }}),
        )
        .await;
    }
    let snapshot = state.automation.snapshot();
    let history = snapshot
        .tasks
        .iter()
        .map(|(task_id, task)| (task_id.clone(), task.history.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    for (task_id, limits) in &history {
        state.history.load_task(task_id, limits).unwrap();
    }

    let feed = rpc_json(&state, "tasks.runFeed", json!({})).await;
    assert_eq!(feed["runs"], json!([]), "{feed}");

    let memory_history = rpc_json(
        &state,
        "tasks.history",
        json!({ "taskIds": ["memory-task"] }),
    )
    .await;
    assert_eq!(memory_history["runs"], json!([]), "{memory_history}");

    let file_history = rpc_json(&state, "tasks.history", json!({ "taskIds": ["file-task"] })).await;
    assert_eq!(
        file_history["runs"].as_array().map(Vec::len),
        Some(1),
        "{file_history}"
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "i": "memory-get", "q": "tasks.getRun",
                "p": { "taskId": "memory-task", "runId": memory_run }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["e"]["c"], 30);

    let detail = rpc_json(
        &state,
        "tasks.getRun",
        json!({ "taskId": "file-task", "runId": file_run }),
    )
    .await;
    assert_eq!(detail["id"], file_run, "{detail}");
}

#[tokio::test]
async fn message_trigger_fires_for_switch_report() {
    let (state, _cancel) = app(Config::default());
    let task = json!({
        "id": "switch-off",
        "name": "Switch off",
        "triggers": [{
            "type": "message",
            "id": "msg",
            "when": "settled",
            "states": [],
            "directions": [0],
            "protocols": ["zwave"],
            "transports": [],
            "services": [],
            "payload": {
                "op": "and",
                "args": [
                    {"offset": 2, "bytes": "AAQ="},
                    {"offset": 5, "bytes": "BQ=="},
                    {"offset": 7, "bytes": "JQMA"}
                ]
            }
        }],
        "actions": [{"id": "wait", "delay": 1}]
    });
    let added = rpc_json(&state, "tasks.add", json!({ "task": task })).await;
    assert!(
        added.as_object().is_some_and(serde_json::Map::is_empty),
        "{added}"
    );

    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM3".to_string(),
    };
    let mut frame = vec![0x01, 0x09, 0x00, 0x04, 0x00, 5, 0x03, 0x25, 0x03, 0x00];
    frame.push(0xd2);
    let message = Message::from_key(
        uuid::Uuid::new_v4(),
        Utc::now(),
        &key,
        MessageState::Incoming,
        frame,
    );
    let event = StoreEvent::New { key, message };
    automation_engine::handle_store_events(&state, std::slice::from_ref(&event));

    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
}

#[tokio::test]
async fn things_catalog_networks_and_crud_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    let added_service = rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    assert_eq!(added_service, json!({}));

    let catalog = rpc_json(&state, "things.catalog", json!({})).await;
    let codecs = catalog["protocols"][0]["codecs"].as_array().unwrap();
    assert!(codecs.iter().any(|codec| codec["id"] == "multilevelSwitch"));
    assert!(
        codecs
            .iter()
            .any(|codec| codec["id"] == "thermostatSetpoint")
    );
    assert!(catalog["units"]["percent"]["symbol"] == "%");

    let networks = rpc_json(&state, "networks.list", json!({})).await;
    assert_eq!(networks["networks"][0]["id"], "ZW");
    assert_eq!(networks["services"][0]["entry"], "COM99");
    let network = rpc_json(&state, "networks.get", json!({"id": "ZW"})).await;
    assert_eq!(network["id"], "ZW");
    assert_eq!(network["service"]["entry"], "COM99");

    let definition = json!({
        "id": "hallway-dimmer",
        "title": "Hallway dimmer",
        "location": "Hallway",
        "scopes": ["home", "lighting"],
        "metadata": { "alexa.name": "Hallway dimmer", "empty": "" },
        "bindings": { "main": { "network": "ZW", "node": 3 } },
        "properties": {
            "level": {
                "poll": 30000,
                "binding": "main",
                "codec": "multilevelSwitch"
            }
        },
        "actions": {
            "toggle": { "binding": "main", "codec": "multilevelSwitchToggle" }
        }
    });
    assert_eq!(
        rpc_json(&state, "things.add", definition.clone()).await,
        json!({})
    );

    let listed = rpc_json(&state, "things.list", json!({})).await;
    assert_eq!(listed["things"][0]["id"], "hallway-dimmer");
    assert_eq!(listed["things"][0]["networks"], json!(["ZW"]));
    assert_eq!(listed["things"][0]["properties"], json!(["level"]));
    assert_eq!(
        listed["things"][0]["metadata"],
        json!({ "alexa.name": "Hallway dimmer", "empty": "" })
    );

    let got = rpc_json(&state, "things.get", json!({"id": "hallway-dimmer"})).await;
    assert_eq!(
        got["metadata"],
        json!({ "alexa.name": "Hallway dimmer", "empty": "" })
    );
    assert_eq!(got["properties"]["level"]["schema"]["type"], "integer");
    assert_eq!(got["properties"]["level"]["schema"]["unit"], "percent");
    assert_eq!(got["actions"]["toggle"]["input"], Value::Null);

    let mut updated = definition;
    updated["metadata"] = json!({ "yandex.name": "Hallway", "empty": "" });
    assert_eq!(rpc_json(&state, "things.update", updated).await, json!({}));
    let updated_got = rpc_json(&state, "things.get", json!({"id": "hallway-dimmer"})).await;
    assert_eq!(
        updated_got["metadata"],
        json!({ "yandex.name": "Hallway", "empty": "" })
    );
    assert_eq!(
        updated_got["metadata"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["yandex.name".to_string(), "empty".to_string()],
        "metadata entry order must survive RPC update/get"
    );

    let status = rpc_json(&state, "things.status", json!({})).await;
    assert_eq!(status["things"][0]["id"], "hallway-dimmer");
    assert!(status["things"][0]["bindings"][0]["state"].is_number());

    let latest = rpc_json(&state, "things.latest", json!({})).await;
    assert_eq!(latest["things"][0]["id"], "hallway-dimmer");
    assert!(latest["things"][0].get("properties").is_none());

    let poll = rpc_json(
        &state,
        "things.poll",
        json!({"id": "hallway-dimmer", "properties": ["level", "missing"]}),
    )
    .await;
    assert_eq!(poll["rows"][1]["property"], "missing");
    assert_eq!(poll["rows"][1]["valid"], false);

    let (_, _, raw) = send(
        &state,
        rpc_request(
            json!({
                "i": "test",
                "q": "things.add",
                "p": {
                    "id": "bad",
                    "title": "Bad",
                    "bindings": { "main": { "network": "ZW", "node": 3 } },
                    "properties": {
                        "level": { "binding": "main", "codec": "noSuchCodec" }
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(body_json(&raw)["e"]["c"], 3);

    let task = rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "hot",
            "name": "Hot",
            "triggers": [{
                "type": "thing",
                "id": "level-up",
                "thing": "hallway-dimmer",
                "property": "level",
                "conditions": [{ "op": "gt", "value": 50 }]
            }],
            "actions": [{
                "id": "write",
                "thingWrite": [{
                    "thing": "hallway-dimmer",
                    "property": "level",
                    "value": 10
                }]
            }]
        }),
    )
    .await;
    assert_eq!(task, json!({}));

    let (_, _, raw) = send(
        &state,
        rpc_request(
            json!({
                "i": "test",
                "q": "things.remove",
                "p": { "id": "hallway-dimmer" }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(body_json(&raw)["e"]["c"], 40);

    assert_eq!(
        rpc_json(&state, "tasks.remove", json!({"id": "hot"})).await,
        json!({})
    );
    assert_eq!(
        rpc_json(&state, "things.remove", json!({"id": "hallway-dimmer"})).await,
        json!({})
    );
    let listed = rpc_json(&state, "things.list", json!({})).await;
    assert_eq!(listed["things"], json!([]));
}

#[tokio::test]
async fn thing_incoming_report_decodes_to_latest_and_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "hallway-dimmer",
            "title": "Hallway dimmer",
            "bindings": { "main": { "network": "ZW", "node": 3 } },
            "properties": {
                "level": { "binding": "main", "codec": "multilevelSwitch" }
            }
        }),
    )
    .await;
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM99".to_string(),
    };
    // ApplicationCommandHandler node 3, SwitchMultilevel Report value 42.
    let mut payload = vec![0x01, 0x0a, 0x00, 0x04, 0x00, 3, 0x03, 0x26, 0x03, 42];
    payload.push(hodeco::services::zwave::checksum(&payload[1..]));
    let message = Message::from_key(
        uuid::Uuid::new_v4(),
        Utc::now(),
        &key,
        MessageState::Incoming,
        payload,
    );
    let records = state.state_runtime.observe_incoming(&key, &message);
    assert_eq!(records.len(), 1, "thing probe should match the report");
    let changes = state.thing_runtime.observe_records(&state, &records);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].thing, "hallway-dimmer");
    assert_eq!(changes[0].property, "level");
    assert_eq!(changes[0].value, json!(42));
    assert_eq!(changes[0].source, StateSource::Unsolicited);

    let latest = rpc_json(&state, "things.latest", json!({})).await;
    assert_eq!(
        latest["things"][0]["properties"]["level"]["value"],
        json!(42)
    );
}

#[tokio::test]
async fn binary_sensor_decodes_notification_report_to_latest_and_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "basement-water-leak",
            "title": "Basement water leak",
            "bindings": { "main": { "network": "ZW", "node": 5 } },
            "properties": {
                "waterLeak": { "binding": "main", "codec": "binarySensor" }
            }
        }),
    )
    .await;
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM99".to_string(),
    };
    let notification_frame = |status: u8, event: u8, event_control: u8, parameter: u8| {
        let mut payload = vec![
            0x01,
            0x00,
            0x00,
            0x04,
            0x00,
            5,
            0x0a,
            0x71,
            0x05,
            0x00,
            0x00,
            0x00,
            status,
            0x05,
            event,
            event_control,
            parameter,
        ];
        payload[1] = (payload.len() - 1) as u8;
        payload.push(hodeco::services::zwave::checksum(&payload[1..]));
        payload
    };
    let observe = |status: u8, event: u8, event_control: u8, parameter: u8| {
        let message = Message::from_key(
            uuid::Uuid::new_v4(),
            Utc::now(),
            &key,
            MessageState::Incoming,
            notification_frame(status, event, event_control, parameter),
        );
        let records = state.state_runtime.observe_incoming(&key, &message);
        assert_eq!(records.len(), 1, "waterLeak probe should match the report");
        state.thing_runtime.observe_records(&state, &records)
    };

    let changes = observe(0xff, 0x02, 0x00, 0x00);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].thing, "basement-water-leak");
    assert_eq!(changes[0].property, "waterLeak");
    assert_eq!(changes[0].value, json!(true));
    assert_eq!(changes[0].source, StateSource::Unsolicited);
    let latest = rpc_json(&state, "things.latest", json!({})).await;
    assert_eq!(
        latest["things"][0]["properties"]["waterLeak"]["value"],
        json!(true)
    );

    // Neo Coolcam clear report: status stays On but event is Idle with one parameter.
    let changes = observe(0xff, 0x00, 0x01, 0x02);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].value, json!(false));
}

#[tokio::test]
async fn thing_update_rejects_task_invalidating_schema_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    let definition = json!({
        "id": "hallway-dimmer",
        "title": "Hallway dimmer",
        "bindings": { "main": { "network": "ZW", "node": 3 } },
        "properties": {
            "level": { "binding": "main", "codec": "multilevelSwitch" }
        }
    });
    rpc_json(&state, "things.add", definition.clone()).await;
    rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "hot",
            "name": "Hot",
            "triggers": [{
                "type": "thing",
                "id": "level-up",
                "thing": "hallway-dimmer",
                "property": "level",
                "conditions": [{ "op": "gt", "value": 50 }]
            }],
            "actions": [{
                "id": "write",
                "thingWrite": [{
                    "thing": "hallway-dimmer",
                    "property": "level",
                    "value": 10
                }]
            }]
        }),
    )
    .await;

    let mut updated = definition;
    updated["properties"]["level"]["codec"] = json!("onOff");
    let (_, _, raw) = send(
        &state,
        rpc_request(rpc_json_request("things.update", updated).to_string()),
    )
    .await;
    let body = body_json(&raw);
    assert_eq!(body["e"]["c"], 3, "{body}");
    let errors = body["e"]["p"]["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("task 'hot'"))
    );
}

fn rpc_json_request(method: &str, params: Value) -> Value {
    json!({ "i": "test", "q": method, "p": params })
}

#[tokio::test]
async fn unresolved_service_references_are_kept_in_definitions_and_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "hallway-dimmer",
            "title": "Hallway dimmer",
            "bindings": { "main": { "network": "ZW", "node": 3 } },
            "properties": {
                "level": { "binding": "main", "codec": "multilevelSwitch" }
            }
        }),
    )
    .await;
    rpc_json(
        &state,
        "states.add",
        json!({
            "id": "panel",
            "name": "Panel",
            "targets": [{
                "id": "switches",
                "name": "Switches",
                "service": { "alias": "ZW" },
                "addresses": ["3"],
                "interval": 15000,
                "probes": [{
                    "id": "switch",
                    "name": "Switch",
                    "history": false,
                    "request": { "commandClass": 37, "command": 2 },
                    "responses": [{ "commandClass": 37, "command": 3 }]
                }]
            }]
        }),
    )
    .await;
    rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "notify",
            "name": "Notify",
            "triggers": [{
                "type": "message",
                "id": "from-zw",
                "services": [{ "alias": "ZW" }]
            }],
            "actions": [{
                "id": "send",
                "message": {
                    "service": { "alias": "ZW" },
                    "payload": "AQID"
                }
            }]
        }),
    )
    .await;
    assert_eq!(
        rpc_json(
            &state,
            "services.remove",
            json!({"service": { "alias": "ZW" }})
        )
        .await,
        json!({})
    );

    let status = rpc_json(
        &state,
        "things.status",
        json!({"thingIds": ["hallway-dimmer"]}),
    )
    .await;
    assert_eq!(status["things"][0]["bindings"][0]["state"], 2, "{status}");
    assert_eq!(status["things"][0]["state"], 2, "{status}");
    assert!(status["things"][0]["bindings"][0].get("service").is_none());

    let got_state = rpc_json(&state, "states.get", json!({"id": "panel"})).await;
    assert_eq!(
        got_state["targets"][0]["service"],
        json!({"alias": "ZW"}),
        "{got_state}"
    );
    let listed_states = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(
        listed_states["services"][0],
        json!({"protocol": 0, "transport": 0, "entry": "ZW"}),
        "{listed_states}"
    );
    assert_eq!(listed_states["states"][0]["targets"][0]["service"], 0);

    let got_task = rpc_json(&state, "tasks.get", json!({"id": "notify"})).await;
    assert_eq!(
        got_task["triggers"][0]["services"],
        json!([{ "alias": "ZW" }]),
        "{got_task}"
    );
    assert_eq!(
        got_task["actions"][0]["message"]["service"],
        json!({"alias": "ZW"})
    );
    let listed_tasks = rpc_json(&state, "tasks.list", json!({})).await;
    assert_eq!(
        listed_tasks["services"][0],
        json!({"protocol": 0, "transport": 0, "entry": "ZW"}),
        "{listed_tasks}"
    );

    let (_, _, raw) = send(
        &state,
        rpc_request(
            rpc_json_request(
                "things.write",
                json!({"id": "hallway-dimmer", "property": "level", "value": 10}),
            )
            .to_string(),
        ),
    )
    .await;
    let body = body_json(&raw);
    assert_eq!(body["e"]["c"], 39, "{body}");
}

#[tokio::test]
async fn thing_collector_state_log_is_readable_through_raw_state_api() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "hallway-dimmer",
            "title": "Hallway dimmer",
            "bindings": { "main": { "network": "ZW", "node": 3 } },
            "properties": {
                "level": {
                    "binding": "main",
                    "codec": "multilevelSwitch",
                    "history": true
                }
            }
        }),
    )
    .await;
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM99".to_string(),
    };
    let mut payload = vec![0x01, 0x0a, 0x00, 0x04, 0x00, 3, 0x03, 0x26, 0x03, 42];
    payload.push(hodeco::services::zwave::checksum(&payload[1..]));
    let record = StateRecord {
        id: uuid::Uuid::new_v4(),
        time: Utc::now(),
        state_id: "things/hallway-dimmer".to_string(),
        target_id: "level".to_string(),
        probe_id: "level".to_string(),
        device: "3".to_string(),
        service: ServiceRef::Key {
            protocol: key.protocol,
            transport: key.transport,
            entry: key.entry.clone(),
        },
        source: StateSource::Unsolicited,
        message_id: None,
        payload: Base64Bytes::from(payload),
    };
    state.state_history.append(&record).unwrap();

    let log = rpc_json(
        &state,
        "states.log",
        json!({"stateId": "things/hallway-dimmer"}),
    )
    .await;
    assert_eq!(log["total"], 1, "{log}");
    assert_eq!(log["states"][0]["id"], "things/hallway-dimmer");
    assert!(log["states"][0].get("valid").is_none(), "{log}");
    assert_eq!(log["records"].as_array().unwrap().len(), 1);

    let thing_log = rpc_json(&state, "things.log", json!({"id": "hallway-dimmer"})).await;
    assert_eq!(thing_log["total"], 1, "{thing_log}");
    assert_eq!(thing_log["records"][0]["property"], "level");
    assert_eq!(thing_log["records"][0]["value"], 42);

    let status = rpc_json(
        &state,
        "states.status",
        json!({"stateIds": ["things/hallway-dimmer"]}),
    )
    .await;
    assert!(status["states"][0].get("valid").is_none(), "{status}");

    let unknown = rpc_json(&state, "states.log", json!({"stateId": "missing"})).await;
    assert_eq!(unknown["states"][0]["valid"], false, "{unknown}");
    assert_eq!(unknown["total"], 0);
    assert_eq!(unknown["records"], json!([]));
}

#[tokio::test]
async fn thing_event_capability_decodes_central_scene_and_validates_task_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "remote",
            "title": "Remote",
            "bindings": { "main": { "network": "ZW", "node": 5 } },
            "events": {
                "scene": { "binding": "main", "codec": "centralScene" }
            }
        }),
    )
    .await;
    let got = rpc_json(&state, "things.get", json!({"id": "remote"})).await;
    assert_eq!(got["events"]["scene"]["data"]["type"], "object");
    assert!(got["events"]["scene"]["data"]["properties"]["scene"].is_object());

    let task = rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "scene-two",
            "name": "Scene two",
            "triggers": [{
                "type": "thing",
                "id": "button",
                "thing": "remote",
                "event": "scene",
                "conditions": [{ "field": "scene", "op": "eq", "value": 2 }]
            }],
        }),
    )
    .await;
    assert!(task.get("e").is_none(), "{task}");
    let _ = task;
}

#[tokio::test]
async fn thing_central_scene_event_decodes_for_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "remote",
            "title": "Remote",
            "bindings": { "main": { "network": "ZW", "node": 5 } },
            "events": {
                "scene": { "binding": "main", "codec": "centralScene" }
            }
        }),
    )
    .await;
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM99".to_string(),
    };
    let mut payload = vec![
        0x01, 0x0d, 0x00, 0x04, 0x00, 5, 0x05, 0x5b, 0x03, 0x05, 0x00, 0x02, 0x01,
    ];
    payload.pop();
    let len = payload.len() - 1;
    payload[1] = len as u8;
    payload.push(hodeco::services::zwave::checksum(&payload[1..]));
    let message = Message::from_key(
        uuid::Uuid::new_v4(),
        Utc::now(),
        &key,
        MessageState::Incoming,
        payload,
    );
    let events = state
        .thing_runtime
        .observe_incoming_messages(&state, &[StoreEvent::New { key, message }]);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].thing, "remote");
    assert_eq!(events[0].event, "scene");
    assert_eq!(events[0].data, json!({"scene": 2, "key": "pressed"}));
}

#[tokio::test]
async fn notification_event_decodes_and_validates_task_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path);
    rpc_json(
        &state,
        "services.add",
        json!({"alias": "ZW", "protocol": "zwave", "transport": "serial", "entry": "COM99"}),
    )
    .await;
    rpc_json(
        &state,
        "things.add",
        json!({
            "id": "basement-water-leak",
            "title": "Basement water leak",
            "bindings": { "main": { "network": "ZW", "node": 5 } },
            "events": {
                "notifications": { "binding": "main", "codec": "notification" },
                "water_notifications": {
                    "binding": "main",
                    "codec": "notification",
                    "params": { "notificationType": 5 }
                }
            }
        }),
    )
    .await;
    let thing = rpc_json(&state, "things.get", json!({"id": "basement-water-leak"})).await;
    let water_event_schema = &thing["events"]["water_notifications"]["data"]["properties"]["event"];
    assert!(
        water_event_schema["enum"]
            .as_array()
            .unwrap()
            .contains(&json!(2)),
        "{thing}"
    );
    assert_eq!(
        water_event_schema["enumLabels"]["2"], "Water leak detected",
        "{thing}"
    );
    assert_eq!(
        thing["events"]["notifications"]["data"]["properties"]["type"]["enumLabels"]["5"],
        "Water alarm",
        "{thing}"
    );
    let key = ServiceKey {
        protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
        transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
        entry: "COM99".to_string(),
    };
    let mut payload = vec![
        0x01, 0x00, 0x00, 0x04, 0x00, 5, 0x0a, 0x71, 0x05, 0x00, 0x00, 0x00, 0xff, 0x05, 0x00,
        0x01, 0x02,
    ];
    payload[1] = (payload.len() - 1) as u8;
    payload.push(hodeco::services::zwave::checksum(&payload[1..]));
    let message = Message::from_key(
        uuid::Uuid::new_v4(),
        Utc::now(),
        &key,
        MessageState::Incoming,
        payload,
    );
    let events = state
        .thing_runtime
        .observe_incoming_messages(&state, &[StoreEvent::New { key, message }]);
    assert_eq!(events.len(), 2, "{events:?}");
    for event in &events {
        assert_eq!(event.thing, "basement-water-leak");
        assert_eq!(
            event.data,
            json!({"status": "on", "type": 5, "event": 0, "parameters": [2]})
        );
    }
    assert!(events.iter().any(|event| event.event == "notifications"));
    assert!(
        events
            .iter()
            .any(|event| event.event == "water_notifications")
    );

    let task = rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "water-notification",
            "name": "Water notification",
            "triggers": [{
                "type": "thing",
                "id": "leak-event",
                "thing": "basement-water-leak",
                "event": "notifications",
                "conditions": [
                    { "field": "status", "op": "eq", "value": "on" },
                    { "field": "type", "op": "eq", "value": 5 }
                ]
            }]
        }),
    )
    .await;
    assert!(task.get("e").is_none(), "{task}");
    let future_task = rpc_json(
        &state,
        "tasks.add",
        json!({
            "id": "future-notification",
            "name": "Future notification",
            "triggers": [{
                "type": "thing",
                "id": "future-event",
                "thing": "basement-water-leak",
                "event": "notifications",
                "conditions": [
                    { "field": "type", "op": "eq", "value": 250 },
                    { "field": "event", "op": "eq", "value": 240 }
                ]
            }]
        }),
    )
    .await;
    assert!(future_task.get("e").is_none(), "{future_task}");
}

#[tokio::test]
async fn invalid_things_load_tolerantly_and_survive_api_file_saves() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = r#"
things:
  - id: broken
    title: Broken thing
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        binding: main
        codec: unknownCodec
  - title: No id entry
    bindings:
      main: { network: ZW, node: 4 }
"#;
    let catalog = hodeco::things::parse_things_text(yaml, &[]).unwrap();
    assert_eq!(catalog.invalid.len(), 2);
    let snapshot = AutomationSnapshot {
        invalid_things: catalog.invalid,
        ..AutomationSnapshot::default()
    };
    let (state, _cancel) = app_with_snapshot_in(
        ConfigStore::new(None, Config::default()),
        Some(dir.path().join("services.yaml")),
        dir.path().to_path_buf(),
        snapshot,
    );

    let listed = rpc_json(&state, "things.list", json!({})).await;
    let rows = listed["things"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{listed}");
    assert_eq!(rows[0]["id"], "broken");
    assert_eq!(rows[0]["valid"], false);
    assert!(!rows[0]["errors"].as_array().unwrap().is_empty());
    assert_eq!(rows[1]["id"], Value::Null);
    assert_eq!(rows[1]["index"], 1);
    assert_eq!(rows[1]["valid"], false);
    let filtered = rpc_json(&state, "things.list", json!({"network": "ZW"})).await;
    assert_eq!(
        filtered["things"],
        json!([]),
        "invalid rows are unfiltered-only"
    );

    let got = rpc_json(&state, "things.get", json!({"id": "broken"})).await;
    assert_eq!(got["id"], "broken");
    assert_eq!(got["valid"], false);
    assert!(got["errors"].as_array().unwrap().iter().any(|error| {
        error
            .as_str()
            .unwrap()
            .contains("unknown Z-Wave codec 'unknownCodec'")
    }));
    assert_eq!(
        got["definition"]["properties"]["level"]["codec"],
        "unknownCodec"
    );

    let status = rpc_json(&state, "things.status", json!({})).await;
    assert_eq!(status["things"].as_array().unwrap().len(), 1);
    assert_eq!(status["things"][0]["id"], "broken");
    assert_eq!(status["things"][0]["valid"], false);
    let latest = rpc_json(
        &state,
        "things.latest",
        json!({"thingIds": ["broken", "missing"]}),
    )
    .await;
    assert_eq!(latest["things"][0]["valid"], false);
    assert_eq!(latest["things"][1]["valid"], false);

    for (method, params) in [
        ("things.poll", json!({"id": "broken"})),
        (
            "things.write",
            json!({"id": "broken", "property": "level", "value": 1}),
        ),
        ("things.invoke", json!({"id": "broken", "action": "toggle"})),
        ("things.log", json!({"id": "broken"})),
        ("things.purgeLog", json!({"id": "broken"})),
    ] {
        let (_, _, raw) = send(
            &state,
            rpc_request(rpc_json_request(method, params).to_string()),
        )
        .await;
        let body = body_json(&raw);
        assert_eq!(body["e"]["c"], 39, "{method}: {body}");
    }

    let (_, _, raw) = send(
        &state,
        rpc_request(
            rpc_json_request("things.add", json!({"id": "broken", "title": "Another"})).to_string(),
        ),
    )
    .await;
    let duplicate = body_json(&raw);
    assert_eq!(duplicate["e"]["c"], 35, "{duplicate}");
    assert_eq!(duplicate["e"]["p"]["resource"], "thing");

    let add = rpc_json(
        &state,
        "things.add",
        json!({"title": "Broken thing", "description": "generated id"}),
    )
    .await;
    assert_eq!(add, json!({}));
    let got_added = rpc_json(&state, "things.get", json!({"id": "broken-thing"})).await;
    assert_eq!(got_added["id"], "broken-thing");

    assert_eq!(
        rpc_json(
            &state,
            "things.update",
            json!({"id": "broken", "title": "Fixed thing"})
        )
        .await,
        json!({})
    );
    let fixed = rpc_json(&state, "things.get", json!({"id": "broken"})).await;
    assert_eq!(fixed["title"], "Fixed thing");
    assert!(fixed.get("valid").is_none());

    let saved = std::fs::read_to_string(dir.path().join("things.yaml")).unwrap();
    assert!(saved.contains("No id entry"), "{saved}");
    assert!(saved.contains("generated id"), "{saved}");
    let reparsed = hodeco::things::parse_things_text(&saved, &[]).unwrap();
    assert_eq!(reparsed.valid.len(), 2);
    assert_eq!(reparsed.invalid.len(), 1);
    assert_eq!(
        reparsed
            .valid
            .iter()
            .map(|thing| thing.id.as_str())
            .collect::<Vec<_>>(),
        vec!["broken", "broken-thing"]
    );
    assert_eq!(reparsed.invalid[0].id, None);

    assert_eq!(
        rpc_json(&state, "things.remove", json!({"id": "broken"})).await,
        json!({})
    );
    let saved = std::fs::read_to_string(dir.path().join("things.yaml")).unwrap();
    assert!(saved.contains("No id entry"), "{saved}");
}
