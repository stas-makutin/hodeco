//! In-process fixture server used by `--demo` and the component gallery.
//!
//! It speaks the same JSON envelopes as the real gateway and implements the
//! RPC methods the UI uses, including service mutations, discovery transitions,
//! and live traffic.
//! Nothing here touches the network, so it also works in the browser.

use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::api::models::{
    CommandDefinition as ApiCommandDefinition, MessageActionListRow,
    StateDefinition as ApiStateDefinition, StateListRow, StateTargetListRow, TaskActionListRow,
    TaskDefinition as ApiTaskDefinition, TaskListRow, TaskRun as ApiTaskRun, TaskTriggerListRow,
};
use hodeco_contract::api::notifications::{
    MessageStateChangedNotification, MessageTrimmedNotification, Notification,
    ThingEventNotification, ThingPropertyChangedNotification, ThingStatusBindingNotification,
    ThingStatusChangedNotification,
};
use hodeco_contract::api::payloads::{
    CatalogProtocol, CatalogProtocolTransport, CatalogTransport, CommandsListResult,
    CommandsStatusParams, CommandsStatusResult, ConfigUpdateParams, ConfigUpdateResult,
    DiscoveryCancelParams, DiscoveryStartParams, DiscoveryStartResult, Empty,
    EventsSubscribeParams, EventsUnsubscribeParams, MessagesFindParams, MessagesFindResult,
    MessagesGetParams, MessagesListParams, MessagesListResult, ProtocolsCatalogParams,
    ProtocolsCatalogResult, SchedulesListResult, SchedulesPreviewParams, SchedulesPreviewResult,
    SchedulesRemoveParams, SchedulesSetDefaultsParams, SchedulesSolarPreviewParams,
    SchedulesSolarPreviewResult, ServerInfoResult, ServicesAddParams, ServicesAliasParams,
    ServicesListResult, ServicesParamsParams, ServicesRemoveParams, ServicesSendParams,
    ServicesSendResult, ServicesStatusParams, SolarPreviewEvent, StatesFindRecordParams,
    StatesFindRecordResult, StatesGetParams, StatesLatestParams, StatesLatestResult,
    StatesListResult, StatesLogParams, StatesLogResult, StatesPollParams, StatesPollResult,
    StatesPurgeLogParams, StatesRemoveParams, StatesStatusParams, StatesStatusResult,
    TaskRunFinishedNotification, TasksCancelRunParams, TasksFireParams, TasksFireResult,
    TasksGetParams, TasksGetRunParams, TasksHistoryParams, TasksHistoryResult, TasksListResult,
    TasksPurgeHistoryParams, TasksRemoveParams, TasksRunFeedParams, TasksRunFeedResult,
    TasksStatusParams, TasksStatusResult,
};
use hodeco_contract::api::rows::{
    CommandStatusRow, MessageRow, ProbeRow, RunRow, ScheduleDefaults, ScheduleStatusRow,
    StateLatestPointRow, StateLogRow, StateRow, StateStatusRow, TaskRow, TaskStatusRow, TriggerRow,
};
use hodeco_contract::api::things::{
    InvalidThingInfo, InvalidThingRow, ProtocolCodecs, ThingActionDefinition,
    ThingBindingDefinition, ThingBindingStatusRow, ThingDefinition, ThingEventDefinition,
    ThingGetResult, ThingHistoryDefinition, ThingInfo, ThingLatestRow, ThingLatestValue,
    ThingListRow, ThingLogRecord, ThingPollRow, ThingPropertyDefinition, ThingPropertyStatusRow,
    ThingStatusRow, ThingWriteBatch, ThingWriteResultRow, ThingsCatalogResult, ThingsGetParams,
    ThingsInvokeParams, ThingsInvokeResult, ThingsLatestParams, ThingsLatestResult,
    ThingsListParams, ThingsListResult, ThingsLogParams, ThingsLogResult, ThingsPollParams,
    ThingsPollResult, ThingsPurgeLogParams, ThingsRemoveParams, ThingsStatusParams,
    ThingsStatusResult, ThingsWriteManyParams, ThingsWriteManyResult, ThingsWriteParams,
    ThingsWriteResult,
};
use hodeco_contract::api::{ApiError, ErrorCode, Method, Request, Response};
use hodeco_contract::catalog;
use hodeco_contract::config::Config;
use hodeco_contract::domain::{
    ActionKind, ActionOutcome, AtSpec, BindingState, CodecKind, CodecOp, CommandAction,
    CommandDefinition, CommandInfo, DiscoveryEntry, DiscoveryInfo, DiscoveryState, Location,
    ManualRunTrigger, Message, MessageAction, MessageActionPayload, MessageOrder, MessageState,
    MessageTrigger, OneOrMany, OutputMode, ParamDef, ParamType, PayloadExpr, PayloadOffset,
    RunAction, RunChain, RunCommandAction, RunMessageAction, RunOutcome, RunSummary, RunTrigger,
    ScheduleDefinition, ScheduleInfo, ScheduleTrigger, ServiceInfo, ServiceRef, ServiceState,
    ServiceStatus, SolarEvent, StateDefinition, StateInfo, StateProbe, StateRecord, StateSource,
    StateTarget, StateZWaveCommand, StateZWaveResponse, TaskAction, TaskDefinition, TaskInfo,
    TaskRun, TaskTrigger, ThingMetadata, ThingState, TriggerRef, TriggerType,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration, id_from_name};
use hodeco_schedule::ScheduleContext;
use hodeco_zigbee::zigbee;
use hodeco_zwave::zwave::{request as frame_request, response as frame_response};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

const DEMO_API_VERSION: &str = crate::model::EXPECTED_API_VERSION;
const DEMO_GET_VERSION: [u8; 14] = [
    0x15, b'Z', b'-', b'W', b'a', b'v', b'e', b' ', b'4', b'.', b'0', b'5', 0x00, 0x01,
];

pub struct DemoServer {
    config: Config,
    runtime_config: Config,
    services: Vec<ServiceInfo>,
    messages: Vec<Message>,
    last_time: DateTime<Utc>,
    subscribed: Vec<String>,
    discovery: Option<DiscoveryInfo>,
    discovery_finished: bool,
    pending_outgoing: Vec<Uuid>,
    started_at: DateTime<Utc>,
    ticks: u64,
    next_traffic: usize,
    next_thing_event: usize,
    tasks: Vec<TaskInfo>,
    schedules: Vec<ScheduleInfo>,
    schedule_location: Option<Location>,
    schedule_timezone: Option<String>,
    commands: Vec<CommandInfo>,
    runs: Vec<TaskRun>,
    states: Vec<StateInfo>,
    state_records: Vec<StateRecord>,
    things: BTreeMap<String, ThingDefinition>,
    invalid_things: Vec<InvalidThingInfo>,
    thing_values: BTreeMap<(String, String), ThingLatestValue>,
    thing_logs: Vec<ThingLogRecord>,
    thing_statuses: BTreeMap<String, DemoThingStatus>,
}

impl Default for DemoServer {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoServer {
    pub fn new() -> Self {
        let now = Utc::now();
        let services = vec![
            ServiceInfo {
                alias: Some("ZW".to_string()),
                protocol: catalog::PROTOCOL_ZWAVE,
                transport: catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
                status: ServiceStatus {
                    state: ServiceState::Running,
                    error: None,
                    detail: Some("Z-Wave 800".to_string()),
                },
                params: BTreeMap::from([
                    ("baudRate".to_string(), json!(115_200)),
                    ("openAttemptsInterval".to_string(), json!("3 s")),
                    ("outgoingMaxTTL".to_string(), json!("30 s")),
                    ("sendDataTimeout".to_string(), json!("15 s")),
                    ("controllerRecovery".to_string(), json!(true)),
                ]),
            },
            ServiceInfo {
                alias: None,
                protocol: catalog::PROTOCOL_ZWAVE,
                transport: catalog::TRANSPORT_SERIAL,
                entry: "COM3".to_string(),
                status: ServiceStatus {
                    state: ServiceState::Error,
                    error: Some("access denied while opening COM3".to_string()),
                    detail: None,
                },
                params: BTreeMap::new(),
            },
            ServiceInfo {
                alias: Some("ZW-Lab".to_string()),
                protocol: catalog::PROTOCOL_ZWAVE,
                transport: catalog::TRANSPORT_SERIAL,
                entry: "COM7".to_string(),
                status: ServiceStatus {
                    state: ServiceState::Starting,
                    error: None,
                    detail: None,
                },
                params: BTreeMap::from([("baudRate".to_string(), json!(57_600))]),
            },
            ServiceInfo {
                alias: Some("HTTP".to_string()),
                protocol: catalog::PROTOCOL_HTTP,
                transport: catalog::TRANSPORT_TCP,
                entry: "api.example.test:443".to_string(),
                status: ServiceStatus {
                    state: ServiceState::Running,
                    error: None,
                    detail: None,
                },
                params: BTreeMap::from([
                    ("connectTimeout".to_string(), json!("10 s")),
                    ("readTimeout".to_string(), json!("30 s")),
                ]),
            },
            ServiceInfo {
                alias: Some("ZB".to_string()),
                protocol: catalog::PROTOCOL_ZIGBEE,
                transport: catalog::TRANSPORT_SERIAL,
                entry: "COM5".to_string(),
                status: ServiceStatus {
                    state: ServiceState::Running,
                    error: None,
                    detail: Some("EZSP v4 · stack 0x5410".to_string()),
                },
                params: BTreeMap::from([
                    ("baudRate".to_string(), json!(57_600)),
                    ("flowControl".to_string(), json!("none")),
                    ("openAttemptsInterval".to_string(), json!("3 s")),
                    ("outgoingMaxTTL".to_string(), json!("30 s")),
                ]),
            },
        ];

        let alias = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let http = ServiceRef::Alias {
            alias: "HTTP".to_string(),
        };
        let zigbee = ServiceRef::Alias {
            alias: "ZB".to_string(),
        };
        let mut messages = vec![
            new_message(
                now - TimeDelta::minutes(12),
                &alias,
                MessageState::Incoming,
                vec![0x06],
            ),
            new_message(
                now - TimeDelta::minutes(11),
                &alias,
                MessageState::Incoming,
                frame_response(&DEMO_GET_VERSION),
            ),
            new_message(
                now - TimeDelta::minutes(9),
                &alias,
                MessageState::Outgoing,
                frame_request(&[0x13, 0x02, 0x03, 0x20, 0x01, 0x63, 0x00, 0x01]),
            ),
            new_message(
                now - TimeDelta::minutes(8),
                &alias,
                MessageState::Incoming,
                frame_request(&[0x04, 0x00, 0x04, 0x03, 0x20, 0x01, 0x2d]),
            ),
            new_message(
                now - TimeDelta::minutes(6),
                &alias,
                MessageState::Incoming,
                frame_request(&[0x04, 0x00, 0x02, 0x03, 0x25, 0x03, 0xff]),
            ),
            new_message(
                now - TimeDelta::minutes(4),
                &alias,
                MessageState::Incoming,
                frame_request(&[
                    0x04, 0x00, 0x06, 0x08, 0x32, 0x02, 0x01, 0x00, 0x00, 0x00, 0x30, 0x39,
                ]),
            ),
            new_message(
                now - TimeDelta::minutes(3),
                &alias,
                MessageState::Incoming,
                frame_request(&[0x04, 0x00, 0x07, 0x04, 0x26, 0x03, 0x48, 0x05]),
            ),
            new_message(
                now - TimeDelta::minutes(2),
                &alias,
                MessageState::OutgoingTimedOut,
                frame_request(&[0x13, 0x03, 0x03, 0x20, 0x01, 0x00, 0x00, 0x02]),
            ),
            new_message(
                now - TimeDelta::minutes(1),
                &alias,
                MessageState::Incoming,
                frame_request(&[0x04, 0x00, 0x04, 0x04, 0x2b, 0x01, 0x05, 0x00]),
            ),
            {
                let mut payload = frame_response(&DEMO_GET_VERSION);
                let last = payload.len() - 1;
                payload[last] ^= 0xff;
                new_message(
                    now - TimeDelta::seconds(30),
                    &alias,
                    MessageState::Incoming,
                    payload,
                )
            },
            new_message(
                now - TimeDelta::seconds(55),
                &http,
                MessageState::Incoming,
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\xd0\x9f\xd1\x80\xd0\xb8\xd0\xb2\xd0\xb5\xd1\x82, hodeco!".to_vec(),
            ),
            new_message(
                now - TimeDelta::seconds(50),
                &http,
                MessageState::Incoming,
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nこんにちは、hodeco。日本語のテスト。".as_bytes().to_vec(),
            ),
            new_message(
                now - TimeDelta::seconds(45),
                &http,
                MessageState::Incoming,
                utf16le_payload("Привет 日本 — UTF-16 LE"),
            ),
            new_message(
                now - TimeDelta::seconds(40),
                &http,
                MessageState::Incoming,
                utf16be_payload("Привет 日本 — UTF-16 BE"),
            ),
            new_message(
                now - TimeDelta::seconds(55),
                &http,
                MessageState::Outgoing,
                large_http_request_payload(100_000),
            ),
            new_message(
                now - TimeDelta::seconds(20),
                &http,
                MessageState::Incoming,
                large_http_response_payload(102_400),
            ),
            new_message(
                now - TimeDelta::seconds(18),
                &zigbee,
                MessageState::Incoming,
                vec![0x81, 0x60, 0x59, 0x7e],
            ),
            new_message(
                now - TimeDelta::seconds(16),
                &zigbee,
                MessageState::Outgoing,
                vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x04],
            ),
            new_message(
                now - TimeDelta::seconds(15),
                &zigbee,
                MessageState::Incoming,
                vec![0x00, 0x80, 0x01, 0x00, 0x00, 0x04, 0x02, 0x10, 0x54],
            ),
            new_message(
                now - TimeDelta::seconds(12),
                &zigbee,
                MessageState::Outgoing,
                vec![0x01, 0x00, 0x01, 0x18, 0x00],
            ),
            new_message(
                now - TimeDelta::seconds(11),
                &zigbee,
                MessageState::Incoming,
                vec![0xa1, 0x44, 0x3b, 0x7e],
            ),
            new_message(
                now - TimeDelta::seconds(10),
                &zigbee,
                MessageState::Incoming,
                vec![0x01, 0x80, 0x01, 0x18, 0x00, 0x02],
            ),
            new_message(
                now - TimeDelta::seconds(8),
                &zigbee,
                MessageState::Incoming,
                vec![
                    0x02, 0x80, 0x01, 0x45, 0x00, 0x00, 0x04, 0x01, 0x06, 0x00, 0x01, 0x01,
                    0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xce, 0x34, 0x12, 0x00, 0x00, 0x07,
                    0x18, 0x05, 0x0a, 0x00, 0x00, 0x10, 0x01,
                ],
            ),
            new_message(
                now - TimeDelta::seconds(7),
                &zigbee,
                MessageState::Outgoing,
                zigbee::build_request(2, zigbee::EZSP_PERMIT_JOINING, &[180]),
            ),
            new_message(
                now - TimeDelta::seconds(7),
                &zigbee,
                MessageState::Incoming,
                zigbee_response(2, zigbee::EZSP_PERMIT_JOINING, &[0x00]),
            ),
            new_message(
                now - TimeDelta::seconds(6),
                &zigbee,
                MessageState::Outgoing,
                zigbee_send_unicast(4, 0x1234, 0x0006, &[0x01, 0x01, 0x01]),
            ),
            new_message(
                now - TimeDelta::seconds(6),
                &zigbee,
                MessageState::Incoming,
                zigbee_response(4, zigbee::EZSP_SEND_UNICAST, &[0x00, 0x01]),
            ),
            new_message(
                now - TimeDelta::seconds(5),
                &zigbee,
                MessageState::Outgoing,
                zigbee_send_unicast(
                    5,
                    0x1237,
                    0x0008,
                    &[0x01, 0x02, 0x00, 0x64, 0x0a, 0x00],
                ),
            ),
            new_message(
                now - TimeDelta::seconds(4),
                &zigbee,
                MessageState::Incoming,
                zigbee_incoming(
                    6,
                    0x1237,
                    0x0008,
                    &[0x18, 0x03, 0x0a, 0x00, 0x00, 0x20, 0x64],
                ),
            ),
            new_message(
                now - TimeDelta::seconds(3),
                &zigbee,
                MessageState::Incoming,
                zigbee_incoming(
                    7,
                    0x123a,
                    0x0402,
                    &[0x18, 0x04, 0x0a, 0x00, 0x00, 0x29, 0x66, 0x08],
                ),
            ),
            new_message(
                now - TimeDelta::seconds(2),
                &zigbee,
                MessageState::Outgoing,
                zigbee_send_unicast(
                    8,
                    0x1238,
                    0x0300,
                    &[0x01, 0x05, 0x00, 0x80, 0x00, 0x02, 0x00],
                ),
            ),
        ];
        messages.sort_by_key(|message| message.time);
        let mut last_time = messages.first().map(|message| message.time).unwrap_or(now);
        for message in messages.iter_mut().skip(1) {
            if message.time <= last_time {
                message.time = last_time
                    .checked_add_signed(TimeDelta::nanoseconds(1))
                    .unwrap_or(last_time);
            }
            last_time = message.time;
        }

        let config = Config::default();

        let commands = vec![
            CommandInfo {
                command: CommandDefinition {
                    id: "meter".to_string(),
                    name: "Meter poll".to_string(),
                    description: "Read the meter over the local bus".to_string(),
                    executable: "/usr/local/bin/meter-poll".into(),
                    args: vec!["--json".to_string()],
                    timeout: HumanDuration::from_std(std::time::Duration::from_secs(10)),
                    ..CommandDefinition::default()
                },
                used_by: vec!["evening-lights".to_string()],
            },
            CommandInfo {
                command: CommandDefinition {
                    id: "notify".to_string(),
                    name: "Notify desktop".to_string(),
                    description: "Send a desktop notification".to_string(),
                    executable: "notify-send".into(),
                    args: vec!["hodeco".to_string()],
                    timeout: HumanDuration::from_std(std::time::Duration::from_secs(5)),
                    ..CommandDefinition::default()
                },
                used_by: Vec::new(),
            },
        ];
        let schedule_timezone = Some("Europe/Berlin".to_string());
        let schedule_location = Some(Location::new(52.52, 13.405, Some(34.0)));
        let mut schedules = vec![
            ScheduleInfo {
                schedule: ScheduleDefinition {
                    id: "before-sunset".to_string(),
                    name: "Before sunset".to_string(),
                    description: "Fifteen minutes before sunset on weekdays".to_string(),
                    timezone: schedule_timezone.clone(),
                    location: Some(Location::new(52.52, 13.405, Some(34.0))),
                    at: OneOrMany::One(AtSpec::Text("sunset - 15m".to_string())),
                    repeat_at: OneOrMany::Many(vec![
                        HumanDuration::from_std(std::time::Duration::from_secs(30 * 60)),
                        HumanDuration::from_std(std::time::Duration::from_secs(60 * 60)),
                    ]),
                    ..ScheduleDefinition::default()
                },
                next: None,
                used_by: vec!["evening-lights".to_string()],
            },
            ScheduleInfo {
                schedule: ScheduleDefinition {
                    id: "morning".to_string(),
                    name: "Morning".to_string(),
                    at: OneOrMany::One(AtSpec::Text("09:00".to_string())),
                    days: vec![
                        hodeco_contract::domain::DaySpec::Weekday(chrono::Weekday::Mon),
                        hodeco_contract::domain::DaySpec::Weekday(chrono::Weekday::Tue),
                        hodeco_contract::domain::DaySpec::Weekday(chrono::Weekday::Wed),
                        hodeco_contract::domain::DaySpec::Weekday(chrono::Weekday::Thu),
                        hodeco_contract::domain::DaySpec::Weekday(chrono::Weekday::Fri),
                    ],
                    ..ScheduleDefinition::default()
                },
                next: None,
                used_by: Vec::new(),
            },
        ];
        let context = ScheduleContext {
            default_location: schedule_location,
            default_timezone: schedule_timezone
                .as_deref()
                .and_then(|timezone| timezone.parse().ok()),
        };
        for info in &mut schedules {
            info.next = hodeco_schedule::next_occurrence(&info.schedule, context, now, true)
                .ok()
                .flatten();
        }
        let evening = TaskDefinition {
            id: "evening-lights".to_string(),
            name: "Evening lights".to_string(),
            description: "Turn on the porch lights before sunset".to_string(),
            labels: demo_labels("area", 1, 24, &["lighting"]),
            triggers: vec![TaskTrigger::Schedule(ScheduleTrigger {
                id: "sunset".to_string(),
                schedule: "before-sunset".to_string(),
                max_runs: None,
            })],
            actions: vec![TaskAction {
                id: "meter".to_string(),
                kind: ActionKind::Command(CommandAction {
                    command: "meter".to_string(),
                    args: vec!["--once".to_string()],
                    output: OutputMode::Capture,
                }),
            }],
            ..TaskDefinition::default()
        };
        let motion = TaskDefinition {
            id: "porch-motion".to_string(),
            name: "Porch motion".to_string(),
            description: "Notify when the porch sensor reports motion".to_string(),
            labels: demo_labels("device", 1, 23, &["automated", "security"]),
            triggers: vec![TaskTrigger::Message(
                hodeco_contract::domain::MessageTrigger {
                    id: "motion".to_string(),
                    states: vec![MessageState::Incoming],
                    protocols: vec!["zwave".to_string()],
                    ..hodeco_contract::domain::MessageTrigger::default()
                },
            )],
            actions: vec![TaskAction {
                id: "notify".to_string(),
                kind: ActionKind::Message(MessageAction {
                    message: MessageActionPayload {
                        service: ServiceRef::Alias {
                            alias: "ZW".to_string(),
                        },
                        payload: Base64Bytes::from(b"Motion detected".to_vec()),
                        ttl: None,
                    },
                }),
            }],
            ..TaskDefinition::default()
        };
        let porch_switch = TaskDefinition {
            id: "porch-switch".to_string(),
            name: "Porch switch report".to_string(),
            description:
                "Example Z-Wave filter with three byte-range conditions: node 2/6 reports and a send callback"
                    .to_string(),
            labels: demo_labels("device", 1, 5, &["automated"]),
            triggers: vec![TaskTrigger::Message(MessageTrigger {
                id: "switch-report".to_string(),
                states: vec![MessageState::Incoming],
                protocols: vec!["zwave".to_string()],
                // Two OR conditions, each with several disjoint byte ranges.
                // Both should reopen as Z-Wave frame conditions.
                payload: Some(PayloadExpr::or(vec![
                    PayloadExpr::and(vec![
                        PayloadExpr::leaf(PayloadOffset::At(2), vec![0x00, 0x04]),
                        PayloadExpr::leaf(PayloadOffset::At(5), vec![0x02]),
                        PayloadExpr::leaf(PayloadOffset::At(7), vec![0x25, 0x03]),
                        PayloadExpr::leaf(PayloadOffset::At(9), vec![0xff]),
                    ]),
                    PayloadExpr::and(vec![
                        PayloadExpr::leaf(PayloadOffset::At(2), vec![0x00, 0x04]),
                        PayloadExpr::leaf(PayloadOffset::At(5), vec![0x06]),
                        PayloadExpr::leaf(PayloadOffset::At(7), vec![0x25, 0x03]),
                        PayloadExpr::leaf(PayloadOffset::At(9), vec![0x00]),
                    ]),
                    // Unambiguous: Recognize opens the frame editor directly.
                    PayloadExpr::and(vec![
                        PayloadExpr::leaf(PayloadOffset::At(2), vec![0x01, 0x13]),
                        PayloadExpr::leaf(PayloadOffset::At(4), vec![0x07]),
                        PayloadExpr::leaf(PayloadOffset::At(5), vec![0x00]),
                    ]),
                ])),
                ..MessageTrigger::default()
            })],
            actions: vec![TaskAction {
                id: "notify".to_string(),
                kind: ActionKind::Message(MessageAction {
                    message: MessageActionPayload {
                        service: ServiceRef::Alias {
                            alias: "ZW".to_string(),
                        },
                        payload: Base64Bytes::from(b"Switch report matched".to_vec()),
                        ttl: None,
                    },
                }),
            }],
            ..TaskDefinition::default()
        };
        let climate = TaskDefinition {
            id: "hallway-climate".to_string(),
            name: "Hallway climate".to_string(),
            description:
                "Raise the thermostat setpoint and toggle the hallway light when it gets cold"
                    .to_string(),
            labels: vec!["automated".to_string()],
            triggers: vec![TaskTrigger::Thing(hodeco_contract::domain::ThingTrigger {
                id: "cold-hallway".to_string(),
                thing: "hallway-thermostat".to_string(),
                property: Some("temperature".to_string()),
                event: None,
                conditions: vec![hodeco_contract::domain::ThingCondition {
                    field: None,
                    op: hodeco_contract::domain::ThingConditionOp::Lt,
                    value: json!(18),
                }],
                mode: Some(hodeco_contract::domain::ThingTriggerMode::Enter),
                for_duration: Some(HumanDuration::from_std(std::time::Duration::from_secs(30))),
            })],
            actions: vec![
                TaskAction {
                    id: "warm-up".to_string(),
                    kind: ActionKind::ThingWrite(vec![hodeco_contract::domain::ThingWriteEntry {
                        thing: "hallway-thermostat".to_string(),
                        property: "setpoint".to_string(),
                        value: json!(22.0),
                    }]),
                },
                TaskAction {
                    id: "toggle-light".to_string(),
                    kind: ActionKind::ThingInvoke(hodeco_contract::domain::ThingInvokeAction {
                        thing: "hallway-dimmer".to_string(),
                        action: "toggle".to_string(),
                        input: None,
                    }),
                },
            ],
            ..TaskDefinition::default()
        };
        let winter = TaskDefinition {
            id: "winter-lights".to_string(),
            name: "Winter lights".to_string(),
            description: "Seasonal lights; disabled outside winter".to_string(),
            labels: demo_labels("zone", 1, 24, &["seasonal"]),
            enabled: false,
            triggers: vec![TaskTrigger::Schedule(ScheduleTrigger {
                id: "winter-sunset".to_string(),
                schedule: "before-sunset".to_string(),
                max_runs: Some(120),
            })],
            ..TaskDefinition::default()
        };
        // The fourth task exists so the demo catalog can carry 100 distinct
        // labels without exceeding the 32-label limit on any one task.
        let label_catalog = TaskDefinition {
            id: "label-catalog".to_string(),
            name: "Label catalog".to_string(),
            description: "Demo task with a large label set for filter testing".to_string(),
            labels: demo_labels("automation", 1, 24, &["maintenance"]),
            ..TaskDefinition::default()
        };
        let now_summary = RunSummary {
            id: Uuid::new_v4(),
            task_id: evening.id.clone(),
            time: now - TimeDelta::minutes(30),
            started_at: now - TimeDelta::minutes(30),
            delayed_until: None,
            finished_at: now - TimeDelta::minutes(30) + TimeDelta::milliseconds(420),
            trigger: TriggerRef {
                id: "sunset".to_string(),
                kind: TriggerType::Schedule,
            },
            outcome: RunOutcome::Succeeded,
            action_count: 1,
            next_count: 0,
            error: None,
        };
        let failed_summary = RunSummary {
            id: Uuid::new_v4(),
            task_id: motion.id.clone(),
            time: now - TimeDelta::minutes(10),
            started_at: now - TimeDelta::minutes(10),
            delayed_until: None,
            finished_at: now - TimeDelta::minutes(10) + TimeDelta::milliseconds(80),
            trigger: TriggerRef {
                id: "motion".to_string(),
                kind: TriggerType::Message,
            },
            outcome: RunOutcome::Failed,
            action_count: 1,
            next_count: 0,
            error: Some("service is not ready".to_string()),
        };
        let runs = vec![
            TaskRun {
                summary: now_summary.clone(),
                trigger: RunTrigger::Schedule(hodeco_contract::domain::ScheduleRunTrigger {
                    id: "sunset".to_string(),
                    schedule_id: "before-sunset".to_string(),
                    occurrence_at: now - TimeDelta::minutes(30),
                }),
                actions: vec![RunAction {
                    id: "meter".to_string(),
                    started_at: now - TimeDelta::minutes(30),
                    finished_at: now - TimeDelta::minutes(30) + TimeDelta::milliseconds(400),
                    status: ActionOutcome::Succeeded,
                    command: Some(RunCommandAction {
                        command_id: "meter".to_string(),
                        executable: "meter-poll".to_string(),
                        args: vec!["--json".to_string(), "--once".to_string()],
                        exit_code: Some(0),
                        stdout: Some(Base64Bytes::from(b"{\"power\": 412}".to_vec())),
                        output_truncated: false,
                    }),
                    message: None,
                    delay: None,
                    task_enabled: None,
                    thing_write: None,
                    thing_invoke: None,
                    error: None,
                }],
                selector: None,
                next_tasks: Vec::new(),
                skipped_next: Vec::new(),
                chain: RunChain {
                    chain_id: Uuid::new_v4(),
                    parent_run_id: None,
                    depth: 0,
                },
                error: None,
            },
            TaskRun {
                summary: failed_summary,
                trigger: RunTrigger::Message(hodeco_contract::domain::MessageRunTrigger {
                    id: "motion".to_string(),
                    message_id: Uuid::new_v4(),
                    time: now - TimeDelta::minutes(10),
                    service: ServiceRef::Alias {
                        alias: "ZW".to_string(),
                    },
                    state: MessageState::Incoming,
                    payload: Some(Base64Bytes::from(vec![1, 2, 3])),
                }),
                actions: vec![RunAction {
                    id: "notify".to_string(),
                    started_at: now - TimeDelta::minutes(10),
                    finished_at: now - TimeDelta::minutes(10),
                    status: ActionOutcome::Failed,
                    command: None,
                    message: Some(RunMessageAction {
                        service: ServiceRef::Alias {
                            alias: "ZW".to_string(),
                        },
                        payload: Base64Bytes::from(vec![0x01, 0x03, 0x00]),
                        message_id: None,
                        ttl: None,
                    }),
                    delay: None,
                    task_enabled: None,
                    thing_write: None,
                    thing_invoke: None,
                    error: Some("service is not ready".to_string()),
                }],
                selector: None,
                next_tasks: Vec::new(),
                skipped_next: Vec::new(),
                chain: RunChain {
                    chain_id: Uuid::new_v4(),
                    parent_run_id: None,
                    depth: 0,
                },
                error: Some(hodeco_contract::domain::RunError {
                    stage: hodeco_contract::domain::RunStage::Actions,
                    message: "service is not ready".to_string(),
                }),
            },
        ];
        let running_run_id = Uuid::new_v4();
        let tasks = vec![
            TaskInfo {
                task: evening.clone(),
                running: false,
                running_run_id: None,
                last_run: Some(now_summary),
                next: Some(hodeco_contract::domain::NextFire {
                    at: now + TimeDelta::hours(2),
                    trigger_id: "sunset".to_string(),
                    trigger_type: TriggerType::Schedule,
                    schedule_id: Some("before-sunset".to_string()),
                }),
                suppressed_runs: 0,
                last_suppressed_reason: None,
            },
            TaskInfo {
                task: motion,
                running: true,
                running_run_id: Some(running_run_id),
                last_run: None,
                next: None,
                suppressed_runs: 2,
                last_suppressed_reason: Some("taskBusy".to_string()),
            },
            TaskInfo {
                task: porch_switch,
                running: false,
                running_run_id: None,
                last_run: None,
                next: None,
                suppressed_runs: 0,
                last_suppressed_reason: None,
            },
            TaskInfo {
                task: climate,
                running: false,
                running_run_id: None,
                last_run: None,
                next: None,
                suppressed_runs: 0,
                last_suppressed_reason: None,
            },
            TaskInfo {
                task: winter,
                running: false,
                running_run_id: None,
                last_run: None,
                next: None,
                suppressed_runs: 0,
                last_suppressed_reason: None,
            },
            TaskInfo {
                task: label_catalog,
                running: false,
                running_run_id: None,
                last_run: None,
                next: None,
                suppressed_runs: 0,
                last_suppressed_reason: None,
            },
        ];

