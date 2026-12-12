use crate::catalog::{ProtocolId, TransportId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum DiscoveryState {
    Running = 0,
    Finished = 1,
    Cancelled = 2,
    Failed = 3,
}

impl From<DiscoveryState> for u8 {
    fn from(state: DiscoveryState) -> Self {
        state as Self
    }
}

impl TryFrom<u8> for DiscoveryState {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Running),
            1 => Ok(Self::Finished),
            2 => Ok(Self::Cancelled),
            3 => Ok(Self::Failed),
            other => Err(format!("invalid discovery state code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DiscoveryEntry {
    pub entry: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DiscoveryInfo {
    pub id: Uuid,
    #[serde(deserialize_with = "crate::catalog::deserialize_protocol")]
    pub protocol: ProtocolId,
    #[serde(deserialize_with = "crate::catalog::deserialize_transport")]
    pub transport: TransportId,
    pub state: DiscoveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<DiscoveryEntry>,
}
