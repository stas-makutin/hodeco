use super::ServiceError;
use hodeco_contract::catalog as shared;
use hodeco_contract::catalog::{ProtocolId, TransportId};
use hodeco_contract::domain::{
    ParamDef, ParamValues, ProtocolInfo, TransportInfo, parse_param_values,
};

pub use hodeco_contract::catalog::{
    PROTOCOL_ZIGBEE, PROTOCOL_ZWAVE, SERIAL_PARAM_BAUD_RATE, SERIAL_PARAM_DATA_BITS,
    SERIAL_PARAM_FLOW_CONTROL, SERIAL_PARAM_PARITY, SERIAL_PARAM_READ_TIMEOUT,
    SERIAL_PARAM_STOP_BITS, SERIAL_PARAM_WRITE_TIMEOUT, SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL,
    SERVICE_PARAM_OUTGOING_MAX_TTL, TRANSPORT_SERIAL, ZIGBEE_PARAM_ASH_ACK_TIMEOUT,
    ZIGBEE_PARAM_ASH_MAX_RETRIES, ZWAVE_PARAM_CONTROLLER_RECOVERY, ZWAVE_PARAM_SEND_DATA_TIMEOUT,
};

/// Transport IDs a protocol can use. `None` means the protocol is unknown.
pub fn supported_transports(protocol: ProtocolId) -> Option<&'static [TransportId]> {
    match protocol {
        PROTOCOL_ZWAVE | PROTOCOL_ZIGBEE => Some(&[TRANSPORT_SERIAL]),
        _ => None,
    }
}

pub fn supports_transport(protocol: ProtocolId, transport: TransportId) -> bool {
    supported_transports(protocol).is_some_and(|transports| transports.contains(&transport))
}

pub fn protocol_transport_params(
    protocol: ProtocolId,
    transport: TransportId,
) -> Result<Vec<ParamDef>, ServiceError> {
    if supported_transports(protocol).is_none() {
        return Err(ServiceError::UnknownProtocol(protocol));
    }
    if transport_info(transport).is_none() {
        return Err(ServiceError::UnknownTransport(transport));
    }
    if !supports_transport(protocol, transport) {
        return Err(ServiceError::UnsupportedTransport {
            protocol,
            transport,
        });
    }

    shared::serial_protocol_params(protocol).ok_or(ServiceError::UnknownProtocol(protocol))
}

pub fn validate_service(
    protocol: ProtocolId,
    transport: TransportId,
    params: &ParamValues,
) -> Result<ParamValues, ServiceError> {
    let definitions = protocol_transport_params(protocol, transport)?;
    Ok(parse_param_values(&definitions, params)?)
}

pub fn transport_info(id: TransportId) -> Option<TransportInfo> {
    (id == TRANSPORT_SERIAL).then(shared::serial_transport_info)
}

pub fn transport_infos() -> Vec<TransportInfo> {
    vec![transport_info(TRANSPORT_SERIAL).expect("serial transport is defined")]
}

pub fn protocol_info(id: ProtocolId) -> Option<ProtocolInfo> {
    match id {
        PROTOCOL_ZWAVE => Some(shared::zwave_protocol_info()),
        PROTOCOL_ZIGBEE => Some(shared::zigbee_protocol_info()),
        _ => None,
    }
}

#[cfg(test)]
pub fn protocol_infos() -> Vec<ProtocolInfo> {
    vec![
        protocol_info(PROTOCOL_ZWAVE).expect("zwave protocol is defined"),
        protocol_info(PROTOCOL_ZIGBEE).expect("zigbee protocol is defined"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exposes_protocol_and_transport_info() {
        let protocols = protocol_infos();
        assert_eq!(protocols.len(), 2);
        assert_eq!(protocols[0].id, PROTOCOL_ZWAVE);
        assert_eq!(protocols[0].name, "Z-Wave");
        assert_eq!(protocols[1].id, PROTOCOL_ZIGBEE);
        assert_eq!(protocols[1].name, "ZigBee");

        assert_eq!(protocols[0].transports, vec![TRANSPORT_SERIAL]);
        assert_eq!(protocols[1].transports, vec![TRANSPORT_SERIAL]);

        let transports = transport_infos();
        assert_eq!(transports.len(), 1);
        assert_eq!(transports[0].id, TRANSPORT_SERIAL);
        assert_eq!(transports[0].name, "Serial");
    }

    #[test]
    fn rejects_unknown_protocols_and_transports() {
        assert!(matches!(
            protocol_transport_params(999, TRANSPORT_SERIAL),
            Err(ServiceError::UnknownProtocol(999))
        ));
        assert!(matches!(
            protocol_transport_params(PROTOCOL_ZWAVE, 999),
            Err(ServiceError::UnknownTransport(999))
        ));
        assert!(supports_transport(PROTOCOL_ZWAVE, TRANSPORT_SERIAL));
        assert!(supports_transport(PROTOCOL_ZIGBEE, TRANSPORT_SERIAL));
        assert!(!supports_transport(999, TRANSPORT_SERIAL));
    }

    #[test]
    fn validates_service_parameters() {
        let params = ParamValues::from([
            ("baudRate".to_string(), json!(57_600)),
            ("dataBits".to_string(), json!("7")),
            ("readTimeout".to_string(), json!("5 s")),
        ]);
        let parsed = validate_service(PROTOCOL_ZWAVE, TRANSPORT_SERIAL, &params).unwrap();
        assert_eq!(parsed.get("baudRate"), Some(&json!(57_600)));
        assert_eq!(parsed.get("dataBits"), Some(&json!("7")));
        assert_eq!(parsed.get("readTimeout"), Some(&json!("5 s")));
        let defaults = validate_service(PROTOCOL_ZWAVE, TRANSPORT_SERIAL, &ParamValues::new())
            .expect("zwave defaults");
        assert_eq!(defaults.get("readTimeout"), Some(&json!("1600 ms")));
        assert_eq!(parsed.get("writeTimeout"), Some(&json!("5 s")));
        assert_eq!(parsed.get("openAttemptsInterval"), Some(&json!("3 s")));
        assert_eq!(parsed.get("outgoingMaxTTL"), Some(&json!("30 s")));
        assert_eq!(parsed.get("sendDataTimeout"), Some(&json!("15 s")));
        assert_eq!(parsed.get("controllerRecovery"), Some(&json!(true)));

        let params = ParamValues::from([("baudRate".to_string(), json!("fast"))]);
        assert!(validate_service(PROTOCOL_ZWAVE, TRANSPORT_SERIAL, &params).is_err());
    }

    #[test]
    fn applies_zigbee_defaults() {
        let parsed = validate_service(PROTOCOL_ZIGBEE, TRANSPORT_SERIAL, &ParamValues::new())
            .expect("zigbee defaults");
        assert_eq!(parsed.get("baudRate"), Some(&json!(57_600)));
        assert_eq!(parsed.get("flowControl"), Some(&json!("none")));
        assert_eq!(parsed.get("openAttemptsInterval"), Some(&json!("3 s")));
        assert_eq!(parsed.get("outgoingMaxTTL"), Some(&json!("30 s")));
        assert_eq!(parsed.get("ashAckTimeout"), Some(&json!("1600 ms")));
        assert_eq!(parsed.get("ashMaxRetries"), Some(&json!(5)));
    }
}
