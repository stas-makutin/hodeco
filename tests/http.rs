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
use hodeco_contract::domain::{DiscoveryEntry, Message, MessageState, ParamValues, ServiceKey};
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
        _protocol: String,
        _transport: String,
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
    let cancel = CancellationToken::new();
    let store = Arc::new(MessageStore::new(1024 * 1024));
    let registry = Arc::new(ServiceRegistry::with_defaults(store.clone(), &cancel));
    let discovery = Arc::new(DiscoveryRegistry::new(Arc::new(EmptyDiscovery), &cancel));
    let events = events::channel();
    let resync = tokio::sync::broadcast::channel(1).0;
    let config = config_store.snapshot();
    let services_store = Arc::new(ServicesStore::new(services_path, Vec::new()));
    let automation_snapshot = AutomationSnapshot {
        tasks: Default::default(),
        schedules: Default::default(),
        commands: Default::default(),
        states: Default::default(),
        location: None,
        timezone: None,
    };
    let automation = Arc::new(AutomationStore::new(
        automation_snapshot.clone(),
        CatalogPaths {
            services: catalog_dir.join("services.yaml"),
            tasks: catalog_dir.join("tasks.yaml"),
            schedules: catalog_dir.join("schedules.yaml"),
            commands: catalog_dir.join("commands.yaml"),
            states: catalog_dir.join("states.yaml"),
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
        state_history_dir,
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
        state_runtime,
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
    let request = json!({ "id": "test", "method": method, "params": params });
    let (status, _headers, body) = send(state, rpc_request(request.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    body["result"].clone()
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
        let result = rpc_json(state, "tasks.get", json!({ "taskId": task_id })).await;
        if result["task"]["runningRunId"].is_null() {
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
            "state": {
                "id": "dashboard",
                "name": "Dashboard",
                "enabled": true,
                "targets": []
            }
        }),
    )
    .await;
    assert_eq!(added["state"]["state"]["id"], "dashboard");
    assert_eq!(added["state"]["pointCount"], 0);

    let listed = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(listed["states"][0]["state"]["name"], "Dashboard");

    let latest = rpc_json(&state, "states.latest", json!({"stateIds": ["dashboard"]})).await;
    assert_eq!(latest["points"], json!([]));

    let log = rpc_json(&state, "states.log", json!({"stateIds": ["dashboard"]})).await;
    assert_eq!(log["records"], json!([]));

    rpc_json(&state, "states.remove", json!({"stateId": "dashboard"})).await;
    let listed = rpc_json(&state, "states.list", json!({})).await;
    assert_eq!(listed["states"], json!([]));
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
        .body(Body::from(r#"{"id":"1","method":"server.info"}"#))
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
        rpc_request(r#"{"id":"6","method":"server.info","unknown":true}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["id"], "6");
    assert_eq!(value["error"]["code"], "invalidRequest");
}

#[tokio::test]
async fn unknown_method_returns_an_rpc_error_with_http_ok() {
    let (state, _cancel) = app(Config::default());

    let (status, headers, body) = send(
        &state,
        rpc_request(r#"{"id":"1","method":"unknown.method"}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let value = body_json(&body);
    assert_eq!(value["id"], "1");
    assert_eq!(value["error"]["code"], "unknownMethod");
}

#[tokio::test]
async fn server_info_reports_version_and_start_time() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"2","method":"server.info"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["id"], "2");
    assert_eq!(value["result"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["result"]["protocolVersion"], "1.0");
    assert!(value["result"]["startedAt"].is_string());
}

#[tokio::test]
async fn invalid_params_return_an_rpc_error() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"services.status","params":{}}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["error"]["code"], "invalidParams");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"messages.list","params":{"order":2}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["error"]["code"], "invalidParams");
    assert!(
        value["error"]["message"]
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
            r#"{"id":"4","method":"services.send","params":{"service":{"alias":"MISSING"},"payload":"AQ=="}}"#,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["error"]["code"], "serviceNotFound");
    assert_eq!(value["error"]["details"]["alias"], "MISSING");
}

#[tokio::test]
async fn services_list_starts_empty() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"5","method":"services.list"}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"], json!({"services": []}));
}

#[tokio::test]
async fn message_list_returns_windows_and_find_returns_position() {
    let (state, _cancel) = app(Config::default());
    let key = ServiceKey {
        protocol: "zwave".to_string(),
        transport: "serial".to_string(),
        entry: "COM3".to_string(),
    };
    let first = state.store.register(&key, &[1], MessageState::Incoming);
    let second = state.store.register(&key, &[2], MessageState::Outgoing);
    let third = state.store.register(&key, &[3], MessageState::Incoming);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"20","method":"messages.list","params":{"order":0,"limit":2}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["storeTotal"], 3);
    assert_eq!(value["result"]["messages"][0]["id"], third.id.to_string());
    assert_eq!(
        value["result"]["messages"][0]["state"],
        serde_json::json!(0)
    );
    assert_eq!(value["result"]["messages"][1]["id"], second.id.to_string());
    assert_eq!(
        value["result"]["messages"][1]["state"],
        serde_json::json!(1)
    );
    assert_eq!(value["result"]["total"], 3);
    assert_eq!(value["result"]["position"], 1);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"22","method":"messages.list","params":{"order":1,"limit":2,"offset":1}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["total"], 3);
    assert_eq!(value["result"]["position"], 1);
    assert_eq!(value["result"]["messages"][0]["id"], second.id.to_string());
    assert_eq!(value["result"]["messages"][1]["id"], third.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"23","method":"messages.find","params":{"order":1}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["total"], 3);
    assert_eq!(value["result"]["position"], 0);
    assert_eq!(value["result"]["message"]["id"], first.id.to_string());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"24","method":"messages.find","params":{"order":0}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["total"], 3);
    assert_eq!(value["result"]["position"], 2);
    assert_eq!(value["result"]["message"]["id"], third.id.to_string());
}

