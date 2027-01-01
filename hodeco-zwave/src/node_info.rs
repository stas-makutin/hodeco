//! Z-Wave node information and capability discovery helpers.
//!
//! Node Information Frames (NIFs) report the command classes a node supports,
//! but not individual device parameters. These helpers build the
//! `ZW_REQUEST_NODE_INFO` request, decode the controller callback and
//! Application Command Handler reports, and derive suggested Thing
//! capabilities from the reported command classes. These helpers live behind
//! the `ui` feature for the editor; the gateway core does not link them.

use crate::codec::incoming_command;
use crate::framing::{
    FRAME_MAX_LENGTH, FRAME_MIN_LENGTH, FRAME_REQUEST, FRAME_SOF, build_request, checksum,
};
use hodeco_contract::domain::CodecKind;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const SERIAL_REQUEST_NODE_INFO: u8 = 0x60;
pub const SERIAL_APPLICATION_UPDATE: u8 = 0x49;

pub const CC_SWITCH_BINARY: u8 = 0x25;
pub const CC_SWITCH_MULTILEVEL: u8 = 0x26;
pub const CC_SENSOR_BINARY: u8 = 0x30;
pub const CC_SENSOR_MULTILEVEL: u8 = 0x31;
pub const CC_METER: u8 = 0x32;
pub const CC_THERMOSTAT_MODE: u8 = 0x40;
pub const CC_THERMOSTAT_OPERATING_STATE: u8 = 0x42;
pub const CC_THERMOSTAT_SETPOINT: u8 = 0x43;
pub const CC_THERMOSTAT_FAN_MODE: u8 = 0x44;
pub const CC_THERMOSTAT_FAN_STATE: u8 = 0x45;
pub const CC_ASSOCIATION_GRP_INFO: u8 = 0x59;
pub const CC_CENTRAL_SCENE: u8 = 0x5B;
pub const CC_CONFIGURATION: u8 = 0x70;
pub const CC_NOTIFICATION: u8 = 0x71;
pub const CC_PROTECTION: u8 = 0x75;
pub const CC_BATTERY: u8 = 0x80;
pub const CC_CLOCK: u8 = 0x81;
pub const CC_ASSOCIATION: u8 = 0x85;
pub const CC_INDICATOR: u8 = 0x87;

pub const APPLICATION_UPDATE_NODE_INFO_FAILED: u8 = 0x81;
pub const APPLICATION_UPDATE_NODE_INFO_RECEIVED: u8 = 0x84;

pub const ASSOCIATION_GROUPINGS_GET: u8 = 0x05;
pub const ASSOCIATION_GROUPINGS_REPORT: u8 = 0x06;
pub const ASSOCIATION_GRP_INFO_NAME_GET: u8 = 0x01;
pub const ASSOCIATION_GRP_INFO_NAME_REPORT: u8 = 0x02;

pub const CONFIGURATION_NAME_GET: u8 = 0x0A;
pub const CONFIGURATION_NAME_REPORT: u8 = 0x0B;
pub const CONFIGURATION_PROPERTIES_GET: u8 = 0x0E;
pub const CONFIGURATION_PROPERTIES_REPORT: u8 = 0x0F;

/// Parsed node information frame carried by a controller update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub node_id: u8,
    pub basic_device_class: u8,
    pub generic_device_class: u8,
    pub specific_device_class: u8,
    pub supported_classes: Vec<u8>,
    pub controlled_classes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeInfoEvent {
    Received(NodeInfo),
    Failed { node_id: u8 },
}

/// Capability suggested by a supported command class.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeInfoCapability {
    pub codec_id: &'static str,
    pub kind: CodecKind,
    pub key: &'static str,
    pub params: BTreeMap<String, Value>,
}

/// Configuration parameter metadata reported by `CONFIGURATION Properties Report`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigurationParameterInfo {
    pub parameter: u16,
    pub size: u8,
    pub format: u8,
    pub read_only: bool,
    pub altering_capabilities: bool,
    pub next_parameter: u16,
}

impl ConfigurationParameterInfo {
    pub fn is_signed(&self) -> bool {
        self.format == 0
    }

    pub fn is_enum(&self) -> bool {
        self.format == 2
    }
}

/// Builds the `ZW_REQUEST_NODE_INFO` serial request for `node_id`.
pub fn request_node_info_frame(node_id: u8) -> Option<Vec<u8>> {
    if !(1..=232).contains(&node_id) {
        return None;
    }
    build_request(SERIAL_REQUEST_NODE_INFO, &[node_id]).ok()
}

