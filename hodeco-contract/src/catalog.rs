//! Static protocol and transport metadata shared by the gateway and the UI.
//!
//! The gateway is the source of truth for runtime behavior; this module keeps
//! the supported protocol, transport, and service parameter definitions in one
//! place so the gateway and UI use the same catalog data. The optional `demo`
//! feature adds fixture-only HTTP/TCP entries enabled only by the UI workspace.

use crate::domain::{ParamDef, ParamType, ProtocolInfo, TransportInfo};
use serde::de::{self, Visitor};
use serde_json::{Value, json};
use std::fmt;

pub type ProtocolId = u16;
pub type TransportId = u16;

pub const PROTOCOL_ZWAVE: ProtocolId = 1;
pub const PROTOCOL_ZIGBEE: ProtocolId = 2;
pub const TRANSPORT_SERIAL: TransportId = 1;

pub const PROTOCOL_ZWAVE_NAME: &str = "zwave";
pub const PROTOCOL_ZIGBEE_NAME: &str = "zigbee";
pub const TRANSPORT_SERIAL_NAME: &str = "serial";
/// Demo-only HTTP protocol ID, compiled only with the `demo` feature.
#[cfg(feature = "demo")]
pub const PROTOCOL_HTTP: ProtocolId = 3;
/// Demo-only TCP transport ID, compiled only with the `demo` feature.
#[cfg(feature = "demo")]
pub const TRANSPORT_TCP: TransportId = 2;
#[cfg(feature = "demo")]
pub const PROTOCOL_HTTP_NAME: &str = "http";
#[cfg(feature = "demo")]
pub const TRANSPORT_TCP_NAME: &str = "tcp";

pub fn protocol_name(id: ProtocolId) -> Option<&'static str> {
    match id {
        PROTOCOL_ZWAVE => Some(PROTOCOL_ZWAVE_NAME),
        PROTOCOL_ZIGBEE => Some(PROTOCOL_ZIGBEE_NAME),
        #[cfg(feature = "demo")]
        PROTOCOL_HTTP => Some(PROTOCOL_HTTP_NAME),
        _ => None,
    }
}

pub fn protocol_id(name: &str) -> Option<ProtocolId> {
    match name {
        PROTOCOL_ZWAVE_NAME => Some(PROTOCOL_ZWAVE),
        PROTOCOL_ZIGBEE_NAME => Some(PROTOCOL_ZIGBEE),
        #[cfg(feature = "demo")]
        PROTOCOL_HTTP_NAME => Some(PROTOCOL_HTTP),
        _ => None,
    }
}

pub fn transport_name(id: TransportId) -> Option<&'static str> {
    match id {
        TRANSPORT_SERIAL => Some(TRANSPORT_SERIAL_NAME),
        #[cfg(feature = "demo")]
        TRANSPORT_TCP => Some(TRANSPORT_TCP_NAME),
        _ => None,
    }
}

pub fn transport_id(name: &str) -> Option<TransportId> {
    match name {
        TRANSPORT_SERIAL_NAME => Some(TRANSPORT_SERIAL),
        #[cfg(feature = "demo")]
        TRANSPORT_TCP_NAME => Some(TRANSPORT_TCP),
        _ => None,
    }
}

/// Serializes a component ID as its stable name for human-readable YAML.
/// Unknown IDs fall back to their numeric value so a definition can still be
/// written and rejected later by validation.
pub(crate) struct ComponentName(pub(crate) u16, pub(crate) ComponentKind);

#[derive(Clone, Copy)]
pub(crate) enum ComponentKind {
    Protocol,
    Transport,
}

impl serde::Serialize for ComponentName {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let name = match self.1 {
            ComponentKind::Protocol => protocol_name(self.0),
            ComponentKind::Transport => transport_name(self.0),
        };
        match name {
            Some(name) => serializer.serialize_str(name),
            None => serializer.serialize_u16(self.0),
        }
    }
}

pub fn deserialize_protocol<'de, D>(deserializer: D) -> Result<ProtocolId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_component(deserializer, "protocol", protocol_id, protocol_name)
}

pub fn deserialize_transport<'de, D>(deserializer: D) -> Result<TransportId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_component(deserializer, "transport", transport_id, transport_name)
}