#[tokio::test]
async fn message_list_filters_payload_and_metadata() {
    let (state, _cancel) = app(Config::default());
    let key = ServiceKey {
        protocol: "zwave".to_string(),
        transport: "serial".to_string(),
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
            r#"{"id":"25","method":"messages.list","params":{
                "directions":[0],
                "protocols":["zwave"],
                "transports":["serial"],
                "payload":{"offset":0,"bytes":"AQoA"}
            }}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["storeTotal"], 2);
    assert_eq!(value["result"]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["result"]["messages"][0]["id"],
        incoming.id.to_string()
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(Body::from(format!(
            r#"{{"id":"26","method":"messages.list","params":{{"ids":["{}","00000000-0000-0000-0000-000000000000"]}}}}"#,
            incoming.id
        ))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["result"]["total"], 2,
        "ids restrict rows, not the matching total"
    );
    assert_eq!(
        value["result"]["messages"][0]["id"],
        incoming.id.to_string()
    );
}

#[tokio::test]
async fn message_history_survives_restart() {
    let dir = std::env::temp_dir().join(format!("hodeco-http-messages-{}", uuid::Uuid::new_v4()));
    let config = Config::default();
    let (state, _cancel) =
        app_with_state_in(ConfigStore::new(None, config.clone()), None, dir.clone());
    let key = ServiceKey {
        protocol: "zwave".to_string(),
        transport: "serial".to_string(),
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
        history["messages"][0]["id"],
        message.id.to_string(),
        "{history}"
    );
    assert_eq!(history["messages"][0]["payload"], "AQID", "{history}");
}