/// Extracts the target node from a `ZW_REQUEST_NODE_INFO` request frame.
pub fn parse_request_node_info_node(payload: &[u8]) -> Option<u8> {
    scan_request_frames(payload, |body| {
        if body.len() == 2 && body[0] == SERIAL_REQUEST_NODE_INFO {
            Some(body[1])
        } else {
            None
        }
    })
    .into_iter()
    .next()
}

/// Parses `ZW_APPLICATION_UPDATE` callbacks carrying a node information frame.
pub fn parse_node_info_events(payload: &[u8]) -> Vec<NodeInfoEvent> {
    let mut events = Vec::new();
    scan_frames(payload, |frame_type, body| {
        if frame_type != FRAME_REQUEST || body.first() != Some(&SERIAL_APPLICATION_UPDATE) {
            return;
        }
        if body.len() < 4 {
            return;
        }
        let status = body[1];
        let node_id = body[2];
        if status == APPLICATION_UPDATE_NODE_INFO_FAILED {
            events.push(NodeInfoEvent::Failed { node_id });
            return;
        }
        if status != APPLICATION_UPDATE_NODE_INFO_RECEIVED {
            return;
        }
        let length = body[3] as usize;
        let Some(info) = body.get(4..4 + length) else {
            return;
        };
        if info.len() < 3 {
            return;
        }
        let classes = &info[3..];
        let control_mark = classes.iter().position(|class| *class == 0xEF);
        let supported_end = control_mark.unwrap_or(classes.len());
        events.push(NodeInfoEvent::Received(NodeInfo {
            node_id,
            basic_device_class: info[0],
            generic_device_class: info[1],
            specific_device_class: info[2],
            supported_classes: classes[..supported_end].to_vec(),
            controlled_classes: control_mark
                .map(|mark| classes[mark + 1..].to_vec())
                .unwrap_or_default(),
        }));
    });
    events
}

/// Payload for `ASSOCIATION Groupings Get` (group count discovery).
pub fn association_groupings_get_command() -> Vec<u8> {
    vec![CC_ASSOCIATION, ASSOCIATION_GROUPINGS_GET]
}

/// Payload for `ASSOCIATION_GRP_INFO Name Get` for one group.
pub fn association_group_name_get_command(group: u8) -> Vec<u8> {
    vec![
        CC_ASSOCIATION_GRP_INFO,
        ASSOCIATION_GRP_INFO_NAME_GET,
        group,
    ]
}

/// Payload for `CONFIGURATION Properties Get` for one parameter.
pub fn configuration_properties_get_command(parameter: u16) -> Vec<u8> {
    let [high, low] = parameter.to_be_bytes();
    vec![CC_CONFIGURATION, CONFIGURATION_PROPERTIES_GET, high, low]
}

/// Payload for `CONFIGURATION Name Get` for one parameter.
pub fn configuration_name_get_command(parameter: u16) -> Vec<u8> {
    let [high, low] = parameter.to_be_bytes();
    vec![CC_CONFIGURATION, CONFIGURATION_NAME_GET, high, low]
}

/// Parses an `ASSOCIATION Groupings Report` application command handler frame.
pub fn parse_association_groupings_report(payload: &[u8]) -> Option<(u8, u8)> {
    let (source, command) = incoming_command(payload)?;
    if command.command_class != CC_ASSOCIATION || command.command != ASSOCIATION_GROUPINGS_REPORT {
        return None;
    }
    command.params.first().copied().map(|count| (source, count))
}

/// Parses an `ASSOCIATION_GRP_INFO Name Report` application command handler
/// frame into `(source node, group ID, name)`.
pub fn parse_association_group_name_report(payload: &[u8]) -> Option<(u8, u8, String)> {
    let (source, command) = incoming_command(payload)?;
    if command.command_class != CC_ASSOCIATION_GRP_INFO
        || command.command != ASSOCIATION_GRP_INFO_NAME_REPORT
    {
        return None;
    }
    let group = *command.params.first()?;
    let declared = command.params.get(1).copied().unwrap_or(0) as usize;
    let name_bytes = command.params.get(2..2 + declared).unwrap_or(&[]);
    Some((source, group, clean_text(name_bytes)))
}