        let state_definition = StateDefinition {
            id: "dashboard".to_string(),
            name: "Dashboard states".to_string(),
            description: "Demo state cache for wall panels".to_string(),
            targets: vec![StateTarget {
                id: "switches".to_string(),
                name: "Binary switches".to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                addresses: vec!["5".to_string(), "6".to_string()],
                interval: Some(HumanDuration::from_std(std::time::Duration::from_secs(15))),
                deprioritize_on_update: true,
                probes: vec![StateProbe {
                    id: "switch".to_string(),
                    name: "Switch".to_string(),
                    history: true,
                    request: Some(hodeco_contract::domain::StateRequest::ZWave(
                        StateZWaveCommand {
                            endpoint: None,
                            command_class: 0x25,
                            command: 0x02,
                            params: Base64Bytes::default(),
                            mask: Base64Bytes::default(),
                        },
                    )),
                    responses: vec![hodeco_contract::domain::StateResponse::ZWave(
                        StateZWaveResponse {
                            endpoint: None,
                            command_class: 0x25,
                            command: 0x03,
                            params: None,
                        },
                    )],
                    updates: Vec::new(),
                }],
            }],
            ..StateDefinition::default()
        };
        let state_record =
            |device: &str, payload: &[u8], source: StateSource, offset: i64| StateRecord {
                id: Uuid::new_v4(),
                time: now - TimeDelta::seconds(offset),
                state_id: "dashboard".to_string(),
                target_id: "switches".to_string(),
                probe_id: "switch".to_string(),
                device: device.to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                source,
                message_id: None,
                payload: Base64Bytes::from(payload.to_vec()),
            };
        let report = |node: u8, value: u8| {
            let mut frame = vec![0x01, 0x09, 0x00, 0x04, 0x00, node, 0x03, 0x25, 0x03, value];
            frame.push(hodeco_zwave::zwave::checksum(&frame[1..]));
            frame
        };
        let report_5 = report(5, 0xff);
        let report_6 = report(6, 0x00);
        let set_5 = vec![0x01, 0x09, 0x00, 0x13, 5, 3, 0x25, 0x01, 0xff, 0x01, 0x01];
        let report_5_message = new_message(
            now - TimeDelta::seconds(8),
            &alias,
            MessageState::Incoming,
            report_5.clone(),
        );
        let report_6_message = new_message(
            now - TimeDelta::seconds(42),
            &alias,
            MessageState::Incoming,
            report_6.clone(),
        );
        let set_5_message = new_message(
            now - TimeDelta::seconds(3),
            &alias,
            MessageState::Outgoing,
            set_5.clone(),
        );
        let (report_5_id, report_6_id, set_5_id) =
            (report_5_message.id, report_6_message.id, set_5_message.id);
        messages.extend([report_5_message, report_6_message, set_5_message]);
        let mut state_records = vec![
            state_record("5", &report_5, StateSource::Polled, 8),
            state_record("6", &report_6, StateSource::Unsolicited, 42),
            state_record("5", &set_5, StateSource::Optimistic, 3),
        ];
        state_records[0].message_id = Some(report_5_id);
        state_records[1].message_id = Some(report_6_id);
        state_records[2].message_id = Some(set_5_id);
        let states = vec![StateInfo {
            state: state_definition,
            point_count: 2,
            error_count: 0,
            last_observed: Some(now - TimeDelta::seconds(3)),
            next_poll: Some(now + TimeDelta::seconds(12)),
        }];
        let DemoThings {
            things,
            invalid_things,
            values: thing_values,
            logs: mut thing_logs,
            statuses: thing_statuses,
        } = demo_things(now);
        if !messages.is_empty() {
            for (index, record) in thing_logs.iter_mut().enumerate() {
                record.message_id = Some(messages[index % messages.len()].id);
            }
        }

        Self {
            runtime_config: config.clone(),
            config,
            services,
            messages,
            last_time,
            subscribed: Vec::new(),
            discovery: None,
            discovery_finished: false,
            pending_outgoing: Vec::new(),
            started_at: now - TimeDelta::hours(2),
            ticks: 0,
            next_traffic: 0,
            next_thing_event: 0,
            tasks,
            schedules,
            schedule_location,
            schedule_timezone,
            commands,
            runs,
            states,
            state_records,
            things,
            invalid_things,
            thing_values,
            thing_logs,
            thing_statuses,
        }
    }

    /// Handles one request envelope and returns the response followed by any
    /// notifications caused by the request.
    pub fn handle(&mut self, text: &str) -> Vec<String> {
        let request = match serde_json::from_str::<Request>(text) {
            Ok(request) => request,
            Err(error) => return vec![invalid_request(text, &error.to_string())],
        };

        let id = request.id.clone();
        let query = request.method.as_str().to_string();
        let mut notifications = Vec::new();
        let result = self.dispatch(&request, &mut notifications);

        let response = match result {
            Ok(value) => serde_json::to_string(&Response::success(id, query, value)),
            Err(error) => serde_json::to_string(&Response::error(id, query, error)),
        };
        let mut output = Vec::with_capacity(notifications.len() + 1);
        output.push(response.expect("demo response serializes"));
        output.extend(notifications);
        output
    }