#[tokio::test]
async fn removed_snapshot_methods_are_unknown() {
    let (state, _cancel) = app(Config::default());
    for method in ["messages.snapshot", "messages.window", "messages.release"] {
        let (status, _headers, body) = send(
            &state,
            rpc_request(Body::from(format!(
                r#"{{"id":"30","method":"{method}","params":{{}}}}"#
            ))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body_json(&body)["error"]["code"], "unknownMethod");
    }
}

#[tokio::test]
async fn read_only_methods_return_expected_shapes() {
    let (state, _cancel) = app(Config::default());

    let cases = [
        (
            r#"{"id":"10","method":"protocols.list"}"#,
            json!("zwave"),
            json!("/result/protocols/0/id"),
        ),
        (
            r#"{"id":"11","method":"transports.list"}"#,
            json!("serial"),
            json!("/result/transports/0/id"),
        ),
        (
            r#"{"id":"15","method":"protocols.list"}"#,
            json!(["serial"]),
            json!("/result/protocols/0/transports"),
        ),
        (
            r#"{"id":"12","method":"protocols.info","params":{"protocol":"zwave"}}"#,
            json!("zwave"),
            json!("/result/protocol/id"),
        ),
        (
            r#"{"id":"13","method":"config.get"}"#,
            json!(8180),
            json!("/result/httpServer/port"),
        ),
    ];

    for (request, expected, pointer) in cases {
        let (status, _headers, body) = send(&state, rpc_request(request)).await;
        assert_eq!(status, StatusCode::OK);
        let value = body_json(&body);
        assert_eq!(value.pointer(pointer.as_str().unwrap()).unwrap(), &expected);
    }

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"13b","method":"config.get"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body_json(&body)["result"]["stateEngine"]["maxBackoff"].is_string(),
        "config.get should include stateEngine.maxBackoff"
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"14","method":"messages.list"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body_json(&body)["result"],
        json!({"messages": [], "total": 0, "position": 0, "storeTotal": 0})
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"15","method":"discovery.get"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "discoveryNotFound");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"16","method":"messages.get","params":{"id":"3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "messageNotFound");
}

#[tokio::test]
async fn exposes_zigbee_protocol_defaults() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"1","method":"protocols.info","params":{"protocol":"zigbee"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value = body_json(&body);
    assert_eq!(value["result"]["protocol"]["id"], "zigbee");
    assert_eq!(
        value["result"]["protocol"]["description"],
        "Ember EZSP serial frame relay"
    );
    assert_eq!(value["result"]["protocol"]["transports"], json!(["serial"]));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"2","method":"protocols.params","params":{"protocol":"zigbee","transport":"serial"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let params = body_json(&body)["result"]["params"]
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
    assert!(params.iter().any(|param| param["name"] == "ashAckTimeout"));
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
async fn json_assets_ignore_stale_precompressed_sidecars() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(site.path().join("index.html"), "<html>index</html>").unwrap();
    std::fs::write(site.path().join("zwave.json"), br#"{"name":"fresh"}"#).unwrap();
    // Simulate sidecars left over from an older build. tower-http would pick
    // these by Accept-Encoding even though the raw JSON is newer.
    std::fs::write(site.path().join("zwave.json.br"), b"stale-brotli").unwrap();
    std::fs::write(site.path().join("zwave.json.gz"), b"stale-gzip").unwrap();

    let mut config = Config::default();
    config.http_server.static_assets.dir = site.path().to_path_buf();
    config.http_server.static_assets.precompressed = true;
    let (state, _cancel) = app(config);

    let request = Request::builder()
        .uri("/zwave.json")
        .header(header::ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::CONTENT_ENCODING).is_none());
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(body, br#"{"name":"fresh"}"#);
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
        send(&state, rpc_request(r#"{"id":"1","method":"server.info"}"#)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "serverShuttingDown");
}

#[tokio::test]
async fn service_mutations_are_written_to_the_configuration_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (state, _cancel) = app_with_config_path(Config::default(), path.clone());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"services.add","params":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let services_path = dir.path().join("services.yaml");
    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert_eq!(saved.services.len(), 1);
    assert_eq!(saved.services[0].alias.as_deref(), Some("ZW"));
    assert_eq!(saved.services[0].entry, "COM99");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"services.list"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body_json(&body)["result"]["services"][0]["alias"],
        json!("ZW")
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"3","method":"services.alias","params":{"service":{"alias":"ZW"},"alias":"NEW"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert_eq!(saved.services[0].alias.as_deref(), Some("NEW"));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"4","method":"services.remove","params":{"service":{"alias":"NEW"}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let saved: ServicesFile = hodeco::config::read_yaml(&services_path).unwrap();
    assert!(saved.services.is_empty());
}

#[tokio::test]
async fn exposes_pair_specific_parameter_definitions() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"protocols.params","params":{"protocol":"zwave","transport":"serial"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = body_json(&body);
    let params = response["result"]["params"]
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
        rpc_request(
            r#"{"id":"2","method":"protocols.params","params":{"protocol":"missing","transport":"serial"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "unknownProtocol");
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
                "id": "1",
                "method": "config.update",
                "params": {"config": next.clone()}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["config"]["httpServer"]["port"], 9999);
    assert_eq!(body["result"]["config"]["stateEngine"]["maxBackoff"], "2 m");
    assert_eq!(
        body["result"]["restartRequired"],
        json!(["log", "httpServer", "stateEngine"])
    );

    let saved = hodeco::config::load(&path).unwrap();
    assert_eq!(saved.http_server.port, 9999);
    assert_eq!(saved.log.file, "updated.log");
    assert_eq!(
        saved.state_engine.max_backoff,
        next.state_engine.max_backoff
    );

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"2","method":"config.get"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"]["httpServer"]["port"], 9999);

    let mut invalid = next;
    invalid.http_server.port = 0;
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "3",
                "method": "config.update",
                "params": {"config": invalid}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "configInvalid");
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
            r#"{"id":"1","method":"services.add","params":{"protocol":"zwave","transport":"serial","entry":"COM98"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let mut next = Config::default();
    next.log.file = "updated.log".to_string();
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "2",
                "method": "config.update",
                "params": {"config": next}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    // Services are managed through services.* and are not part of config.get.
    assert!(body["result"]["config"]["services"].is_null());
    // The service was added through services.add, so it is already live and
    // must not be reported as restart-required.
    assert_eq!(body["result"]["restartRequired"], json!(["log"]));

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
            r#"{"id":"1","method":"services.add","params":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM98","params":{"baudRate":57600}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"2","method":"services.params","params":{"service":{"alias":"ZW"},"params":{"baudRate":9600}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["service"]["params"]["baudRate"], 9600);

    let saved: ServicesFile = hodeco::config::read_yaml(&dir.path().join("services.yaml")).unwrap();
    assert_eq!(saved.services[0].params.get("baudRate"), Some(&json!(9600)));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"3","method":"services.params","params":{"service":{"alias":"ZW"},"params":{}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert!(body["result"]["service"]["params"].is_null());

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
            r#"{"id":"1","method":"services.add","params":{"alias":"ZW","protocol":"zwave","transport":"serial","entry":"COM99"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "configWriteFailed");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"services.list"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"], json!({"services": []}));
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
            json!({"id":"1","method":"server.info"}).to_string().into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["id"], "1");
    assert_eq!(response["result"]["version"], env!("CARGO_PKG_VERSION"));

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
            json!({"id":"1","method":"server.info"}).to_string().into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["id"], "1");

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
                "id": "1",
                "method": "events.subscribe",
                "params": {"topics": ["messages"]}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["id"], "1");
    assert_eq!(response["result"], json!({}));

    let key = ServiceKey {
        protocol: "zwave".to_string(),
        transport: "serial".to_string(),
        entry: "COM3".to_string(),
    };
    let message = store.register(&key, &[1, 2, 3], MessageState::Incoming);
    events.send(Event::MessageNew(message.clone())).unwrap();

    let notification = next_json(&mut socket).await;
    assert_eq!(notification["method"], "events.messageNew");
    assert_eq!(
        notification["params"]["message"]["id"],
        message.id.to_string()
    );

    socket
        .send(WsMessage::Text(
            json!({
                "id": "2",
                "method": "events.unsubscribe",
                "params": {"topics": ["messages"]}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let response = next_json(&mut socket).await;
    assert_eq!(response["id"], "2");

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
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"test-task","name":"Test task","history":{"maxRows":1000,"maxSize":"100 KiB"}}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["task"]["task"]["id"], "test-task");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"1b","method":"tasks.get","params":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["task"]["task"]["id"], "test-task");
    assert!(body["result"]["task"].get("run").is_none());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"tasks.fire","params":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    let run_id = body["result"]["runId"].as_str().unwrap().to_string();

    let mut runs = Vec::new();
    for _ in 0..40 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                r#"{"id":"3","method":"tasks.history","params":{"taskIds":["test-task"]}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        runs = body["result"]["runs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !runs.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["trigger"]["type"], "manual");
    assert_eq!(runs[0]["outcome"], "succeeded");

    let (status, _headers, body) = send(
        &state,
        rpc_request(format!(
            r#"{{"id":"4","method":"tasks.getRun","params":{{"taskId":"test-task","runId":"{run_id}"}}}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["run"]["summary"]["id"], run_id);

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"5","method":"tasks.update","params":{"taskId":"test-task","task":{"id":"test-task","name":"Test task","enabled":false}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"6","method":"tasks.fire","params":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "taskDisabled");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"7","method":"tasks.remove","params":{"taskId":"test-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"8","method":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"]["tasks"], json!([]));
}

#[tokio::test]
async fn task_labels_round_trip_and_validate() {
    let (state, _cancel) = app(Config::default());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"labeled","name":"Labeled","labels":[" automated ","Lighting"]}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(
        body["result"]["task"]["task"]["labels"],
        json!(["automated", "Lighting"])
    );

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"2","method":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(
        body["result"]["tasks"][0]["task"]["labels"],
        json!(["automated", "Lighting"])
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"3","method":"tasks.update","params":{"taskId":"labeled","task":{"id":"labeled","name":"Labeled","labels":["n8n"]}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["task"]["task"]["labels"], json!(["n8n"]));

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"4","method":"tasks.update","params":{"taskId":"labeled","task":{"id":"labeled","name":"Labeled","labels":["Automated","automated"]}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["error"]["code"], "configInvalid");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("duplicate label")),
        "{body}"
    );
}

#[tokio::test]
async fn task_start_delay_is_applied_and_recorded() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"delayed-task","name":"Delayed","actions":[{"id":"wait","delay":"150ms"}],"history":{"maxRows":1000,"maxSize":"100 KiB"}}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let fired_at = Instant::now();
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"tasks.fire","params":{"taskId":"delayed-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    let run_id = body["result"]["runId"].as_str().unwrap().to_string();

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "id": "3",
                    "method": "tasks.getRun",
                    "params": {"taskId": "delayed-task", "runId": run_id.clone()}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body["error"].is_null() {
            run = body["result"]["run"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(fired_at.elapsed() >= Duration::from_millis(120), "{run}");
    assert_eq!(run["summary"]["outcome"], "succeeded", "{run}");
    assert_eq!(run["actions"].as_array().map(Vec::len), Some(1), "{run}");
    assert_eq!(run["actions"][0]["id"], "wait", "{run}");
    assert_eq!(run["actions"][0]["delay"]["duration"], "150 ms", "{run}");

    let started_at =
        chrono::DateTime::parse_from_rfc3339(run["summary"]["startedAt"].as_str().unwrap())
            .unwrap();
    let delayed_until =
        chrono::DateTime::parse_from_rfc3339(run["summary"]["delayedUntil"].as_str().unwrap())
            .unwrap();
    let finished_at =
        chrono::DateTime::parse_from_rfc3339(run["summary"]["finishedAt"].as_str().unwrap())
            .unwrap();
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
    assert!(body_json(&body)["runId"].is_string());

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
            r#"{"id":"1","method":"schedules.add","params":{"schedule":{"id":"morning","name":"Morning","timezone":"UTC","at":"09:00"}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"schedules.list"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["result"]["schedules"][0]["schedule"]["id"], "morning");
    assert!(body["result"]["schedules"][0]["next"].is_object());

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"3","method":"schedules.preview","params":{"schedule":{"id":"morning","name":"Morning","timezone":"UTC","at":"09:00"},"limit":3}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["occurrences"].as_array().unwrap().len(), 3);

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"4","method":"schedules.remove","params":{"scheduleId":"morning"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());
}

#[tokio::test]
async fn schedule_defaults_round_trip_and_validate_timezone() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"schedules.setDefaults","params":{"timezone":"Europe/Berlin","location":[52.52,13.405,34]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["timezone"], "Europe/Berlin");
    assert_eq!(body["result"]["location"][2], 34.0);

    let (_status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"schedules.list"}"#),
    )
    .await;
    let body = body_json(&body);
    assert_eq!(body["result"]["timezone"], "Europe/Berlin");
    assert_eq!(body["result"]["location"][0], 52.52);

    let (_status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"3","method":"schedules.setDefaults","params":{"timezone":"Mars/Olympus"}}"#,
        ),
    )
    .await;
    let body = body_json(&body);
    assert_eq!(body["error"]["code"], "configInvalid");
}

