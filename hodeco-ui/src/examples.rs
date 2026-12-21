//! Generated parameter examples for the RPC console.

use chrono::NaiveDate;
use hodeco_contract::api::Method;
use hodeco_contract::api::models::{
    CommandDefinition, StateDefinition, StateHistoryDefinition, StateTargetDefinition,
    TaskDefinition,
};
use hodeco_contract::api::payloads::{
    CommandsGetParams, CommandsRemoveParams, ConfigUpdateParams, DiscoveryCancelParams,
    DiscoveryGetParams, DiscoveryStartParams, EventsSubscribeParams, EventsUnsubscribeParams,
    MessagesFindParams, MessagesGetParams, MessagesListParams, SchedulesGetParams,
    SchedulesPreviewParams, SchedulesRemoveParams, SchedulesSetDefaultsParams,
    SchedulesSolarPreviewParams, ServicesAddParams, ServicesAliasParams, ServicesParamsParams,
    ServicesRemoveParams, ServicesSendParams, ServicesStatusParams, StatesGetParams,
    StatesLatestParams, StatesLogParams, StatesPollParams, StatesPurgeLogParams,
    StatesRemoveParams, TasksCancelRunParams, TasksFireParams, TasksGetParams, TasksGetRunParams,
    TasksHistoryParams, TasksPurgeHistoryParams, TasksRemoveParams, TasksRunFeedParams,
};
use hodeco_contract::catalog::{PROTOCOL_ZWAVE, TRANSPORT_SERIAL};
use hodeco_contract::config::Config;
use hodeco_contract::domain::{
    AtSpec, Location, OneOrMany, ScheduleDefinition, ServiceRef, StateProbe, StateRequest,
    StateResponse, StateZWaveCommand, StateZWaveResponse,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

pub fn example_params(method: Method) -> Value {
    match method {
        Method::SystemRestart
        | Method::ServerInfo
        | Method::ConfigGet
        | Method::ProtocolsCatalog
        | Method::ServicesList
        | Method::StatesList
        | Method::StatesStatus
        | Method::TasksList
        | Method::TasksStatus
        | Method::SchedulesList
        | Method::SchedulesStatus
        | Method::CommandsList
        | Method::CommandsStatus
        | Method::NetworksList
        | Method::ThingsCatalog
        | Method::ThingsList
        | Method::ThingsStatus
        | Method::ThingsLatest => json!({}),
        Method::NetworksGet => json!({ "id": "ZW" }),
        Method::ThingsGet | Method::ThingsRemove | Method::ThingsPurgeLog => {
            json!({ "id": "hallway-dimmer" })
        }
        Method::ThingsAdd | Method::ThingsUpdate => json!({
            "id": "hallway-dimmer",
            "title": "Hallway dimmer",
            "bindings": { "main": { "network": "ZW", "node": 3 } },
            "properties": {
                "level": { "binding": "main", "codec": "multilevelSwitch", "poll": 30000 }
            }
        }),
        Method::ThingsPoll => json!({ "id": "hallway-dimmer" }),
        Method::ThingsWrite => {
            json!({ "id": "hallway-dimmer", "property": "level", "value": 50 })
        }
        Method::ThingsWriteMany => json!({
            "writes": [
                { "id": "hallway-dimmer", "property": "level", "value": 0 }
            ]
        }),
        Method::ThingsInvoke => json!({ "id": "hallway-dimmer", "action": "toggle" }),
        Method::ThingsLog => json!({ "id": "hallway-dimmer", "limit": 50 }),
        Method::MessagesList => encode(MessagesListParams {
            limit: Some(50),
            ..MessagesListParams::default()
        }),
        Method::MessagesFind => encode(MessagesFindParams::default()),
        Method::ConfigUpdate => encode(ConfigUpdateParams {
            config: Config::default(),
        }),
        Method::DiscoveryStart => encode(DiscoveryStartParams {
            protocol: PROTOCOL_ZWAVE,
            transport: TRANSPORT_SERIAL,
            params: BTreeMap::new(),
        }),
        Method::DiscoveryGet => encode(DiscoveryGetParams {
            id: Some(Uuid::nil()),
        }),
        Method::DiscoveryCancel => encode(DiscoveryCancelParams { id: Uuid::nil() }),
        Method::ServicesAdd => encode(ServicesAddParams {
            alias: Some("ZW".to_string()),
            protocol: PROTOCOL_ZWAVE,
            transport: TRANSPORT_SERIAL,
            entry: "COM3".to_string(),
            params: BTreeMap::new(),
        }),
        Method::ServicesRemove => encode(ServicesRemoveParams {
            service: service_ref(),
        }),
        Method::ServicesAlias => encode(ServicesAliasParams {
            service: service_ref(),
            alias: Some("ZW2".to_string()),
        }),
        Method::ServicesStatus => encode(ServicesStatusParams {
            service: service_ref(),
        }),
        Method::ServicesParams => encode(ServicesParamsParams {
            service: service_ref(),
            params: BTreeMap::from([("baudRate".to_string(), json!(115_200))]),
        }),
        Method::ServicesSend => encode(ServicesSendParams {
            service: service_ref(),
            payload: Base64Bytes::from(vec![0x01, 0x03, 0x00, 0x15]),
            ttl: Some(10_000),
        }),
        Method::MessagesGet => encode(MessagesGetParams { id: Uuid::nil() }),
        Method::StatesGet => encode(StatesGetParams {
            id: "dashboards".to_string(),
        }),
        Method::StatesAdd | Method::StatesUpdate => encode(state_example()),
        Method::StatesRemove => encode(StatesRemoveParams {
            id: "dashboards".to_string(),
        }),
        Method::StatesFindRecord => json!({ "id": Uuid::nil(), "stateId": "dashboards" }),
        Method::StatesLatest => encode(StatesLatestParams {
            state_ids: vec!["dashboards".to_string()],
            ..StatesLatestParams::default()
        }),
        Method::StatesLog => encode(StatesLogParams {
            state_id: "dashboards".to_string(),
            target_ids: Vec::new(),
            probe_ids: Vec::new(),
            devices: Vec::new(),
            sources: Vec::new(),
            from: None,
            until: None,
            order: Default::default(),
            limit: Some(50),
            offset: 0,
            payload: None,
        }),
        Method::StatesPoll => encode(StatesPollParams {
            id: "dashboards".to_string(),
            ..StatesPollParams::default()
        }),
        Method::StatesPurgeLog => encode(StatesPurgeLogParams {
            id: "dashboards".to_string(),
        }),
        Method::TasksGet => encode(TasksGetParams {
            id: "evening-lights".to_string(),
        }),
        Method::TasksGetRun => encode(TasksGetRunParams {
            task_id: "evening-lights".to_string(),
            run_id: Uuid::nil(),
        }),
        Method::TasksAdd | Method::TasksUpdate => encode(TaskDefinition {
            id: "evening-lights".to_string(),
            name: "Evening lights".to_string(),
            labels: vec!["lighting".to_string()],
            ..TaskDefinition::default()
        }),
        Method::TasksRemove => encode(TasksRemoveParams {
            id: "evening-lights".to_string(),
        }),
        Method::TasksFire => encode(TasksFireParams {
            task_id: "evening-lights".to_string(),
            payload: Some(Base64Bytes::from(vec![1, 2, 3])),
            ..TasksFireParams::default()
        }),
        Method::TasksCancelRun => encode(TasksCancelRunParams {
            task_id: "evening-lights".to_string(),
            run_id: Uuid::nil(),
        }),
        Method::TasksHistory => encode(TasksHistoryParams {
            limit: Some(50),
            ..TasksHistoryParams::default()
        }),
        Method::TasksRunFeed => encode(TasksRunFeedParams {
            limit: Some(50),
            ..TasksRunFeedParams::default()
        }),
        Method::TasksPurgeHistory => encode(TasksPurgeHistoryParams {
            id: "evening-lights".to_string(),
        }),
        Method::SchedulesGet => encode(SchedulesGetParams {
            id: "before-sunset".to_string(),
        }),
        Method::SchedulesAdd | Method::SchedulesUpdate => encode(schedule_example()),
        Method::SchedulesRemove => encode(SchedulesRemoveParams {
            id: "before-sunset".to_string(),
        }),
        Method::SchedulesPreview => encode(SchedulesPreviewParams {
            schedule: schedule_example(),
            limit: Some(20),
        }),
        Method::SchedulesSetDefaults => encode(SchedulesSetDefaultsParams {
            location: Some(Location::new(52.52, 13.405, Some(34.0))),
            timezone: Some("Europe/Berlin".to_string()),
        }),
        Method::SchedulesSolarPreview => encode(SchedulesSolarPreviewParams {
            location: Location::new(52.52, 13.405, Some(34.0)),
            date: NaiveDate::from_ymd_opt(2026, 6, 21).unwrap(),
            timezone: Some("Europe/Berlin".to_string()),
        }),
        Method::CommandsGet => encode(CommandsGetParams {
            id: "meter".to_string(),
        }),
        Method::CommandsAdd | Method::CommandsUpdate => encode(CommandDefinition {
            id: "meter".to_string(),
            name: "Meter poll".to_string(),
            executable: std::path::PathBuf::from("/usr/local/bin/meter-poll"),
            ..CommandDefinition::default()
        }),
        Method::CommandsRemove => encode(CommandsRemoveParams {
            id: "meter".to_string(),
        }),
        Method::EventsSubscribe => encode(EventsSubscribeParams {
            topics: vec!["messages".to_string()],
        }),
        Method::EventsUnsubscribe => encode(EventsUnsubscribeParams {
            topics: vec!["messages".to_string()],
        }),
    }
}

fn schedule_example() -> ScheduleDefinition {
    ScheduleDefinition {
        id: "before-sunset".to_string(),
        name: "Before sunset".to_string(),
        at: OneOrMany::One(AtSpec::Text("09:00".to_string())),
        repeat_at: OneOrMany::One(HumanDuration::from_std(Duration::from_secs(30 * 60))),
        ..ScheduleDefinition::default()
    }
}

fn state_example() -> StateDefinition {
    StateDefinition {
        id: "dashboards".to_string(),
        name: "Dashboard states".to_string(),
        description: "State cache for wall panels".to_string(),
        enabled: true,
        history: StateHistoryDefinition::default(),
        targets: vec![StateTargetDefinition {
            id: "switches".to_string(),
            name: "Binary switches".to_string(),
            service: service_ref(),
            addresses: vec!["5".to_string()],
            interval: Some(15_000),
            deprioritize_on_update: false,
            probes: vec![StateProbe {
                id: "switch".to_string(),
                name: "Switch state".to_string(),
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
                updates: vec![StateRequest::ZWave(StateZWaveCommand {
                    endpoint: None,
                    command_class: 0x25,
                    command: 0x01,
                    params: Base64Bytes::default(),
                    mask: Base64Bytes::default(),
                })],
            }],
        }],
    }
}

fn service_ref() -> ServiceRef {
    ServiceRef::Alias {
        alias: "ZW".to_string(),
    }
}

fn encode<T: Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_method_has_an_object_example() {
        for method in Method::ALL {
            let example = example_params(method);
            assert!(
                example.is_object(),
                "{method} example is not an object: {example}"
            );
        }
    }

    #[test]
    fn examples_use_contract_field_names() {
        let list = example_params(Method::MessagesList);
        assert_eq!(list["limit"], 50);
        assert!(list.get("order").is_none());

        let send = example_params(Method::ServicesSend);
        assert_eq!(send["service"]["alias"], "ZW");
        assert_eq!(send["payload"], "AQMAFQ==");
        assert_eq!(send["ttl"], 10_000);

        let subscribe = example_params(Method::EventsSubscribe);
        assert_eq!(subscribe["topics"], json!(["messages"]));

        let discovery = example_params(Method::DiscoveryGet);
        assert_eq!(discovery["id"], "00000000-0000-0000-0000-000000000000");

        let config = example_params(Method::ConfigUpdate);
        assert!(config["config"]["services"].is_null());
        assert!(config["config"]["httpServer"].is_object());
    }
}