    fn dispatch(
        &mut self,
        request: &Request,
        notifications: &mut Vec<String>,
    ) -> Result<Value, ApiError> {
        match request.method {
            Method::SystemRestart => {
                let _: Empty = parse(&request.params)?;
                Ok(json!({}))
            }
            Method::ServerInfo => to_value(ServerInfoResult {
                version: format!("{}-demo", env!("CARGO_PKG_VERSION")),
                api_version: DEMO_API_VERSION.to_string(),
                started_at: self.started_at,
            }),
            Method::ConfigGet => to_value(self.config()),
            Method::ConfigUpdate => {
                let params: ConfigUpdateParams = parse(&request.params)?;
                let config = params.config;
                validate_demo_config(&config)?;
                let restart_required = Config::restart_required(&self.runtime_config, &config)
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                self.config = config;
                to_value(ConfigUpdateResult { restart_required })
            }
            Method::ProtocolsCatalog => {
                let params: ProtocolsCatalogParams = parse(&request.params)?;
                to_value(demo_catalog(&params))
            }
            Method::DiscoveryStart => {
                let params: DiscoveryStartParams = parse(&request.params)?;
                if catalog::protocol_name(params.protocol).is_none() {
                    return Err(ApiError::new(
                        ErrorCode::UnknownProtocol,
                        format!("unknown protocol ID {}", params.protocol),
                    ));
                }
                if catalog::transport_name(params.transport).is_none() {
                    return Err(ApiError::new(
                        ErrorCode::UnknownTransport,
                        format!("unknown transport ID {}", params.transport),
                    ));
                }
                let discovery = DiscoveryInfo {
                    id: Uuid::new_v4(),
                    protocol: params.protocol,
                    transport: params.transport,
                    state: DiscoveryState::Running,
                    error: None,
                    entries: Vec::new(),
                };
                self.discovery = Some(discovery.clone());
                self.discovery_finished = false;
                notifications.push(notification(Notification::DiscoveryStarted(
                    discovery.clone(),
                )));
                to_value(DiscoveryStartResult { id: discovery.id })
            }
            Method::DiscoveryGet => {
                let params: hodeco_contract::api::payloads::DiscoveryGetParams =
                    parse(&request.params)?;
                match &self.discovery {
                    Some(discovery) if params.id.is_none_or(|id| id == discovery.id) => {
                        to_value(discovery.clone())
                    }
                    _ => Err(ApiError::new(
                        ErrorCode::DiscoveryNotFound,
                        "no discovery has been started",
                    )),
                }
            }
            Method::DiscoveryCancel => {
                let params: DiscoveryCancelParams = parse(&request.params)?;
                match &mut self.discovery {
                    Some(discovery) if discovery.id == params.id => {
                        discovery.state = DiscoveryState::Cancelled;
                        self.discovery_finished = true;
                        let finished = discovery.clone();
                        notifications.push(notification(Notification::DiscoveryFinished(finished)));
                        Ok(json!({}))
                    }
                    _ => Err(ApiError::new(
                        ErrorCode::DiscoveryNotFound,
                        "discovery not found",
                    )),
                }
            }
            Method::ServicesList => to_value(ServicesListResult {
                services: self.services.iter().map(service_definition).collect(),
            }),
            Method::ServicesAdd => {
                let params: ServicesAddParams = parse(&request.params)?;
                let key = ServiceRef::Key {
                    protocol: params.protocol,
                    transport: params.transport,
                    entry: params.entry.clone(),
                };
                if self.services.iter().any(|service| same_key(service, &key)) {
                    return Err(ApiError::new(
                        ErrorCode::ServiceAlreadyExists,
                        format!("a service for {} already exists", params.entry),
                    ));
                }
                let alias = params
                    .alias
                    .as_deref()
                    .map(str::trim)
                    .filter(|alias| !alias.is_empty())
                    .map(str::to_string);
                if let Some(alias) = &alias
                    && self
                        .services
                        .iter()
                        .any(|service| service.alias.as_deref() == Some(alias.as_str()))
                {
                    return Err(ApiError::new(
                        ErrorCode::ServiceAliasConflict,
                        format!("the alias '{alias}' is already in use"),
                    ));
                }
                let detail = (params.protocol == catalog::PROTOCOL_ZIGBEE)
                    .then(|| "EZSP v4 · stack 0x5410".to_string());
                let service = ServiceInfo {
                    alias,
                    protocol: params.protocol,
                    transport: params.transport,
                    entry: params.entry,
                    status: ServiceStatus {
                        state: ServiceState::Running,
                        error: None,
                        detail,
                    },
                    params: params.params,
                };
                self.services.push(service);
                Ok(json!({}))
            }
            Method::ServicesRemove => {
                let params: ServicesRemoveParams = parse(&request.params)?;
                let Some(index) = self
                    .services
                    .iter()
                    .position(|service| matches_ref(service, &params.service))
                else {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotFound,
                        "service not found",
                    ));
                };
                self.services.remove(index);
                Ok(json!({}))
            }
            Method::ServicesAlias => {
                let params: ServicesAliasParams = parse(&request.params)?;
                let requested = params
                    .alias
                    .as_deref()
                    .map(str::trim)
                    .filter(|alias| !alias.is_empty())
                    .map(str::to_string);
                if let Some(alias) = &requested
                    && self.services.iter().any(|service| {
                        service.alias.as_deref() == Some(alias.as_str())
                            && !matches_ref(service, &params.service)
                    })
                {
                    return Err(ApiError::new(
                        ErrorCode::ServiceAliasConflict,
                        format!("the alias '{alias}' is already in use"),
                    ));
                }
                let Some(service) = self
                    .services
                    .iter_mut()
                    .find(|service| matches_ref(service, &params.service))
                else {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotFound,
                        "service not found",
                    ));
                };
                service.alias = requested;
                Ok(json!({}))
            }
            Method::ServicesStatus => {
                let params: ServicesStatusParams = parse(&request.params)?;
                let Some(service) = self
                    .services
                    .iter()
                    .find(|service| matches_ref(service, &params.service))
                else {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotFound,
                        "service not found",
                    ));
                };
                to_value(service.status.clone())
            }
            Method::ServicesParams => {
                let params: ServicesParamsParams = parse(&request.params)?;
                let Some(service) = self
                    .services
                    .iter_mut()
                    .find(|service| matches_ref(service, &params.service))
                else {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotFound,
                        "service not found",
                    ));
                };
                service.params = params.params.clone();
                Ok(json!({}))
            }
            Method::ServicesSend => {
                let params: ServicesSendParams = parse(&request.params)?;
                let Some(service) = self
                    .services
                    .iter()
                    .find(|service| matches_ref(service, &params.service))
                else {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotFound,
                        "service not found",
                    ));
                };
                if service.status.state != ServiceState::Running {
                    return Err(ApiError::new(
                        ErrorCode::ServiceNotReady,
                        "service is not running",
                    ));
                }
                let time = self.next_time(Utc::now());
                let response = demo_node_response(params.payload.as_slice(), &self.things);
                let message = new_message(
                    time,
                    &params.service,
                    MessageState::OutgoingPending,
                    params.payload.into_inner(),
                );
                self.pending_outgoing.push(message.id);
                self.messages.push(message.clone());
                notifications.push(notification(Notification::MessageNew(message.clone())));
                if let Some(response) = response {
                    let response_time = self.next_time(Utc::now());
                    let incoming = new_message(
                        response_time,
                        &params.service,
                        MessageState::Incoming,
                        response,
                    );
                    self.messages.push(incoming.clone());
                    notifications.push(notification(Notification::MessageNew(incoming)));
                }
                to_value(ServicesSendResult {
                    id: message.id,
                    time: message.time,
                    state: message.state,
                })
            }
            Method::MessagesGet => {
                let params: MessagesGetParams = parse(&request.params)?;
                let Some(message) = self.messages.iter().find(|message| message.id == params.id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::MessageNotFound,
                        "message not found",
                    ));
                };
                to_value(message.clone())
            }
            Method::MessagesList => {
                let params: MessagesListParams = parse(&request.params)?;
                let limit = params.limit.unwrap_or(100).clamp(1, 10_000) as usize;
                let ids: HashSet<Uuid> = params.filters.ids.iter().copied().collect();
                // `ids` restrict returned rows, not the matching total.
                let mut all: Vec<Message> = self
                    .messages
                    .iter()
                    .filter(|message| self.message_matches(message, &params.filters))
                    .cloned()
                    .collect();
                all.sort_by_key(|message| message.time);
                let lower = params
                    .filters
                    .from
                    .map_or(0, |from| all.partition_point(|message| message.time < from));
                let upper = params.filters.until.map_or(all.len(), |until| {
                    all.partition_point(|message| message.time < until)
                });
                let bounded = &all[lower..upper];
                let total = bounded.len() as u64;
                let candidates: Vec<&Message> = if ids.is_empty() {
                    bounded.iter().collect()
                } else {
                    bounded
                        .iter()
                        .filter(|message| ids.contains(&message.id))
                        .collect()
                };
                let start = usize::try_from(params.offset)
                    .unwrap_or(usize::MAX)
                    .min(candidates.len());
                let end = start.saturating_add(limit).min(candidates.len());
                let messages: Vec<Message> = match params.filters.order {
                    MessageOrder::OldestFirst => candidates[start..end]
                        .iter()
                        .map(|message| (*message).clone())
                        .collect(),
                    MessageOrder::NewestFirst => {
                        let newest_start = candidates.len().saturating_sub(end);
                        let newest_end = candidates.len().saturating_sub(start);
                        candidates[newest_start..newest_end]
                            .iter()
                            .rev()
                            .map(|message| (*message).clone())
                            .collect()
                    }
                };
                let (services, messages) = message_rows(messages, &self.services);
                to_value(MessagesListResult {
                    services,
                    messages,
                    total,
                    store_total: self.messages.len() as u64,
                })
            }
            Method::MessagesFind => {
                let params: MessagesFindParams = parse(&request.params)?;
                let mut matching: Vec<Message> = self
                    .messages
                    .iter()
                    .filter(|message| self.message_matches(message, &params.filters))
                    .cloned()
                    .collect();
                matching.sort_by_key(|message| message.time);
                if let Some(id) = params.id {
                    let total = matching.iter().filter(|message| message.id != id).count() as u64;
                    let hit = matching.iter().position(|message| message.id == id);
                    let message = hit.map(|index| matching[index].clone());
                    to_value(MessagesFindResult {
                        message,
                        index: hit.map(|index| index as u64),
                        total,
                    })
                } else {
                    let total = matching.len() as u64;
                    let start = params.filters.from.map_or(0, |from| {
                        matching.partition_point(|message| message.time < from)
                    });
                    let end = params.filters.until.map_or(matching.len(), |until| {
                        matching.partition_point(|message| message.time < until)
                    });
                    let index = match params.filters.order {
                        MessageOrder::OldestFirst => (start..end).next(),
                        MessageOrder::NewestFirst => (start..end).next_back(),
                    };
                    let (message, index) = index.map_or((None, None), |index| {
                        (Some(matching[index].clone()), Some(index as u64))
                    });
                    to_value(MessagesFindResult {
                        message,
                        index,
                        total,
                    })
                }
            }
            Method::StatesList => {
                let (services, states) = self.state_list_rows();
                to_value(StatesListResult { services, states })
            }
            Method::StatesGet => {
                let params: StatesGetParams = parse(&request.params)?;
                let Some(info) = self.states.iter().find(|info| info.state.id == params.id) else {
                    return Err(ApiError::new(ErrorCode::StateNotFound, "state not found"));
                };
                to_value(ApiStateDefinition::from(&info.state))
            }
            Method::StatesStatus => {
                let params: StatesStatusParams = parse(&request.params)?;
                let states = self
                    .states
                    .iter()
                    .filter(|info| {
                        params.state_ids.is_empty() || params.state_ids.contains(&info.state.id)
                    })
                    .map(|info| StateStatusRow {
                        id: info.state.id.clone(),
                        valid: None,
                        probes: info.point_count,
                        error_count: info.error_count,
                        last_observed: info.last_observed,
                        next_poll: info.next_poll,
                    })
                    .collect();
                to_value(StatesStatusResult { states })
            }
            Method::StatesAdd => {
                let params: ApiStateDefinition = parse(&request.params)?;
                let mut state = StateDefinition::from(params);
                if state.id.is_empty() {
                    state.id = id_from_name("state", &state.name);
                }
                if self.states.iter().any(|info| info.state.id == state.id) {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "state already exists",
                    ));
                }
                let point_count = state
                    .targets
                    .iter()
                    .map(|target| (target.addresses.len() * target.probes.len()) as u32)
                    .sum();
                self.states.push(StateInfo {
                    state,
                    point_count,
                    error_count: 0,
                    last_observed: None,
                    next_poll: None,
                });
                Ok(json!({}))
            }
            Method::StatesUpdate => {
                let params: ApiStateDefinition = parse(&request.params)?;
                let state_id = params.id.clone();
                let Some(info) = self
                    .states
                    .iter_mut()
                    .find(|info| info.state.id == state_id)
                else {
                    return Err(ApiError::new(ErrorCode::StateNotFound, "state not found"));
                };
                let state = StateDefinition::from(params);
                info.point_count = state
                    .targets
                    .iter()
                    .map(|target| (target.addresses.len() * target.probes.len()) as u32)
                    .sum();
                info.state = state;
                Ok(json!({}))
            }
            Method::StatesRemove => {
                let params: StatesRemoveParams = parse(&request.params)?;
                if !self.states.iter().any(|info| info.state.id == params.id) {
                    return Err(ApiError::new(ErrorCode::StateNotFound, "state not found"));
                }
                self.states.retain(|info| info.state.id != params.id);
                self.state_records
                    .retain(|record| record.state_id != params.id);
                Ok(json!({}))
            }
            Method::StatesLatest => {
                let params: StatesLatestParams = parse(&request.params)?;
                let now = Utc::now();
                let (states, services, probes) = self.state_tables();
                let probe_index = |state_id: &str, target_id: &str, probe_id: &str| {
                    let state_index = states.iter().position(|row| row.id == state_id)?;
                    probes.iter().position(|probe| {
                        probe.state == state_index
                            && probe.target_id == target_id
                            && probe.probe_id == probe_id
                    })
                };
                let mut latest: BTreeMap<(String, String, String), StateRecord> = BTreeMap::new();
                for record in &self.state_records {
                    if (!params.state_ids.is_empty()
                        && !params.state_ids.contains(&record.state_id))
                        || (!params.target_ids.is_empty()
                            && !params.target_ids.contains(&record.target_id))
                        || (!params.probe_ids.is_empty()
                            && !params.probe_ids.contains(&record.probe_id))
                        || (!params.devices.is_empty() && !params.devices.contains(&record.device))
                        || (!params.sources.is_empty() && !params.sources.contains(&record.source))
                    {
                        continue;
                    }
                    let key = (
                        record.state_id.clone(),
                        format!("{}:{}", record.target_id, record.device),
                        record.probe_id.clone(),
                    );
                    if latest
                        .get(&key)
                        .is_none_or(|current| record.time >= current.time)
                    {
                        latest.insert(key, record.clone());
                    }
                }
                let mut points: Vec<StateLatestPointRow> = latest
                    .into_values()
                    .filter_map(|record| {
                        let probe =
                            probe_index(&record.state_id, &record.target_id, &record.probe_id)?;
                        Some(StateLatestPointRow {
                            id: Some(record.id),
                            probe,
                            device: record.device.clone(),
                            time: Some(record.time),
                            source: Some(record.source),
                            message_id: record.message_id,
                            payload: Some(record.payload.clone()),
                            next_poll: Some(now + TimeDelta::seconds(12)),
                            last_error: None,
                        })
                    })
                    .collect();
                for (thing_id, definition) in &self.things {
                    let state_id = format!("things/{thing_id}");
                    if !params.state_ids.is_empty() && !params.state_ids.contains(&state_id) {
                        continue;
                    }
                    for (property_name, property) in &definition.properties {
                        if (!params.target_ids.is_empty()
                            && !params.target_ids.contains(property_name))
                            || (!params.probe_ids.is_empty()
                                && !params.probe_ids.contains(property_name))
                        {
                            continue;
                        }
                        let Some(binding) = definition.bindings.get(&property.binding) else {
                            continue;
                        };
                        let device = binding
                            .node
                            .map(|node| node.to_string())
                            .or_else(|| binding.eui64.clone())
                            .unwrap_or_default();
                        if !params.devices.is_empty() && !params.devices.contains(&device) {
                            continue;
                        }
                        let Some(probe) = probe_index(&state_id, property_name, property_name)
                        else {
                            continue;
                        };
                        let latest_value = self
                            .thing_values
                            .get(&(thing_id.clone(), property_name.clone()));
                        if !params.sources.is_empty()
                            && latest_value
                                .is_none_or(|value| !params.sources.contains(&value.source))
                        {
                            continue;
                        }
                        let last_error = self
                            .thing_statuses
                            .get(thing_id)
                            .and_then(|status| status.property_errors.get(property_name))
                            .cloned();
                        let next_poll = property.poll.map(|millis| {
                            let base = latest_value.map(|value| value.time).unwrap_or(now);
                            base + TimeDelta::milliseconds(millis.min(i64::MAX as u64) as i64)
                        });
                        let (id, time, source, payload) = match latest_value {
                            Some(value) => (
                                Some(demo_thing_state_record_id(thing_id, property_name)),
                                Some(value.time),
                                Some(value.source),
                                Some(Base64Bytes::from(demo_thing_state_payload(
                                    definition,
                                    property,
                                    &value.value,
                                ))),
                            ),
                            None => (None, None, None, None),
                        };
                        points.push(StateLatestPointRow {
                            id,
                            probe,
                            device,
                            time,
                            source,
                            message_id: None,
                            payload,
                            next_poll,
                            last_error,
                        });
                    }
                }
                to_value(StatesLatestResult {
                    states,
                    services,
                    probes,
                    points,
                    invalid: None,
                })
            }
            Method::StatesLog => {
                let params: StatesLogParams = parse(&request.params)?;
                let limit = params.limit.unwrap_or(100).clamp(1, 10_000) as usize;
                let records: Vec<StateRecord> = self
                    .state_records
                    .iter()
                    .filter(|record| {
                        (params.state_id.is_empty() || params.state_id == record.state_id)
                            && (params.target_ids.is_empty()
                                || params.target_ids.contains(&record.target_id))
                            && (params.probe_ids.is_empty()
                                || params.probe_ids.contains(&record.probe_id))
                            && (params.devices.is_empty()
                                || params.devices.contains(&record.device))
                            && (params.sources.is_empty()
                                || params.sources.contains(&record.source))
                            && params.from.is_none_or(|from| record.time >= from)
                            && params.until.is_none_or(|until| record.time < until)
                    })
                    .cloned()
                    .collect();
                let window = hodeco_contract::paging::window_by_time(
                    records,
                    params.order,
                    params.offset,
                    limit,
                    |record| record.time,
                );
                let total = window.total;
                let (states, services, probes) = self.state_tables();
                let records = window
                    .items
                    .into_iter()
                    .filter_map(|record| demo_state_log_row(record, &probes))
                    .collect();
                to_value(StatesLogResult {
                    states,
                    services,
                    probes,
                    records,
                    total,
                    invalid: None,
                })
            }
            Method::StatesFindRecord => {
                let params: StatesFindRecordParams = parse(&request.params)?;
                let mut matching: Vec<StateRecord> = self
                    .state_records
                    .iter()
                    .filter(|record| {
                        (params.filters.state_id.is_empty()
                            || params.filters.state_id == record.state_id)
                            && (params.filters.target_ids.is_empty()
                                || params.filters.target_ids.contains(&record.target_id))
                            && (params.filters.probe_ids.is_empty()
                                || params.filters.probe_ids.contains(&record.probe_id))
                            && (params.filters.devices.is_empty()
                                || params.filters.devices.contains(&record.device))
                            && (params.filters.sources.is_empty()
                                || params.filters.sources.contains(&record.source))
                            && params.filters.from.is_none_or(|from| record.time >= from)
                            && params.filters.until.is_none_or(|until| record.time < until)
                    })
                    .cloned()
                    .collect();
                matching.sort_by_key(|record| record.time);
                if params.filters.order == MessageOrder::NewestFirst {
                    matching.reverse();
                }
                let total = matching.len() as u64;
                let hit = matching.iter().position(|record| record.id == params.id);
                let (states, services, probes) = self.state_tables();
                let record = hit
                    .map(|index| matching[index].clone())
                    .and_then(|record| demo_state_log_row(record, &probes));
                to_value(StatesFindRecordResult {
                    states,
                    services,
                    probes,
                    record,
                    index: hit.map(|index| index as u64),
                    total,
                    invalid: None,
                })
            }
            Method::StatesPoll => {
                let params: StatesPollParams = parse(&request.params)?;
                if !self.states.iter().any(|info| info.state.id == params.id) {
                    return Err(ApiError::new(ErrorCode::StateNotFound, "state not found"));
                }
                to_value(StatesPollResult {
                    queued: 1,
                    invalid: None,
                })
            }
            Method::StatesPurgeLog => {
                let params: StatesPurgeLogParams = parse(&request.params)?;
                if !self.states.iter().any(|info| info.state.id == params.id) {
                    return Err(ApiError::new(ErrorCode::StateNotFound, "state not found"));
                }
                self.state_records
                    .retain(|record| record.state_id != params.id);
                Ok(json!({}))
            }
            Method::TasksList => {
                let (services, tasks) = self.task_list_rows();
                to_value(TasksListResult { services, tasks })
            }
            Method::TasksGet => {
                let params: TasksGetParams = parse(&request.params)?;
                let Some(task) = self.tasks.iter().find(|info| info.task.id == params.id) else {
                    return Err(ApiError::new(ErrorCode::TaskNotFound, "task not found"));
                };
                to_value(ApiTaskDefinition::from(&task.task))
            }
            Method::TasksStatus => {
                let params: TasksStatusParams = parse(&request.params)?;
                let tasks = self
                    .tasks
                    .iter()
                    .filter(|info| {
                        params.task_ids.is_empty() || params.task_ids.contains(&info.task.id)
                    })
                    .map(|info| TaskStatusRow {
                        id: info.task.id.clone(),
                        valid: None,
                        running: info.running,
                        running_run_id: info.running_run_id,
                        last_run: info.last_run.clone(),
                        next: info.next.clone(),
                        suppressed_runs: info.suppressed_runs,
                        last_suppressed_reason: info.last_suppressed_reason.clone(),
                    })
                    .collect();
                to_value(TasksStatusResult { tasks })
            }
            Method::TasksGetRun => {
                let params: TasksGetRunParams = parse(&request.params)?;
                let Some(run) = self.runs.iter().find(|run| {
                    run.summary.task_id == params.task_id && run.summary.id == params.run_id
                }) else {
                    return Err(ApiError::new(ErrorCode::RunNotFound, "run not found"));
                };
                to_value(demo_api_task_run(run))
            }
            Method::TasksAdd => {
                let params: ApiTaskDefinition = parse(&request.params)?;
                let mut task = TaskDefinition::from(params);
                if task.id.is_empty() {
                    task.id = id_from_name("task", &task.name);
                }
                if self.tasks.iter().any(|info| info.task.id == task.id) {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "task already exists",
                    ));
                }
                self.tasks.push(TaskInfo {
                    task,
                    running: false,
                    running_run_id: None,
                    last_run: None,
                    next: None,
                    suppressed_runs: 0,
                    last_suppressed_reason: None,
                });
                Ok(json!({}))
            }
            Method::TasksUpdate => {
                let params: ApiTaskDefinition = parse(&request.params)?;
                let task_id = params.id.clone();
                let Some(info) = self.tasks.iter_mut().find(|info| info.task.id == task_id) else {
                    return Err(ApiError::new(ErrorCode::TaskNotFound, "task not found"));
                };
                info.task = TaskDefinition::from(params);
                Ok(json!({}))
            }
            Method::TasksRemove => {
                let params: TasksRemoveParams = parse(&request.params)?;
                self.tasks.retain(|info| info.task.id != params.id);
                self.runs.retain(|run| run.summary.task_id != params.id);
                Ok(json!({}))
            }
            Method::TasksFire => {
                let params: TasksFireParams = parse(&request.params)?;
                let Some(index) = self
                    .tasks
                    .iter()
                    .position(|info| info.task.id == params.task_id)
                else {
                    return Err(ApiError::new(ErrorCode::TaskNotFound, "task not found"));
                };
                if !self.tasks[index].task.enabled {
                    return Err(ApiError::new(ErrorCode::TaskDisabled, "task is disabled"));
                }
                let task_id = self.tasks[index].task.id.clone();
                let run_id = Uuid::new_v4();
                let now = self.next_time(Utc::now());
                let summary = RunSummary {
                    id: run_id,
                    task_id: task_id.clone(),
                    time: now,
                    started_at: now,
                    delayed_until: None,
                    finished_at: now + TimeDelta::milliseconds(30),
                    trigger: TriggerRef {
                        id: "manual".to_string(),
                        kind: TriggerType::Manual,
                    },
                    outcome: RunOutcome::Succeeded,
                    action_count: 0,
                    next_count: 0,
                    error: None,
                };
                self.runs.push(TaskRun {
                    summary: summary.clone(),
                    trigger: RunTrigger::Manual(ManualRunTrigger {
                        id: "manual".to_string(),
                        payload: params.payload,
                        metadata: params.metadata,
                    }),
                    actions: Vec::new(),
                    selector: None,
                    next_tasks: Vec::new(),
                    skipped_next: Vec::new(),
                    chain: RunChain {
                        chain_id: Uuid::new_v4(),
                        parent_run_id: None,
                        depth: 0,
                    },
                    error: None,
                });
                self.tasks[index].last_run = Some(summary);
                to_value(TasksFireResult { id: run_id })
            }
            Method::TasksCancelRun => {
                let params: TasksCancelRunParams = parse(&request.params)?;
                let Some(index) = self
                    .tasks
                    .iter()
                    .position(|info| info.task.id == params.task_id)
                else {
                    return Err(ApiError::new(ErrorCode::TaskNotFound, "task not found"));
                };
                if !self.tasks[index].running
                    || self.tasks[index].running_run_id != Some(params.run_id)
                {
                    return Err(ApiError::new(ErrorCode::RunNotFound, "run is not active"));
                }
                let now = self.next_time(Utc::now());
                let summary = RunSummary {
                    id: params.run_id,
                    task_id: params.task_id.clone(),
                    time: now,
                    started_at: now - TimeDelta::seconds(1),
                    delayed_until: None,
                    finished_at: now,
                    trigger: TriggerRef {
                        id: "manual".to_string(),
                        kind: TriggerType::Manual,
                    },
                    outcome: RunOutcome::Cancelled,
                    action_count: 0,
                    next_count: 0,
                    error: Some("run cancelled by user".to_string()),
                };
                // The demo has no real execution to archive. Cancelling clears
                // the active run instead of manufacturing a history row.
                self.runs.retain(|run| run.summary.id != params.run_id);
                self.tasks[index].running = false;
                self.tasks[index].running_run_id = None;
                notifications.push(notification(Notification::TaskRunFinished(
                    task_run_finished_notification(&summary),
                )));
                Ok(json!({}))
            }
            Method::TasksHistory => {
                let params: TasksHistoryParams = parse(&request.params)?;
                let mut runs: Vec<RunSummary> = self
                    .runs
                    .iter()
                    .map(|run| run.summary.clone())
                    .filter(|run| {
                        (params.task_ids.is_empty() || params.task_ids.contains(&run.task_id))
                            && (params.trigger_ids.is_empty()
                                || params.trigger_ids.contains(&run.trigger.id))
                            && (params.types.is_empty() || params.types.contains(&run.trigger.kind))
                            && (params.outcomes.is_empty()
                                || params.outcomes.contains(&run.outcome))
                    })
                    .collect();
                runs.retain(|run| {
                    params.from.is_none_or(|from| run.time >= from)
                        && params.until.is_none_or(|until| run.time < until)
                });
                let window = hodeco_contract::paging::window_by_time(
                    runs,
                    params.order,
                    params.offset,
                    params.limit.unwrap_or(100).clamp(1, 10_000) as usize,
                    |run| run.time,
                );
                let total = window.total;
                let (tasks, triggers, runs) = run_tables(window.items);
                to_value(TasksHistoryResult {
                    tasks,
                    triggers,
                    runs,
                    total,
                })
            }
            Method::TasksRunFeed => {
                let params: TasksRunFeedParams = parse(&request.params)?;
                let max_rows = self.config.task_engine.run_feed.max_rows.max(1) as usize;
                let skip = self.runs.len().saturating_sub(max_rows);
                let runs: Vec<RunSummary> = self
                    .runs
                    .iter()
                    .skip(skip)
                    .map(|run| run.summary.clone())
                    .filter(|run| {
                        (params.task_ids.is_empty() || params.task_ids.contains(&run.task_id))
                            && (params.trigger_ids.is_empty()
                                || params.trigger_ids.contains(&run.trigger.id))
                            && (params.types.is_empty() || params.types.contains(&run.trigger.kind))
                            && (params.outcomes.is_empty()
                                || params.outcomes.contains(&run.outcome))
                    })
                    .collect();
                let (runs, next) = hodeco_contract::paging::page_by_time(
                    runs,
                    params.from,
                    params.until,
                    params.order,
                    hodeco_contract::paging::page_limit(params.limit),
                    |run| run.time,
                );
                let (tasks, triggers, runs) = run_tables(runs);
                to_value(TasksRunFeedResult {
                    tasks,
                    triggers,
                    runs,
                    next,
                })
            }
            Method::TasksPurgeHistory => {
                let params: TasksPurgeHistoryParams = parse(&request.params)?;
                self.runs.retain(|run| run.summary.task_id != params.id);
                if let Some(info) = self.tasks.iter_mut().find(|info| info.task.id == params.id) {
                    info.last_run = None;
                }
                Ok(json!({}))
            }
            Method::SchedulesList => to_value(SchedulesListResult {
                defaults: ScheduleDefaults {
                    location: self.schedule_location,
                    timezone: self.schedule_timezone.clone(),
                    system_timezone: Some("UTC".to_string()),
                },
                schedules: self
                    .schedules
                    .iter()
                    .map(|info| info.schedule.clone())
                    .collect(),
            }),
            Method::SchedulesStatus => {
                let params: hodeco_contract::api::payloads::SchedulesStatusParams =
                    parse(&request.params)?;
                let schedules = self
                    .schedules
                    .iter()
                    .filter(|info| {
                        params.schedule_ids.is_empty()
                            || params.schedule_ids.contains(&info.schedule.id)
                    })
                    .map(|info| ScheduleStatusRow {
                        id: info.schedule.id.clone(),
                        valid: None,
                        next: info.next.clone(),
                        used_by: info.used_by.clone(),
                    })
                    .collect();
                to_value(hodeco_contract::api::payloads::SchedulesStatusResult { schedules })
            }
            Method::SchedulesGet => {
                let params: hodeco_contract::api::payloads::SchedulesGetParams =
                    parse(&request.params)?;
                let Some(schedule) = self
                    .schedules
                    .iter()
                    .find(|info| info.schedule.id == params.id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::ScheduleNotFound,
                        "schedule not found",
                    ));
                };
                to_value(schedule.schedule.clone())
            }
            Method::SchedulesAdd => {
                let mut schedule: ScheduleDefinition = parse(&request.params)?;
                if schedule.id.is_empty() {
                    schedule.id = id_from_name("schedule", &schedule.name);
                }
                self.schedules.push(ScheduleInfo {
                    schedule,
                    next: None,
                    used_by: Vec::new(),
                });
                Ok(json!({}))
            }
            Method::SchedulesUpdate => {
                let schedule: ScheduleDefinition = parse(&request.params)?;
                let schedule_id = schedule.id.clone();
                let Some(info) = self
                    .schedules
                    .iter_mut()
                    .find(|info| info.schedule.id == schedule_id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::ScheduleNotFound,
                        "schedule not found",
                    ));
                };
                info.schedule = schedule;
                Ok(json!({}))
            }
            Method::SchedulesRemove => {
                let params: SchedulesRemoveParams = parse(&request.params)?;
                let used = self
                    .tasks
                    .iter()
                    .any(|info| task_uses_schedule(&info.task, &params.id));
                if used {
                    return Err(ApiError::new(
                        ErrorCode::ScheduleInUse,
                        "schedule is used by tasks",
                    ));
                }
                self.schedules.retain(|info| info.schedule.id != params.id);
                Ok(json!({}))
            }
            Method::SchedulesPreview => {
                let params: SchedulesPreviewParams = parse(&request.params)?;
                let limit = params.limit.unwrap_or(20).clamp(1, 100) as usize;
                let now = self.next_time(Utc::now());
                let context = ScheduleContext {
                    default_location: self.schedule_location,
                    default_timezone: self
                        .schedule_timezone
                        .as_deref()
                        .and_then(|timezone| timezone.parse().ok()),
                };
                let occurrences =
                    hodeco_schedule::preview(&params.schedule, context, now, limit, true)
                        .map_err(|error| ApiError::new(ErrorCode::ConfigInvalid, error))?;
                to_value(SchedulesPreviewResult { occurrences })
            }
            Method::SchedulesSetDefaults => {
                let params: SchedulesSetDefaultsParams = parse(&request.params)?;
                self.schedule_location = params.location;
                self.schedule_timezone = params.timezone;
                Ok(json!({}))
            }
            Method::SchedulesSolarPreview => {
                let params: SchedulesSolarPreviewParams = parse(&request.params)?;
                let events = SolarEvent::ALL
                    .into_iter()
                    .map(|event| {
                        let local = match event {
                            SolarEvent::Sunrise => "06:15:00",
                            SolarEvent::Sunset => "18:45:00",
                            SolarEvent::Dawn => "05:30:00",
                            SolarEvent::Dusk => "19:30:00",
                            SolarEvent::Noon => "12:30:00",
                            SolarEvent::Nadir => "00:30:00",
                        };
                        SolarPreviewEvent {
                            event,
                            at: None,
                            local: Some(local.to_string()),
                        }
                    })
                    .collect();
                to_value(SchedulesSolarPreviewResult {
                    date: params.date,
                    timezone: params
                        .timezone
                        .or_else(|| self.schedule_timezone.clone())
                        .unwrap_or_else(|| "UTC".to_string()),
                    events,
                })
            }
            Method::CommandsList => to_value(CommandsListResult {
                commands: self
                    .commands
                    .iter()
                    .map(|info| ApiCommandDefinition::from(&info.command))
                    .collect(),
            }),
            Method::CommandsStatus => {
                let params: CommandsStatusParams = parse(&request.params)?;
                let commands = self
                    .commands
                    .iter()
                    .filter(|info| {
                        params.command_ids.is_empty()
                            || params.command_ids.contains(&info.command.id)
                    })
                    .map(|info| CommandStatusRow {
                        id: info.command.id.clone(),
                        valid: None,
                        used_by: info.used_by.clone(),
                    })
                    .collect();
                to_value(CommandsStatusResult { commands })
            }
            Method::CommandsGet => {
                let params: hodeco_contract::api::payloads::CommandsGetParams =
                    parse(&request.params)?;
                let Some(command) = self
                    .commands
                    .iter()
                    .find(|info| info.command.id == params.id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::CommandNotFound,
                        "command not found",
                    ));
                };
                to_value(ApiCommandDefinition::from(&command.command))
            }
            Method::CommandsAdd => {
                let params: ApiCommandDefinition = parse(&request.params)?;
                let mut command = CommandDefinition::from(params);
                if command.id.is_empty() {
                    command.id = id_from_name("command", &command.name);
                }
                self.commands.push(CommandInfo {
                    command,
                    used_by: Vec::new(),
                });
                Ok(json!({}))
            }
            Method::CommandsUpdate => {
                let params: ApiCommandDefinition = parse(&request.params)?;
                let command_id = params.id.clone();
                let Some(info) = self
                    .commands
                    .iter_mut()
                    .find(|info| info.command.id == command_id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::CommandNotFound,
                        "command not found",
                    ));
                };
                info.command = CommandDefinition::from(params);
                Ok(json!({}))
            }
            Method::CommandsRemove => {
                let params: hodeco_contract::api::payloads::CommandsRemoveParams =
                    parse(&request.params)?;
                let used = self
                    .tasks
                    .iter()
                    .any(|info| info.task.uses_command(&params.id));
                if used {
                    return Err(ApiError::new(
                        ErrorCode::CommandInUse,
                        "command is used by tasks",
                    ));
                }
                self.commands.retain(|info| info.command.id != params.id);
                Ok(json!({}))
            }
            Method::EventsSubscribe => {
                let params: EventsSubscribeParams = parse(&request.params)?;
                let mut subscribed_things = false;
                for topic in params.topics {
                    if !self.subscribed.contains(&topic) {
                        if topic == "things" {
                            subscribed_things = true;
                        }
                        self.subscribed.push(topic);
                    }
                }
                if subscribed_things {
                    for _ in 0..3 {
                        let seq = self.next_thing_event;
                        self.next_thing_event += 1;
                        notifications.push(self.thing_event_notification(seq));
                    }
                }
                Ok(json!({}))
            }
            Method::EventsUnsubscribe => {
                let params: EventsUnsubscribeParams = parse(&request.params)?;
                for topic in params.topics {
                    if let Some(position) = self.subscribed.iter().position(|value| *value == topic)
                    {
                        self.subscribed.remove(position);
                    }
                }
                Ok(json!({}))
            }
            Method::NetworksList => {
                use hodeco_contract::api::things::{NetworkRow, NetworksListResult};
                let mut table = Vec::new();
                let mut networks = Vec::new();
                for info in &self.services {
                    let key = hodeco_contract::domain::ServiceKey {
                        protocol: info.protocol,
                        transport: info.transport,
                        entry: info.entry.clone(),
                    };
                    let index = if let Some(index) = table
                        .iter()
                        .position(|item: &hodeco_contract::domain::ServiceKey| item == &key)
                    {
                        index
                    } else {
                        table.push(key);
                        table.len() - 1
                    };
                    let id = info.alias.clone().unwrap_or_else(|| {
                        format!(
                            "{}/{}/{}",
                            hodeco_contract::catalog::protocol_name(info.protocol)
                                .unwrap_or("unknown"),
                            hodeco_contract::catalog::transport_name(info.transport)
                                .unwrap_or("unknown"),
                            info.entry
                        )
                    });
                    networks.push(NetworkRow {
                        id,
                        service: index,
                        state: info.status.state,
                    });
                }
                to_value(NetworksListResult {
                    services: table,
                    networks,
                })
            }
            Method::NetworksGet => {
                use hodeco_contract::api::things::{NetworksGetParams, NetworksGetResult};
                let params: NetworksGetParams = parse(&request.params)?;
                let found = self.services.iter().find(|info| {
                    let id = info.alias.clone().unwrap_or_else(|| {
                        format!(
                            "{}/{}/{}",
                            hodeco_contract::catalog::protocol_name(info.protocol)
                                .unwrap_or("unknown"),
                            hodeco_contract::catalog::transport_name(info.transport)
                                .unwrap_or("unknown"),
                            info.entry
                        )
                    });
                    id == params.id
                });
                let Some(info) = found else {
                    return Err(ApiError::new(
                        ErrorCode::NetworkNotFound,
                        format!("network '{}' was not found", params.id),
                    ));
                };
                to_value(NetworksGetResult {
                    id: params.id,
                    service: hodeco_contract::domain::ServiceKey {
                        protocol: info.protocol,
                        transport: info.transport,
                        entry: info.entry.clone(),
                    },
                    state: info.status.state,
                })
            }
            Method::ThingsCatalog => {
                let mut protocols = Vec::new();
                let zwave = hodeco_zwave::codec_defs();
                if !zwave.is_empty() {
                    protocols.push(ProtocolCodecs {
                        protocol: catalog::PROTOCOL_ZWAVE,
                        codecs: zwave.to_vec(),
                    });
                }
                to_value(ThingsCatalogResult {
                    units: hodeco_contract::domain::unit_defs(),
                    protocols,
                })
            }
            Method::ThingsList => {
                let params: ThingsListParams = parse(&request.params)?;
                let filtered = !params.scopes.is_empty() || params.network.is_some();
                let mut things = Vec::new();
                for (id, definition) in &self.things {
                    if !params.scopes.is_empty()
                        && !definition
                            .scopes
                            .iter()
                            .any(|scope| params.scopes.contains(scope))
                    {
                        continue;
                    }
                    if let Some(network) = &params.network
                        && !definition
                            .bindings
                            .values()
                            .any(|binding| &binding.network == network)
                    {
                        continue;
                    }
                    things.push(ThingListRow::Valid(hodeco_zwave::thing_summary(
                        id,
                        &definition.clone().into_domain(),
                    )));
                }
                if !filtered {
                    for invalid in &self.invalid_things {
                        let title = invalid
                            .definition
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        things.push(ThingListRow::Invalid(InvalidThingRow {
                            id: Some(invalid.id.clone()),
                            title,
                            valid: false,
                            errors: invalid.errors.clone(),
                            index: None,
                        }));
                    }
                }
                to_value(ThingsListResult { things })
            }
            Method::ThingsGet => {
                let params: ThingsGetParams = parse(&request.params)?;
                if let Some(definition) = self.things.get(&params.id) {
                    let info = thing_info(&params.id, definition);
                    return to_value(ThingGetResult::Valid(info));
                }
                if let Some(invalid) = self
                    .invalid_things
                    .iter()
                    .find(|invalid| invalid.id == params.id)
                {
                    return to_value(ThingGetResult::Invalid(invalid.clone()));
                }
                Err(ApiError::new(
                    ErrorCode::ThingNotFound,
                    format!("thing '{}' was not found", params.id),
                ))
            }
            Method::ThingsAdd => {
                let mut definition: ThingDefinition = parse(&request.params)?;
                if definition.id.trim().is_empty() {
                    let base = id_from_name("thing", &definition.title);
                    let mut candidate = base.clone();
                    let mut suffix = 2u32;
                    while self.things.contains_key(&candidate)
                        || self
                            .invalid_things
                            .iter()
                            .any(|invalid| invalid.id == candidate)
                    {
                        candidate = format!("{base}-{suffix}");
                        suffix += 1;
                    }
                    definition.id = candidate;
                }
                if definition.id.trim().is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "a thing ID or title is required",
                    ));
                }
                if definition.title.trim().is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "thing title must not be empty",
                    ));
                }
                if self.things.contains_key(&definition.id)
                    || self
                        .invalid_things
                        .iter()
                        .any(|invalid| invalid.id == definition.id)
                {
                    return Err(ApiError::new(
                        ErrorCode::AlreadyExists,
                        format!("thing '{}' already exists", definition.id),
                    )
                    .with_details(json!({"resource": "thing", "id": definition.id})));
                }
                let id = definition.id.clone();
                self.things.insert(id.clone(), definition);
                self.thing_statuses.remove(&id);
                Ok(json!({}))
            }
            Method::ThingsUpdate => {
                let params: ThingDefinition = parse(&request.params)?;
                if params.id.trim().is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "a thing ID is required",
                    ));
                }
                if params.title.trim().is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "thing title must not be empty",
                    ));
                }
                let exists_invalid = self
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id == params.id);
                if !self.things.contains_key(&params.id) && !exists_invalid {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                }
                let id = params.id.clone();
                self.invalid_things.retain(|invalid| invalid.id != id);
                let kept_properties: HashSet<String> = params.properties.keys().cloned().collect();
                self.things.insert(id.clone(), params);
                self.thing_statuses.remove(&id);
                self.thing_values.retain(|(thing, property), _| {
                    thing != &id || kept_properties.contains(property)
                });
                Ok(json!({}))
            }
            Method::ThingsRemove => {
                let params: ThingsRemoveParams = parse(&request.params)?;
                let removed_valid = self.things.remove(&params.id).is_some();
                let before_invalid = self.invalid_things.len();
                self.invalid_things
                    .retain(|invalid| invalid.id != params.id);
                let removed_invalid = self.invalid_things.len() != before_invalid;
                if !removed_valid && !removed_invalid {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                }
                self.thing_values
                    .retain(|(thing, _), _| thing != &params.id);
                self.thing_logs.retain(|record| record.thing != params.id);
                self.thing_statuses.remove(&params.id);
                Ok(json!({}))
            }
            Method::ThingsStatus => {
                let params: ThingsStatusParams = parse(&request.params)?;
                to_value(self.thing_status_result(&params.thing_ids))
            }
            Method::ThingsLatest => {
                let params: ThingsLatestParams = parse(&request.params)?;
                to_value(self.thing_latest_result(&params))
            }
            Method::ThingsPoll => {
                let params: ThingsPollParams = parse(&request.params)?;
                if self
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id == params.id)
                {
                    return Err(ApiError::new(
                        ErrorCode::ThingUnavailable,
                        "thing definition is invalid",
                    )
                    .with_details(json!({"id": params.id})));
                }
                let Some(definition) = self.things.get(&params.id) else {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                };
                let properties: Vec<String> = if params.properties.is_empty() {
                    definition.properties.keys().cloned().collect()
                } else {
                    params.properties.clone()
                };
                let rows = properties
                    .into_iter()
                    .map(|property| {
                        if definition.properties.contains_key(&property) {
                            ThingPollRow {
                                property,
                                queued: Some(true),
                                valid: None,
                                e: None,
                            }
                        } else {
                            ThingPollRow {
                                property,
                                queued: None,
                                valid: Some(false),
                                e: None,
                            }
                        }
                    })
                    .collect();
                to_value(ThingsPollResult { rows })
            }
            Method::ThingsWrite => {
                let params: ThingsWriteParams = parse(&request.params)?;
                self.validate_thing_write(&params.id, &params.property, &params.value)?;
                let time = self.next_time(Utc::now());
                let message_id = Uuid::new_v4();
                let previous = self.set_thing_value(
                    &params.id,
                    &params.property,
                    params.value.clone(),
                    StateSource::Optimistic,
                    time,
                );
                notifications.push(notification(Notification::ThingPropertyChanged(
                    ThingPropertyChangedNotification {
                        thing: params.id.clone(),
                        property: params.property.clone(),
                        value: params.value.clone(),
                        previous,
                        source: StateSource::Optimistic,
                        time,
                        message_id: Some(message_id),
                    },
                )));
                to_value(ThingsWriteResult {
                    id: params.id,
                    property: params.property,
                    value: params.value,
                    message_id,
                    time,
                    state: MessageState::Outgoing,
                })
            }
            Method::ThingsWriteMany => {
                let params: ThingsWriteManyParams = parse(&request.params)?;
                if params.writes.is_empty() || params.writes.len() > 256 {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "writes must contain 1..256 entries",
                    ));
                }
                let time = self.next_time(Utc::now());
                let message_id = Uuid::new_v4();
                let mut accepted = 0u32;
                let mut results = Vec::new();
                for entry in params.writes {
                    let validation =
                        self.validate_thing_write(&entry.id, &entry.property, &entry.value);
                    match validation {
                        Ok(()) => {
                            let previous = self.set_thing_value(
                                &entry.id,
                                &entry.property,
                                entry.value.clone(),
                                StateSource::Optimistic,
                                time,
                            );
                            notifications.push(notification(Notification::ThingPropertyChanged(
                                ThingPropertyChangedNotification {
                                    thing: entry.id.clone(),
                                    property: entry.property.clone(),
                                    value: entry.value.clone(),
                                    previous,
                                    source: StateSource::Optimistic,
                                    time,
                                    message_id: Some(message_id),
                                },
                            )));
                            accepted += 1;
                            results.push(ThingWriteResultRow {
                                id: entry.id,
                                property: entry.property,
                                value: Some(entry.value),
                                batch: Some(0),
                                valid: None,
                                e: None,
                            });
                        }
                        Err(error) => {
                            let unknown = matches!(
                                error.code,
                                ErrorCode::ThingNotFound | ErrorCode::ThingCapabilityNotFound
                            );
                            results.push(ThingWriteResultRow {
                                id: entry.id,
                                property: entry.property,
                                value: Some(entry.value),
                                batch: None,
                                valid: unknown.then_some(false),
                                e: (!unknown).then_some(error),
                            });
                        }
                    }
                }
                let batches = if accepted > 0 {
                    vec![ThingWriteBatch {
                        network: "ZW".to_string(),
                        protocol: catalog::PROTOCOL_ZWAVE,
                        mode: 0,
                        count: accepted,
                        message_id,
                        time,
                        state: MessageState::Outgoing,
                    }]
                } else {
                    Vec::new()
                };
                to_value(ThingsWriteManyResult { batches, results })
            }
            Method::ThingsInvoke => {
                let params: ThingsInvokeParams = parse(&request.params)?;
                if self
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id == params.id)
                {
                    return Err(ApiError::new(
                        ErrorCode::ThingUnavailable,
                        "thing definition is invalid",
                    )
                    .with_details(json!({"id": params.id})));
                }
                let Some(definition) = self.things.get(&params.id) else {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                };
                let Some(action) = definition.actions.get(&params.action).cloned() else {
                    return Err(ApiError::new(
                        ErrorCode::ThingCapabilityNotFound,
                        format!("thing '{}' has no action '{}'", params.id, params.action),
                    ));
                };
                if let Err(message) = hodeco_zwave::validate_action_input(
                    &action.codec,
                    &action.params,
                    params.input.as_ref(),
                ) {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        format!("invalid action input: {message}"),
                    ));
                }
                let time = self.next_time(Utc::now());
                to_value(ThingsInvokeResult {
                    id: params.id,
                    action: params.action,
                    message_id: Uuid::new_v4(),
                    time,
                    state: MessageState::Outgoing,
                })
            }
            Method::ThingsLog => {
                let params: ThingsLogParams = parse(&request.params)?;
                if self
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id == params.id)
                {
                    return Err(ApiError::new(
                        ErrorCode::ThingUnavailable,
                        "thing definition is invalid",
                    )
                    .with_details(json!({"id": params.id})));
                }
                if !self.things.contains_key(&params.id) {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                }
                to_value(self.thing_log_result(&params))
            }
            Method::ThingsPurgeLog => {
                let params: ThingsPurgeLogParams = parse(&request.params)?;
                if self
                    .invalid_things
                    .iter()
                    .any(|invalid| invalid.id == params.id)
                {
                    return Err(ApiError::new(
                        ErrorCode::ThingUnavailable,
                        "thing definition is invalid",
                    )
                    .with_details(json!({"id": params.id})));
                }
                if !self.things.contains_key(&params.id) {
                    return Err(ApiError::new(
                        ErrorCode::ThingNotFound,
                        format!("thing '{}' was not found", params.id),
                    ));
                }
                self.thing_logs.retain(|record| record.thing != params.id);
                Ok(json!({}))
            }
        }
    }

    /// Produces live traffic and discovery transitions. Called on a timer by
    /// the demo transport.
    pub fn tick(&mut self) -> Vec<String> {
        self.ticks += 1;
        let mut output = Vec::new();

        if let Some(discovery) = &mut self.discovery
            && discovery.state == DiscoveryState::Running
            && !self.discovery_finished
        {
            self.discovery_finished = true;
            discovery.state = DiscoveryState::Finished;
            discovery.entries = discovery_entries(discovery.protocol);
            let finished = discovery.clone();
            output.push(notification(Notification::DiscoveryFinished(finished)));
        }

        // Promote outgoing messages one tick after they were queued.
        let pending = std::mem::take(&mut self.pending_outgoing);
        for id in pending {
            if let Some(message) = self.messages.iter_mut().find(|message| message.id == id)
                && message.state == MessageState::OutgoingPending
            {
                message.state = MessageState::Outgoing;
                output.push(notification(Notification::MessageStateChanged(
                    MessageStateChangedNotification {
                        id: message.id,
                        time: message.time,
                        state: message.state,
                    },
                )));
            }
        }

        if self.subscribed.iter().any(|topic| topic == "messages") {
            let payload = traffic_payload(self.next_traffic);
            self.next_traffic += 1;
            let time = self.next_time(Utc::now());
            let message = new_message(
                time,
                &self.traffic_service(),
                MessageState::Incoming,
                payload,
            );
            self.messages.push(message.clone());
            output.push(notification(Notification::MessageNew(message.clone())));
            if self.messages.len() > 1000 {
                let excess = self.messages.len() - 1000;
                self.messages.drain(0..excess);
                output.push(notification(Notification::MessageTrimmed(
                    MessageTrimmedNotification {
                        before: self
                            .messages
                            .first()
                            .map_or_else(Utc::now, |message| message.time),
                        store_total: self.messages.len() as u64,
                    },
                )));
            }
        }

        if self.subscribed.iter().any(|topic| topic == "things") {
            let seq = self.next_thing_event;
            self.next_thing_event += 1;
            output.push(self.thing_event_notification(seq));
        }

        output
    }

    fn thing_event_notification(&mut self, seq: usize) -> String {
        let time = self.next_time(Utc::now());
        let event = match seq % 3 {
            0 => {
                let step = seq / 3;
                let keys = ["pressed", "released", "held", "pressed2", "pressed3"];
                Notification::ThingEvent(ThingEventNotification {
                    thing: "hallway-dimmer".to_string(),
                    event: "scene".to_string(),
                    data: json!({
                        "scene": (step % 8) + 1,
                        "key": keys[step % keys.len()],
                    }),
                    time,
                    message_id: Uuid::new_v4(),
                })
            }
            1 => {
                let step = seq / 3;
                let tenths = 216 + (step % 8) as i64;
                let value = json!(tenths as f64 / 10.0);
                let key = ("office-sensor".to_string(), "temperature".to_string());
                let previous = self.thing_values.get(&key).map(|value| value.value.clone());
                self.thing_values.insert(
                    key,
                    ThingLatestValue {
                        value: value.clone(),
                        time,
                        source: StateSource::Unsolicited,
                    },
                );
                Notification::ThingPropertyChanged(ThingPropertyChangedNotification {
                    thing: "office-sensor".to_string(),
                    property: "temperature".to_string(),
                    value,
                    previous,
                    source: StateSource::Unsolicited,
                    time,
                    message_id: Some(Uuid::new_v4()),
                })
            }
            _ => Notification::ThingStatusChanged(ThingStatusChangedNotification {
                thing: "hallway-dimmer".to_string(),
                state: ThingState::Ready,
                bindings: vec![
                    ThingStatusBindingNotification {
                        name: "main".to_string(),
                        state: BindingState::Ready,
                    },
                    ThingStatusBindingNotification {
                        name: "meter".to_string(),
                        state: BindingState::Ready,
                    },
                ],
            }),
        };
        notification(event)
    }

    fn state_list_rows(&self) -> (Vec<hodeco_contract::domain::ServiceKey>, Vec<StateListRow>) {
        let (_, services, _) = self.state_tables();
        let states = self
            .states
            .iter()
            .map(|info| StateListRow {
                id: info.state.id.clone(),
                name: info.state.name.to_string(),
                description: info.state.description.clone(),
                enabled: info.state.enabled,
                history: hodeco_contract::api::models::StateHistoryDefinition {
                    max_bytes: info.state.history.max_size.as_bytes(),
                    max_rows: info.state.history.max_rows,
                },
                targets: info
                    .state
                    .targets
                    .iter()
                    .map(|target| StateTargetListRow {
                        id: target.id.clone(),
                        name: target.name.to_string(),
                        service: resolve_service_key(&target.service, &self.services)
                            .and_then(|key| services.iter().position(|candidate| *candidate == key))
                            .unwrap_or(0),
                        addresses: target.addresses.clone(),
                        interval: target
                            .interval
                            .map(|interval| interval.as_std().as_millis() as u64),
                        deprioritize_on_update: target.deprioritize_on_update,
                        probes: target.probes.clone(),
                    })
                    .collect(),
            })
            .collect();
        (services, states)
    }

    fn state_tables(
        &self,
    ) -> (
        Vec<StateRow>,
        Vec<hodeco_contract::domain::ServiceKey>,
        Vec<ProbeRow>,
    ) {
        let mut services: Vec<hodeco_contract::domain::ServiceKey> = Vec::new();
        let mut states = Vec::new();
        let mut probes = Vec::new();
        for info in &self.states {
            let state_index = states.len();
            states.push(StateRow {
                id: info.state.id.clone(),
                valid: None,
            });
            for target in &info.state.targets {
                let Some(key) = resolve_service_key(&target.service, &self.services) else {
                    continue;
                };
                let service = services
                    .iter()
                    .position(|candidate| *candidate == key)
                    .unwrap_or_else(|| {
                        services.push(key);
                        services.len() - 1
                    });
                for probe in &target.probes {
                    probes.push(ProbeRow {
                        state: state_index,
                        target_id: target.id.clone(),
                        service,
                        probe_id: probe.id.clone(),
                    });
                }
            }
        }
        // Thing-owned collectors use the reserved `things/<id>` state IDs and
        // expose one target/probe per property, matching the gateway.
        for (thing_id, definition) in &self.things {
            let state_id = format!("things/{thing_id}");
            let state_index = states.len();
            let mut thing_probes = Vec::new();
            for (property_name, property) in &definition.properties {
                let Some(binding) = definition.bindings.get(&property.binding) else {
                    continue;
                };
                let Some(key) = resolve_service_key(
                    &ServiceRef::Alias {
                        alias: binding.network.clone(),
                    },
                    &self.services,
                ) else {
                    continue;
                };
                let service = services
                    .iter()
                    .position(|candidate| *candidate == key)
                    .unwrap_or_else(|| {
                        services.push(key);
                        services.len() - 1
                    });
                thing_probes.push(ProbeRow {
                    state: state_index,
                    target_id: property_name.clone(),
                    service,
                    probe_id: property_name.clone(),
                });
            }
            if thing_probes.is_empty() {
                continue;
            }
            states.push(StateRow {
                id: state_id,
                valid: None,
            });
            probes.extend(thing_probes);
        }
        (states, services, probes)
    }

    fn task_list_rows(&self) -> (Vec<hodeco_contract::domain::ServiceKey>, Vec<TaskListRow>) {
        let mut services: Vec<hodeco_contract::domain::ServiceKey> = Vec::new();
        let mut add_service = |reference: &ServiceRef| -> Option<usize> {
            let key = resolve_service_key(reference, &self.services)?;
            Some(
                services
                    .iter()
                    .position(|candidate| *candidate == key)
                    .unwrap_or_else(|| {
                        services.push(key);
                        services.len() - 1
                    }),
            )
        };
        let mut rows = Vec::new();
        for info in &self.tasks {
            let task = &info.task;
            let triggers = task
                .triggers
                .iter()
                .map(|trigger| match trigger {
                    TaskTrigger::Message(trigger) => TaskTriggerListRow::Message(
                        hodeco_contract::api::models::MessageTriggerListRow {
                            id: trigger.id.clone(),
                            when: trigger.when,
                            states: trigger.states.clone(),
                            directions: trigger.directions.clone(),
                            protocols: trigger
                                .protocols
                                .iter()
                                .filter_map(|name| catalog::protocol_id(name))
                                .collect(),
                            transports: trigger
                                .transports
                                .iter()
                                .filter_map(|name| catalog::transport_id(name))
                                .collect(),
                            services: trigger
                                .services
                                .iter()
                                .filter_map(&mut add_service)
                                .collect(),
                            payload: trigger.payload.clone(),
                        },
                    ),
                    TaskTrigger::Schedule(trigger) => TaskTriggerListRow::Schedule(trigger.clone()),
                    TaskTrigger::Http(trigger) => TaskTriggerListRow::Http(trigger.clone()),
                    TaskTrigger::Thing(trigger) => TaskTriggerListRow::Thing(trigger.into()),
                })
                .collect();
            let actions = task
                .actions
                .iter()
                .map(|action| {
                    let mut row = TaskActionListRow {
                        id: action.id.clone(),
                        command: None,
                        args: Vec::new(),
                        output: OutputMode::Ignore,
                        message: None,
                        delay: None,
                        jitter: None,
                        task_enabled: None,
                        thing_write: None,
                        thing_invoke: None,
                    };
                    match &action.kind {
                        ActionKind::Command(command) => {
                            row.command = Some(command.command.clone());
                            row.args = command.args.clone();
                            row.output = command.output;
                        }
                        ActionKind::Message(message) => {
                            row.message = Some(MessageActionListRow {
                                service: add_service(&message.message.service).unwrap_or(0),
                                payload: message.message.payload.clone(),
                                ttl: message
                                    .message
                                    .ttl
                                    .map(|ttl| ttl.as_std().as_millis() as u64),
                            });
                        }
                        ActionKind::Delay(delay) => {
                            row.delay = Some(delay.delay.as_std().as_millis() as u64);
                            row.jitter = delay
                                .jitter
                                .map(|jitter| jitter.as_std().as_millis() as u64);
                        }
                        ActionKind::TaskEnabled(action) => {
                            row.task_enabled = Some(action.clone());
                        }
                        ActionKind::ThingWrite(writes) => {
                            row.thing_write = Some(writes.clone());
                        }
                        ActionKind::ThingInvoke(action) => {
                            row.thing_invoke = Some(action.clone());
                        }
                    }
                    row
                })
                .collect();
            rows.push(TaskListRow {
                id: task.id.clone(),
                name: task.name.to_string(),
                description: task.description.clone(),
                labels: task.labels.clone(),
                enabled: task.enabled,
                fail_fast: task.fail_fast,
                run_timeout: task.run_timeout.as_std().as_millis() as u64,
                max_runs_per_minute: task.max_runs_per_minute,
                history: hodeco_contract::api::models::TaskHistoryDefinition {
                    max_bytes: task.history.max_size.as_bytes(),
                    max_rows: task.history.max_rows,
                },
                triggers,
                actions,
                next: task.next.clone(),
            });
        }
        (services, rows)
    }

    fn message_matches(
        &self,
        message: &Message,
        params: &hodeco_contract::api::rows::MessageFilters,
    ) -> bool {
        if !params.states.is_empty() && !params.states.contains(&message.state) {
            return false;
        }
        if !params.directions.is_empty() && !params.directions.contains(&message.state.direction())
        {
            return false;
        }
        let (protocol, transport) = self.message_service_key(message);
        if !params.protocols.is_empty() && !params.protocols.contains(&protocol) {
            return false;
        }
        if !params.transports.is_empty() && !params.transports.contains(&transport) {
            return false;
        }
        if !params.services.is_empty()
            && !params
                .services
                .iter()
                .any(|reference| matches_message_ref(message, reference))
        {
            return false;
        }
        if let Some(payload) = &params.payload
            && !payload.matches(message.payload.as_slice())
        {
            return false;
        }
        true
    }

    fn message_service_key(
        &self,
        message: &Message,
    ) -> (
        hodeco_contract::catalog::ProtocolId,
        hodeco_contract::catalog::TransportId,
    ) {
        match &message.service {
            ServiceRef::Key {
                protocol,
                transport,
                ..
            } => (*protocol, *transport),
            ServiceRef::Alias { alias } => self
                .services
                .iter()
                .find(|service| service.alias.as_deref() == Some(alias.as_str()))
                .map(|service| (service.protocol, service.transport))
                .unwrap_or_default(),
        }
    }

    fn next_time(&mut self, now: DateTime<Utc>) -> DateTime<Utc> {
        let time = if now <= self.last_time {
            self.last_time
                .checked_add_signed(TimeDelta::nanoseconds(1))
                .unwrap_or(now)
        } else {
            now
        };
        self.last_time = time;
        time
    }

    fn traffic_service(&self) -> ServiceRef {
        self.services
            .iter()
            .find(|service| service.status.state == ServiceState::Running)
            .map(|service| match &service.alias {
                Some(alias) => ServiceRef::Alias {
                    alias: alias.clone(),
                },
                None => ServiceRef::Key {
                    protocol: service.protocol,
                    transport: service.transport,
                    entry: service.entry.clone(),
                },
            })
            .unwrap_or_else(|| ServiceRef::Alias {
                alias: "ZW".to_string(),
            })
    }

    fn validate_thing_write(
        &self,
        id: &str,
        property: &str,
        value: &Value,
    ) -> Result<(), ApiError> {
        if self.invalid_things.iter().any(|invalid| invalid.id == id) {
            return Err(
                ApiError::new(ErrorCode::ThingUnavailable, "thing definition is invalid")
                    .with_details(json!({"id": id})),
            );
        }
        let Some(definition) = self.things.get(id) else {
            return Err(ApiError::new(
                ErrorCode::ThingNotFound,
                format!("thing '{id}' was not found"),
            ));
        };
        let Some(property_def) = definition.properties.get(property) else {
            return Err(ApiError::new(
                ErrorCode::ThingCapabilityNotFound,
                format!("thing '{id}' has no property '{property}'"),
            ));
        };
        let resolved = hodeco_zwave::resolve_codec(
            &property_def.codec,
            &property_def.params,
            CodecKind::Property,
        )
        .map_err(|message| ApiError::new(ErrorCode::InvalidParams, message))?;
        if !resolved.def.ops.contains(&CodecOp::Write) {
            return Err(ApiError::new(
                ErrorCode::ThingOperationUnsupported,
                format!("property '{property}' is not writable"),
            ));
        }
        hodeco_zwave::validate_property_value(&property_def.codec, &property_def.params, value)
            .map_err(|message| {
                ApiError::new(
                    ErrorCode::InvalidParams,
                    format!("invalid value for property '{property}': {message}"),
                )
            })?;
        Ok(())
    }

    fn set_thing_value(
        &mut self,
        thing: &str,
        property: &str,
        value: Value,
        source: StateSource,
        time: DateTime<Utc>,
    ) -> Option<Value> {
        let key = (thing.to_string(), property.to_string());
        let previous = self
            .thing_values
            .get(&key)
            .map(|latest| latest.value.clone());
        self.thing_values.insert(
            key,
            ThingLatestValue {
                value: value.clone(),
                time,
                source,
            },
        );
        self.thing_logs.push(ThingLogRecord {
            id: Uuid::new_v4(),
            time,
            thing: thing.to_string(),
            property: property.to_string(),
            value,
            source,
            message_id: None,
        });
        if self.thing_logs.len() > 10_000 {
            let excess = self.thing_logs.len() - 10_000;
            self.thing_logs.drain(0..excess);
        }
        previous
    }

    fn thing_status_result(&self, thing_ids: &[String]) -> ThingsStatusResult {
        let mut services: Vec<hodeco_contract::domain::ServiceKey> = Vec::new();
        let now = Utc::now();
        let mut rows = Vec::new();
        for (id, definition) in &self.things {
            if !thing_ids.is_empty() && !thing_ids.contains(id) {
                continue;
            }
            let fixture_status = self.thing_statuses.get(id);
            let overall_state = fixture_status
                .map(|status| status.state)
                .unwrap_or_else(|| {
                    if definition.bindings.is_empty() {
                        ThingState::Unavailable
                    } else {
                        ThingState::Ready
                    }
                });
            let mut bindings = Vec::new();
            for (name, binding) in &definition.bindings {
                let key = resolve_service_key(
                    &ServiceRef::Alias {
                        alias: binding.network.clone(),
                    },
                    &self.services,
                );
                let service = key.map(|key| {
                    services
                        .iter()
                        .position(|existing| *existing == key)
                        .unwrap_or_else(|| {
                            services.push(key);
                            services.len() - 1
                        })
                });
                let state = fixture_status
                    .and_then(|status| status.binding_states.get(name).copied())
                    .unwrap_or_else(|| {
                        if service.is_none() {
                            BindingState::Unresolved
                        } else if overall_state == ThingState::Unavailable {
                            BindingState::Unavailable
                        } else {
                            BindingState::Ready
                        }
                    });
                bindings.push(ThingBindingStatusRow {
                    name: name.clone(),
                    network: binding.network.clone(),
                    protocol: catalog::PROTOCOL_ZWAVE,
                    service,
                    state,
                });
            }
            let properties = definition
                .properties
                .iter()
                .map(|(name, property)| {
                    let latest = self.thing_values.get(&(id.clone(), name.clone()));
                    let last_observed = latest.map(|latest| latest.time);
                    let next_poll = property.poll.map(|millis| {
                        let base = last_observed.unwrap_or(now);
                        base + TimeDelta::milliseconds(millis.min(i64::MAX as u64) as i64)
                    });
                    let last_error = fixture_status
                        .and_then(|status| status.property_errors.get(name))
                        .cloned();
                    ThingPropertyStatusRow {
                        name: name.clone(),
                        binding: property.binding.clone(),
                        poll: property.poll,
                        last_observed,
                        next_poll,
                        last_error,
                    }
                })
                .collect();
            rows.push(ThingStatusRow {
                id: id.clone(),
                valid: None,
                state: Some(overall_state),
                bindings,
                properties,
            });
        }
        if thing_ids.is_empty() {
            for invalid in &self.invalid_things {
                rows.push(ThingStatusRow {
                    id: invalid.id.clone(),
                    valid: Some(false),
                    state: None,
                    bindings: Vec::new(),
                    properties: Vec::new(),
                });
            }
        } else {
            for id in thing_ids {
                if !self.things.contains_key(id) && !rows.iter().any(|row| row.id == *id) {
                    rows.push(ThingStatusRow {
                        id: id.clone(),
                        valid: Some(false),
                        state: None,
                        bindings: Vec::new(),
                        properties: Vec::new(),
                    });
                }
            }
        }
        ThingsStatusResult {
            services,
            things: rows,
        }
    }

    fn thing_latest_result(&self, params: &ThingsLatestParams) -> ThingsLatestResult {
        let ids: Vec<String> = if params.thing_ids.is_empty() {
            self.things.keys().cloned().collect()
        } else {
            params.thing_ids.clone()
        };
        let mut things = Vec::new();
        for id in ids {
            let Some(definition) = self.things.get(&id) else {
                things.push(ThingLatestRow {
                    id,
                    valid: Some(false),
                    properties: BTreeMap::new(),
                });
                continue;
            };
            let mut properties = BTreeMap::new();
            for property in definition.properties.keys() {
                if !params.properties.is_empty() && !params.properties.contains(property) {
                    continue;
                }
                if let Some(value) = self.thing_values.get(&(id.clone(), property.clone())) {
                    if !params.sources.is_empty() && !params.sources.contains(&value.source) {
                        continue;
                    }
                    properties.insert(property.clone(), value.clone());
                }
            }
            things.push(ThingLatestRow {
                id,
                valid: None,
                properties,
            });
        }
        ThingsLatestResult { things }
    }

    fn thing_log_result(&self, params: &ThingsLogParams) -> ThingsLogResult {
        let limit = params.limit.unwrap_or(100).clamp(1, 10_000) as usize;
        let order = params.order.unwrap_or_default();
        let offset = params.offset.unwrap_or(0);
        let records: Vec<ThingLogRecord> = self
            .thing_logs
            .iter()
            .filter(|record| {
                record.thing == params.id
                    && (params.properties.is_empty()
                        || params.properties.contains(&record.property))
                    && (params.sources.is_empty() || params.sources.contains(&record.source))
                    && params.from.is_none_or(|from| record.time >= from)
                    && params.until.is_none_or(|until| record.time < until)
            })
            .cloned()
            .collect();
        let window =
            hodeco_contract::paging::window_by_time(records, order, offset, limit, |record| {
                record.time
            });
        ThingsLogResult {
            total: window.total,
            records: window.items,
        }
    }

    pub fn config(&self) -> Config {
        self.config.clone()
    }
}