fn deserialize_component<'de, D>(
    deserializer: D,
    kind: &'static str,
    by_name: fn(&str) -> Option<u16>,
    by_id: fn(u16) -> Option<&'static str>,
) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Clone, Copy)]
    struct IdVisitor {
        kind: &'static str,
        by_name: fn(&str) -> Option<u16>,
        by_id: fn(u16) -> Option<&'static str>,
    }

    impl Visitor<'_> for IdVisitor {
        type Value = u16;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "a {} ID number or name", self.kind)
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
            u16::try_from(value)
                .ok()
                .filter(|id| (self.by_id)(*id).is_some())
                .ok_or_else(|| E::custom(format!("unknown {} ID {value}", self.kind)))
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
            u64::try_from(value)
                .map_err(|_| E::custom(format!("unknown {} ID {value}", self.kind)))
                .and_then(|value| self.visit_u64(value))
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            (self.by_name)(value)
                .ok_or_else(|| E::custom(format!("unknown {} '{value}'", self.kind)))
        }
    }

    deserializer.deserialize_any(IdVisitor {
        kind,
        by_name,
        by_id,
    })
}

pub fn deserialize_protocol_list<'de, D>(deserializer: D) -> Result<Vec<ProtocolId>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_component_list(deserializer, "protocol", protocol_id, protocol_name)
}

pub fn deserialize_transport_list<'de, D>(deserializer: D) -> Result<Vec<TransportId>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_component_list(deserializer, "transport", transport_id, transport_name)
}

fn deserialize_component_list<'de, D>(
    deserializer: D,
    kind: &'static str,
    by_name: fn(&str) -> Option<u16>,
    by_id: fn(u16) -> Option<&'static str>,
) -> Result<Vec<u16>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values: Vec<Value> = serde::Deserialize::deserialize(deserializer)?;
    values
        .into_iter()
        .map(|value| {
            if let Some(number) = value.as_u64() {
                let id = u16::try_from(number)
                    .map_err(|_| de::Error::custom(format!("unknown {kind} ID {number}")))?;
                by_id(id)
                    .map(|_| id)
                    .ok_or_else(|| de::Error::custom(format!("unknown {kind} ID {number}")))
            } else if let Some(name) = value.as_str() {
                by_name(name).ok_or_else(|| de::Error::custom(format!("unknown {kind} '{name}'")))
            } else {
                Err(de::Error::custom(format!(
                    "a {kind} must be a number or name"
                )))
            }
        })
        .collect()
}

pub const SERIAL_PARAM_BAUD_RATE: &str = "baudRate";
pub const SERIAL_PARAM_DATA_BITS: &str = "dataBits";
pub const SERIAL_PARAM_PARITY: &str = "parity";
pub const SERIAL_PARAM_STOP_BITS: &str = "stopBits";
pub const SERIAL_PARAM_FLOW_CONTROL: &str = "flowControl";
pub const SERIAL_PARAM_READ_TIMEOUT: &str = "readTimeout";
pub const SERIAL_PARAM_WRITE_TIMEOUT: &str = "writeTimeout";

pub const SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL: &str = "openAttemptsInterval";
pub const SERVICE_PARAM_OUTGOING_MAX_TTL: &str = "outgoingMaxTTL";
pub const ZWAVE_PARAM_SEND_DATA_TIMEOUT: &str = "sendDataTimeout";
pub const ZWAVE_PARAM_CONTROLLER_RECOVERY: &str = "controllerRecovery";

pub const ZIGBEE_PARAM_ASH_ACK_TIMEOUT: &str = "ashAckTimeout";
pub const ZIGBEE_PARAM_ASH_MAX_RETRIES: &str = "ashMaxRetries";

fn enum_def(name: &str, default: &str, values: &[&str], description: &str) -> ParamDef {
    let mut definition =
        ParamDef::with_default(name, ParamType::String, json!(default), description);
    definition.enum_values = values.iter().map(|value| json!(value)).collect();
    definition
}

pub fn serial_params() -> Vec<ParamDef> {
    vec![
        ParamDef::with_default(
            SERIAL_PARAM_BAUD_RATE,
            ParamType::Uint,
            json!(115_200),
            "Serial port baud rate (bits per second)",
        ),
        enum_def(
            SERIAL_PARAM_DATA_BITS,
            "8",
            &["5", "6", "7", "8"],
            "Number of data bits per character",
        ),
        enum_def(
            SERIAL_PARAM_PARITY,
            "none",
            &["none", "odd", "even"],
            "Parity mode",
        ),
        enum_def(
            SERIAL_PARAM_STOP_BITS,
            "1",
            &["1", "2"],
            "Number of stop bits",
        ),
        enum_def(
            SERIAL_PARAM_FLOW_CONTROL,
            "none",
            &["none", "software", "hardware"],
            "Serial flow control mode",
        ),
        ParamDef::with_default(
            SERIAL_PARAM_READ_TIMEOUT,
            ParamType::Duration,
            json!("1600 ms"),
            "Maximum wait for a Z-Wave serial reply; 0 s uses the 1600 ms default",
        ),
        ParamDef::with_default(
            SERIAL_PARAM_WRITE_TIMEOUT,
            ParamType::Duration,
            json!("5 s"),
            "Maximum serial write duration; 0 s disables the write timeout",
        ),
    ]
}

