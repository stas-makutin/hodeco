//! State collector definitions, records, and runtime status DTOs.
//!
//! The same types are used by `states.yaml`, the JSON-RPC API, the UI, and the
//! state history codec. The log stores raw payload bytes; parsing is left to
//! clients and to display-only codecs.

use crate::domain::ServiceRef;
use crate::utils::{Base64Bytes, HumanDuration, Size};
use chrono::{DateTime, Utc};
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

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct StateProbe {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<StateRequest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<StateResponse>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<StateUpdate>,
}

/// A request sent by the collector. `updates` uses the same shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StateRequest {
    #[serde(rename = "zwave")]
    ZWave(StateZWaveCommand),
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StateResponse {
    #[serde(rename = "zwave")]
    ZWave(StateZWaveResponse),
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
#[serde(rename_all = "camelCase")]
pub enum StateSource {
    Polled,
    Unsolicited,
    Optimistic,
}

impl StateSource {
    pub const ALL: [Self; 3] = [Self::Polled, Self::Unsolicited, Self::Optimistic];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Polled => "Polled",
            Self::Unsolicited => "Unsolicited",
            Self::Optimistic => "Optimistic",
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::Polled => 0,
            Self::Unsolicited => 1,
            Self::Optimistic => 2,
        }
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
    pub rows: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateDetail {
    pub state: StateInfo,
    pub points: Vec<StatePointInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StatePointInfo {
    pub target_id: String,
    pub probe_id: String,
    pub device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_polled: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll: Option<DateTime<Utc>>,
    pub in_flight: bool,
    pub timeout_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_poll_reason: Option<StatePollReason>,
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
    pub age_seconds: u64,
    pub interval_seconds: u64,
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
        assert_eq!(json["type"], "zwave");
        assert_eq!(json["params"], "/w==");
        assert_eq!(json["mask"], "/w==");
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
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            source: StateSource::Optimistic,
            message_id: None,
            payload: Base64Bytes::from(vec![1, 2, 3]),
        };
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["source"], "optimistic");
        assert_eq!(value["payload"], "AQID");
        assert_eq!(
            StateSource::from_code(StateSource::Unsolicited.code()),
            Some(StateSource::Unsolicited)
        );
    }
}