fn thing_info(id: &str, definition: &ThingDefinition) -> ThingInfo {
    hodeco_zwave::thing_info(id, &definition.clone().into_domain())
}

#[derive(Debug, Clone)]
struct DemoThingStatus {
    state: ThingState,
    binding_states: BTreeMap<String, BindingState>,
    property_errors: BTreeMap<String, String>,
}

impl DemoThingStatus {
    fn overrides(state: ThingState) -> Self {
        Self {
            state,
            binding_states: BTreeMap::new(),
            property_errors: BTreeMap::new(),
        }
    }
}

struct DemoThings {
    things: BTreeMap<String, ThingDefinition>,
    invalid_things: Vec<InvalidThingInfo>,
    values: BTreeMap<(String, String), ThingLatestValue>,
    logs: Vec<ThingLogRecord>,
    statuses: BTreeMap<String, DemoThingStatus>,
}

#[derive(Debug, Clone, Copy)]
enum DemoKind {
    Dimmer,
    Sensor,
    Plug,
    Thermostat,
    Motion,
    Meter,
    Remote,
}

impl DemoKind {
    const ALL: [Self; 7] = [
        Self::Dimmer,
        Self::Sensor,
        Self::Plug,
        Self::Thermostat,
        Self::Motion,
        Self::Meter,
        Self::Remote,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::Dimmer => "dimmer",
            Self::Sensor => "sensor",
            Self::Plug => "plug",
            Self::Thermostat => "thermostat",
            Self::Motion => "motion",
            Self::Meter => "meter",
            Self::Remote => "remote",
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Dimmer => "dimmer",
            Self::Sensor => "sensor",
            Self::Plug => "smart plug",
            Self::Thermostat => "thermostat",
            Self::Motion => "motion sensor",
            Self::Meter => "meter",
            Self::Remote => "scene remote",
        }
    }

    const fn description(self) -> &'static str {
        match self {
            Self::Dimmer => "Dimmable light fixture",
            Self::Sensor => "Temperature, humidity, luminance, and battery sensor",
            Self::Plug => "Switched smart plug with power metering",
            Self::Thermostat => "Thermostat with mode, setpoint, and fan reporting",
            Self::Motion => "Motion and illuminance sensor",
            Self::Meter => "Energy and electrical meter",
            Self::Remote => "Wall scene controller with battery reporting",
        }
    }

    const fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::Dimmer => &["home", "lighting"],
            Self::Sensor => &["home", "climate"],
            Self::Plug => &["home", "energy"],
            Self::Thermostat => &["home", "climate"],
            Self::Motion => &["home", "security"],
            Self::Meter => &["home", "energy"],
            Self::Remote => &["home", "control"],
        }
    }
}

