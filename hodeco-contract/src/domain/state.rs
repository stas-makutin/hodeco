//! State collector definitions, records, and runtime status DTOs.
//!
//! The same types are used by `states.yaml`, the JSON API, the UI, and the
//! state history codec. The log stores raw payload bytes; parsing is left to
//! clients and to display-only codecs.

use crate::domain::ServiceRef;
use crate::utils::{Base64Bytes, HumanDuration, Size, default_true, is_false, is_true};
use chrono::{DateTime, Utc};
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_STATE_HISTORY_SIZE: u64 = 10 * 1024 * 1024;
pub const DEFAULT_STATE_HISTORY_ROWS: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateHistoryConfig {
    pub max_size: Size,
    pub max_rows: u32,
}

impl Default for StateHistoryConfig {
    fn default() -> Self {
        Self {
            max_size: Size::from_bytes(DEFAULT_STATE_HISTORY_SIZE),
            max_rows: DEFAULT_STATE_HISTORY_ROWS,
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
    pub history: StateHistoryConfig,
    pub targets: Vec<StateTarget>,
}

impl Default for StateDefinition {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            enabled: true,
            history: StateHistoryConfig::default(),
            targets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateTarget {
    pub id: String,
    pub name: String,
    #[serde(serialize_with = "crate::domain::service::serialize_service_ref")]
    pub service: ServiceRef,
    /// Protocol-native addresses. Z-Wave uses decimal node IDs.
    pub addresses: Vec<String>,
    /// Required when any probe has a request. Ignored for listen-only targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<HumanDuration>,
    /// Treat a matching optimistic update as an expected response for poll
    /// ordering and completion.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprioritize_on_update: bool,
    #[serde(default)]
    pub probes: Vec<StateProbe>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateProbe {
    pub id: String,
    pub name: String,
    /// Whether records for this probe are appended to the collector log.
    /// Defaults to true for backward compatibility with existing states.yaml.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub history: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<StateRequest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<StateResponse>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<StateUpdate>,
}

impl Default for StateProbe {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            history: true,
            request: None,
            responses: Vec::new(),
            updates: Vec::new(),
        }
    }
}

/// A request sent by the collector. `updates` uses the same shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StateRequest {
    ZWave(StateZWaveCommand),
}

impl<'de> Deserialize<'de> for StateRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        strip_legacy_state_tag::<D::Error>(&mut value, "zwave", "state request")?;
        serde_json::from_value(value)
            .map(Self::ZWave)
            .map_err(de::Error::custom)
    }
}

pub type StateUpdate = StateRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateZWaveCommand {
    /// Absent means the direct/root endpoint. Present means Multi Channel
    /// Command Encapsulation to that destination endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<u8>,
    pub command_class: u8,
    pub command: u8,
    #[serde(default, skip_serializing_if = "Base64Bytes::is_empty")]
    pub params: Base64Bytes,
    /// Update-only byte mask for `params`. A bit set in the mask compares the
    /// corresponding bit; zero bits are ignored. Empty means compare the whole
    /// `params` prefix.
    #[serde(default, skip_serializing_if = "Base64Bytes::is_empty")]
    pub mask: Base64Bytes,
}

/// An expected incoming response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StateResponse {
    ZWave(StateZWaveResponse),
}

impl<'de> Deserialize<'de> for StateResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        strip_legacy_state_tag::<D::Error>(&mut value, "zwave", "state response")?;
        serde_json::from_value(value)
            .map(Self::ZWave)
            .map_err(de::Error::custom)
    }
}

/// Accepts the legacy 0.6 `type: zwave` tag while current releases serialize
/// the untagged shape.
fn strip_legacy_state_tag<E>(
    value: &mut serde_json::Value,
    expected: &str,
    what: &str,
) -> Result<(), E>
where
    E: de::Error,
{
    let object = value
        .as_object_mut()
        .ok_or_else(|| E::custom(format!("{what} must be an object")))?;
    let Some(tag) = object.remove("type") else {
        return Ok(());
    };
    match tag.as_str() {
        Some(tag) if tag == expected => Ok(()),
        Some(tag) => Err(E::custom(format!("unknown {what} type '{tag}'"))),
        None => Err(E::custom(format!("{what} type must be a string"))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateZWaveResponse {
    /// Absent means direct/root. Present matches the Multi Channel source
    /// endpoint of an encapsulated report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<u8>,
    pub command_class: u8,
    pub command: u8,
    /// Optional prefix match immediately after the command byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Base64Bytes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum StateSource {
    Polled = 0,
    Unsolicited = 1,
    Optimistic = 2,
}

impl StateSource {
    pub const ALL: [Self; 3] = [Self::Polled, Self::Unsolicited, Self::Optimistic];

    #[cfg(feature = "ui")]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Polled => "Polled",
            Self::Unsolicited => "Unsolicited",
            Self::Optimistic => "Optimistic",
        }
    }

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Polled),
            1 => Some(Self::Unsolicited),
            2 => Some(Self::Optimistic),
            _ => None,
        }
    }
}