fn service_params() -> Vec<ParamDef> {
    vec![
        ParamDef::with_default(
            SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL,
            ParamType::Duration,
            json!("3 s"),
            "Interval between serial port open attempts; 0 s uses 100 ms",
        ),
        ParamDef::with_default(
            SERVICE_PARAM_OUTGOING_MAX_TTL,
            ParamType::Duration,
            json!("30 s"),
            "Maximum time an outgoing message may wait in the send queue; 0 s disables expiry",
        ),
    ]
}

pub fn zwave_params() -> Vec<ParamDef> {
    let mut definitions = service_params();

    let mut send_data_timeout = ParamDef::with_default(
        ZWAVE_PARAM_SEND_DATA_TIMEOUT,
        ParamType::Duration,
        json!("15 s"),
        "Maximum wait for a SendData callback before aborting the transmission (1-60 s)",
    );
    send_data_timeout.min = Some(json!("1 s"));
    send_data_timeout.max = Some(json!("60 s"));
    definitions.push(send_data_timeout);

    definitions.push(ParamDef::with_default(
        ZWAVE_PARAM_CONTROLLER_RECOVERY,
        ParamType::Bool,
        json!(true),
        "Attempt a controller soft reset before reopening after an unresponsive transaction",
    ));

    definitions
}

pub fn zigbee_params() -> Vec<ParamDef> {
    let mut retries = ParamDef::with_default(
        ZIGBEE_PARAM_ASH_MAX_RETRIES,
        ParamType::Uint,
        json!(5),
        "Maximum ASH transmit retries (1-20) before the link is restarted",
    );
    retries.min = Some(json!(1));
    retries.max = Some(json!(20));

    let mut ack_timeout = ParamDef::with_default(
        ZIGBEE_PARAM_ASH_ACK_TIMEOUT,
        ParamType::Duration,
        json!("1.6 s"),
        "Maximum wait for an ASH acknowledgement; doubles after a timeout (100 ms-10 s)",
    );
    ack_timeout.min = Some(json!("100 ms"));
    ack_timeout.max = Some(json!("10 s"));

    let mut definitions = service_params();
    definitions.push(ack_timeout);
    definitions.push(retries);
    definitions
}

/// Serial-line and protocol parameters for a serial protocol.
///
/// ZigBee coordinators commonly run at 57600 baud with flow control disabled,
/// so those defaults replace the Z-Wave-oriented serial defaults. `None` means
/// the protocol is unknown.
pub fn serial_protocol_params(protocol: ProtocolId) -> Option<Vec<ParamDef>> {
    let mut definitions = serial_params();
    match protocol {
        PROTOCOL_ZWAVE => definitions.extend(zwave_params()),
        PROTOCOL_ZIGBEE => {
            for definition in &mut definitions {
                if definition.name == SERIAL_PARAM_BAUD_RATE {
                    definition.default = Some(json!(57_600));
                }
                if definition.name == SERIAL_PARAM_FLOW_CONTROL {
                    definition.default = Some(json!("none"));
                }
            }
            definitions.extend(zigbee_params());
        }
        _ => return None,
    }
    Some(definitions)
}

pub fn serial_transport_info() -> TransportInfo {
    TransportInfo {
        id: TRANSPORT_SERIAL,
        name: "Serial".to_string(),
        description: Some("Serial port transport".to_string()),
        params: serial_params(),
    }
}

pub fn zwave_protocol_info() -> ProtocolInfo {
    ProtocolInfo {
        id: PROTOCOL_ZWAVE,
        name: "Z-Wave".to_string(),
        description: Some("Raw Z-Wave serial frame relay".to_string()),
        transports: vec![TRANSPORT_SERIAL],
        params: zwave_params(),
    }
}