fn demo_history() -> ThingHistoryDefinition {
    ThingHistoryDefinition {
        max_bytes: Some(10 * 1024 * 1024),
        max_rows: Some(10_000),
    }
}

fn demo_binding(network: &str, node: u8, endpoint: Option<u8>) -> ThingBindingDefinition {
    ThingBindingDefinition {
        network: network.to_string(),
        node: Some(node),
        eui64: None,
        endpoint,
    }
}

fn demo_property(
    title: &str,
    description: &str,
    poll: Option<u64>,
    history: bool,
    binding: &str,
    codec: &str,
    params: &[(&str, Value)],
) -> ThingPropertyDefinition {
    ThingPropertyDefinition {
        title: Some(title.to_string()),
        description: (!description.is_empty()).then(|| description.to_string()),
        poll,
        history,
        binding: binding.to_string(),
        codec: codec.to_string(),
        params: params
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect(),
    }
}

fn demo_action(
    title: &str,
    description: &str,
    binding: &str,
    codec: &str,
) -> ThingActionDefinition {
    ThingActionDefinition {
        title: Some(title.to_string()),
        description: (!description.is_empty()).then(|| description.to_string()),
        binding: binding.to_string(),
        codec: codec.to_string(),
        params: BTreeMap::new(),
    }
}

fn demo_event(title: &str, binding: &str, codec: &str) -> ThingEventDefinition {
    ThingEventDefinition {
        title: Some(title.to_string()),
        description: None,
        binding: binding.to_string(),
        codec: codec.to_string(),
        params: BTreeMap::new(),
    }
}

fn demo_codec_writable(codec: &str) -> bool {
    hodeco_zwave::find_codec(codec)
        .is_some_and(|definition| definition.ops.contains(&CodecOp::Write))
}

fn demo_property_value(property: &ThingPropertyDefinition, seed: usize) -> Value {
    match property.codec.as_str() {
        "multilevelSwitch" => json!((seed * 7 + 35) % 100),
        "onOff" => json!(seed.is_multiple_of(2)),
        "binarySensor" => json!(seed.is_multiple_of(3)),
        "battery" => json!(20 + (seed * 13) % 80),
        "multilevelSensor" => {
            let sensor_type = property
                .params
                .get("sensorType")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let scale = property
                .params
                .get("scale")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            match (sensor_type, scale) {
                (1, 0) => json!(18.0 + (seed % 70) as f64 / 10.0),
                (1, 1) => json!(64.0 + (seed % 300) as f64 / 10.0),
                (3, _) => json!(120 + (seed * 37) % 500),
                (5, _) => json!(35.0 + (seed % 450) as f64 / 10.0),
                (15, _) => json!(228.0 + (seed % 50) as f64 / 10.0),
                (16, _) => json!(0.5 + (seed % 90) as f64 / 10.0),
                _ => json!(seed % 100),
            }
        }
        "meter" => {
            let scale = property
                .params
                .get("scale")
                .and_then(Value::as_u64)
                .unwrap_or(2);
            match scale {
                0 => {
                    json!((100 + (seed % 900)) as f64 + (seed % 10) as f64 / 10.0)
                }
                1 => json!(50.0 + (seed % 400) as f64 / 10.0),
                2 => json!(40 + (seed * 31) % 600),
                4 => json!(226.0 + (seed % 60) as f64 / 10.0),
                5 => json!(0.4 + (seed % 80) as f64 / 10.0),
                _ => json!(seed % 100),
            }
        }
        "thermostatMode" => json!(["heat", "cool", "auto", "off"][seed % 4]),
        "thermostatOperatingState" => json!(["idle", "heating", "cooling"][seed % 3]),
        "thermostatFanMode" => json!(["autoLow", "onLow", "autoHigh"][seed % 3]),
        "thermostatFanState" => json!(["idle", "running"][seed % 2]),
        "thermostatSetpoint" => json!((190 + (seed % 60) as i64) as f64 / 10.0),
        "indicator" => json!(seed % 256),
        "configuration" => json!(seed % 200),
        "association" => json!([1 + seed % 12, 20 + seed % 12]),
        "associationGroupName" => json!(format!("Group {}", seed % 8 + 1)),
        "associationGroupCommands" => json!([37, 1, 2]),
        "clock" => {
            let weekday = [
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday",
                "sunday",
            ][seed % 7];
            json!({
                "weekday": weekday,
                "hour": seed % 24,
                "minute": (seed * 7) % 60,
            })
        }
        _ => Value::Null,
    }
}

fn demo_thing_state_record_id(thing_id: &str, property: &str) -> Uuid {
    let mut hash = 0x6c62272e07bb014262b821756295c58du128;
    for byte in thing_id
        .bytes()
        .chain(std::iter::once(0))
        .chain(property.bytes())
    {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    Uuid::from_u128(hash)
}

fn demo_fixed_point(value: &Value) -> (u8, i64, usize, Vec<u8>) {
    let number = value.as_f64().unwrap_or(0.0);
    let (precision, raw) = if (number.fract()).abs() < 1e-9 {
        (0u8, number.round() as i64)
    } else {
        (1u8, (number * 10.0).round() as i64)
    };
    let (size, bytes) = if (-128..=127).contains(&raw) {
        (1usize, vec![raw as i8 as u8])
    } else if (-32_768..=32_767).contains(&raw) {
        (2usize, (raw as i16).to_be_bytes().to_vec())
    } else {
        (4usize, (raw as i32).to_be_bytes().to_vec())
    };
    (precision, raw, size, bytes)
}

fn demo_enum_index(values: &[&str], value: &Value) -> u8 {
    value
        .as_str()
        .and_then(|value| values.iter().position(|candidate| *candidate == value))
        .map(|index| index as u8)
        .unwrap_or(0)
}

fn demo_thing_state_payload(
    definition: &ThingDefinition,
    property: &ThingPropertyDefinition,
    value: &Value,
) -> Vec<u8> {
    let Some(binding) = definition.bindings.get(&property.binding) else {
        return Vec::new();
    };
    let Some(node) = binding.node else {
        return Vec::new();
    };
    let params = &property.params;
    let data = match property.codec.as_str() {
        "onOff" => vec![
            0x25,
            0x03,
            if value.as_bool().unwrap_or(false) {
                0xff
            } else {
                0x00
            },
        ],
        "multilevelSwitch" => vec![0x26, 0x03, value.as_u64().unwrap_or(0).min(99) as u8],
        "binarySensor" => vec![
            0x30,
            0x03,
            if value.as_bool().unwrap_or(false) {
                0xff
            } else {
                0x00
            },
        ],
        "battery" => vec![0x80, 0x03, value.as_u64().unwrap_or(0).min(100) as u8],
        "multilevelSensor" => {
            let sensor_type = params
                .get("sensorType")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u8;
            let scale = params.get("scale").and_then(Value::as_u64).unwrap_or(0) as u8;
            let (precision, _, size, bytes) = demo_fixed_point(value);
            let mut data = vec![
                0x31,
                0x05,
                sensor_type,
                size as u8 | (scale << 3) | (precision << 5),
            ];
            data.extend_from_slice(&bytes);
            data
        }
        "meter" => {
            let meter_type = params.get("type").and_then(Value::as_u64).unwrap_or(1) as u8;
            let rate_type = params.get("rateType").and_then(Value::as_u64).unwrap_or(0) as u8;
            let scale = params.get("scale").and_then(Value::as_u64).unwrap_or(0) as u8;
            let (precision, _, size, bytes) = demo_fixed_point(value);
            let mut first = (meter_type & 0x1f) | ((rate_type & 0x03) << 5);
            if scale >= 4 {
                first |= 0x80;
            }
            let mut data = vec![
                0x32,
                0x02,
                first,
                size as u8 | ((scale & 0x03) << 3) | (precision << 5),
            ];
            data.extend_from_slice(&bytes);
            if scale >= 7 {
                data.push(scale - 7);
            }
            data
        }
        "thermostatMode" => vec![
            0x40,
            0x03,
            demo_enum_index(
                &[
                    "off",
                    "heat",
                    "cool",
                    "auto",
                    "auxiliary",
                    "resume",
                    "fanOnly",
                    "furnace",
                    "dryAir",
                    "moistAir",
                    "autoChangeover",
                    "energySaveHeat",
                    "energySaveCool",
                    "away",
                    "manufacturerSpecific",
                ],
                value,
            ),
        ],
        "thermostatOperatingState" => vec![
            0x42,
            0x03,
            demo_enum_index(
                &[
                    "idle",
                    "heating",
                    "cooling",
                    "fanOnly",
                    "pendingHeat",
                    "pendingCool",
                    "vent",
                ],
                value,
            ),
        ],
        "thermostatFanMode" => vec![
            0x44,
            0x03,
            demo_enum_index(
                &[
                    "autoLow",
                    "onLow",
                    "autoHigh",
                    "onHigh",
                    "circulate",
                    "humidity",
                ],
                value,
            ),
        ],
        "thermostatFanState" => vec![
            0x45,
            0x03,
            demo_enum_index(&["idle", "running", "runningHigh"], value),
        ],
        "thermostatSetpoint" => {
            let setpoint_type = match params.get("setpointType").and_then(Value::as_str) {
                Some("cooling") => 2,
                Some("furnace") => 7,
                Some("dryAir") => 8,
                Some("moistAir") => 9,
                Some("autoChangeover") => 10,
                _ => 1,
            };
            let scale = u8::from(params.get("unit").and_then(Value::as_str) == Some("fahrenheit"));
            let (precision, _, size, bytes) = demo_fixed_point(value);
            let mut data = vec![
                0x43,
                0x03,
                setpoint_type,
                size as u8 | (scale << 3) | (precision << 5),
            ];
            data.extend_from_slice(&bytes);
            data
        }
        _ => Vec::new(),
    };
    if data.is_empty() {
        return Vec::new();
    }
    let mut frame = vec![
        0x01,
        (data.len() + 6) as u8,
        0x00,
        0x04,
        0x00,
        node,
        data.len() as u8,
    ];
    frame.extend_from_slice(&data);
    frame.push(hodeco_zwave::zwave::checksum(&frame[1..]));
    frame
}

fn build_demo_thing(
    id: String,
    title: String,
    location: Option<String>,
    kind: DemoKind,
    node: u8,
    state: ThingState,
    seed: usize,
) -> ThingDefinition {
    let network = if state == ThingState::Unavailable && seed.is_multiple_of(2) {
        "ZW-Lab"
    } else {
        "ZW"
    };
    let mut bindings = BTreeMap::from([("main".to_string(), demo_binding(network, node, None))]);
    if state == ThingState::Partial {
        bindings.insert(
            "backup".to_string(),
            demo_binding("MissingNetwork", node, None),
        );
    }
    let mut properties = BTreeMap::new();
    let mut actions = BTreeMap::new();
    let mut events = BTreeMap::new();
    match kind {
        DemoKind::Dimmer => {
            properties.insert(
                "level".to_string(),
                demo_property(
                    "Level",
                    "Dimmer level in percent",
                    Some(30_000),
                    true,
                    "main",
                    "multilevelSwitch",
                    &[],
                ),
            );
            properties.insert(
                "switch".to_string(),
                demo_property(
                    "Switch",
                    "On/off state",
                    Some(30_000),
                    false,
                    "main",
                    "onOff",
                    &[],
                ),
            );
            properties.insert(
                "power".to_string(),
                demo_property(
                    "Power",
                    "Instantaneous power draw",
                    Some(60_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(2)),
                    ],
                ),
            );
            properties.insert(
                "energy".to_string(),
                demo_property(
                    "Energy",
                    "Accumulated energy",
                    Some(300_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(0)),
                    ],
                ),
            );
            actions.insert(
                "setLevel".to_string(),
                demo_action(
                    "Set level",
                    "Set the dimmer level from 0 to 99 percent",
                    "main",
                    "multilevelSwitchSet",
                ),
            );
            actions.insert(
                "toggle".to_string(),
                demo_action(
                    "Toggle",
                    "Toggle the dimmer between its last levels",
                    "main",
                    "multilevelSwitchToggle",
                ),
            );
            events.insert(
                "scene".to_string(),
                demo_event("Scene activation", "main", "centralScene"),
            );
        }
        DemoKind::Sensor => {
            properties.insert(
                "temperature".to_string(),
                demo_property(
                    "Temperature",
                    "Ambient air temperature",
                    Some(60_000),
                    true,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(1)), ("scale", json!(0))],
                ),
            );
            properties.insert(
                "humidity".to_string(),
                demo_property(
                    "Humidity",
                    "Relative humidity",
                    Some(60_000),
                    false,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(5)), ("scale", json!(0))],
                ),
            );
            properties.insert(
                "luminance".to_string(),
                demo_property(
                    "Luminance",
                    "Illuminance level",
                    Some(120_000),
                    false,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(3)), ("scale", json!(0))],
                ),
            );
            properties.insert(
                "battery".to_string(),
                demo_property(
                    "Battery",
                    "Battery level",
                    Some(3_600_000),
                    false,
                    "main",
                    "battery",
                    &[],
                ),
            );
            events.insert(
                "buttonPress".to_string(),
                demo_event("Button press", "main", "centralScene"),
            );
        }
        DemoKind::Plug => {
            properties.insert(
                "switch".to_string(),
                demo_property(
                    "Switch",
                    "Plug output state",
                    Some(15_000),
                    false,
                    "main",
                    "onOff",
                    &[],
                ),
            );
            properties.insert(
                "power".to_string(),
                demo_property(
                    "Power",
                    "Instantaneous power draw",
                    Some(15_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(2)),
                    ],
                ),
            );
            properties.insert(
                "energy".to_string(),
                demo_property(
                    "Energy",
                    "Accumulated energy",
                    Some(120_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(0)),
                    ],
                ),
            );
            properties.insert(
                "voltage".to_string(),
                demo_property(
                    "Voltage",
                    "Supply voltage",
                    Some(120_000),
                    false,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(4)),
                    ],
                ),
            );
        }
        DemoKind::Thermostat => {
            properties.insert(
                "mode".to_string(),
                demo_property(
                    "Mode",
                    "Thermostat operating mode",
                    Some(60_000),
                    false,
                    "main",
                    "thermostatMode",
                    &[],
                ),
            );
            properties.insert(
                "setpoint".to_string(),
                demo_property(
                    "Setpoint",
                    "Heating setpoint temperature",
                    Some(60_000),
                    true,
                    "main",
                    "thermostatSetpoint",
                    &[("setpointType", json!("heating"))],
                ),
            );
            properties.insert(
                "temperature".to_string(),
                demo_property(
                    "Temperature",
                    "Measured air temperature",
                    Some(60_000),
                    true,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(1)), ("scale", json!(0))],
                ),
            );
            properties.insert(
                "operatingState".to_string(),
                demo_property(
                    "Operating state",
                    "Current thermostat operating state",
                    Some(60_000),
                    false,
                    "main",
                    "thermostatOperatingState",
                    &[],
                ),
            );
            properties.insert(
                "fanMode".to_string(),
                demo_property(
                    "Fan mode",
                    "Thermostat fan mode",
                    Some(60_000),
                    false,
                    "main",
                    "thermostatFanMode",
                    &[],
                ),
            );
            properties.insert(
                "fanState".to_string(),
                demo_property(
                    "Fan state",
                    "Thermostat fan state",
                    Some(60_000),
                    false,
                    "main",
                    "thermostatFanState",
                    &[],
                ),
            );
        }
        DemoKind::Motion => {
            properties.insert(
                "motion".to_string(),
                demo_property(
                    "Motion",
                    "Motion sensor state",
                    None,
                    false,
                    "main",
                    "binarySensor",
                    &[],
                ),
            );
            properties.insert(
                "battery".to_string(),
                demo_property(
                    "Battery",
                    "Battery level",
                    Some(3_600_000),
                    false,
                    "main",
                    "battery",
                    &[],
                ),
            );
            properties.insert(
                "temperature".to_string(),
                demo_property(
                    "Temperature",
                    "Ambient air temperature",
                    Some(120_000),
                    true,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(1)), ("scale", json!(0))],
                ),
            );
            properties.insert(
                "luminance".to_string(),
                demo_property(
                    "Luminance",
                    "Illuminance level",
                    Some(120_000),
                    false,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(3)), ("scale", json!(0))],
                ),
            );
            events.insert(
                "motionEvent".to_string(),
                demo_event("Motion event", "main", "centralScene"),
            );
        }
        DemoKind::Meter => {
            properties.insert(
                "power".to_string(),
                demo_property(
                    "Power",
                    "Instantaneous power draw",
                    Some(30_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(2)),
                    ],
                ),
            );
            properties.insert(
                "energy".to_string(),
                demo_property(
                    "Energy",
                    "Accumulated energy",
                    Some(60_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(0)),
                    ],
                ),
            );
            properties.insert(
                "voltage".to_string(),
                demo_property(
                    "Voltage",
                    "Supply voltage",
                    Some(300_000),
                    false,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(4)),
                    ],
                ),
            );
            properties.insert(
                "current".to_string(),
                demo_property(
                    "Current",
                    "Load current",
                    Some(300_000),
                    false,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(5)),
                    ],
                ),
            );
        }
        DemoKind::Remote => {
            properties.insert(
                "battery".to_string(),
                demo_property(
                    "Battery",
                    "Remote battery level",
                    Some(3_600_000),
                    false,
                    "main",
                    "battery",
                    &[],
                ),
            );
            for index in 1..=3 {
                events.insert(
                    format!("scene{index}"),
                    demo_event(&format!("Scene {index}"), "main", "centralScene"),
                );
            }
        }
    }
    let history = properties
        .values()
        .any(|property| property.history)
        .then(demo_history);
    ThingDefinition {
        id,
        title,
        description: kind.description().to_string(),
        location,
        scopes: kind
            .scopes()
            .iter()
            .map(|scope| (*scope).to_string())
            .collect(),
        metadata: ThingMetadata::new(),
        history,
        bindings,
        properties,
        actions,
        events,
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    }
}