/// Parses a `CONFIGURATION Properties Report` application command handler
/// frame into `(source node, parameter info)`.
pub fn parse_configuration_properties_report(
    payload: &[u8],
) -> Option<(u8, ConfigurationParameterInfo)> {
    let (source, command) = incoming_command(payload)?;
    if command.command_class != CC_CONFIGURATION
        || command.command != CONFIGURATION_PROPERTIES_REPORT
    {
        return None;
    }
    let params = command.params;
    if params.len() < 3 {
        return None;
    }
    let parameter = u16::from_be_bytes([params[0], params[1]]);
    let packed = params[2];
    let size = packed & 0x07;
    // Some devices report size 0 for a parameter entry while still returning
    // the nextParameterNumber chain (observed on real Configuration CC v4
    // nodes). Keep the entry so discovery can advance to later parameters.
    if size > 4 {
        return None;
    }
    let format = (packed >> 3) & 0x07;
    let read_only = packed & 0x40 != 0;
    let altering_capabilities = packed & 0x80 != 0;
    let floats_len = 3 * usize::from(size);
    let next_offset = 3 + floats_len;
    let next_bytes = params.get(next_offset..next_offset + 2)?;
    let next_parameter = u16::from_be_bytes([next_bytes[0], next_bytes[1]]);
    Some((
        source,
        ConfigurationParameterInfo {
            parameter,
            size,
            format,
            read_only,
            altering_capabilities,
            next_parameter,
        },
    ))
}

/// Parses a `CONFIGURATION Name Report` application command handler frame into
/// `(source node, parameter number, name)`.
pub fn parse_configuration_name_report(payload: &[u8]) -> Option<(u8, u16, String)> {
    let (source, command) = incoming_command(payload)?;
    if command.command_class != CC_CONFIGURATION || command.command != CONFIGURATION_NAME_REPORT {
        return None;
    }
    let params = command.params;
    if params.len() < 3 {
        return None;
    }
    let parameter = u16::from_be_bytes([params[0], params[1]]);
    Some((source, parameter, clean_text(&params[3..])))
}

/// Suggests Thing capabilities for the supported command classes in a NIF.
///
/// The list is deterministic and does not depend on the order bytes appear in
/// the NIF. Classes whose useful defaults require device metadata still get a
/// conservative default (for example configuration parameter 1 or association
/// group 1); callers can refine those after querying names.
pub fn suggested_capabilities(supported_classes: &[u8]) -> Vec<NodeInfoCapability> {
    let has = |class: u8| supported_classes.contains(&class);
    let mut capabilities = Vec::new();
    let mut push =
        |codec_id: &'static str, kind: CodecKind, key: &'static str, params: &[(&str, Value)]| {
            capabilities.push(NodeInfoCapability {
                codec_id,
                kind,
                key,
                params: params
                    .iter()
                    .map(|(name, value)| ((*name).to_string(), value.clone()))
                    .collect(),
            });
        };

    if has(CC_SWITCH_BINARY) {
        push("onOff", CodecKind::Property, "on", &[]);
    }
    if has(CC_SWITCH_MULTILEVEL) {
        push("multilevelSwitch", CodecKind::Property, "level", &[]);
    }
    if has(CC_SENSOR_BINARY) {
        push("binarySensor", CodecKind::Property, "state", &[]);
    }
    if has(CC_SENSOR_MULTILEVEL) {
        push(
            "multilevelSensor",
            CodecKind::Property,
            "sensor",
            &[("sensorType", json!(1)), ("scale", json!(0))],
        );
    }
    if has(CC_METER) {
        push(
            "meter",
            CodecKind::Property,
            "meter",
            &[("scale", json!(0))],
        );
    }
    if has(CC_BATTERY) {
        push("battery", CodecKind::Property, "battery", &[]);
    }
    if has(CC_CLOCK) {
        push("clock", CodecKind::Property, "clock", &[]);
    }
    if has(CC_INDICATOR) {
        push("indicator", CodecKind::Property, "indicator", &[]);
    }
    if has(CC_PROTECTION) {
        push("protection", CodecKind::Property, "protection", &[]);
    }
    if has(CC_THERMOSTAT_MODE) {
        push("thermostatMode", CodecKind::Property, "mode", &[]);
    }
    if has(CC_THERMOSTAT_OPERATING_STATE) {
        push(
            "thermostatOperatingState",
            CodecKind::Property,
            "operatingState",
            &[],
        );
    }
    if has(CC_THERMOSTAT_SETPOINT) {
        push(
            "thermostatSetpoint",
            CodecKind::Property,
            "setpoint",
            &[("setpointType", json!("heating"))],
        );
    }
    if has(CC_THERMOSTAT_FAN_MODE) {
        push("thermostatFanMode", CodecKind::Property, "fanMode", &[]);
    }
    if has(CC_THERMOSTAT_FAN_STATE) {
        push("thermostatFanState", CodecKind::Property, "fanState", &[]);
    }
    if has(CC_CONFIGURATION) {
        push(
            "configuration",
            CodecKind::Property,
            "configuration",
            &[("parameter", json!(1))],
        );
    }
    if has(CC_ASSOCIATION) {
        push(
            "association",
            CodecKind::Property,
            "nodes",
            &[("group", json!(1))],
        );
    }
    if has(CC_ASSOCIATION_GRP_INFO) {
        push(
            "associationGroupName",
            CodecKind::Property,
            "groupName",
            &[("group", json!(1))],
        );
        push(
            "associationGroupCommands",
            CodecKind::Property,
            "groupCommands",
            &[("group", json!(1))],
        );
    }
    if has(CC_SWITCH_MULTILEVEL) {
        push("multilevelSwitchSet", CodecKind::Action, "setLevel", &[]);
        push("multilevelSwitchToggle", CodecKind::Action, "toggle", &[]);
    }
    if has(CC_CENTRAL_SCENE) {
        push("centralScene", CodecKind::Event, "scene", &[]);
    }
    if has(CC_NOTIFICATION) {
        push("notification", CodecKind::Event, "notification", &[]);
    }
    capabilities
}

