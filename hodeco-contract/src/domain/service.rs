use crate::catalog::{ProtocolId, TransportId};
use serde::de::{self, Deserializer, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(untagged)]
pub enum ServiceRef {
    Alias {
        alias: String,
    },
    Key {
        #[serde(deserialize_with = "crate::catalog::deserialize_protocol")]
        protocol: ProtocolId,
        #[serde(deserialize_with = "crate::catalog::deserialize_transport")]
        transport: TransportId,
        entry: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IdValue {
    Name(String),
    Number(u16),
}

impl<'de> Deserialize<'de> for IdValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ValueVisitor;

        impl Visitor<'_> for ValueVisitor {
            type Value = IdValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an ID number or name")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                u16::try_from(value)
                    .map(IdValue::Number)
                    .map_err(|_| E::custom(format!("invalid component ID {value}")))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                u16::try_from(value)
                    .map(IdValue::Number)
                    .map_err(|_| E::custom(format!("invalid component ID {value}")))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(IdValue::Name(value.to_string()))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

fn protocol_id(value: IdValue) -> Result<ProtocolId, String> {
    match value {
        IdValue::Name(name) => {
            crate::catalog::protocol_id(&name).ok_or_else(|| format!("unknown protocol '{name}'"))
        }
        IdValue::Number(id) => {
            if crate::catalog::protocol_name(id).is_some() {
                Ok(id)
            } else {
                Err(format!("unknown protocol ID {id}"))
            }
        }
    }
}

fn transport_id(value: IdValue) -> Result<TransportId, String> {
    match value {
        IdValue::Name(name) => {
            crate::catalog::transport_id(&name).ok_or_else(|| format!("unknown transport '{name}'"))
        }
        IdValue::Number(id) => {
            if crate::catalog::transport_name(id).is_some() {
                Ok(id)
            } else {
                Err(format!("unknown transport ID {id}"))
            }
        }
    }
}

impl<'de> Deserialize<'de> for ServiceRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Repr {
            alias: Option<String>,
            protocol: Option<IdValue>,
            transport: Option<IdValue>,
            entry: Option<String>,
        }

        let repr = Repr::deserialize(deserializer)?;
        match (repr.alias, repr.protocol, repr.transport, repr.entry) {
            (Some(alias), None, None, None) if !alias.is_empty() => Ok(Self::Alias { alias }),
            (None, Some(protocol), Some(transport), Some(entry)) if !entry.is_empty() => {
                Ok(Self::Key {
                    protocol: protocol_id(protocol).map_err(de::Error::custom)?,
                    transport: transport_id(transport).map_err(de::Error::custom)?,
                    entry,
                })
            }
            _ => Err(de::Error::custom(
                "service reference must contain either 'alias' or 'protocol', 'transport', and 'entry'",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceKey {
    #[serde(deserialize_with = "crate::catalog::deserialize_protocol")]
    pub protocol: ProtocolId,
    #[serde(deserialize_with = "crate::catalog::deserialize_transport")]
    pub transport: TransportId,
    pub entry: String,
}

impl From<ServiceKey> for ServiceRef {
    fn from(key: ServiceKey) -> Self {
        Self::Key {
            protocol: key.protocol,
            transport: key.transport,
            entry: key.entry,
        }
    }
}

impl From<&ServiceKey> for ServiceRef {
    fn from(key: &ServiceKey) -> Self {
        Self::Key {
            protocol: key.protocol,
            transport: key.transport,
            entry: key.entry.clone(),
        }
    }
}

/// Serializes one service reference with protocol and transport names.
///
/// Catalog YAML keeps the 0.6.x readable form even though the API and history
/// use numeric keys. Unknown IDs fall back to their numeric value.
pub fn serialize_service_ref<S>(reference: &ServiceRef, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match reference {
        ServiceRef::Alias { alias } => {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry("alias", alias)?;
            map.end()
        }
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => {
            let mut map = serializer.serialize_map(Some(3))?;
            map.serialize_entry(
                "protocol",
                &crate::catalog::ComponentName(*protocol, crate::catalog::ComponentKind::Protocol),
            )?;
            map.serialize_entry(
                "transport",
                &crate::catalog::ComponentName(
                    *transport,
                    crate::catalog::ComponentKind::Transport,
                ),
            )?;
            map.serialize_entry("entry", entry)?;
            map.end()
        }
    }
}

/// Serializes a list of service references with protocol and transport names.
pub fn serialize_service_refs<S>(
    references: &[ServiceRef],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_seq(references.iter().map(ConfigServiceRef))
}

struct ConfigServiceRef<'a>(&'a ServiceRef);

impl Serialize for ConfigServiceRef<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serialize_service_ref(self.0, serializer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum ServiceState {
    Stopped = 0,
    Starting = 1,
    Running = 2,
    Error = 3,
}

impl From<ServiceState> for u8 {
    fn from(state: ServiceState) -> Self {
        state as Self
    }
}

impl TryFrom<u8> for ServiceState {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, String> {
        match value {
            0 => Ok(Self::Stopped),
            1 => Ok(Self::Starting),
            2 => Ok(Self::Running),
            3 => Ok(Self::Error),
            other => Err(format!("invalid service state code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceStatus {
    pub state: ServiceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional protocol-specific detail, e.g. `EZSP v4 · stack 0x5410`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(deserialize_with = "crate::catalog::deserialize_protocol")]
    pub protocol: ProtocolId,
    #[serde(deserialize_with = "crate::catalog::deserialize_transport")]
    pub transport: TransportId,
    pub entry: String,
    pub status: ServiceStatus,
    /// Explicit overrides only. Missing values inherit protocol/transport
    /// defaults resolved by the backend.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
}