fn push_latest(
    values: &mut BTreeMap<(String, String), ThingLatestValue>,
    thing: &str,
    property: &str,
    value: Value,
    time: DateTime<Utc>,
    source: StateSource,
) {
    values.insert(
        (thing.to_string(), property.to_string()),
        ThingLatestValue {
            value,
            time,
            source,
        },
    );
}

fn push_log(
    logs: &mut Vec<ThingLogRecord>,
    thing: &str,
    property: &str,
    value: Value,
    time: DateTime<Utc>,
    source: StateSource,
) {
    logs.push(ThingLogRecord {
        id: Uuid::new_v4(),
        time,
        thing: thing.to_string(),
        property: property.to_string(),
        value,
        source,
        message_id: Some(Uuid::new_v4()),
    });
}

fn seed_demo_thing(
    definition: &ThingDefinition,
    state: ThingState,
    seed: usize,
    now: DateTime<Utc>,
    values: &mut BTreeMap<(String, String), ThingLatestValue>,
    logs: &mut Vec<ThingLogRecord>,
    statuses: &mut BTreeMap<String, DemoThingStatus>,
) {
    let id = &definition.id;
    if state != ThingState::Ready {
        let mut status = DemoThingStatus::overrides(state);
        if state == ThingState::Partial {
            status
                .binding_states
                .insert("backup".to_string(), BindingState::Unresolved);
            if let Some(first) = definition.properties.keys().next() {
                status
                    .property_errors
                    .insert(first.clone(), "timeout waiting for report".to_string());
            }
        } else if state == ThingState::Unavailable
            && let Some(first) = definition.properties.keys().next()
        {
            status
                .property_errors
                .insert(first.clone(), "device did not respond".to_string());
        }
        statuses.insert(id.clone(), status);
    }
    let property_names: Vec<String> = definition.properties.keys().cloned().collect();
    for (index, property_name) in property_names.iter().enumerate() {
        let property = &definition.properties[property_name];
        let include = match state {
            ThingState::Unavailable => index == 0 && seed.is_multiple_of(3),
            ThingState::Partial => (seed + index) % 4 != 3,
            ThingState::Ready => (seed + index) % 7 != 6,
        };
        if include {
            let value = demo_property_value(property, seed + index * 3);
            let time = now - TimeDelta::seconds(((seed * 13 + index * 7) % 3600) as i64 + 5);
            let source = match (seed + index) % 5 {
                0 => StateSource::Unsolicited,
                1 if demo_codec_writable(&property.codec) => StateSource::Optimistic,
                _ => StateSource::Polled,
            };
            push_latest(values, id, property_name, value, time, source);
        }
    }
    if !property_names.is_empty() && seed.is_multiple_of(9) {
        let log_property = property_names
            .iter()
            .find(|name| definition.properties[*name].history)
            .cloned()
            .unwrap_or_else(|| property_names[0].clone());
        let property = &definition.properties[&log_property];
        for index in 0..4 {
            let time = now - TimeDelta::minutes(index as i64 * 7 + 2);
            push_log(
                logs,
                id,
                &log_property,
                demo_property_value(property, seed + index),
                time,
                if index % 2 == 0 {
                    StateSource::Polled
                } else {
                    StateSource::Unsolicited
                },
            );
        }
    }
}

fn demo_things(now: DateTime<Utc>) -> DemoThings {
    let mut things = BTreeMap::new();
    let mut values: BTreeMap<(String, String), ThingLatestValue> = BTreeMap::new();
    let mut logs: Vec<ThingLogRecord> = Vec::new();
    let mut statuses: BTreeMap<String, DemoThingStatus> = BTreeMap::new();

    let hallway = ThingDefinition {
        id: "hallway-dimmer".to_string(),
        title: "Hallway dimmer".to_string(),
        description: "Wall dimmer in the hallway".to_string(),
        location: Some("Hallway".to_string()),
        scopes: vec!["home".to_string(), "lighting".to_string()],
        metadata: ThingMetadata::from([
            ("alexa.name".to_string(), "Hallway dimmer".to_string()),
            ("alexa.name.ru".to_string(), "Диммер в коридоре".to_string()),
            ("yandex.name".to_string(), "Hallway dimmer".to_string()),
        ]),
        history: Some(demo_history()),
        bindings: BTreeMap::from([
            ("main".to_string(), demo_binding("ZW", 3, None)),
            ("meter".to_string(), demo_binding("ZW", 3, Some(2))),
        ]),
        properties: BTreeMap::from([
            (
                "level".to_string(),
                demo_property(
                    "Level",
                    "Dimmer level in percent",
                    Some(30_000),
                    true,
                    "main",
                    "multilevelSwitch",
                    &[],
                ),
            ),
            (
                "switch".to_string(),
                demo_property(
                    "Switch",
                    "On/off state",
                    Some(30_000),
                    false,
                    "main",
                    "onOff",
                    &[],
                ),
            ),
            (
                "power".to_string(),
                demo_property(
                    "Power",
                    "Instantaneous power draw",
                    Some(60_000),
                    true,
                    "meter",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(2)),
                    ],
                ),
            ),
            (
                "energy".to_string(),
                demo_property(
                    "Energy",
                    "Accumulated energy",
                    Some(300_000),
                    true,
                    "meter",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(0)),
                    ],
                ),
            ),
        ]),
        actions: BTreeMap::from([
            (
                "setLevel".to_string(),
                demo_action(
                    "Set level",
                    "Set the dimmer level from 0 to 99 percent",
                    "main",
                    "multilevelSwitchSet",
                ),
            ),
            (
                "toggle".to_string(),
                demo_action(
                    "Toggle",
                    "Toggle the dimmer between its last levels",
                    "main",
                    "multilevelSwitchToggle",
                ),
            ),
        ]),
        events: BTreeMap::from([(
            "scene".to_string(),
            demo_event("Scene activation", "main", "centralScene"),
        )]),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    };
    let office = ThingDefinition {
        id: "office-sensor".to_string(),
        title: "Office sensor".to_string(),
        description: "Temperature and battery sensor in the office".to_string(),
        location: Some("Office".to_string()),
        scopes: vec!["climate".to_string()],
        metadata: ThingMetadata::new(),
        history: Some(demo_history()),
        bindings: BTreeMap::from([("main".to_string(), demo_binding("ZW", 5, None))]),
        properties: BTreeMap::from([
            (
                "temperature".to_string(),
                demo_property(
                    "Temperature",
                    "Ambient air temperature",
                    Some(60_000),
                    true,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(1)), ("scale", json!(0))],
                ),
            ),
            (
                "battery".to_string(),
                demo_property(
                    "Battery",
                    "Battery level",
                    Some(3_600_000),
                    false,
                    "main",
                    "battery",
                    &[],
                ),
            ),
        ]),
        actions: BTreeMap::new(),
        events: BTreeMap::new(),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    };
    let thermostat = ThingDefinition {
        id: "hallway-thermostat".to_string(),
        title: "Hallway thermostat".to_string(),
        description: "Z-Wave thermostat controlling hallway heating".to_string(),
        location: Some("Hallway".to_string()),
        scopes: vec!["climate".to_string()],
        metadata: ThingMetadata::new(),
        history: Some(demo_history()),
        bindings: BTreeMap::from([("main".to_string(), demo_binding("ZW", 7, None))]),
        properties: BTreeMap::from([
            (
                "mode".to_string(),
                demo_property(
                    "Mode",
                    "Thermostat operating mode",
                    Some(60_000),
                    false,
                    "main",
                    "thermostatMode",
                    &[],
                ),
            ),
            (
                "setpoint".to_string(),
                demo_property(
                    "Setpoint",
                    "Heating setpoint temperature",
                    Some(60_000),
                    true,
                    "main",
                    "thermostatSetpoint",
                    &[("setpointType", json!("heating"))],
                ),
            ),
            (
                "temperature".to_string(),
                demo_property(
                    "Temperature",
                    "Measured hallway temperature",
                    Some(60_000),
                    true,
                    "main",
                    "multilevelSensor",
                    &[("sensorType", json!(1)), ("scale", json!(0))],
                ),
            ),
        ]),
        actions: BTreeMap::new(),
        events: BTreeMap::new(),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    };
    let meter = ThingDefinition {
        id: "kitchen-meter".to_string(),
        title: "Kitchen meter".to_string(),
        description: "Z-Wave energy meter for the kitchen circuit".to_string(),
        location: Some("Kitchen".to_string()),
        scopes: vec!["energy".to_string()],
        metadata: ThingMetadata::new(),
        history: Some(demo_history()),
        bindings: BTreeMap::from([("main".to_string(), demo_binding("ZW", 9, None))]),
        properties: BTreeMap::from([
            (
                "power".to_string(),
                demo_property(
                    "Power",
                    "Instantaneous power consumption",
                    Some(30_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(2)),
                    ],
                ),
            ),
            (
                "energy".to_string(),
                demo_property(
                    "Energy",
                    "Accumulated energy",
                    Some(60_000),
                    true,
                    "main",
                    "meter",
                    &[
                        ("type", json!(1)),
                        ("rateType", json!(0)),
                        ("scale", json!(0)),
                    ],
                ),
            ),
        ]),
        actions: BTreeMap::new(),
        events: BTreeMap::new(),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    };
    for definition in [hallway, office, thermostat, meter] {
        things.insert(definition.id.clone(), definition);
    }

    push_latest(
        &mut values,
        "hallway-dimmer",
        "level",
        json!(64),
        now - TimeDelta::seconds(18),
        StateSource::Unsolicited,
    );
    push_latest(
        &mut values,
        "hallway-dimmer",
        "switch",
        json!(true),
        now - TimeDelta::seconds(24),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "hallway-dimmer",
        "power",
        json!(18.4),
        now - TimeDelta::seconds(30),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "hallway-dimmer",
        "energy",
        json!(12.5),
        now - TimeDelta::minutes(3),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "office-sensor",
        "temperature",
        json!(21.5),
        now - TimeDelta::seconds(42),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "office-sensor",
        "battery",
        json!(87),
        now - TimeDelta::minutes(5),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "hallway-thermostat",
        "mode",
        json!("heat"),
        now - TimeDelta::minutes(2),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "hallway-thermostat",
        "setpoint",
        json!(21.5),
        now - TimeDelta::minutes(2),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "hallway-thermostat",
        "temperature",
        json!(20.4),
        now - TimeDelta::seconds(35),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "kitchen-meter",
        "power",
        json!(412),
        now - TimeDelta::seconds(12),
        StateSource::Polled,
    );
    push_latest(
        &mut values,
        "kitchen-meter",
        "energy",
        json!(1234.5),
        now - TimeDelta::minutes(1),
        StateSource::Polled,
    );

    push_log(
        &mut logs,
        "hallway-dimmer",
        "level",
        json!(40),
        now - TimeDelta::minutes(18),
        StateSource::Polled,
    );
    push_log(
        &mut logs,
        "hallway-dimmer",
        "level",
        json!(64),
        now - TimeDelta::seconds(18),
        StateSource::Unsolicited,
    );
    push_log(
        &mut logs,
        "office-sensor",
        "temperature",
        json!(21.0),
        now - TimeDelta::minutes(10),
        StateSource::Polled,
    );
    push_log(
        &mut logs,
        "office-sensor",
        "temperature",
        json!(21.5),
        now - TimeDelta::seconds(42),
        StateSource::Polled,
    );
    push_log(
        &mut logs,
        "hallway-thermostat",
        "setpoint",
        json!(21.0),
        now - TimeDelta::minutes(2),
        StateSource::Polled,
    );
    push_log(
        &mut logs,
        "hallway-thermostat",
        "setpoint",
        json!(21.5),
        now - TimeDelta::minutes(2),
        StateSource::Polled,
    );
    push_log(
        &mut logs,
        "kitchen-meter",
        "power",
        json!(412),
        now - TimeDelta::seconds(12),
        StateSource::Polled,
    );

    let locations = [
        ("living-room", "Living Room"),
        ("bedroom", "Bedroom"),
        ("bathroom", "Bathroom"),
        ("garage", "Garage"),
        ("garden", "Garden"),
        ("basement", "Basement"),
        ("studio", "Studio"),
        ("attic", "Attic"),
        ("laundry", "Laundry"),
    ];
    let mut generated_index = 0usize;
    for (location_slug, location_name) in locations {
        for kind in DemoKind::ALL {
            let id = format!("{location_slug}-{}", kind.slug());
            let title = format!("{location_name} {}", kind.noun());
            let node = 20 + generated_index as u8;
            let state = if generated_index % 17 == 5 {
                ThingState::Unavailable
            } else if generated_index % 11 == 3 {
                ThingState::Partial
            } else {
                ThingState::Ready
            };
            let definition = build_demo_thing(
                id,
                title,
                Some(location_name.to_string()),
                kind,
                node,
                state,
                generated_index,
            );
            seed_demo_thing(
                &definition,
                state,
                generated_index,
                now,
                &mut values,
                &mut logs,
                &mut statuses,
            );
            things.insert(definition.id.clone(), definition);
            generated_index += 1;
        }
    }

    for (index, (id, title, kind, state)) in [
        (
            "portable-dimmer",
            "Portable dimmer",
            DemoKind::Dimmer,
            ThingState::Ready,
        ),
        (
            "portable-sensor",
            "Portable sensor",
            DemoKind::Sensor,
            ThingState::Partial,
        ),
        (
            "portable-plug",
            "Portable plug",
            DemoKind::Plug,
            ThingState::Unavailable,
        ),
        (
            "portable-motion",
            "Portable motion",
            DemoKind::Motion,
            ThingState::Ready,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let seed = 70 + index;
        let node = 100 + index as u8;
        let definition = build_demo_thing(
            id.to_string(),
            title.to_string(),
            None,
            kind,
            node,
            state,
            seed,
        );
        seed_demo_thing(
            &definition,
            state,
            seed,
            now,
            &mut values,
            &mut logs,
            &mut statuses,
        );
        things.insert(definition.id.clone(), definition);
    }

    let mut controller = ThingDefinition {
        id: "basement-controller".to_string(),
        title: "Basement controller".to_string(),
        description:
            "Large demo thing with many properties, actions, and events for scrolling and paging checks"
                .to_string(),
        location: Some("Basement".to_string()),
        scopes: vec![
            "home".to_string(),
            "lighting".to_string(),
            "configuration".to_string(),
        ],
        metadata: ThingMetadata::new(),
        history: Some(demo_history()),
        bindings: BTreeMap::from([
            ("main".to_string(), demo_binding("ZW", 231, None)),
            ("aux".to_string(), demo_binding("ZW-Lab", 231, None)),
        ]),
        properties: BTreeMap::new(),
        actions: BTreeMap::from([
            (
                "setLevel".to_string(),
                demo_action(
                    "Set level",
                    "Set the controller dimmer level",
                    "main",
                    "multilevelSwitchSet",
                ),
            ),
            (
                "toggle".to_string(),
                demo_action(
                    "Toggle",
                    "Toggle the controller output",
                    "main",
                    "multilevelSwitchToggle",
                ),
            ),
        ]),
        events: BTreeMap::new(),
        property_order: Vec::new(),
        action_order: Vec::new(),
        event_order: Vec::new(),
    };
    for index in 0..16u32 {
        controller.properties.insert(
            format!("indicator_{index:02}"),
            demo_property(
                &format!("Indicator {index:02}"),
                "Configurable indicator value",
                Some(if index % 2 == 0 { 30_000 } else { 60_000 }),
                index % 4 == 0,
                "main",
                "indicator",
                &[("indicatorId", json!(index))],
            ),
        );
    }
    for index in 1..=12u32 {
        controller.properties.insert(
            format!("config_{index:02}"),
            demo_property(
                &format!("Config parameter {index:02}"),
                "Z-Wave configuration parameter byte",
                Some(60_000 + u64::from(index) * 1_000),
                index % 5 == 0,
                "main",
                "configuration",
                &[("parameter", json!(index))],
            ),
        );
    }
    for group in 1..=8u32 {
        controller.properties.insert(
            format!("nodes_g{group:02}"),
            demo_property(
                &format!("Association group {group:02} nodes"),
                "Node IDs in the association group",
                None,
                false,
                "main",
                "association",
                &[("group", json!(group))],
            ),
        );
        controller.properties.insert(
            format!("groupName_g{group:02}"),
            demo_property(
                &format!("Association group {group:02} name"),
                "Human-readable association group name",
                Some(3_600_000),
                false,
                "main",
                "associationGroupName",
                &[("group", json!(group))],
            ),
        );
        controller.properties.insert(
            format!("groupCommands_g{group:02}"),
            demo_property(
                &format!("Association group {group:02} commands"),
                "Command classes sent to the group",
                None,
                false,
                "main",
                "associationGroupCommands",
                &[("group", json!(group))],
            ),
        );
    }
    controller.properties.insert(
        "clock".to_string(),
        demo_property("Clock", "Device clock", None, false, "main", "clock", &[]),
    );
    controller.properties.insert(
        "switch".to_string(),
        demo_property(
            "Switch",
            "Controller output state",
            Some(30_000),
            false,
            "main",
            "onOff",
            &[],
        ),
    );
    controller.properties.insert(
        "level".to_string(),
        demo_property(
            "Level",
            "Controller dimmer level",
            Some(30_000),
            true,
            "main",
            "multilevelSwitch",
            &[],
        ),
    );
    controller.properties.insert(
        "temperature".to_string(),
        demo_property(
            "Temperature",
            "Controller temperature",
            Some(60_000),
            true,
            "main",
            "multilevelSensor",
            &[("sensorType", json!(1)), ("scale", json!(0))],
        ),
    );
    controller.properties.insert(
        "power".to_string(),
        demo_property(
            "Power",
            "Controller power draw",
            Some(60_000),
            true,
            "main",
            "meter",
            &[
                ("type", json!(1)),
                ("rateType", json!(0)),
                ("scale", json!(2)),
            ],
        ),
    );
    for index in 1..=8u32 {
        controller.events.insert(
            format!("scene{index}"),
            demo_event(&format!("Scene {index}"), "main", "centralScene"),
        );
    }
    let controller_property_names: Vec<String> = controller.properties.keys().cloned().collect();
    for (index, property_name) in controller_property_names.iter().enumerate() {
        if index % 6 == 5 && property_name != "level" {
            continue;
        }
        let property = &controller.properties[property_name];
        let value = demo_property_value(property, index * 3 + 11);
        let time = now - TimeDelta::seconds(((index * 17) % 4000) as i64 + 3);
        let source = match index % 5 {
            0 => StateSource::Unsolicited,
            1 if demo_codec_writable(&property.codec) => StateSource::Optimistic,
            _ => StateSource::Polled,
        };
        push_latest(
            &mut values,
            "basement-controller",
            property_name,
            value,
            time,
            source,
        );
    }
    let controller_log_properties = [
        "level",
        "power",
        "temperature",
        "indicator_00",
        "indicator_04",
        "config_01",
        "nodes_g01",
        "groupName_g01",
    ];
    for index in 0..90usize {
        let property_name = controller_log_properties[index % controller_log_properties.len()];
        let Some(property) = controller.properties.get(property_name) else {
            continue;
        };
        let source = if index % 3 == 0 {
            StateSource::Optimistic
        } else if index % 4 == 0 {
            StateSource::Unsolicited
        } else {
            StateSource::Polled
        };
        push_log(
            &mut logs,
            "basement-controller",
            property_name,
            demo_property_value(property, index + 5),
            now - TimeDelta::seconds(index as i64 * 41 + 7),
            source,
        );
    }
    let mut controller_status = DemoThingStatus::overrides(ThingState::Partial);
    controller_status
        .binding_states
        .insert("aux".to_string(), BindingState::Unavailable);
    controller_status.property_errors.insert(
        "indicator_03".to_string(),
        "timeout waiting for report".to_string(),
    );
    controller_status.property_errors.insert(
        "groupName_g05".to_string(),
        "unsupported command class".to_string(),
    );
    statuses.insert("basement-controller".to_string(), controller_status);
    things.insert(controller.id.clone(), controller);

    let invalid_things = vec![
        InvalidThingInfo {
            id: "broken-sensor".to_string(),
            valid: false,
            errors: vec![
                "things[72]: property 'reading': unknown Z-Wave codec 'mysterySensor'".to_string(),
            ],
            definition: json!({
                "id": "broken-sensor",
                "title": "Broken sensor",
                "location": "Attic",
                "bindings": {"main": {"network": "ZW", "node": 11}},
                "properties": {
                    "reading": {"binding": "main", "codec": "mysterySensor"}
                }
            }),
        },
        InvalidThingInfo {
            id: "broken-binding".to_string(),
            valid: false,
            errors: vec![
                "things[73]: property 'reading' references unknown binding 'missing'".to_string(),
            ],
            definition: json!({
                "id": "broken-binding",
                "title": "Broken binding",
                "bindings": {"main": {"network": "ZW", "node": 12}},
                "properties": {
                    "reading": {"binding": "missing", "codec": "multilevelSwitch"}
                }
            }),
        },
        InvalidThingInfo {
            id: "broken-params".to_string(),
            valid: false,
            errors: vec![
                "things[74]: property 'power': codec 'meter' params: missing required parameter 'scale'"
                    .to_string(),
            ],
            definition: json!({
                "id": "broken-params",
                "title": "Broken meter params",
                "bindings": {"main": {"network": "ZW", "node": 13}},
                "properties": {
                    "power": {
                        "binding": "main",
                        "codec": "meter",
                        "params": {"type": 1, "rateType": 0}
                    }
                }
            }),
        },
        InvalidThingInfo {
            id: "broken-title".to_string(),
            valid: false,
            errors: vec!["things[75]: title must not be empty".to_string()],
            definition: json!({
                "id": "broken-title",
                "title": "",
                "bindings": {"main": {"network": "ZW", "node": 14}},
                "properties": {
                    "state": {"binding": "main", "codec": "onOff"}
                }
            }),
        },
    ];

    DemoThings {
        things,
        invalid_things,
        values,
        logs,
        statuses,
    }
}