impl From<StateSource> for u8 {
    fn from(source: StateSource) -> Self {
        source as Self
    }
}

impl TryFrom<u8> for StateSource {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_code(value).ok_or_else(|| format!("invalid state source code {value}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatePollReason {
    Scheduled,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateRecord {
    pub id: Uuid,
    pub time: DateTime<Utc>,
    pub state_id: String,
    pub target_id: String,
    pub probe_id: String,
    pub device: String,
    pub service: ServiceRef,
    pub source: StateSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    pub payload: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateInfo {
    pub state: StateDefinition,
    pub point_count: u32,
    pub error_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateLatestPoint {
    pub state_id: String,
    pub target_id: String,
    pub probe_id: String,
    pub device: String,
    pub service: ServiceRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<StateRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn state() -> StateDefinition {
        StateDefinition {
            id: "dashboards".to_string(),
            name: "Dashboard states".to_string(),
            targets: vec![StateTarget {
                id: "switches".to_string(),
                name: "Switches".to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                addresses: vec!["5".to_string()],
                interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
                deprioritize_on_update: false,
                probes: vec![StateProbe {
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
                }],
            }],
            ..StateDefinition::default()
        }
    }

    #[test]
    fn serializes_state_catalog() {
        let yaml = serde_yaml_ng::to_string(&state()).unwrap();
        assert!(yaml.contains("commandClass: 37"));
        assert!(yaml.contains("interval: 15s") || yaml.contains("interval: 15 s"));
        let parsed: StateDefinition = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed, state());
    }

    #[test]
    fn serializes_catalog_service_keys_with_names() {
        let mut state = state();
        state.targets[0].service = ServiceRef::Key {
            protocol: crate::catalog::PROTOCOL_ZWAVE,
            transport: crate::catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        let yaml = serde_yaml_ng::to_string(&state).unwrap();
        assert!(yaml.contains("protocol: zwave"), "{yaml}");
        assert!(yaml.contains("transport: serial"), "{yaml}");
        assert!(!yaml.contains("protocol: 1"), "{yaml}");
        let parsed: StateDefinition = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed, state);
    }

    #[test]
    fn deprioritize_on_update_is_optional_and_round_trips() {
        let mut state = state();
        assert!(!state.targets[0].deprioritize_on_update);
        let yaml = serde_yaml_ng::to_string(&state).unwrap();
        assert!(!yaml.contains("deprioritizeOnUpdate"));

        state.targets[0].deprioritize_on_update = true;
        let yaml = serde_yaml_ng::to_string(&state).unwrap();
        assert!(yaml.contains("deprioritizeOnUpdate: true"));
        let parsed: StateDefinition = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed, state);
    }

    #[test]
    fn serializes_update_params_and_mask() {
        let update = StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x20,
            command: 0x01,
            params: Base64Bytes::from(vec![0xff]),
            mask: Base64Bytes::from(vec![0xff]),
        });
        let json = serde_json::to_value(&update).unwrap();
        assert!(json.get("type").is_none());
        assert_eq!(json["commandClass"], 0x20);
        assert_eq!(json["params"], "/w==");
        assert_eq!(json["mask"], "/w==");
    }

    #[test]
    fn accepts_the_legacy_zwave_type_tag() {
        let request: StateRequest =
            serde_yaml_ng::from_str("type: zwave\ncommandClass: 37\ncommand: 2\n").unwrap();
        let StateRequest::ZWave(request) = request;
        assert_eq!(request.command_class, 0x25);
        assert_eq!(request.command, 0x02);

        let response: StateResponse =
            serde_json::from_str(r#"{"type":"zwave","commandClass":37,"command":3}"#).unwrap();
        let StateResponse::ZWave(response) = response;
        assert_eq!(response.command_class, 0x25);
        assert_eq!(response.command, 0x03);

        assert!(
            serde_yaml_ng::from_str::<StateRequest>("type: zigbee\ncommandClass: 37\ncommand: 2\n")
                .is_err()
        );
    }

    #[test]
    fn serializes_records_and_sources() {
        let record = StateRecord {
            id: Uuid::nil(),
            time: DateTime::parse_from_rfc3339("2026-12-05T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            state_id: "dashboards".to_string(),
            target_id: "switches".to_string(),
            probe_id: "switch".to_string(),
            device: "5".to_string(),
            service: ServiceRef::Key {
                protocol: crate::catalog::PROTOCOL_ZWAVE,
                transport: crate::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
            },
            source: StateSource::Optimistic,
            message_id: None,
            payload: Base64Bytes::from(vec![1, 2, 3]),
        };
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["source"], 2);
        assert_eq!(value["payload"], "AQID");
        assert_eq!(
            StateSource::from_code(StateSource::Unsolicited.code()),
            Some(StateSource::Unsolicited)
        );
    }
}
