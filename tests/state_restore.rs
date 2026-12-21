//! State latest values must survive a gateway restart.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use hodeco::automation::AutomationSnapshot;
use hodeco::history::StateHistory;
use hodeco::messages::MessageStore;
use hodeco::services::registry::ServiceRegistry;
use hodeco::states::{CompiledStates, StateRuntime};
use hodeco_contract::api::payloads::StatesLatestParams;
use hodeco_contract::catalog::{PROTOCOL_ZWAVE, TRANSPORT_SERIAL};
use hodeco_contract::config::CorruptPolicy;
use hodeco_contract::domain::{
    Message, MessageState, ServiceKey, ServiceRef, StateDefinition, StateHistoryConfig, StateProbe,
    StateRecord, StateRequest, StateResponse, StateSource, StateTarget, StateZWaveCommand,
    StateZWaveResponse,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn service_key() -> ServiceKey {
    ServiceKey {
        protocol: PROTOCOL_ZWAVE,
        transport: TRANSPORT_SERIAL,
        entry: "COM_HODECO_TEST".to_string(),
    }
}

fn state_ref() -> ServiceRef {
    ServiceRef::Key {
        protocol: PROTOCOL_ZWAVE,
        transport: TRANSPORT_SERIAL,
        entry: "COM_HODECO_TEST".to_string(),
    }
}

fn state_definition() -> StateDefinition {
    let polled = StateProbe {
        id: "switch".to_string(),
        name: "Switch".to_string(),
        history: true,
        request: Some(StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x25,
            command: 0x02,
            params: Base64Bytes::default(),
            mask: Base64Bytes::default(),
        })),
        responses: vec![StateResponse::ZWave(StateZWaveResponse {
            endpoint: None,
            command_class: 0x25,
            command: 0x03,
            params: None,
        })],
        updates: Vec::new(),
    };

    StateDefinition {
        id: "dashboard".to_string(),
        name: "Dashboard".to_string(),
        description: String::new(),
        enabled: true,
        history: StateHistoryConfig::default(),
        targets: vec![
            StateTarget {
                id: "switches".to_string(),
                name: "Switches".to_string(),
                service: state_ref(),
                addresses: vec!["5".to_string()],
                interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
                deprioritize_on_update: false,
                probes: vec![polled],
            },
            StateTarget {
                id: "listener".to_string(),
                name: "Listener".to_string(),
                service: state_ref(),
                addresses: vec!["6".to_string()],
                interval: None,
                deprioritize_on_update: false,
                probes: vec![StateProbe {
                    id: "barrier".to_string(),
                    name: "Barrier".to_string(),
                    history: true,
                    request: None,
                    responses: vec![StateResponse::ZWave(StateZWaveResponse {
                        endpoint: None,
                        command_class: 0x66,
                        command: 0x03,
                        params: None,
                    })],
                    updates: Vec::new(),
                }],
            },
        ],
    }
}

fn record(
    state: &StateDefinition,
    target: &str,
    probe: &str,
    device: &str,
    time: chrono::DateTime<Utc>,
    source: StateSource,
    payload: &[u8],
) -> StateRecord {
    StateRecord {
        id: Uuid::new_v4(),
        time,
        state_id: state.id.clone(),
        target_id: target.to_string(),
        probe_id: probe.to_string(),
        device: device.to_string(),
        service: state_ref(),
        source,
        message_id: None,
        payload: Base64Bytes::from(payload.to_vec()),
    }
}