pub fn zigbee_protocol_info() -> ProtocolInfo {
    ProtocolInfo {
        id: PROTOCOL_ZIGBEE,
        name: "ZigBee".to_string(),
        description: Some("Ember EZSP serial frame relay".to_string()),
        transports: vec![TRANSPORT_SERIAL],
        params: zigbee_params(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_zwave_serial_metadata() {
        let protocol = zwave_protocol_info();
        assert_eq!(protocol.id, PROTOCOL_ZWAVE);
        assert_eq!(protocol.transports, vec![TRANSPORT_SERIAL]);

        let transport = serial_transport_info();
        assert_eq!(transport.id, TRANSPORT_SERIAL);
        assert_eq!(serial_params().len(), 7);
        assert_eq!(zwave_params().len(), 4);
        assert!(
            zwave_params()
                .iter()
                .any(|param| param.name == ZWAVE_PARAM_SEND_DATA_TIMEOUT)
        );
        assert!(
            zwave_params()
                .iter()
                .any(|param| param.name == ZWAVE_PARAM_CONTROLLER_RECOVERY)
        );
    }

    #[test]
    fn exposes_zigbee_serial_metadata() {
        let protocol = zigbee_protocol_info();
        assert_eq!(protocol.id, PROTOCOL_ZIGBEE);
        assert_eq!(protocol.name, "ZigBee");
        assert_eq!(
            protocol.description.as_deref(),
            Some("Ember EZSP serial frame relay")
        );
        assert_eq!(protocol.transports, vec![TRANSPORT_SERIAL]);
        assert_eq!(zigbee_params().len(), 4);
    }

    #[test]
    fn component_ids_accept_names_and_numbers() {
        #[derive(serde::Deserialize)]
        struct Protocol {
            #[serde(deserialize_with = "deserialize_protocol")]
            value: ProtocolId,
        }
        #[derive(serde::Deserialize)]
        struct Protocols {
            #[serde(deserialize_with = "deserialize_protocol_list")]
            values: Vec<ProtocolId>,
        }
        #[derive(serde::Deserialize)]
        struct Transport {
            #[serde(deserialize_with = "deserialize_transport")]
            value: TransportId,
        }

        let named: Protocol = serde_json::from_str(r#"{"value":"zwave"}"#).unwrap();
        let numbered: Protocol = serde_json::from_str(r#"{"value":2}"#).unwrap();
        assert_eq!(named.value, PROTOCOL_ZWAVE);
        assert_eq!(numbered.value, PROTOCOL_ZIGBEE);

        let list: Protocols = serde_json::from_str(r#"{"values":["zigbee",1]}"#).unwrap();
        assert_eq!(list.values, vec![PROTOCOL_ZIGBEE, PROTOCOL_ZWAVE]);

        let transport: Transport = serde_json::from_str(r#"{"value":"serial"}"#).unwrap();
        assert_eq!(transport.value, TRANSPORT_SERIAL);

        assert!(serde_json::from_str::<Protocol>(r#"{"value":"wifi"}"#).is_err());
        assert!(serde_json::from_str::<Protocols>(r#"{"values":[99]}"#).is_err());
    }

    #[test]
    fn zwave_params_have_defaults_and_units_in_help() {
        let params = serial_protocol_params(PROTOCOL_ZWAVE).expect("zwave params");
        assert!(params.iter().all(|param| param.default.is_some()));
        for param in &params {
            if param.kind == ParamType::Duration {
                let description = param.description.as_deref().unwrap_or_default();
                let has_unit = description.split_whitespace().any(|word| {
                    let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                    matches!(word, "s" | "ms")
                });
                assert!(
                    has_unit,
                    "{} help lacks time units: {description}",
                    param.name
                );
            }
        }
        let baud = params
            .iter()
            .find(|param| param.name == SERIAL_PARAM_BAUD_RATE)
            .unwrap();
        assert!(
            baud.description
                .as_deref()
                .is_some_and(|description| description.contains("bits per second"))
        );
    }

    #[test]
    fn serial_protocol_params_share_zigbee_serial_defaults() {
        let zwave = serial_protocol_params(PROTOCOL_ZWAVE).expect("zwave params");
        let zigbee = serial_protocol_params(PROTOCOL_ZIGBEE).expect("zigbee params");
        assert_eq!(zwave.len(), serial_params().len() + zwave_params().len());
        assert_eq!(zigbee.len(), serial_params().len() + zigbee_params().len());

        let default = |params: &[ParamDef], name: &str| {
            params
                .iter()
                .find(|definition| definition.name == name)
                .and_then(|definition| definition.default.clone())
        };
        assert_eq!(
            default(&zwave, SERIAL_PARAM_BAUD_RATE),
            Some(json!(115_200))
        );
        assert_eq!(
            default(&zigbee, SERIAL_PARAM_BAUD_RATE),
            Some(json!(57_600))
        );
        assert_eq!(
            default(&zigbee, SERIAL_PARAM_FLOW_CONTROL),
            Some(json!("none"))
        );
        assert!(serial_protocol_params(999).is_none());
    }
}