fn invalid_request(text: &str, reason: &str) -> String {
    let value = serde_json::from_str::<Value>(text).ok();
    let id = value
        .as_ref()
        .and_then(|value| value.get("i"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let query = value
        .as_ref()
        .and_then(|value| value.get("q"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if let Some(method) = value
        .as_ref()
        .and_then(|value| value.get("q"))
        .and_then(Value::as_str)
        && method.parse::<Method>().is_err()
    {
        return response_error(
            id,
            &query,
            ApiError::new(
                ErrorCode::UnknownMethod,
                format!("unknown method '{method}'"),
            ),
        );
    }
    response_error(
        id,
        &query,
        ApiError::new(
            ErrorCode::InvalidRequest,
            format!("invalid request: {reason}"),
        ),
    )
}

fn response_error(id: &str, query: &str, error: ApiError) -> String {
    serde_json::to_string(&Response::error(id, query, error)).expect("error response serializes")
}

fn parse<T: serde::de::DeserializeOwned>(params: &Value) -> Result<T, ApiError> {
    serde_json::from_value(params.clone()).map_err(|error| {
        ApiError::new(ErrorCode::InvalidParams, format!("invalid params: {error}"))
    })
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|error| ApiError::new(ErrorCode::InternalError, error.to_string()))
}

fn notification(notification: Notification) -> String {
    serde_json::to_string(&notification).expect("notification serializes")
}

fn new_message(
    time: DateTime<Utc>,
    service: &ServiceRef,
    state: MessageState,
    payload: Vec<u8>,
) -> Message {
    Message {
        id: Uuid::new_v4(),
        time,
        service: service.clone(),
        state,
        payload: Base64Bytes::from(payload),
    }
}

fn zigbee_response(seq: u8, command: u16, params: &[u8]) -> Vec<u8> {
    let mut frame = zigbee::build_request(seq, command, params);
    frame[1] |= 0x80;
    frame
}

fn zigbee_send_unicast(seq: u8, destination: u16, cluster: u16, zcl: &[u8]) -> Vec<u8> {
    let mut params = vec![
        0x00, // direct
        destination as u8,
        (destination >> 8) as u8,
        0x04,
        0x01, // Home Automation profile
        cluster as u8,
        (cluster >> 8) as u8,
        0x01, // source endpoint
        0x01, // destination endpoint
        0x00,
        0x00, // APS options
        0x00,
        0x00, // group ID
        0x01, // APS sequence
        0x01, // message tag
        zcl.len() as u8,
    ];
    params.extend_from_slice(zcl);
    zigbee::build_request(seq, zigbee::EZSP_SEND_UNICAST, &params)
}

fn zigbee_incoming(seq: u8, sender: u16, cluster: u16, zcl: &[u8]) -> Vec<u8> {
    let mut params = vec![
        0x00, // unicast
        0x04,
        0x01, // Home Automation profile
        cluster as u8,
        (cluster >> 8) as u8,
        0x01, // source endpoint
        0x01, // destination endpoint
        0x00,
        0x00, // APS options
        0x00,
        0x00, // group ID
        0x01, // APS sequence
        0xff, // LQI
        0xce, // RSSI
        sender as u8,
        (sender >> 8) as u8,
        0x00, // binding index
        0x00, // address index
        zcl.len() as u8,
    ];
    params.extend_from_slice(zcl);
    zigbee_response(seq, zigbee::EZSP_INCOMING_MESSAGE_HANDLER, &params)
}

fn traffic_payload(index: usize) -> Vec<u8> {
    match index % 5 {
        0 => frame_request(&[0x04, 0x00, 0x04, 0x03, 0x20, 0x01, 0x45]),
        1 => frame_request(&[0x04, 0x00, 0x02, 0x03, 0x25, 0x03, 0xff]),
        2 => frame_request(&[0x04, 0x00, 0x07, 0x04, 0x26, 0x03, 0x48, 0x05]),
        3 => frame_request(&[
            0x04, 0x00, 0x06, 0x08, 0x32, 0x02, 0x01, 0x00, 0x00, 0x00, 0x30, 0x39,
        ]),
        _ => frame_response(&DEMO_GET_VERSION),
    }
}

fn utf16le_payload(text: &str) -> Vec<u8> {
    let mut payload = vec![0xff, 0xfe];
    payload.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    payload
}

fn utf16be_payload(text: &str) -> Vec<u8> {
    let mut payload = vec![0xfe, 0xff];
    payload.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    payload
}

fn large_http_request_payload(size: usize) -> Vec<u8> {
    large_http_payload(
        size,
        "POST /api/v1/telemetry HTTP/1.1\r\nHost: api.example.test\r\nContent-Type: application/json\r\nX-Demo-Message: large-http-request\r\n\r\n",
    )
}

fn large_http_response_payload(size: usize) -> Vec<u8> {
    large_http_payload(
        size,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Demo-Message: large-http-response\r\n\r\n",
    )
}

/// Builds a JSON-shaped HTTP body of exactly `size` bytes so the demo can
/// exercise large raw payloads without any protocol-specific parser.
fn large_http_payload(size: usize, header: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(size);
    payload.extend_from_slice(header.as_bytes());
    payload.extend_from_slice(b"{\"demo\":\"large-http\",\"padding\":\"");
    let suffix = b"\"}";
    let body_len = size.saturating_sub(payload.len() + suffix.len());
    let pattern = b"0123456789abcdef";
    payload.extend(pattern.iter().copied().cycle().take(body_len));
    payload.extend_from_slice(suffix);
    payload.truncate(size);
    payload
}

fn discovery_entries(protocol: catalog::ProtocolId) -> Vec<DiscoveryEntry> {
    if protocol == catalog::PROTOCOL_ZIGBEE {
        return vec![
            DiscoveryEntry {
                entry: "COM4".to_string(),
                available: false,
                description: None,
                error: Some("no EZSP version response".to_string()),
            },
            DiscoveryEntry {
                entry: "COM5".to_string(),
                available: false,
                description: None,
                error: Some("port is already in use by ZB".to_string()),
            },
            DiscoveryEntry {
                entry: "COM8".to_string(),
                available: true,
                description: Some(
                    "Nortec HUSBZB-1 ZigBee Hub [EZSP v4 · stack 0x5410]".to_string(),
                ),
                error: None,
            },
        ];
    }
    if protocol == catalog::PROTOCOL_HTTP {
        vec![
            DiscoveryEntry {
                entry: "api.example.test:443".to_string(),
                available: true,
                description: Some("Demo HTTP endpoint".to_string()),
                error: None,
            },
            DiscoveryEntry {
                entry: "localhost:8080".to_string(),
                available: true,
                description: Some("Local HTTP endpoint".to_string()),
                error: None,
            },
            DiscoveryEntry {
                entry: "blocked.example.test:80".to_string(),
                available: false,
                description: None,
                error: Some("connection refused".to_string()),
            },
        ]
    } else {
        vec![
            DiscoveryEntry {
                entry: "COM3".to_string(),
                available: false,
                description: None,
                error: Some("access denied".to_string()),
            },
            DiscoveryEntry {
                entry: "COM4".to_string(),
                available: false,
                description: None,
                error: Some("port is already in use by ZW".to_string()),
            },
            DiscoveryEntry {
                entry: "COM7".to_string(),
                available: false,
                description: None,
                error: Some("port is already in use by ZW-Lab".to_string()),
            },
            DiscoveryEntry {
                entry: "COM6".to_string(),
                available: true,
                description: Some("USB serial controller".to_string()),
                error: None,
            },
        ]
    }
}

fn task_uses_schedule(task: &TaskDefinition, schedule_id: &str) -> bool {
    task.triggers.iter().any(|trigger| {
        matches!(
            trigger,
            TaskTrigger::Schedule(trigger) if trigger.schedule == schedule_id
        )
    })
}

fn validate_demo_config(config: &Config) -> Result<(), ApiError> {
    let mut errors = Vec::new();
    if config.working_dir.as_os_str().is_empty() {
        errors.push("workingDir must not be empty".to_string());
    }
    if config.log.dir.as_os_str().is_empty() {
        errors.push("log.dir must not be empty".to_string());
    }
    if config.log.file.trim().is_empty() {
        errors.push("log.file must not be empty".to_string());
    }
    if config.http_server.bind.trim().is_empty() {
        errors.push("httpServer.bind must not be empty".to_string());
    }
    if config.http_server.port == 0 {
        errors.push("httpServer.port must be greater than 0".to_string());
    }
    if config.history.messages.dir.as_os_str().is_empty() {
        errors.push("history.messages.dir must not be empty".to_string());
    }
    if config.history.tasks.dir.as_os_str().is_empty() {
        errors.push("history.tasks.dir must not be empty".to_string());
    }
    if config.history.states.dir.as_os_str().is_empty() {
        errors.push("history.states.dir must not be empty".to_string());
    }
    if config.state_engine.min_poll_interval.as_std().is_zero() {
        errors.push("stateEngine.minPollInterval must be greater than 0".to_string());
    }
    if config.state_engine.response_timeout.as_std().is_zero() {
        errors.push("stateEngine.responseTimeout must be greater than 0".to_string());
    }
    if config.files.states.as_os_str().is_empty() {
        errors.push("files.states must not be empty".to_string());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::new(ErrorCode::ConfigInvalid, errors.join("; "))
            .with_details(json!({ "errors": errors })))
    }
}

fn demo_catalog(params: &ProtocolsCatalogParams) -> ProtocolsCatalogResult {
    let all_transports = [catalog::TRANSPORT_SERIAL, catalog::TRANSPORT_TCP];
    let requested_transports: Vec<_> = if params.transports.is_empty() {
        all_transports.to_vec()
    } else {
        params.transports.clone()
    };
    let transports: Vec<CatalogTransport> = requested_transports
        .into_iter()
        .map(|id| {
            let known = matches!(id, catalog::TRANSPORT_SERIAL | catalog::TRANSPORT_TCP);
            CatalogTransport {
                id,
                valid: (!known).then_some(false),
                name: catalog::transport_name(id).map(str::to_string),
                description: known.then(|| match id {
                    catalog::TRANSPORT_TCP => "TCP stream transport".to_string(),
                    _ => "Serial port transport".to_string(),
                }),
            }
        })
        .collect();

    let all_protocols = [
        catalog::PROTOCOL_ZWAVE,
        catalog::PROTOCOL_ZIGBEE,
        catalog::PROTOCOL_HTTP,
    ];
    let requested_protocols: Vec<_> = if params.protocols.is_empty() {
        all_protocols.to_vec()
    } else {
        params.protocols.clone()
    };
    let protocols = requested_protocols
        .into_iter()
        .map(|id| {
            let known = catalog::protocol_name(id).is_some();
            let transports = if !known {
                Vec::new()
            } else if id == catalog::PROTOCOL_HTTP {
                vec![CatalogProtocolTransport {
                    id: catalog::TRANSPORT_TCP,
                    valid: None,
                    name: catalog::transport_name(catalog::TRANSPORT_TCP).map(str::to_string),
                    description: None,
                    params: tcp_params(),
                }]
            } else {
                vec![CatalogProtocolTransport {
                    id: catalog::TRANSPORT_SERIAL,
                    valid: None,
                    name: catalog::transport_name(catalog::TRANSPORT_SERIAL).map(str::to_string),
                    description: None,
                    params: catalog::serial_protocol_params(id).unwrap_or_default(),
                }]
            };
            CatalogProtocol {
                id,
                valid: (!known).then_some(false),
                name: catalog::protocol_name(id).map(str::to_string),
                description: known.then(|| match id {
                    catalog::PROTOCOL_ZWAVE => "Raw Z-Wave serial frame relay".to_string(),
                    catalog::PROTOCOL_ZIGBEE => "Ember EZSP serial frame relay".to_string(),
                    _ => "Raw HTTP request/response byte relay".to_string(),
                }),
                transports,
            }
        })
        .collect();
    ProtocolsCatalogResult {
        transports,
        protocols,
    }
}

fn tcp_params() -> Vec<ParamDef> {
    vec![
        ParamDef::with_default(
            "connectTimeout",
            ParamType::Duration,
            json!("10 s"),
            "Connection timeout",
        ),
        ParamDef::with_default(
            "readTimeout",
            ParamType::Duration,
            json!("30 s"),
            "Read timeout",
        ),
    ]
}

fn service_definition(service: &ServiceInfo) -> hodeco_contract::api::models::ServiceDefinition {
    hodeco_contract::api::models::ServiceDefinition {
        alias: service.alias.clone(),
        protocol: service.protocol,
        transport: service.transport,
        entry: service.entry.clone(),
        params: service.params.clone(),
    }
}

fn resolve_service_key(
    reference: &ServiceRef,
    known: &[ServiceInfo],
) -> Option<hodeco_contract::domain::ServiceKey> {
    match reference {
        ServiceRef::Alias { alias } => known
            .iter()
            .find(|service| service.alias.as_deref() == Some(alias.as_str()))
            .map(|service| hodeco_contract::domain::ServiceKey {
                protocol: service.protocol,
                transport: service.transport,
                entry: service.entry.clone(),
            }),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => Some(hodeco_contract::domain::ServiceKey {
            protocol: *protocol,
            transport: *transport,
            entry: entry.clone(),
        }),
    }
}

fn run_tables(runs: Vec<RunSummary>) -> (Vec<TaskRow>, Vec<TriggerRow>, Vec<RunRow>) {
    let mut tasks: Vec<TaskRow> = Vec::new();
    let mut triggers: Vec<TriggerRow> = Vec::new();
    let mut rows = Vec::new();
    for run in runs {
        let task_index = tasks
            .iter()
            .position(|task| task.id == run.task_id)
            .unwrap_or_else(|| {
                tasks.push(TaskRow {
                    id: run.task_id.clone(),
                    valid: None,
                });
                tasks.len() - 1
            });
        let trigger_index = triggers
            .iter()
            .position(|trigger| trigger.id == run.trigger.id && trigger.kind == run.trigger.kind)
            .unwrap_or_else(|| {
                triggers.push(TriggerRow {
                    trigger: triggers.len(),
                    id: run.trigger.id.clone(),
                    kind: run.trigger.kind,
                });
                triggers.len() - 1
            });
        rows.push(RunRow {
            id: run.id,
            time: run.time,
            started_at: run.started_at,
            finished_at: run.finished_at,
            delayed_until: run.delayed_until,
            task: task_index,
            trigger: trigger_index,
            outcome: run.outcome,
            action_count: run.action_count,
            next_count: run.next_count,
            error: run.error,
        });
    }
    for (index, trigger) in triggers.iter_mut().enumerate() {
        trigger.trigger = index;
    }
    (tasks, triggers, rows)
}

fn demo_state_log_row(record: StateRecord, probes: &[ProbeRow]) -> Option<StateLogRow> {
    let probe = probes.iter().position(|probe| {
        probe.target_id == record.target_id && probe.probe_id == record.probe_id
    })?;
    Some(StateLogRow {
        id: record.id,
        time: record.time,
        probe,
        device: record.device,
        source: record.source,
        message_id: record.message_id,
        payload: record.payload,
    })
}

fn demo_api_task_run(run: &TaskRun) -> ApiTaskRun {
    ApiTaskRun {
        id: run.summary.id,
        task_id: run.summary.task_id.clone(),
        time: run.summary.time,
        started_at: run.summary.started_at,
        delayed_until: run.summary.delayed_until,
        finished_at: run.summary.finished_at,
        trigger: run.trigger.clone(),
        outcome: run.summary.outcome,
        chain: run.chain.clone(),
        actions: run
            .actions
            .iter()
            .map(|action| hodeco_contract::api::models::RunAction {
                id: action.id.clone(),
                started_at: action.started_at,
                finished_at: action.finished_at,
                status: action.status,
                command: action.command.clone(),
                message: action.message.as_ref().map(|message| {
                    hodeco_contract::api::models::RunMessageAction {
                        service: message.service.clone(),
                        payload: message.payload.clone(),
                        message_id: message.message_id,
                        ttl: message.ttl.map(|ttl| ttl.as_std().as_millis() as u64),
                    }
                }),
                delay: action.delay.as_ref().map(|delay| {
                    hodeco_contract::api::models::RunDelayAction {
                        duration: delay.duration.as_std().as_millis() as u64,
                        jitter: delay
                            .jitter
                            .map(|jitter| jitter.as_std().as_millis() as u64),
                    }
                }),
                task_enabled: action.task_enabled.clone(),
                thing_write: action.thing_write.clone(),
                thing_invoke: action.thing_invoke.clone(),
                error: action.error.clone(),
            })
            .collect(),
        selector: run.selector.clone(),
        next_tasks: run.next_tasks.clone(),
        skipped_next: run.skipped_next.clone(),
        error: run.error.clone(),
    }
}

fn task_run_finished_notification(summary: &RunSummary) -> TaskRunFinishedNotification {
    TaskRunFinishedNotification {
        id: summary.id,
        task_id: summary.task_id.clone(),
        time: summary.time,
        started_at: summary.started_at,
        finished_at: summary.finished_at,
        delayed_until: summary.delayed_until,
        trigger: summary.trigger.clone(),
        outcome: summary.outcome,
        action_count: summary.action_count,
        next_count: summary.next_count,
        error: summary.error.clone(),
    }
}

fn message_rows(
    messages: Vec<Message>,
    known: &[ServiceInfo],
) -> (Vec<hodeco_contract::domain::ServiceKey>, Vec<MessageRow>) {
    let mut services: Vec<hodeco_contract::domain::ServiceKey> = Vec::new();
    let mut rows = Vec::new();
    for message in messages {
        let Some(key) = resolve_service_key(&message.service, known) else {
            continue;
        };
        let service = services
            .iter()
            .position(|candidate| *candidate == key)
            .unwrap_or_else(|| {
                services.push(key);
                services.len() - 1
            });
        rows.push(MessageRow {
            id: message.id,
            time: message.time,
            service,
            state: message.state,
            payload: message.payload,
        });
    }
    (services, rows)
}

fn same_key(service: &ServiceInfo, reference: &ServiceRef) -> bool {
    matches!(
        reference,
        ServiceRef::Key {
            protocol,
            transport,
            entry
        } if service.protocol == *protocol
            && service.transport == *transport
            && service.entry == *entry
    )
}

fn matches_ref(service: &ServiceInfo, reference: &ServiceRef) -> bool {
    match reference {
        ServiceRef::Alias { alias } => service.alias.as_deref() == Some(alias.as_str()),
        ServiceRef::Key { .. } => same_key(service, reference),
    }
}

fn matches_message_ref(message: &Message, reference: &ServiceRef) -> bool {
    match (&message.service, reference) {
        (ServiceRef::Alias { alias }, ServiceRef::Alias { alias: other }) => alias == other,
        (
            ServiceRef::Key {
                protocol,
                transport,
                entry,
            },
            ServiceRef::Key {
                protocol: other_protocol,
                transport: other_transport,
                entry: other_entry,
            },
        ) => protocol == other_protocol && transport == other_transport && entry == other_entry,
        _ => false,
    }
}

/// Builds a deterministic demo label set with one of each `extra` label and
/// `prefix-NN` labels in the inclusive range.
fn demo_labels(prefix: &str, first: usize, last: usize, extra: &[&str]) -> Vec<String> {
    let mut labels: Vec<String> = extra.iter().map(|label| (*label).to_string()).collect();
    labels.extend((first..=last).map(|index| format!("{prefix}-{index:02}")));
    labels
}

#[derive(Clone, Copy)]
struct DemoConfigParam {
    name: &'static str,
    size: u8,
    format: u8,
    read_only: bool,
    min: i64,
    max: i64,
    default: i64,
}

struct DemoNodeFixture {
    basic: u8,
    generic: u8,
    specific: u8,
    classes: Vec<u8>,
    groups: BTreeMap<u8, &'static str>,
    parameters: BTreeMap<u16, DemoConfigParam>,
}

fn demo_codec_class(codec: &str) -> Option<u8> {
    Some(match codec {
        "onOff" => 0x25,
        "multilevelSwitch" | "multilevelSwitchSet" | "multilevelSwitchToggle" => 0x26,
        "binarySensor" => 0x30,
        "multilevelSensor" => 0x31,
        "meter" => 0x32,
        "thermostatMode" => 0x40,
        "thermostatOperatingState" => 0x42,
        "thermostatSetpoint" => 0x43,
        "thermostatFanMode" => 0x44,
        "thermostatFanState" => 0x45,
        "associationGroupName" | "associationGroupCommands" => 0x59,
        "centralScene" => 0x5B,
        "configuration" => 0x70,
        "battery" => 0x80,
        "clock" => 0x81,
        "association" => 0x85,
        "indicator" => 0x87,
        _ => return None,
    })
}

fn demo_node_fixture(node: u8, things: &BTreeMap<String, ThingDefinition>) -> DemoNodeFixture {
    let mut classes = vec![0x20u8];
    for definition in things.values() {
        if !definition
            .bindings
            .values()
            .any(|binding| binding.node == Some(node))
        {
            continue;
        }
        for property in definition.properties.values() {
            if let Some(class) = demo_codec_class(&property.codec)
                && !classes.contains(&class)
            {
                classes.push(class);
            }
        }
        for action in definition.actions.values() {
            if let Some(class) = demo_codec_class(&action.codec)
                && !classes.contains(&class)
            {
                classes.push(class);
            }
        }
        for event in definition.events.values() {
            if let Some(class) = demo_codec_class(&event.codec)
                && !classes.contains(&class)
            {
                classes.push(class);
            }
        }
    }
    if node == 3 {
        for class in [0x59, 0x70, 0x85] {
            if !classes.contains(&class) {
                classes.push(class);
            }
        }
    }
    if classes.len() == 1 {
        for class in [0x25, 0x26, 0x5B] {
            if !classes.contains(&class) {
                classes.push(class);
            }
        }
    }
    let mut groups = BTreeMap::new();
    let mut parameters = BTreeMap::new();
    if node == 3 {
        groups.insert(1, "Lifeline");
        groups.insert(2, "Scene controls");
        parameters.insert(
            1,
            DemoConfigParam {
                name: "Dimming speed",
                size: 1,
                format: 1,
                read_only: false,
                min: 0,
                max: 127,
                default: 3,
            },
        );
        parameters.insert(
            2,
            DemoConfigParam {
                name: "Minimum level",
                size: 1,
                format: 1,
                read_only: false,
                min: 1,
                max: 99,
                default: 1,
            },
        );
        parameters.insert(
            3,
            DemoConfigParam {
                name: "LED indicator",
                size: 1,
                format: 2,
                read_only: false,
                min: 0,
                max: 2,
                default: 1,
            },
        );
    }
    DemoNodeFixture {
        basic: 0x04,
        generic: 0x11,
        specific: 0x06,
        classes,
        groups,
        parameters,
    }
}

fn demo_command_handler_frame(source: u8, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(&[0x04, 0x00, source, data.len() as u8]);
    body.extend_from_slice(data);
    frame_request(&body)
}

fn push_demo_int(data: &mut Vec<u8>, value: i64, size: u8) {
    match size {
        1 => data.push(value as u8),
        2 => data.extend_from_slice(&(value as i16).to_be_bytes()),
        _ => data.extend_from_slice(&(value as i32).to_be_bytes()),
    }
}

fn demo_node_response(
    payload: &[u8],
    things: &BTreeMap<String, ThingDefinition>,
) -> Option<Vec<u8>> {
    if let Some(node) = hodeco_zwave::node_info::parse_request_node_info_node(payload) {
        let fixture = demo_node_fixture(node, things);
        let mut nif = vec![fixture.basic, fixture.generic, fixture.specific];
        nif.extend_from_slice(&fixture.classes);
        let mut body = vec![0x49, 0x84, node, nif.len() as u8];
        body.extend_from_slice(&nif);
        return Some(frame_request(&body));
    }
    let (nodes, command) = hodeco_zwave::outgoing_command(payload)?;
    let node = *nodes.first()?;
    let fixture = demo_node_fixture(node, things);
    let data = match (command.command_class, command.command) {
        (0x85, 0x05) => vec![0x85, 0x06, fixture.groups.len() as u8],
        (0x59, 0x01) => {
            let group = *command.params.first()?;
            let name = fixture.groups.get(&group).copied().unwrap_or("");
            let mut data = vec![0x59, 0x02, group, name.len() as u8];
            data.extend_from_slice(name.as_bytes());
            data
        }
        (0x70, 0x0E) => {
            if command.params.len() < 2 {
                return None;
            }
            let parameter = u16::from_be_bytes([command.params[0], command.params[1]]);
            let meta = fixture.parameters.get(&parameter)?;
            let next = fixture
                .parameters
                .range((parameter + 1)..)
                .next()
                .map(|(next, _)| *next)
                .unwrap_or(0);
            let mut data = vec![0x70, 0x0F];
            data.extend_from_slice(&parameter.to_be_bytes());
            data.push(
                (meta.size & 0x07)
                    | ((meta.format & 0x07) << 3)
                    | if meta.read_only { 0x40 } else { 0 },
            );
            for value in [meta.min, meta.max, meta.default] {
                push_demo_int(&mut data, value, meta.size);
            }
            data.extend_from_slice(&next.to_be_bytes());
            data.push(0);
            data
        }
        (0x70, 0x0A) => {
            if command.params.len() < 2 {
                return None;
            }
            let parameter = u16::from_be_bytes([command.params[0], command.params[1]]);
            let meta = fixture.parameters.get(&parameter)?;
            let mut data = vec![0x70, 0x0B];
            data.extend_from_slice(&parameter.to_be_bytes());
            data.push(0);
            data.extend_from_slice(meta.name.as_bytes());
            data
        }
        _ => return None,
    };
    Some(demo_command_handler_frame(node, &data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, method: &str, params: Value) -> String {
        json!({"i": id, "q": method, "p": params}).to_string()
    }

    fn parse_response(text: &str) -> Value {
        serde_json::from_str(text).expect("response is JSON")
    }

    #[test]
    fn demo_exposes_one_hundred_distinct_labels() {
        let demo = DemoServer::new();
        let labels: std::collections::HashSet<&str> = demo
            .tasks
            .iter()
            .flat_map(|info| info.task.labels.iter().map(String::as_str))
            .collect();
        assert_eq!(labels.len(), 100);
        for info in &demo.tasks {
            hodeco_contract::domain::validate_task_labels(&info.task.labels).unwrap();
            assert!(
                info.task.labels.len() <= hodeco_contract::domain::MAX_TASK_LABELS,
                "{} has too many labels",
                info.task.id
            );
        }
    }

    #[test]
    fn lists_fixture_services_and_messages() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request("1", "services.list", json!({})));
        assert_eq!(responses.len(), 1);
        let response = parse_response(&responses[0]);
        assert_eq!(response["i"], "1");
        assert_eq!(response["p"]["services"].as_array().unwrap().len(), 5);

        let responses = server.handle(&request("2", "messages.list", json!({"limit": 5})));
        let response = parse_response(&responses[0]);
        assert_eq!(response["p"]["messages"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn cancelling_a_demo_run_removes_it_without_history() {
        let mut server = DemoServer::new();
        let run_id = server
            .tasks
            .iter()
            .find(|info| info.task.id == "porch-motion")
            .and_then(|info| info.running_run_id)
            .expect("fixture running run");
        let history_before = server.runs.len();

        let responses = server.handle(&request(
            "1",
            "tasks.cancelRun",
            json!({"taskId": "porch-motion", "runId": run_id}),
        ));
        let response = parse_response(&responses[0]);
        assert!(response.get("e").is_none(), "{response}");
        let task = server
            .tasks
            .iter()
            .find(|info| info.task.id == "porch-motion")
            .expect("motion task");
        assert!(!task.running);
        assert_eq!(task.running_run_id, None);
        assert_eq!(server.runs.len(), history_before);

        let response = parse_response(
            &server.handle(&request(
                "2",
                "tasks.history",
                json!({"taskIds": ["porch-motion"]}),
            ))[0],
        );
        let runs = response["p"]["runs"].as_array().unwrap();
        assert!(
            runs.iter().all(
                |run| run["i"] != serde_json::json!(run_id) && run["o"] != serde_json::json!(2)
            )
        );
    }

    #[test]
    fn run_feed_pages_like_messages_list() {
        let mut server = DemoServer::new();
        let response =
            parse_response(&server.handle(&request("1", "tasks.runFeed", json!({"limit": 1})))[0]);
        let runs = response["p"]["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        let next = response["p"]["next"].clone();
        assert!(next.is_object(), "{response}");
        let response = parse_response(
            &server.handle(&request(
                "2",
                "tasks.runFeed",
                json!({
                    "from": next["from"],
                    "until": next["until"],
                    "limit": 1
                }),
            ))[0],
        );
        assert!(
            response["p"]["runs"]
                .as_array()
                .is_some_and(|runs| !runs.is_empty()),
            "{response}"
        );
    }

    #[test]
    fn schedule_preview_uses_the_draft_schedule() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request(
            "1",
            "schedules.preview",
            json!({
                "schedule": {
                    "id": "third-saturday",
                    "name": "Third Saturday",
                    "timezone": "UTC",
                    "at": "12:00",
                    "days": ["3sat"]
                },
                "limit": 3
            }),
        ));
        let response = parse_response(&responses[0]);
        let occurrences = response["p"]["occurrences"].as_array().unwrap();
        assert_eq!(occurrences.len(), 3);
        for occurrence in occurrences {
            let local = occurrence["local"].as_str().unwrap();
            assert!(local.ends_with("12:00:00 UTC"), "{local}");
        }
    }

    #[test]
    fn demo_exposes_a_non_zwave_protocol_with_large_messages() {
        let server = DemoServer::new();
        assert!(server.services.iter().any(|service| {
            service.protocol == catalog::PROTOCOL_HTTP
                && service.transport == catalog::TRANSPORT_TCP
        }));
        let catalog = demo_catalog(&ProtocolsCatalogParams::default());
        assert!(
            catalog
                .protocols
                .iter()
                .any(|protocol| protocol.id == catalog::PROTOCOL_HTTP)
        );
        assert!(
            catalog
                .transports
                .iter()
                .any(|transport| transport.id == catalog::TRANSPORT_TCP)
        );

        let http_messages: Vec<_> = server
            .messages
            .iter()
            .filter(|message| {
                matches!(
                    &message.service,
                    ServiceRef::Alias { alias } if alias == "HTTP"
                )
            })
            .collect();
        assert_eq!(http_messages.len(), 6);
        assert_eq!(
            http_messages
                .iter()
                .filter(|message| message.payload.as_slice().len() >= 100_000)
                .count(),
            2
        );
        assert!(http_messages.iter().any(|message| {
            String::from_utf8_lossy(message.payload.as_slice()).contains("こんにちは")
        }));
        assert!(http_messages.iter().any(|message| {
            String::from_utf8_lossy(message.payload.as_slice()).contains("Привет")
        }));
    }

    #[test]
    fn discovery_runs_and_finishes() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request(
            "1",
            "discovery.start",
            json!({"protocol": 1, "transport": 1}),
        ));
        assert_eq!(responses.len(), 2);
        assert!(responses[1].contains("events.discoveryStarted"));

        let output = server.tick();
        assert!(
            output
                .iter()
                .any(|event| event.contains("events.discoveryFinished"))
        );

        let responses = server.handle(&request("2", "discovery.get", json!({})));
        let response = parse_response(&responses[0]);
        assert_eq!(response["p"]["state"], 1);
        assert_eq!(response["p"]["entries"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn zigbee_discovery_returns_ezsp_entries() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request(
            "1",
            "discovery.start",
            json!({"protocol": 2, "transport": 1}),
        ));
        assert!(parse_response(&responses[0]).get("e").is_none());
        server.tick();
        let discovery = server.discovery.as_ref().expect("discovery exists");
        assert_eq!(discovery.protocol, catalog::PROTOCOL_ZIGBEE);
        assert!(discovery.entries.iter().any(|entry| {
            entry.entry == "COM8"
                && entry.available
                && entry
                    .description
                    .as_deref()
                    .is_some_and(|description| description.contains("EZSP v4"))
        }));
        assert!(discovery.entries.iter().any(|entry| {
            entry.entry == "COM5"
                && !entry.available
                && entry
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("already in use"))
        }));
    }

    #[test]
    fn discovery_entry_can_be_added_to_demo_services() {
        let mut server = DemoServer::new();
        server.handle(&request(
            "1",
            "discovery.start",
            json!({"protocol": 2, "transport": 1}),
        ));
        server.tick();
        let discovery = server.discovery.as_ref().expect("discovery exists");
        let entry = discovery
            .entries
            .iter()
            .find(|entry| entry.available)
            .map(|entry| entry.entry.clone())
            .expect("available discovery entry");
        let services_before = server.services.len();

        let response = parse_response(
            &server.handle(&request(
                "2",
                "services.add",
                json!({
                    "alias": "ZB2",
                    "protocol": 2,
                    "transport": 1,
                    "entry": entry,
                }),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(server.services.len(), services_before + 1);
        assert!(
            server
                .services
                .iter()
                .any(|service| service.alias.as_deref() == Some("ZB2"))
        );
    }

    #[test]
    fn http_discovery_returns_http_entries() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request(
            "1",
            "discovery.start",
            json!({"protocol": 3, "transport": 2}),
        ));
        assert_eq!(responses.len(), 2);
        assert!(responses[1].contains("events.discoveryStarted"));

        server.tick();
        let discovery = server.discovery.as_ref().expect("discovery exists");
        assert_eq!(discovery.protocol, catalog::PROTOCOL_HTTP);
        assert!(
            discovery
                .entries
                .iter()
                .any(|entry| entry.entry == "localhost:8080")
        );
    }

    #[test]
    fn send_creates_and_promotes_an_outgoing_message() {
        let mut server = DemoServer::new();
        server.handle(&request(
            "1",
            "events.subscribe",
            json!({"topics": ["messages", "discovery", "services"]}),
        ));
        let responses = server.handle(&request(
            "2",
            "services.send",
            json!({"service": {"alias": "ZW"}, "payload": "AQID"}),
        ));
        assert!(responses[0].contains("\"p\""));
        assert!(responses[1].contains("events.messageNew"));

        let output = server.tick();
        assert!(
            output
                .iter()
                .any(|event| event.contains("events.messageStateChanged"))
        );
    }

    #[test]
    fn rejects_unknown_methods_and_services() {
        let mut server = DemoServer::new();
        let response = parse_response(&server.handle("{\"i\":\"1\",\"q\":\"nope\"}")[0]);
        assert_eq!(response["e"]["c"], 2);

        let response = parse_response(
            &server.handle(&request(
                "2",
                "services.status",
                json!({"service": {"alias": "missing"}}),
            ))[0],
        );
        assert_eq!(response["e"]["c"], 10);
    }

    #[test]
    fn filters_messages_by_payload_expression_and_ids() {
        let mut server = DemoServer::new();
        let payload = frame_request(&[0x04, 0x00, 0x04, 0x03, 0x20, 0x01, 0x2d]);
        let encoded = Base64Bytes::from(payload).to_string();
        let response = parse_response(
            &server.handle(&request(
                "1",
                "messages.list",
                json!({
                    "payload": {"offset": 0, "bytes": encoded},
                    "states": [0],
                    "order": 1
                }),
            ))[0],
        );
        let messages = response["p"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["s"], serde_json::json!(0));
        let id = messages[0]["i"].as_str().unwrap().to_string();

        let response = parse_response(
            &server.handle(&request(
                "2",
                "messages.list",
                json!({"ids": [id, "00000000-0000-0000-0000-000000000000"]}),
            ))[0],
        );
        assert_eq!(response["p"]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(
            response["p"]["total"],
            serde_json::json!(server.messages.len()),
            "ids must not narrow the reported total"
        );
        assert!(response["p"]["storeTotal"].as_u64().unwrap() >= 1);

        let response =
            parse_response(&server.handle(&request("3", "messages.find", json!({"id": id})))[0]);
        assert_eq!(response["p"]["message"]["i"], id);
        assert_eq!(
            response["p"]["total"],
            serde_json::json!(server.messages.len() - 1),
            "exact-ID find excludes the located message from total"
        );
    }

    #[test]
    fn state_records_link_to_the_log_and_messages() {
        let mut server = DemoServer::new();
        let record = server
            .state_records
            .iter()
            .find(|record| record.device == "5" && record.source == StateSource::Optimistic)
            .expect("linked optimistic record");
        let record_id = record.id;
        let message_id = record.message_id.expect("demo record has a linked message");

        let latest = parse_response(
            &server.handle(&request(
                "1",
                "states.latest",
                json!({"stateIds": ["dashboard"]}),
            ))[0],
        );
        let point = latest["p"]["points"]
            .as_array()
            .unwrap()
            .iter()
            .find(|point| point["device"] == "5")
            .expect("latest point for node 5");
        assert_eq!(point["id"], record_id.to_string());
        assert_eq!(point["messageId"], message_id.to_string());

        let found = parse_response(
            &server.handle(&request(
                "2",
                "states.findRecord",
                json!({"id": record_id, "stateId": "dashboard", "order": 0}),
            ))[0],
        );
        assert_eq!(found["p"]["record"]["i"], record_id.to_string());
        assert_eq!(found["p"]["record"]["m"], message_id.to_string());
        assert_eq!(found["p"]["index"], 0);
        assert_eq!(found["p"]["total"], 3);

        let message = parse_response(
            &server.handle(&request("3", "messages.get", json!({"id": message_id})))[0],
        );
        assert_eq!(message["p"]["i"], message_id.to_string());
    }

    #[test]
    fn updates_config_and_service_parameters() {
        let mut server = DemoServer::new();
        let mut config = server.config();
        config.http_server.port = 9000;
        let response = parse_response(
            &server.handle(&request("1", "config.update", json!({"config": config})))[0],
        );
        assert!(response.get("e").is_none());
        assert_eq!(response["p"]["restartRequired"], json!(["httpServer"]));
        assert_eq!(server.config().http_server.port, 9000);

        let response = parse_response(
            &server.handle(&request(
                "2",
                "services.params",
                json!({"service": {"alias": "HTTP"}, "params": {"readTimeout": "45 s"}}),
            ))[0],
        );
        assert!(response.get("e").is_none());
        let service = server
            .services
            .iter()
            .find(|service| service.alias.as_deref() == Some("HTTP"))
            .expect("HTTP service");
        assert_eq!(service.params["readTimeout"], "45 s");

        let response = parse_response(
            &server.handle(&request(
                "3",
                "protocols.catalog",
                json!({"protocols": [3], "transports": [2]}),
            ))[0],
        );
        let protocol = response["p"]["protocols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|protocol| protocol["id"] == 3)
            .expect("HTTP protocol");
        assert!(
            protocol["transports"][0]["params"]
                .as_array()
                .unwrap()
                .iter()
                .any(|definition| definition["name"] == "readTimeout")
        );
    }

    #[test]
    fn demo_catalog_payloads_match_contract_types() {
        use hodeco_contract::api::payloads::{ProtocolsCatalogResult, ServicesListResult};

        let mut server = DemoServer::new();
        let response =
            parse_response(&server.handle(&request("1", "protocols.catalog", json!({})))[0]);
        serde_json::from_value::<ProtocolsCatalogResult>(response["p"].clone())
            .unwrap_or_else(|error| panic!("protocols.catalog result does not match: {error}"));
        let response = parse_response(&server.handle(&request("2", "services.list", json!({})))[0]);
        serde_json::from_value::<ServicesListResult>(response["p"].clone())
            .unwrap_or_else(|error| panic!("services.list result does not match: {error}"));
    }

    #[test]
    fn zigbee_protocol_and_fixtures_are_exposed() {
        let mut server = DemoServer::new();
        let response = parse_response(
            &server.handle(&request(
                "1",
                "protocols.catalog",
                json!({"protocols": [2], "transports": [1]}),
            ))[0],
        );
        let protocol = response["p"]["protocols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|protocol| protocol["id"] == 2)
            .expect("zigbee protocol");
        let params = protocol["transports"][0]["params"].as_array().unwrap();
        assert!(
            params
                .iter()
                .any(|param| { param["name"] == "baudRate" && param["default"] == json!(57_600) })
        );
        assert!(
            params.iter().any(|param| {
                param["name"] == "flowControl" && param["default"] == json!("none")
            })
        );
        assert!(params.iter().any(|param| param["name"] == "ashAckTimeout"));

        let response = parse_response(&server.handle(&request("2", "services.list", json!({})))[0]);
        let services = response["p"]["services"].as_array().unwrap();
        let zigbee = services
            .iter()
            .find(|service| service["alias"] == "ZB")
            .expect("zigbee fixture");
        assert_eq!(zigbee["protocol"], 2);
        let status = parse_response(
            &server.handle(&request(
                "3",
                "services.status",
                json!({"service": {"alias": "ZB"}}),
            ))[0],
        );
        assert_eq!(status["p"]["detail"], "EZSP v4 · stack 0x5410");
    }

    #[test]
    fn zigbee_command_fixtures_decode() {
        let server = DemoServer::new();
        let zigbee = ServiceRef::Alias {
            alias: "ZB".to_string(),
        };
        let decoded: Vec<String> = server
            .messages
            .iter()
            .filter(|message| message.service == zigbee)
            .map(|message| zigbee::decode(message.payload.as_slice()).summary)
            .collect();

        assert!(
            decoded
                .iter()
                .any(|summary| summary.contains("permitJoining"))
        );
        assert!(decoded.iter().any(|summary| summary.contains("level 100")));
        assert!(
            decoded
                .iter()
                .any(|summary| summary.contains("Color Control"))
        );
        assert!(
            decoded
                .iter()
                .any(|summary| summary.contains("Temperature Measurement"))
        );
    }

    #[test]
    fn config_update_does_not_touch_services() {
        let mut server = DemoServer::new();
        let mut config = server.config();
        config.log.file = "updated.log".to_string();

        let response = parse_response(
            &server.handle(&request("1", "config.update", json!({"config": config})))[0],
        );
        assert!(response.get("e").is_none());
        assert_eq!(response["p"]["restartRequired"], json!(["log"]));
        assert_eq!(server.services.len(), 5);
    }

    #[test]
    fn subscribing_things_emits_demo_thing_events() {
        let mut server = DemoServer::new();
        let responses = server.handle(&request(
            "1",
            "events.subscribe",
            json!({"topics": ["things"]}),
        ));
        assert_eq!(responses.len(), 4, "{responses:?}");
        assert!(
            responses
                .iter()
                .any(|text| text.contains("events.thingEvent")),
            "{responses:?}"
        );
        assert!(
            responses
                .iter()
                .any(|text| text.contains("events.thingPropertyChanged")),
            "{responses:?}"
        );
        assert!(
            responses
                .iter()
                .any(|text| text.contains("events.thingStatusChanged")),
            "{responses:?}"
        );
        let ticked = server.tick();
        assert!(
            ticked.iter().any(|text| text.contains("events.thingEvent")
                || text.contains("events.thingPropertyChanged")
                || text.contains("events.thingStatusChanged")),
            "{ticked:?}"
        );
    }

    #[test]
    fn demo_things_work_end_to_end() {
        let mut server = DemoServer::new();

        let response =
            parse_response(&server.handle(&request("1", "things.catalog", json!({})))[0]);
        assert!(response.get("e").is_none(), "{response}");
        let protocols = response["p"]["protocols"].as_array().unwrap();
        assert!(protocols.iter().any(|protocol| protocol["protocol"] == 1));
        assert!(
            protocols
                .iter()
                .find(|protocol| protocol["protocol"] == 1)
                .unwrap()["codecs"]
                .as_array()
                .is_some_and(|codecs| !codecs.is_empty())
        );

        let response = parse_response(&server.handle(&request("2", "things.list", json!({})))[0]);
        let things = response["p"]["things"].as_array().unwrap();
        assert_eq!(things.len(), 76, "{response}");
        assert_eq!(
            things
                .iter()
                .filter(|thing| thing["valid"] == false)
                .count(),
            4
        );
        assert!(things.iter().any(|thing| thing["id"] == "hallway-dimmer"
            && thing["location"] == "Hallway"
            && thing["properties"] == json!(["energy", "level", "power", "switch"])));
        assert!(things.iter().any(|thing| thing["id"] == "office-sensor"
            && thing["properties"] == json!(["battery", "temperature"])));
        assert!(
            things
                .iter()
                .any(|thing| thing["id"] == "hallway-thermostat"
                    && thing["properties"] == json!(["mode", "setpoint", "temperature"]))
        );
        assert!(things.iter().any(|thing| thing["id"] == "kitchen-meter"
            && thing["properties"] == json!(["energy", "power"])));
        assert!(
            things
                .iter()
                .any(|thing| thing["id"] == "basement-controller"
                    && thing["title"] == "Basement controller")
        );
        assert!(
            things
                .iter()
                .any(|thing| thing["id"] == "broken-sensor" && thing["valid"] == false)
        );

        let response = parse_response(
            &server.handle(&request("3", "things.get", json!({"id": "hallway-dimmer"})))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(response["p"]["title"], "Hallway dimmer");
        let level = &response["p"]["properties"]["level"];
        assert_eq!(level["codec"], "multilevelSwitch");
        assert_eq!(level["poll"], 30_000);
        assert_eq!(level["schema"]["unit"], "percent");
        assert_eq!(level["schema"]["maximum"], 99.0);
        let set_level = &response["p"]["actions"]["setLevel"];
        assert_eq!(set_level["input"]["type"], "integer");
        assert_eq!(set_level["input"]["unit"], "percent");
        assert_eq!(set_level["input"]["minimum"], 0.0);
        assert_eq!(set_level["input"]["maximum"], 99.0);
        assert!(response["p"]["actions"]["toggle"].get("input").is_none());

        let response = parse_response(&server.handle(&request("4", "things.status", json!({})))[0]);
        let status_things = response["p"]["things"].as_array().unwrap();
        let hallway = status_things
            .iter()
            .find(|thing| thing["id"] == "hallway-dimmer")
            .expect("hallway status");
        assert_eq!(hallway["state"], 0);
        assert_eq!(hallway["bindings"][0]["network"], "ZW");
        assert_eq!(hallway["bindings"][0]["state"], 0);
        let level_status = hallway["properties"]
            .as_array()
            .unwrap()
            .iter()
            .find(|property| property["name"] == "level")
            .expect("level property status");
        assert_eq!(level_status["poll"], 30_000);
        let basement = status_things
            .iter()
            .find(|thing| thing["id"] == "basement-controller")
            .expect("basement controller status");
        assert_eq!(basement["state"], 1);
        assert_eq!(basement["properties"].as_array().unwrap().len(), 57);
        assert!(
            basement["properties"]
                .as_array()
                .unwrap()
                .iter()
                .any(|property| property["lastError"].is_string())
        );
        let unavailable = status_things
            .iter()
            .find(|thing| thing["id"] == "portable-plug")
            .expect("unavailable status");
        assert_eq!(unavailable["state"], 2);

        let response = parse_response(
            &server.handle(&request(
                "5",
                "things.latest",
                json!({"thingIds": ["hallway-dimmer", "office-sensor"]}),
            ))[0],
        );
        let latest = response["p"]["things"].as_array().unwrap();
        let hallway = latest
            .iter()
            .find(|row| row["id"] == "hallway-dimmer")
            .unwrap();
        assert_eq!(hallway["properties"]["level"]["value"], 64);
        let office = latest
            .iter()
            .find(|row| row["id"] == "office-sensor")
            .unwrap();
        assert_eq!(office["properties"]["temperature"]["value"], 21.5);

        let response = parse_response(
            &server.handle(&request(
                "6",
                "things.log",
                json!({"id": "hallway-dimmer", "order": 0}),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(response["p"]["total"], 2);
        assert_eq!(response["p"]["records"][0]["property"], "level");

        let responses = server.handle(&request(
            "7",
            "things.write",
            json!({"id": "hallway-dimmer", "property": "level", "value": 25}),
        ));
        assert!(
            responses
                .iter()
                .any(|text| text.contains("events.thingPropertyChanged")),
            "{responses:?}"
        );
        let response = parse_response(&responses[0]);
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(response["p"]["value"], 25);
        let latest = server
            .thing_values
            .get(&("hallway-dimmer".to_string(), "level".to_string()))
            .unwrap();
        assert_eq!(latest.value, json!(25));

        let response = parse_response(
            &server.handle(&request(
                "8",
                "things.poll",
                json!({"id": "hallway-dimmer", "properties": ["level"]}),
            ))[0],
        );
        assert_eq!(response["p"]["rows"][0]["queued"], true);
        assert_eq!(response["p"]["rows"][0]["property"], "level");

        let response = parse_response(
            &server.handle(&request(
                "9",
                "things.invoke",
                json!({"id": "hallway-dimmer", "action": "toggle"}),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(response["p"]["action"], "toggle");

        let response = parse_response(
            &server.handle(&request(
                "9a",
                "things.invoke",
                json!({"id": "hallway-dimmer", "action": "setLevel", "input": 42}),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert_eq!(response["p"]["action"], "setLevel");
        let response = parse_response(
            &server.handle(&request(
                "9b",
                "things.invoke",
                json!({"id": "hallway-dimmer", "action": "setLevel"}),
            ))[0],
        );
        assert_eq!(response["e"]["c"], 3, "{response}");
        let response = parse_response(
            &server.handle(&request(
                "9c",
                "things.invoke",
                json!({"id": "hallway-dimmer", "action": "setLevel", "input": 100}),
            ))[0],
        );
        assert_eq!(response["e"]["c"], 3, "{response}");

        let response = parse_response(
            &server.handle(&request(
                "10",
                "things.write",
                json!({"id": "office-sensor", "property": "temperature", "value": 22}),
            ))[0],
        );
        assert_eq!(response["e"]["c"], 38, "{response}");
        assert!(
            response["e"]["m"]
                .as_str()
                .unwrap()
                .contains("not writable")
        );

        let response = parse_response(
            &server.handle(&request("11", "things.get", json!({"id": "missing"})))[0],
        );
        assert_eq!(response["e"]["c"], 36, "{response}");

        let definition = json!({
            "id": "new-thing",
            "title": "New thing",
            "bindings": {"main": {"network": "ZW", "node": 9}},
            "properties": {
                "state": {"binding": "main", "codec": "onOff", "title": "State"}
            }
        });
        let response =
            parse_response(&server.handle(&request("12", "things.add", definition.clone()))[0]);
        assert!(response.get("e").is_none(), "{response}");
        let response = parse_response(
            &server.handle(&request(
                "13",
                "things.write",
                json!({"id": "new-thing", "property": "state", "value": true}),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");

        let mut updated = definition;
        updated["title"] = json!("Renamed thing");
        let response = parse_response(&server.handle(&request("14", "things.update", updated))[0]);
        assert!(response.get("e").is_none(), "{response}");
        let response = parse_response(
            &server.handle(&request("15", "things.get", json!({"id": "new-thing"})))[0],
        );
        assert_eq!(response["p"]["title"], "Renamed thing");

        let response = parse_response(
            &server.handle(&request(
                "16",
                "things.purgeLog",
                json!({"id": "new-thing"}),
            ))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        assert!(
            server
                .thing_logs
                .iter()
                .all(|record| record.thing != "new-thing")
        );

        let response = parse_response(
            &server.handle(&request("17", "things.remove", json!({"id": "new-thing"})))[0],
        );
        assert!(response.get("e").is_none(), "{response}");
        let response = parse_response(
            &server.handle(&request("18", "things.get", json!({"id": "new-thing"})))[0],
        );
        assert_eq!(response["e"]["c"], 36, "{response}");
    }

    #[test]
    fn demo_things_fixtures_cover_large_catalog_and_statuses() {
        let server = DemoServer::new();
        assert!(server.things.len() >= 70);
        assert_eq!(server.invalid_things.len(), 4);
        assert!(server.things.values().any(|thing| thing.location.is_none()));
        let locations: std::collections::BTreeSet<&str> = server
            .things
            .values()
            .filter_map(|thing| thing.location.as_deref())
            .collect();
        assert!(locations.len() >= 10, "{locations:?}");
        let controller = &server.things["basement-controller"];
        assert!(controller.properties.len() >= 50);
        assert_eq!(controller.actions.len(), 2);
        assert_eq!(controller.events.len(), 8);
        assert!(
            server
                .thing_values
                .keys()
                .filter(|(thing, _)| thing == "basement-controller")
                .count()
                < controller.properties.len(),
            "some controller properties intentionally have no latest value"
        );
        assert!(
            server
                .thing_logs
                .iter()
                .filter(|record| record.thing == "basement-controller")
                .count()
                >= 80
        );
        assert!(
            server
                .thing_statuses
                .values()
                .any(|status| status.state == ThingState::Partial)
        );
        assert!(
            server
                .thing_statuses
                .values()
                .any(|status| status.state == ThingState::Unavailable)
        );
    }
}