#[tokio::test]
async fn solar_preview_reports_events_for_a_local_date() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"schedules.solarPreview","params":{"location":[52.52,13.405,34],"date":"2026-06-21","timezone":"Europe/Berlin"}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    assert_eq!(body["result"]["timezone"], "Europe/Berlin");
    assert_eq!(body["result"]["date"], "2026-06-21");
    let events = body["result"]["events"].as_array().unwrap();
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
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"delayed-cancel","name":"Delayed cancel","actions":[{"id":"wait","delay":"30s"}],"history":{"maxRows":1000,"maxSize":"100 KiB"}}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"tasks.fire","params":{"taskId":"delayed-cancel"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    let run_id = body["result"]["runId"].as_str().unwrap().to_string();

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "3",
                "method": "tasks.cancelRun",
                "params": {"taskId": "delayed-cancel", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "id": "4",
                    "method": "tasks.getRun",
                    "params": {"taskId": "delayed-cancel", "runId": run_id}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body["error"].is_null() {
            run = body["result"]["run"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["summary"]["outcome"], "cancelled", "{run}");
    assert!(
        run["summary"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled by user")),
        "{run}"
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "5",
                "method": "tasks.cancelRun",
                "params": {"taskId": "delayed-cancel", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "runNotFound", "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "6",
                "method": "tasks.cancelRun",
                "params": {"taskId": "delayed-cancel", "runId": uuid::Uuid::new_v4()}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "runNotFound", "{body:?}");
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
    let run_id = fired["runId"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "toggler", "runId": run_id}),
    )
    .await;
    let actions = run["run"]["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2, "{run}");
    assert_eq!(actions[0]["taskEnabled"]["taskId"], "target-a", "{run}");
    assert_eq!(actions[0]["taskEnabled"]["enabled"], false, "{run}");
    assert_eq!(actions[0]["taskEnabled"]["changed"], true, "{run}");
    assert_eq!(actions[1]["taskEnabled"]["taskId"], "target-b", "{run}");
    assert_eq!(actions[1]["taskEnabled"]["enabled"], true, "{run}");
    assert_eq!(actions[1]["taskEnabled"]["changed"], true, "{run}");

    let target_a = rpc_json(&state, "tasks.get", json!({"taskId": "target-a"})).await;
    let target_b = rpc_json(&state, "tasks.get", json!({"taskId": "target-b"})).await;
    assert_eq!(target_a["task"]["task"]["enabled"], false, "{target_a}");
    assert_eq!(target_b["task"]["task"]["enabled"], true, "{target_b}");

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
    let run_id = fired["runId"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "parent", "runId": run_id}),
    )
    .await;
    let run = &run["run"];
    assert_eq!(run["nextTasks"].as_array().map(Vec::len), Some(0), "{run}");
    let skipped = run["skippedNext"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{run}");
    assert_eq!(skipped[0]["taskId"], "disabled-target", "{run}");
    assert_eq!(skipped[0]["reason"], "taskDisabled", "{run}");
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
    let run_id = fired["runId"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 2).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "fan-parent", "runId": run_id}),
    )
    .await;
    let run = &run["run"];
    assert_eq!(run["nextTasks"].as_array().map(Vec::len), Some(1), "{run}");
    let skipped = run["skippedNext"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{run}");
    assert_eq!(skipped[0]["taskId"], "second-target", "{run}");
    assert_eq!(skipped[0]["reason"], "fanOutLimit", "{run}");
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
            "timeout": "5s"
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
                {"id": "pause", "delay": "150ms"},
                {"id": "second", "command": "noop"}
            ]
        }}),
    )
    .await;
    let fired = rpc_json(&state, "tasks.fire", json!({"taskId": "spaced"})).await;
    let run_id = fired["runId"].as_str().unwrap().to_string();
    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = rpc_json(
        &state,
        "tasks.getRun",
        json!({"taskId": "spaced", "runId": run_id}),
    )
    .await;
    let run = &run["run"];
    assert!(run["summary"].get("delayedUntil").is_none(), "{run}");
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
        "id": "1",
        "method": "tasks.add",
        "params": {"task": {
            "id": "self-target",
            "name": "Self target",
            "next": [{"when": "always", "tasks": ["self-target"]}]
        }}
    });
    let (status, _headers, body) = send(&state, rpc_request(request.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["error"]["code"], "configInvalid", "{body}");
    assert!(
        body["error"]["message"]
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
                "id": "1",
                "method": "commands.add",
                "params": {"command": {
                    "id": "slow-command",
                    "name": "Slow",
                    "executable": executable,
                    "args": args,
                    "timeout": "60s"
                }}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "2",
                "method": "tasks.add",
                "params": {"task": {"id": "child-task", "name": "Child"}}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(
            json!({
                "id": "2b",
                "method": "tasks.add",
                "params": {"task": {
                    "id": "slow-task",
                    "name": "Slow task",
                    "failFast": false,
                    "history": {"maxRows": 1000, "maxSize": "100 KiB"},
                    "actions": [
                        {"id": "slow", "command": "slow-command"},
                        {"id": "unreachable", "command": "slow-command"}
                    ],
                    "next": [{"when": "always", "tasks": "child-task"}]
                }}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let fired_at = Instant::now();
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"tasks.fire","params":{"taskId":"slow-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    let run_id = body["result"]["runId"].as_str().unwrap().to_string();

    let mut running_run_id = None;
    for _ in 0..80 {
        let (status, _headers, body) =
            send(&state, rpc_request(r#"{"id":"4","method":"tasks.list"}"#)).await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        running_run_id = body["result"]["tasks"]
            .as_array()
            .and_then(|tasks| tasks.iter().find(|task| task["task"]["id"] == "slow-task"))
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
                "id": "5",
                "method": "tasks.cancelRun",
                "params": {"taskId": "slow-task", "runId": run_id}
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let mut run = Value::Null;
    for _ in 0..120 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                json!({
                    "id": "6",
                    "method": "tasks.getRun",
                    "params": {"taskId": "slow-task", "runId": run_id}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body["error"].is_null() {
            run = body["result"]["run"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["summary"]["outcome"], "cancelled", "{run}");
    assert_eq!(run["summary"]["actionCount"], 1, "{run}");
    assert_eq!(run["summary"]["nextCount"], 0, "{run}");
    assert_eq!(run["nextTasks"], json!([]), "{run}");
    assert_eq!(run["actions"][0]["status"], "failed", "{run}");
    assert!(
        run["actions"][0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled")),
        "{run}"
    );
    assert!(
        run["summary"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("cancelled by user")),
        "{run}"
    );
    assert!(fired_at.elapsed() < Duration::from_secs(5), "{run}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"7","method":"tasks.history","params":{"taskIds":["child-task"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["result"]["runs"], json!([]), "{body}");
}

#[tokio::test]
async fn task_command_action_captures_output_and_history() {
    let (state, _cancel) = app(Config::default());
    #[cfg(windows)]
    let (executable, args) = ("cmd", vec!["/C", "echo hello"]);
    #[cfg(not(windows))]
    let (executable, args) = ("sh", vec!["-c", "echo hello"]);

    let command = json!({
        "command": {
            "id": "echo",
            "name": "Echo",
            "executable": executable,
            "args": args,
            "timeout": "5s"
        }
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"id": "1", "method": "commands.add", "params": command}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let task = json!({
        "task": {
            "id": "echo-task",
            "name": "Echo task",
            "history": {"maxRows": 1000, "maxSize": "100 KiB"},
            "actions": [{"id": "run", "command": "echo", "output": "capture"}]
        }
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"id": "2", "method": "tasks.add", "params": task}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"tasks.fire","params":{"taskId":"echo-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let mut run = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                r#"{"id":"4","method":"tasks.history","params":{"taskIds":["echo-task"]}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if let Some(first) = body["result"]["runs"]
            .as_array()
            .and_then(|runs| runs.first())
        {
            let run_id = first["id"].as_str().unwrap();
            let (status, _headers, body) = send(
                &state,
                rpc_request(
                    json!({
                        "id": "5",
                        "method": "tasks.getRun",
                        "params": {"taskId": "echo-task", "runId": run_id}
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let body = body_json(&body);
            if body["error"].is_null() {
                run = body["result"]["run"].clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(run["summary"]["outcome"], "succeeded", "{run}");
    assert_eq!(run["actions"][0]["status"], "succeeded", "{run}");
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
                "id": "child",
                "method": "tasks.add",
                "params": {"task": {
                    "id": "child-task",
                    "name": "Child",
                    "history": {"maxRows": 1000, "maxSize": "100 KiB"}
                }}
            }),
        ),
        (
            "2",
            json!({
                "id": "parent",
                "method": "tasks.add",
                "params": {"task": {
                    "id": "parent-task",
                    "name": "Parent",
                    "history": {"maxRows": 1000, "maxSize": "100 KiB"},
                    "next": [{"when": "always", "tasks": "child-task"}]
                }}
            }),
        ),
    ] {
        let (status, _headers, response) = send(&state, rpc_request(body.to_string())).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body_json(&response)["error"].is_null(),
            "{id}: {response:?}"
        );
    }

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"tasks.fire","params":{"taskId":"parent-task"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    let mut parent = Value::Null;
    for _ in 0..80 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                r#"{"id":"4","method":"tasks.history","params":{"taskIds":["parent-task"]}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if let Some(first) = body["result"]["runs"]
            .as_array()
            .and_then(|runs| runs.first())
        {
            let run_id = first["id"].as_str().unwrap();
            let (status, _headers, body) = send(
                &state,
                rpc_request(
                    json!({
                        "id": "5",
                        "method": "tasks.getRun",
                        "params": {"taskId": "parent-task", "runId": run_id}
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let body = body_json(&body);
            if body["error"].is_null() {
                parent = body["result"]["run"].clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(parent["summary"]["nextCount"], 1, "{parent}");
    assert_eq!(parent["nextTasks"][0]["taskId"], "child-task", "{parent}");
    assert_eq!(parent["nextTasks"][0]["rule"], "always", "{parent}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"6","method":"tasks.history","params":{"taskIds":["child-task"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(body["result"]["runs"][0]["trigger"]["type"], "task");
}

#[tokio::test]
async fn schedule_preview_exposes_repeat_occurrences() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"schedules.preview","params":{"schedule":{"id":"repeat","name":"Repeat","timezone":"UTC","at":"09:00","repeatAt":["30m","1h"]},"limit":3}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert!(body["error"].is_null(), "{body}");
    let occurrences = body["result"]["occurrences"].as_array().unwrap();
    assert_eq!(occurrences.len(), 3, "{body}");
    assert_eq!(occurrences[0]["kind"], "scheduled", "{body}");
    assert_eq!(occurrences[1]["kind"], "repeat", "{body}");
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
        "schedule": {
            "id": "tick",
            "name": "Tick",
            "timezone": "UTC",
            "from": from,
            "every": "1s"
        }
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"id":"1","method":"schedules.add","params":schedule}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let task = json!({
        "task": {
            "id": "tick-task",
            "name": "Tick task",
            "history": {"maxRows": 1000, "maxSize": "100 KiB"},
            "triggers": [{"id": "tick-trigger", "type": "schedule", "schedule": "tick"}]
        }
    });
    let (status, _headers, body) = send(
        &state,
        rpc_request(json!({"id":"2","method":"tasks.add","params":task}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let scheduler_cancel = CancellationToken::new();
    let scheduler = tokio::spawn(hodeco::automation::scheduler::run(
        state.clone(),
        scheduler_cancel.clone(),
    ));

    let mut seen = false;
    for _ in 0..120 {
        let (status, _headers, body) = send(
            &state,
            rpc_request(
                r#"{"id":"3","method":"tasks.history","params":{"taskIds":["tick-task"]}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = body_json(&body);
        if body["result"]["runs"]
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
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"no-history","name":"No history","history":{"maxRows":0,"maxSize":"0 B"}}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"tasks.fire","params":{"taskId":"no-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"tasks.history","params":{"taskIds":["no-history"]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"]["runs"], json!([]));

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
    assert_eq!(live["runs"][0]["taskId"], "no-history", "{live}");

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"4","method":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body_json(&body)["result"]["tasks"][0]["lastRun"].is_object(),
        "runtime last run should still be visible"
    );
}

#[tokio::test]
async fn task_history_is_disabled_by_default() {
    let (state, _cancel) = app(Config::default());
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"1","method":"tasks.add","params":{"task":{"id":"default-history","name":"Default history"}}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null(), "{body:?}");

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"2","method":"tasks.get","params":{"taskId":"default-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = body_json(&body);
    assert_eq!(
        body["result"]["task"]["task"]["history"]["maxRows"], 0,
        "{body}"
    );

    let (status, _headers, body) = send(
        &state,
        rpc_request(r#"{"id":"3","method":"tasks.fire","params":{"taskId":"default-history"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["error"].is_null());

    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, _headers, body) = send(
        &state,
        rpc_request(
            r#"{"id":"4","method":"tasks.history","params":{"taskIds":["default-history"]}}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["result"]["runs"], json!([]));

    let (status, _headers, body) =
        send(&state, rpc_request(r#"{"id":"5","method":"tasks.list"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body_json(&body)["result"]["tasks"][0]["lastRun"].is_object());
}

#[tokio::test]
async fn run_feed_pages_and_serves_recent_detail() {
    let (state, _cancel) = app(Config::default());
    for task_id in ["feed-a", "feed-b", "feed-c"] {
        rpc_json(
            &state,
            "tasks.add",
            json!({ "task": { "id": task_id, "name": task_id } }),
        )
        .await;
        rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
    }

    let runs = poll_feed(&state, 3).await;
    assert_eq!(runs.len(), 3, "{runs:?}");

    let newest = rpc_json(&state, "tasks.runFeed", json!({ "limit": 2 })).await;
    let newest_runs = newest["runs"].as_array().unwrap();
    assert_eq!(newest_runs.len(), 2, "{newest}");
    assert_eq!(newest["feed"]["rows"], 3, "{newest}");
    assert_eq!(newest["feed"]["maxRows"], 1000, "{newest}");
    assert_eq!(newest["feed"]["maxSize"], 4 * 1024 * 1024, "{newest}");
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
    let task_id = run["taskId"].as_str().unwrap();
    let run_id = run["id"].as_str().unwrap();
    let detail = rpc_json(
        &state,
        "tasks.getRun",
        json!({ "taskId": task_id, "runId": run_id }),
    )
    .await;
    assert_eq!(detail["run"]["summary"]["id"], run["id"], "{detail}");

    rpc_json(&state, "tasks.purgeHistory", json!({ "taskId": task_id })).await;
    let after = rpc_json(&state, "tasks.runFeed", json!({})).await;
    assert_eq!(after["feed"]["rows"], 2, "{after}");
    assert!(
        after["runs"]
            .as_array()
            .is_some_and(|runs| runs.iter().all(|run| run["taskId"] != task_id)),
        "{after}"
    );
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
                "history": { "maxRows": 1000, "maxSize": "100 KiB" }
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
            "history": { "maxRows": 2, "maxSize": "100 KiB" }
        }}),
    )
    .await;
    let mut ids = Vec::new();
    for index in 0..5 {
        let fired = rpc_json(&state, "tasks.fire", json!({ "taskId": "bounded-task" })).await;
        ids.push(fired["runId"].as_str().unwrap().to_string());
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
            && history["storeTotals"][0]["rows"] == 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let run_ids = history["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    let mut expected = ids[ids.len() - 2..].to_vec();
    expected.reverse();
    assert_eq!(run_ids, expected, "{history}");
    assert_eq!(history["storeTotals"][0]["rows"], 2, "{history}");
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
            json!({ "task": { "id": task_id, "name": task_id } }),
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
            .is_some_and(|run| run["taskId"] == "evict-b")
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
    for (task_id, history) in [
        ("memory-task", json!({ "maxRows": 0, "maxSize": "0 B" })),
        (
            "file-task",
            json!({ "maxRows": 1000, "maxSize": "100 KiB" }),
        ),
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
        rpc_json(&state, "tasks.fire", json!({ "taskId": task_id })).await;
    }
    let runs = poll_feed(&state, 2).await;
    let memory_run = runs
        .iter()
        .find(|run| run["taskId"] == "memory-task")
        .unwrap()["id"]
        .clone();
    let file_run = runs
        .iter()
        .find(|run| run["taskId"] == "file-task")
        .unwrap()["id"]
        .clone();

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
    assert_eq!(live_memory["runs"][0]["id"], memory_run, "{live_memory}");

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
        ("memory-task", json!({ "maxRows": 0, "maxSize": "0 B" })),
        (
            "file-task",
            json!({ "maxRows": 1000, "maxSize": "100 KiB" }),
        ),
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
                "id": "memory-get",
                "method": "tasks.getRun",
                "params": { "taskId": "memory-task", "runId": memory_run }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&body)["error"]["code"], "runNotFound");

    let detail = rpc_json(
        &state,
        "tasks.getRun",
        json!({ "taskId": "file-task", "runId": file_run }),
    )
    .await;
    assert_eq!(detail["run"]["summary"]["id"], file_run, "{detail}");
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
        "actions": [{"id": "wait", "delay": "1ms"}]
    });
    let added = rpc_json(&state, "tasks.add", json!({ "task": task })).await;
    assert_eq!(added["task"]["task"]["id"], "switch-off", "{added}");

    let key = ServiceKey {
        protocol: "zwave".to_string(),
        transport: "serial".to_string(),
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
    automation_engine::handle_store_event(&state, &event);

    let runs = poll_feed(&state, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
}