#[tokio::test]
async fn latest_values_are_restored_with_their_sources_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("states");
    let definition = state_definition();
    let limits = BTreeMap::from([(definition.id.clone(), definition.history.clone())]);
    let base = Utc::now();

    let polled = record(
        &definition,
        "switches",
        "switch",
        "5",
        base,
        StateSource::Polled,
        &[0x25, 0x03, 0xff],
    );
    let unsolicited_older = record(
        &definition,
        "listener",
        "barrier",
        "6",
        base + TimeDelta::seconds(1),
        StateSource::Polled,
        &[0x66, 0x03, 0x00],
    );
    let unsolicited = record(
        &definition,
        "listener",
        "barrier",
        "6",
        base + TimeDelta::seconds(2),
        StateSource::Unsolicited,
        &[0x66, 0x03, 0x01],
    );

    let (history, report) =
        StateHistory::open(root.clone(), 256, None, CorruptPolicy::Ignore, &limits);
    assert!(report.corrupt.is_empty());
    for record in [&polled, &unsolicited_older, &unsolicited] {
        history.append(record).unwrap();
    }
    history.flush().unwrap();
    history.shutdown();
    drop(history);

    // Reopen as a process restart would, then rebuild the runtime exactly like
    // app startup: load `latest.bin` snapshots (never scanning `.hseg` logs),
    // keep records for configured points, and pass them to StateRuntime.
    let (_history, report) =
        StateHistory::open(root.clone(), 256, None, CorruptPolicy::Ignore, &limits);
    assert!(report.corrupt.is_empty());

    let latest_unsolicited = StateRecord {
        payload: Base64Bytes::from(vec![0x66, 0x03, 0x02]),
        ..unsolicited.clone()
    };
    let latest_store =
        hodeco::history::LatestStore::new(root.clone(), dir.path().join("things"), None);
    latest_store
        .write(
            &definition.id,
            &[polled.clone(), latest_unsolicited.clone()],
        )
        .unwrap();
    let (loaded, corrupt) = latest_store.load_all();
    assert!(corrupt.is_empty());

    let snapshot = AutomationSnapshot {
        tasks: BTreeMap::new(),
        schedules: BTreeMap::new(),
        commands: BTreeMap::new(),
        states: BTreeMap::from([(definition.id.clone(), definition.clone())]),
        things: BTreeMap::new(),
        invalid_things: Vec::new(),
        location: None,
        timezone: None,
    };
    let store = Arc::new(MessageStore::new(1024 * 1024));
    let cancel = CancellationToken::new();
    let registry = ServiceRegistry::with_defaults(store, &cancel);
    registry
        .add(service_key(), &Default::default(), Some("ZW".to_string()))
        .unwrap();
    let compiled = Arc::new(CompiledStates::compile(&snapshot, &registry));
    let expected = compiled
        .points
        .keys()
        .map(|key| key.record_key())
        .collect::<BTreeSet<_>>();
    let restored: Vec<_> = loaded
        .into_iter()
        .filter(|record| {
            expected.contains(&(
                record.state_id.clone(),
                record.target_id.clone(),
                record.probe_id.clone(),
                record.device.clone(),
            ))
        })
        .collect();
    assert_eq!(restored.len(), 2);

    let runtime = StateRuntime::new(Default::default(), compiled, restored);
    let points = runtime.latest(&StatesLatestParams {
        state_ids: vec![definition.id.clone()],
        ..StatesLatestParams::default()
    });
    assert_eq!(points.len(), 2);

    let switch = points
        .iter()
        .find(|point| point.device == "5")
        .expect("switch point");
    assert_eq!(
        switch.record.as_ref().map(|record| record.source),
        Some(StateSource::Polled)
    );
    assert_eq!(
        switch
            .record
            .as_ref()
            .map(|record| record.payload.as_slice()),
        Some(polled.payload.as_slice())
    );

    let barrier = points
        .iter()
        .find(|point| point.device == "6")
        .expect("barrier point");
    assert_eq!(
        barrier.record.as_ref().map(|record| record.source),
        Some(StateSource::Unsolicited)
    );
    assert_eq!(
        barrier
            .record
            .as_ref()
            .map(|record| record.payload.as_slice()),
        Some(latest_unsolicited.payload.as_slice())
    );
    assert_eq!(
        barrier.record.as_ref().map(|record| record.time),
        Some(unsolicited.time)
    );

    let info = runtime.state_info(&definition);
    assert_eq!(info.last_observed, Some(unsolicited.time));

    // A fresh unsolicited report after restart must still be accepted and
    // classified as unsolicited, replacing the restored latest value.
    let mut frame = vec![0x01, 0x09, 0x00, 0x04, 0x00, 0x06, 0x03, 0x66, 0x03, 0x00];
    frame.push(hodeco::services::zwave::checksum(&frame[1..]));
    let message = Message::from_key(
        Uuid::new_v4(),
        Utc::now(),
        &service_key(),
        MessageState::Incoming,
        frame,
    );
    let records = runtime.observe_incoming(&service_key(), &message);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].source, StateSource::Unsolicited);

    let points = runtime.latest(&StatesLatestParams {
        state_ids: vec![definition.id.clone()],
        ..StatesLatestParams::default()
    });
    let barrier = points
        .iter()
        .find(|point| point.device == "6")
        .expect("barrier point");
    assert_eq!(
        barrier.record.as_ref().map(|record| record.source),
        Some(StateSource::Unsolicited)
    );
    assert_eq!(
        barrier.record.as_ref().map(|record| record.id),
        Some(records[0].id)
    );

    registry.shutdown().await;
}