fn clean_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_matches(|character: char| character == '\0' || character.is_whitespace())
        .to_string()
}

fn scan_request_frames<T>(payload: &[u8], mut extract: impl FnMut(&[u8]) -> Option<T>) -> Vec<T> {
    let mut values = Vec::new();
    scan_frames(payload, |frame_type, body| {
        if frame_type == FRAME_REQUEST
            && let Some(value) = extract(body)
        {
            values.push(value);
        }
    });
    values
}

fn scan_frames(payload: &[u8], mut on_frame: impl FnMut(u8, &[u8])) {
    let mut offset = 0;
    while offset < payload.len() {
        if payload[offset] != FRAME_SOF {
            offset += 1;
            continue;
        }
        if payload.len() - offset < 2 {
            break;
        }
        let length = payload[offset + 1] as usize;
        if !(FRAME_MIN_LENGTH..=FRAME_MAX_LENGTH).contains(&length) {
            offset += 1;
            continue;
        }
        let total = length + 2;
        if payload.len() - offset < total {
            break;
        }
        let frame = &payload[offset..offset + total];
        if checksum(&frame[1..total - 1]) == frame[total - 1] {
            let frame_type = frame[2];
            let body = &frame[3..total - 1];
            on_frame(frame_type, body);
        }
        offset += total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::build_send_data;
    use crate::framing::request;

    fn handler_frame(source: u8, data: &[u8]) -> Vec<u8> {
        let mut body = vec![0x04, 0x00, source, data.len() as u8];
        body.extend_from_slice(data);
        request(&body)
    }

    #[test]
    fn parses_application_update_with_classes_and_controlled_classes() {
        let frame = request(&[
            0x49, 0x84, 4, 8, 0x04, 0x11, 0x06, 0x25, 0x70, 0xEF, 0x20, 0x25,
        ]);
        let events = parse_node_info_events(&frame);
        assert_eq!(events.len(), 1);
        let NodeInfoEvent::Received(info) = &events[0] else {
            panic!("expected received node info");
        };
        assert_eq!(info.node_id, 4);
        assert_eq!(info.basic_device_class, 0x04);
        assert_eq!(info.generic_device_class, 0x11);
        assert_eq!(info.specific_device_class, 0x06);
        assert_eq!(info.supported_classes, vec![0x25, 0x70]);
        assert_eq!(info.controlled_classes, vec![0x20, 0x25]);
    }

    #[test]
    fn parses_failed_update_and_ignores_other_statuses() {
        let failed = request(&[0x49, 0x81, 5, 0]);
        let events = parse_node_info_events(&failed);
        assert_eq!(events, vec![NodeInfoEvent::Failed { node_id: 5 }]);

        let done = request(&[0x49, 0x82, 5, 0]);
        assert!(parse_node_info_events(&done).is_empty());
    }

    #[test]
    fn builds_and_parses_request_node_info() {
        let frame = request_node_info_frame(7).expect("frame");
        assert_eq!(parse_request_node_info_node(&frame), Some(7));
        assert!(request_node_info_frame(0).is_none());
        assert!(request_node_info_frame(233).is_none());
    }

    #[test]
    fn parses_association_reports() {
        let groupings = handler_frame(3, &[0x85, 0x06, 0x02]);
        assert_eq!(parse_association_groupings_report(&groupings), Some((3, 2)));

        let mut name_data = vec![0x59, 0x02, 0x01, 0x08];
        name_data.extend_from_slice(b"Lifeline");
        let name = handler_frame(3, &name_data);
        assert_eq!(
            parse_association_group_name_report(&name),
            Some((3, 1, "Lifeline".to_string()))
        );
    }

    #[test]
    fn parses_configuration_reports() {
        let mut data = vec![0x70, 0x0F];
        data.extend_from_slice(&2u16.to_be_bytes());
        data.push(1 | (1 << 3)); // 1 byte, unsigned integer
        data.extend_from_slice(&[0, 10, 1]); // min, max, default
        data.extend_from_slice(&3u16.to_be_bytes());
        data.push(0); // advanced flags
        let frame = handler_frame(3, &data);
        let (source, info) = parse_configuration_properties_report(&frame).expect("report");
        assert_eq!(source, 3);
        assert_eq!(info.parameter, 2);
        assert_eq!(info.size, 1);
        assert!(!info.is_signed());
        assert_eq!(info.next_parameter, 3);

        // Real devices can report a size-0 entry (for example parameter 1
        // followed by nextParameterNumber 3) and still expect traversal to
        // continue with the following parameter.
        let size_zero = handler_frame(3, &[0x70, 0x0F, 0x00, 0x01, 0x00, 0x00, 0x03, 0x02]);
        let (_, info) = parse_configuration_properties_report(&size_zero).expect("size zero");
        assert_eq!(info.parameter, 1);
        assert_eq!(info.size, 0);
        assert_eq!(info.next_parameter, 3);

        let mut name_data = vec![0x70, 0x0B];
        name_data.extend_from_slice(&2u16.to_be_bytes());
        name_data.push(0);
        name_data.extend_from_slice(b"Dimming speed");
        let name = handler_frame(3, &name_data);
        assert_eq!(
            parse_configuration_name_report(&name),
            Some((3, 2, "Dimming speed".to_string()))
        );
    }

    #[test]
    fn suggested_capabilities_cover_properties_actions_and_events() {
        let capabilities = suggested_capabilities(&[0x25, 0x26, 0x5B, 0x70, 0x71, 0x75]);
        assert!(capabilities.iter().any(|capability| {
            capability.codec_id == "onOff"
                && capability.kind == CodecKind::Property
                && capability.key == "on"
        }));
        assert!(capabilities.iter().any(|capability| {
            capability.codec_id == "protection"
                && capability.kind == CodecKind::Property
                && capability.key == "protection"
        }));
        assert!(capabilities.iter().any(|capability| {
            capability.codec_id == "multilevelSwitchSet" && capability.kind == CodecKind::Action
        }));
        assert!(capabilities.iter().any(|capability| {
            capability.codec_id == "centralScene"
                && capability.kind == CodecKind::Event
                && capability.key == "scene"
        }));
        assert!(capabilities.iter().any(|capability| {
            capability.codec_id == "notification"
                && capability.kind == CodecKind::Event
                && capability.key == "notification"
        }));
        let configuration = capabilities
            .iter()
            .find(|capability| capability.codec_id == "configuration")
            .expect("configuration capability");
        assert_eq!(configuration.params.get("parameter"), Some(&json!(1)));

        let commands = association_groupings_get_command();
        assert_eq!(commands, vec![0x85, 0x05]);
        assert_eq!(
            configuration_properties_get_command(2),
            vec![0x70, 0x0E, 0, 2]
        );
        assert_eq!(configuration_name_get_command(2), vec![0x70, 0x0A, 0, 2]);
        let send = build_send_data(3, 0x85, 0x05, &[], None, 0x23).expect("send data");
        assert_eq!(send[3], 0x13);
    }
}
