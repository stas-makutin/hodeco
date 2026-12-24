//! Pure display helpers and message-buffer logic.
//!
//! These functions have no egui dependency so they can be unit-tested without a
//! window. The UI layer owns colours and layout.

use chrono::{DateTime, Local, Utc};
use hodeco_codec::hex::spaced_hex;
use hodeco_codec::parsed::FrameOrigin;
use hodeco_contract::api::models::{
    CommandDefinition as ApiCommandDefinition, StateListRow, TaskActionListRow, TaskListRow,
    TaskTriggerListRow,
};
use hodeco_contract::api::rows::{
    CommandStatusRow, RunRow, ScheduleStatusRow, StateLogRow, StateStatusRow, TaskRow,
    TaskStatusRow, TriggerRow,
};
use hodeco_contract::api::things::ThingInfo;
use hodeco_contract::catalog::{self, ProtocolId, TransportId};
use hodeco_contract::domain::{
    ActionKind, CommandAction, CommandDefinition, CommandInfo, DelayAction, Message, MessageAction,
    MessageActionPayload, MessageState, MessageTrigger, PayloadExpr, PayloadOffset, ProtocolInfo,
    RunSummary, ScheduleDefinition, ScheduleInfo, ServiceInfo, ServiceRef, StateDefinition,
    StateHistoryConfig, StateInfo, StateLatestPoint, StateRecord, StateTarget, TaskAction,
    TaskDefinition, TaskEnabledAction, TaskHistoryConfig, TaskInfo, TaskTrigger, TransportInfo,
    TriggerRef,
};
use hodeco_contract::utils::{HumanDuration, Size};
use hodeco_zigbee::zigbee;
use hodeco_zwave::definitions;
use hodeco_zwave::zwave;
use std::collections::HashMap;
/// API version this UI was built against; the gateway reports the same value
/// through `server.info`.
pub const EXPECTED_API_VERSION: &str = hodeco_contract::api::API_VERSION;

pub fn protocol_id_label(id: ProtocolId) -> &'static str {
    catalog::protocol_name(id).unwrap_or("unknown")
}

pub fn transport_id_label(id: TransportId) -> &'static str {
    catalog::transport_name(id).unwrap_or("unknown")
}
/// Rows fetched per window for the virtualized message list. The window is a
/// data cache only; list navigation and the scrollbar use the absolute total.
pub const MESSAGE_WINDOW_ROWS: u32 = 500;
/// Rows fetched per window for the virtualized state log. The window is a data
/// cache only; navigation uses the absolute record total.
pub const STATE_LOG_WINDOW_ROWS: u32 = 500;
/// Maximum number of IDs resolved in one notification batch.
pub const MESSAGE_NOTIFICATION_BATCH: u32 = 1_000;

/// Maximum number of payload bytes decoded for compact summaries and local
/// search. The full payload remains available in Hex and JSON views.
pub const SUMMARY_DECODE_LIMIT: usize = hodeco_codec::SUMMARY_DECODE_LIMIT;
pub const SUMMARY_MAX_CHARS: usize = hodeco_codec::SUMMARY_MAX_CHARS;

/// Character encoding used by the payload search input and the Hex view text
/// column. UTF-16 is exposed as two explicit modes so the byte order is never
/// guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextEncoding {
    #[default]
    Ascii,
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    pub const ALL: [Self; 4] = [Self::Ascii, Self::Utf8, Self::Utf16Le, Self::Utf16Be];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ascii => "ASCII",
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    /// Decodes just the characters whose first byte starts in `start..end`.
    ///
    /// Reading a little past `end` keeps a multi-byte character intact when it
    /// straddles the 16-byte row boundary. The character belongs to the row
    /// where it starts, so neighbouring rows never show a replacement glyph.
    pub fn decode_row(self, bytes: &[u8], start: usize, end: usize) -> String {
        if start >= end || start >= bytes.len() {
            return String::new();
        }
        let window_end = (end + 3).min(bytes.len());
        let encoding = if start == 0 {
            match self {
                Self::Utf16Le if bytes.starts_with(&[0xfe, 0xff]) => Self::Utf16Be,
                Self::Utf16Be if bytes.starts_with(&[0xff, 0xfe]) => Self::Utf16Le,
                _ => self,
            }
        } else {
            self
        };
        let mut window_start = start;
        match encoding {
            Self::Utf8 => {
                while window_start < window_end && bytes[window_start] & 0xc0 == 0x80 {
                    window_start += 1;
                }
            }
            Self::Utf16Le | Self::Utf16Be => {
                if window_start + 1 < window_end {
                    let little_endian = encoding == Self::Utf16Le;
                    let unit = if little_endian {
                        u16::from_le_bytes([bytes[window_start], bytes[window_start + 1]])
                    } else {
                        u16::from_be_bytes([bytes[window_start], bytes[window_start + 1]])
                    };
                    if (0xdc00..=0xdfff).contains(&unit) {
                        window_start += 2;
                    }
                }
            }
            Self::Ascii => {}
        }
        let window = &bytes[window_start..window_end];
        encoding
            .chars_with_offsets(window)
            .into_iter()
            .filter(|(offset, character)| window_start + *offset < end && *character != '\u{feff}')
            .map(|(_, character)| character)
            .collect()
    }

    fn chars_with_offsets(self, bytes: &[u8]) -> Vec<(usize, char)> {
        match self {
            Self::Ascii => bytes
                .iter()
                .enumerate()
                .map(|(index, byte)| (index, printable_ascii(*byte)))
                .collect(),
            Self::Utf8 => utf8_chars_lossy(bytes),
            Self::Utf16Le => utf16_chars_lossy(bytes, true),
            Self::Utf16Be => utf16_chars_lossy(bytes, false),
        }
    }
}

fn printable_ascii(byte: u8) -> char {
    if byte.is_ascii_graphic() || byte == b' ' {
        char::from(byte)
    } else {
        '.'
    }
}

fn printable_char(character: char) -> char {
    if character.is_control() {
        '.'
    } else {
        character
    }
}

fn utf8_chars_lossy(bytes: &[u8]) -> Vec<(usize, char)> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match std::str::from_utf8(&bytes[index..]) {
            Ok(text) => {
                result.extend(
                    text.char_indices()
                        .map(|(offset, character)| (index + offset, printable_char(character))),
                );
                break;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if valid > 0 {
                    let text = std::str::from_utf8(&bytes[index..index + valid])
                        .expect("valid_up_to guarantees valid UTF-8");
                    result
                        .extend(text.char_indices().map(|(offset, character)| {
                            (index + offset, printable_char(character))
                        }));
                    index += valid;
                }
                if index >= bytes.len() {
                    break;
                }
                result.push((index, '.'));
                let invalid = error.error_len().unwrap_or(1).max(1);
                index = (index + invalid).min(bytes.len());
            }
        }
    }
    result
}

fn utf16_chars_lossy(bytes: &[u8], little_endian: bool) -> Vec<(usize, char)> {
    let read = |index: usize| {
        let pair = [bytes[index], bytes[index + 1]];
        if little_endian {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    };
    let mut result = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() {
        let unit = read(index);
        if (0xd800..=0xdbff).contains(&unit)
            && index + 3 < bytes.len()
            && (0xdc00..=0xdfff).contains(&read(index + 2))
        {
            let low = read(index + 2);
            let code = 0x1_0000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
            result.push((
                index,
                char::from_u32(code).map(printable_char).unwrap_or('.'),
            ));
            index += 4;
            continue;
        }
        result.push((
            index,
            char::from_u32(u32::from(unit))
                .map(printable_char)
                .unwrap_or('.'),
        ));
        index += 2;
    }
    if index < bytes.len() {
        result.push((index, '.'));
    }
    result
}

/// Payload filter mode. The first four modes mirror [`TextEncoding`]; Binary
/// accepts hex bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PayloadMode {
    #[default]
    Ascii,
    Utf8,
    Utf16Le,
    Utf16Be,
    Binary,
}

impl PayloadMode {
    pub const ALL: [Self; 5] = [
        Self::Ascii,
        Self::Utf8,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Binary,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ascii => "ASCII",
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Binary => "Binary",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Ascii => "text to find in the payload",
            Self::Utf8 => "UTF-8 text to find in the payload",
            Self::Utf16Le => "text encoded as UTF-16 little-endian",
            Self::Utf16Be => "text encoded as UTF-16 big-endian",
            Self::Binary => "hex bytes, e.g. 01 03 00 15",
        }
    }

    pub fn is_binary(self) -> bool {
        self == Self::Binary
    }

    pub fn encode(self, input: &str) -> Result<Vec<u8>, String> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        match self {
            Self::Ascii => {
                if !input.is_ascii() {
                    return Err("ASCII search only accepts ASCII characters".to_string());
                }
                Ok(input.as_bytes().to_vec())
            }
            Self::Utf8 => Ok(input.as_bytes().to_vec()),
            Self::Utf16Le => Ok(input
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()),
            Self::Utf16Be => Ok(input
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()),
            Self::Binary => {
                let digits = input
                    .chars()
                    .filter(|character| character.is_ascii_hexdigit())
                    .count();
                if !digits.is_multiple_of(2) {
                    return Err("binary search needs an even number of hex digits".to_string());
                }
                hodeco_codec::parse_hex(input).map_err(|error| error.to_string())
            }
        }
    }
}

/// Normalizes user-entered hex into lowercase pairs separated by one space.
/// Non-hex characters are discarded, which makes binary search inputs and raw
/// payload fields self-correcting while typing or pasting.
pub fn normalize_hex_text(input: &str) -> String {
    let mut digits = String::with_capacity(input.len());
    let mut characters = input.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '0' && matches!(characters.peek(), Some('x' | 'X')) {
            characters.next();
            continue;
        }
        if character.is_ascii_hexdigit() {
            digits.push(character.to_ascii_lowercase());
        }
    }
    let mut output = String::with_capacity(digits.len() + digits.len() / 2);
    for (index, chunk) in digits.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            output.push(' ');
        }
        output.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    output
}

pub const MESSAGE_STATES: [MessageState; 6] = MessageState::ALL;

pub fn message_state_label(state: MessageState) -> &'static str {
    match state {
        MessageState::Incoming => "Incoming",
        MessageState::Outgoing => "Outgoing",
        MessageState::OutgoingPending => "Pending",
        MessageState::OutgoingFailed => "Failed",
        MessageState::OutgoingRejected => "Rejected",
        MessageState::OutgoingTimedOut => "Timed out",
    }
}

pub fn service_ref(service: &ServiceInfo) -> ServiceRef {
    match &service.alias {
        Some(alias) => ServiceRef::Alias {
            alias: alias.clone(),
        },
        None => ServiceRef::Key {
            protocol: service.protocol,
            transport: service.transport,
            entry: service.entry.clone(),
        },
    }
}

/// Readable fallback used by tables and message rows.
pub fn service_ref_label(reference: &ServiceRef) -> String {
    match reference {
        ServiceRef::Alias { alias } => alias.clone(),
        ServiceRef::Key {
            protocol, entry, ..
        } => format!("{}/{}", protocol_id_label(*protocol), entry),
    }
}

/// Full identifier shown in details and destructive confirmations.
pub fn service_key_label(service: &ServiceInfo) -> String {
    service_key_text(service.protocol, service.transport, &service.entry)
}

pub fn composite_key(reference: &ServiceRef) -> String {
    match reference {
        ServiceRef::Alias { alias } => alias.clone(),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => service_key_text(*protocol, *transport, entry),
    }
}

fn service_key_text(protocol: ProtocolId, transport: TransportId, entry: &str) -> String {
    format!(
        "{}/{}/{}",
        protocol_id_label(protocol),
        transport_id_label(transport),
        entry
    )
}

/// Compares two service references by the service they resolve to.
///
/// The API returns stable composite keys while pickers and older catalogs use
/// aliases. Both forms therefore have to match the same service entry.
pub fn refs_match(services: &[ServiceInfo], left: &ServiceRef, right: &ServiceRef) -> bool {
    if left == right {
        return true;
    }
    match (find_service(services, left), find_service(services, right)) {
        (Some(left), Some(right)) => {
            left.protocol == right.protocol
                && left.transport == right.transport
                && left.entry == right.entry
        }
        _ => false,
    }
}

/// Returns the alias form for a service that has an alias, or the original
/// reference when the service cannot be resolved.
pub fn canonical_service_ref(services: &[ServiceInfo], reference: &ServiceRef) -> ServiceRef {
    find_service(services, reference)
        .map(service_ref)
        .unwrap_or_else(|| reference.clone())
}

/// Canonicalizes task trigger and action service references and removes
/// duplicate trigger services.
pub fn normalize_task_services(services: &[ServiceInfo], task: &mut TaskDefinition) {
    for trigger in &mut task.triggers {
        let TaskTrigger::Message(trigger) = trigger else {
            continue;
        };
        let mut normalized = Vec::with_capacity(trigger.services.len());
        for service in trigger.services.drain(..) {
            let service = canonical_service_ref(services, &service);
            if normalized
                .iter()
                .any(|existing| refs_match(services, existing, &service))
            {
                continue;
            }
            normalized.push(service);
        }
        trigger.services = normalized;
    }
    for action in &mut task.actions {
        if let ActionKind::Message(action) = &mut action.kind {
            action.message.service = canonical_service_ref(services, &action.message.service);
        }
    }
}

/// Canonicalizes state target service references.
pub fn normalize_state_services(services: &[ServiceInfo], state: &mut StateDefinition) {
    for target in &mut state.targets {
        target.service = canonical_service_ref(services, &target.service);
    }
}

pub fn find_service<'a>(
    services: &'a [ServiceInfo],
    reference: &ServiceRef,
) -> Option<&'a ServiceInfo> {
    match reference {
        ServiceRef::Alias { alias } => services
            .iter()
            .find(|service| service.alias.as_deref() == Some(alias.as_str())),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => services.iter().find(|service| {
            service.protocol == *protocol
                && service.transport == *transport
                && service.entry == *entry
        }),
    }
}

pub fn find_service_mut<'a>(
    services: &'a mut [ServiceInfo],
    reference: &ServiceRef,
) -> Option<&'a mut ServiceInfo> {
    match reference {
        ServiceRef::Alias { alias } => services
            .iter_mut()
            .find(|service| service.alias.as_deref() == Some(alias.as_str())),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => services.iter_mut().find(|service| {
            service.protocol == *protocol
                && service.transport == *transport
                && service.entry == *entry
        }),
    }
}

pub fn display_service(services: &[ServiceInfo], reference: &ServiceRef) -> String {
    if let ServiceRef::Key {
        protocol, entry, ..
    } = reference
    {
        if let Some(service) = find_service(services, reference)
            && let Some(alias) = &service.alias
        {
            return alias.clone();
        }
        format!("{}/{}", protocol_id_label(*protocol), entry)
    } else {
        service_ref_label(reference)
    }
}

/// Protocols with an empty transport list expose no compatibility metadata and
/// are treated as unrestricted.
pub fn protocol_supports_transport(
    protocols: &[ProtocolInfo],
    protocol: ProtocolId,
    transport: TransportId,
) -> bool {
    protocols
        .iter()
        .find(|candidate| candidate.id == protocol)
        .is_none_or(|candidate| {
            candidate.transports.is_empty() || candidate.transports.contains(&transport)
        })
}

pub fn supported_transports<'a>(
    protocols: &[ProtocolInfo],
    protocol: ProtocolId,
    transports: &'a [TransportInfo],
) -> Vec<&'a TransportInfo> {
    transports
        .iter()
        .filter(|transport| protocol_supports_transport(protocols, protocol, transport.id))
        .collect()
}

/// Resolves the protocol of a service reference without assuming a specific
/// protocol. Composite keys carry the protocol directly; aliases are resolved
/// against the current service list.
pub fn service_protocol(services: &[ServiceInfo], reference: &ServiceRef) -> Option<ProtocolId> {
    match reference {
        ServiceRef::Key { protocol, .. } => Some(*protocol),
        ServiceRef::Alias { .. } => {
            find_service(services, reference).map(|service| service.protocol)
        }
    }
}

pub fn message_protocol(services: &[ServiceInfo], message: &Message) -> Option<ProtocolId> {
    service_protocol(services, &message.service)
}

pub type MessageParser = fn(&[u8], FrameOrigin) -> hodeco_codec::parsed::DecodeResult;

fn decode_zwave(payload: &[u8], origin: FrameOrigin) -> hodeco_codec::parsed::DecodeResult {
    zwave::decode_with_origin(payload, origin)
}

fn decode_zigbee(payload: &[u8], _origin: FrameOrigin) -> hodeco_codec::parsed::DecodeResult {
    zigbee::decode(payload)
}

/// Finds the protocol-specific decoder for a protocol ID.
pub fn parser_for_protocol(protocol: ProtocolId) -> Option<MessageParser> {
    match protocol {
        catalog::PROTOCOL_ZWAVE => Some(decode_zwave),
        catalog::PROTOCOL_ZIGBEE => Some(decode_zigbee),
        _ => None,
    }
}

/// Converts a list-response message row into the inline compact message using
/// the response-local service table.
pub fn message_from_row(
    row: hodeco_contract::api::rows::MessageRow,
    services: &[hodeco_contract::domain::ServiceKey],
) -> Option<Message> {
    let service = services.get(row.service)?;
    Some(Message {
        id: row.id,
        time: row.time,
        service: ServiceRef::from(service),
        state: row.state,
        payload: row.payload,
    })
}

pub fn messages_from_rows(
    rows: Vec<hodeco_contract::api::rows::MessageRow>,
    services: &[hodeco_contract::domain::ServiceKey],
) -> Vec<Message> {
    rows.into_iter()
        .filter_map(|row| message_from_row(row, services))
        .collect()
}

pub fn service_info_from_definition(
    definition: hodeco_contract::api::models::ServiceDefinition,
) -> ServiceInfo {
    ServiceInfo {
        alias: definition.alias,
        protocol: definition.protocol,
        transport: definition.transport,
        entry: definition.entry,
        status: hodeco_contract::domain::ServiceStatus {
            state: hodeco_contract::domain::ServiceState::Stopped,
            error: None,
            detail: None,
        },
        params: definition.params,
    }
}

#[allow(clippy::type_complexity)]
pub fn catalog_to_infos(
    catalog: hodeco_contract::api::payloads::ProtocolsCatalogResult,
) -> (
    Vec<ProtocolInfo>,
    Vec<TransportInfo>,
    HashMap<(ProtocolId, TransportId), Vec<hodeco_contract::domain::ParamDef>>,
) {
    let mut transports = Vec::new();
    for transport in &catalog.transports {
        transports.push(TransportInfo {
            id: transport.id,
            name: transport
                .name
                .clone()
                .unwrap_or_else(|| transport_id_label(transport.id).to_string()),
            description: transport.description.clone(),
            params: Vec::new(),
        });
    }
    let mut protocols = Vec::new();
    let mut params = HashMap::new();
    for protocol in &catalog.protocols {
        let mut protocol_transports = Vec::new();
        let mut merged = Vec::new();
        for transport in &protocol.transports {
            protocol_transports.push(transport.id);
            params.insert((protocol.id, transport.id), transport.params.clone());
            for param in &transport.params {
                if !merged
                    .iter()
                    .any(|candidate: &hodeco_contract::domain::ParamDef| {
                        candidate.name == param.name
                    })
                {
                    merged.push(param.clone());
                }
            }
        }
        protocols.push(ProtocolInfo {
            id: protocol.id,
            name: protocol
                .name
                .clone()
                .unwrap_or_else(|| protocol_id_label(protocol.id).to_string()),
            description: protocol.description.clone(),
            transports: protocol_transports,
            params: merged,
        });
    }
    (protocols, transports, params)
}

pub fn state_info_from_row(
    row: StateListRow,
    services: &[hodeco_contract::domain::ServiceKey],
) -> Option<StateInfo> {
    let point_count = row
        .targets
        .iter()
        .map(|target| (target.addresses.len() * target.probes.len().max(1)) as u32)
        .sum();
    let targets = row
        .targets
        .into_iter()
        .filter_map(|target| {
            let service = services.get(target.service)?;
            Some(StateTarget {
                id: target.id,
                name: target.name,
                service: ServiceRef::from(service),
                addresses: target.addresses,
                interval: target.interval.map(HumanDuration::from_millis),
                deprioritize_on_update: target.deprioritize_on_update,
                probes: target.probes,
            })
        })
        .collect();
    Some(StateInfo {
        state: StateDefinition {
            id: row.id,
            name: row.name,
            description: row.description,
            enabled: row.enabled,
            history: StateHistoryConfig {
                max_size: Size::from_bytes(row.history.max_bytes),
                max_rows: row.history.max_rows,
            },
            targets,
        },
        point_count,
        error_count: 0,
        last_observed: None,
        next_poll: None,
    })
}

pub fn apply_state_status(info: &mut StateInfo, status: &StateStatusRow) {
    info.point_count = status.probes;
    info.error_count = status.error_count;
    info.last_observed = status.last_observed;
    info.next_poll = status.next_poll;
}

pub fn state_record_from_log_row(
    row: StateLogRow,
    states: &[hodeco_contract::api::rows::StateRow],
    services: &[hodeco_contract::domain::ServiceKey],
    probes: &[hodeco_contract::api::rows::ProbeRow],
) -> Option<StateRecord> {
    let probe = probes.get(row.probe)?;
    let state = states.get(probe.state)?;
    let service = services.get(probe.service)?;
    Some(StateRecord {
        id: row.id,
        time: row.time,
        state_id: state.id.clone(),
        target_id: probe.target_id.clone(),
        probe_id: probe.probe_id.clone(),
        device: row.device,
        service: ServiceRef::from(service),
        source: row.source,
        message_id: row.message_id,
        payload: row.payload,
    })
}

pub fn state_latest_points(
    latest: hodeco_contract::api::payloads::StatesLatestResult,
) -> Vec<StateLatestPoint> {
    latest
        .points
        .into_iter()
        .filter_map(|point| {
            let probe = latest.probes.get(point.probe)?;
            let state = latest.states.get(probe.state)?;
            let service = latest.services.get(probe.service)?;
            let record = point.id.map(|id| StateRecord {
                id,
                time: point.time.unwrap_or_else(Utc::now),
                state_id: state.id.clone(),
                target_id: probe.target_id.clone(),
                probe_id: probe.probe_id.clone(),
                device: point.device.clone(),
                service: ServiceRef::from(service),
                source: point
                    .source
                    .unwrap_or(hodeco_contract::domain::StateSource::Polled),
                message_id: point.message_id,
                payload: point.payload.unwrap_or_default(),
            });
            Some(StateLatestPoint {
                state_id: state.id.clone(),
                target_id: probe.target_id.clone(),
                probe_id: probe.probe_id.clone(),
                device: point.device,
                service: ServiceRef::from(service),
                record,
                next_poll: point.next_poll,
                last_error: point.last_error,
            })
        })
        .collect()
}

fn message_trigger_from_row(
    row: hodeco_contract::api::models::MessageTriggerListRow,
    services: &[hodeco_contract::domain::ServiceKey],
) -> MessageTrigger {
    MessageTrigger {
        id: row.id,
        when: row.when,
        states: row.states,
        directions: row.directions,
        protocols: row
            .protocols
            .into_iter()
            .filter_map(catalog::protocol_name)
            .map(str::to_string)
            .collect(),
        transports: row
            .transports
            .into_iter()
            .filter_map(catalog::transport_name)
            .map(str::to_string)
            .collect(),
        services: row
            .services
            .into_iter()
            .filter_map(|index| services.get(index).map(ServiceRef::from))
            .collect(),
        payload: row.payload,
    }
}

fn task_action_from_row(
    row: TaskActionListRow,
    services: &[hodeco_contract::domain::ServiceKey],
) -> TaskAction {
    let kind = if let Some(command) = row.command {
        ActionKind::Command(CommandAction {
            command,
            args: row.args,
            output: row.output,
        })
    } else if let Some(message) = row.message {
        ActionKind::Message(MessageAction {
            message: MessageActionPayload {
                service: services
                    .get(message.service)
                    .map(ServiceRef::from)
                    .unwrap_or(ServiceRef::Alias {
                        alias: String::new(),
                    }),
                payload: message.payload,
                ttl: message.ttl.map(HumanDuration::from_millis),
            },
        })
    } else if let Some(thing_write) = row.thing_write {
        ActionKind::ThingWrite(thing_write)
    } else if let Some(thing_invoke) = row.thing_invoke {
        ActionKind::ThingInvoke(thing_invoke)
    } else if let Some(delay) = row.delay {
        ActionKind::Delay(DelayAction {
            delay: HumanDuration::from_millis(delay),
            jitter: row.jitter.map(HumanDuration::from_millis),
        })
    } else {
        ActionKind::TaskEnabled(row.task_enabled.unwrap_or(TaskEnabledAction {
            task: String::new(),
            enabled: false,
        }))
    };
    TaskAction { id: row.id, kind }
}

pub fn task_info_from_row(
    row: TaskListRow,
    services: &[hodeco_contract::domain::ServiceKey],
) -> TaskInfo {
    let triggers = row
        .triggers
        .into_iter()
        .map(|trigger| match trigger {
            TaskTriggerListRow::Message(trigger) => {
                TaskTrigger::Message(message_trigger_from_row(trigger, services))
            }
            TaskTriggerListRow::Schedule(trigger) => TaskTrigger::Schedule(trigger),
            TaskTriggerListRow::Http(trigger) => TaskTrigger::Http(trigger),
            TaskTriggerListRow::Thing(trigger) => TaskTrigger::Thing(trigger.into()),
        })
        .collect();
    TaskInfo {
        task: TaskDefinition {
            id: row.id,
            name: row.name,
            description: row.description,
            labels: row.labels,
            enabled: row.enabled,
            fail_fast: row.fail_fast,
            run_timeout: HumanDuration::from_millis(row.run_timeout),
            max_runs_per_minute: row.max_runs_per_minute,
            history: TaskHistoryConfig {
                max_size: Size::from_bytes(row.history.max_bytes),
                max_rows: row.history.max_rows,
            },
            triggers,
            actions: row
                .actions
                .into_iter()
                .map(|action| task_action_from_row(action, services))
                .collect(),
            next: row.next,
        },
        running: false,
        running_run_id: None,
        last_run: None,
        next: None,
        suppressed_runs: 0,
        last_suppressed_reason: None,
    }
}

pub fn apply_task_status(info: &mut TaskInfo, status: &TaskStatusRow) {
    info.running = status.running;
    info.running_run_id = status.running_run_id;
    info.last_run = status.last_run.clone();
    info.next = status.next.clone();
    info.suppressed_runs = status.suppressed_runs;
    info.last_suppressed_reason = status.last_suppressed_reason.clone();
}

pub fn run_summary_from_row(
    row: RunRow,
    tasks: &[TaskRow],
    triggers: &[TriggerRow],
) -> Option<RunSummary> {
    let task = tasks.get(row.task)?;
    let trigger = triggers.get(row.trigger)?;
    Some(RunSummary {
        id: row.id,
        task_id: task.id.clone(),
        time: row.time,
        started_at: row.started_at,
        delayed_until: row.delayed_until,
        finished_at: row.finished_at,
        trigger: TriggerRef {
            id: trigger.id.clone(),
            kind: trigger.kind,
        },
        outcome: row.outcome,
        action_count: row.action_count,
        next_count: row.next_count,
        error: row.error,
    })
}

pub fn run_summaries(
    rows: Vec<RunRow>,
    tasks: &[TaskRow],
    triggers: &[TriggerRow],
) -> Vec<RunSummary> {
    rows.into_iter()
        .filter_map(|row| run_summary_from_row(row, tasks, triggers))
        .collect()
}

pub fn schedule_info_from_definition(definition: ScheduleDefinition) -> ScheduleInfo {
    ScheduleInfo {
        schedule: definition,
        next: None,
        used_by: Vec::new(),
    }
}

pub fn apply_schedule_status(info: &mut ScheduleInfo, status: &ScheduleStatusRow) {
    info.next = status.next.clone();
    info.used_by = status.used_by.clone();
}

pub fn command_info_from_definition(definition: CommandDefinition) -> CommandInfo {
    CommandInfo {
        command: definition,
        used_by: Vec::new(),
    }
}

pub fn apply_command_status(info: &mut CommandInfo, status: &CommandStatusRow) {
    info.used_by = status.used_by.clone();
}

pub fn api_command_definition(definition: ApiCommandDefinition) -> CommandDefinition {
    CommandDefinition::from(definition)
}

pub fn api_task_run_to_domain(
    run: hodeco_contract::api::models::TaskRun,
) -> hodeco_contract::domain::TaskRun {
    use hodeco_contract::domain as d;
    let action_count = run.actions.len() as u32;
    let next_count = run.next_tasks.len() as u32;
    let actions = run
        .actions
        .into_iter()
        .map(|action| d::RunAction {
            id: action.id,
            started_at: action.started_at,
            finished_at: action.finished_at,
            status: action.status,
            command: action.command,
            message: action.message.map(|message| d::RunMessageAction {
                service: message.service,
                payload: message.payload,
                message_id: message.message_id,
                ttl: message.ttl.map(HumanDuration::from_millis),
            }),
            delay: action.delay.map(|delay| d::RunDelayAction {
                duration: HumanDuration::from_millis(delay.duration),
                jitter: delay.jitter.map(HumanDuration::from_millis),
            }),
            task_enabled: action.task_enabled,
            thing_write: action.thing_write,
            thing_invoke: action.thing_invoke,
            error: action.error,
        })
        .collect();
    d::TaskRun {
        summary: d::RunSummary {
            id: run.id,
            task_id: run.task_id,
            time: run.time,
            started_at: run.started_at,
            delayed_until: run.delayed_until,
            finished_at: run.finished_at,
            trigger: d::TriggerRef {
                id: run.trigger.id().to_string(),
                kind: run.trigger.kind(),
            },
            outcome: run.outcome,
            action_count,
            next_count,
            error: run.error.as_ref().map(|error| error.message.clone()),
        },
        trigger: run.trigger,
        actions,
        selector: run.selector,
        next_tasks: run.next_tasks,
        skipped_next: run.skipped_next,
        chain: run.chain,
        error: run.error,
    }
}

pub fn message_origin(message: &Message) -> FrameOrigin {
    match message.state.direction() {
        hodeco_contract::domain::MessageDirection::Incoming => FrameOrigin::Incoming,
        hodeco_contract::domain::MessageDirection::Outgoing => FrameOrigin::Outgoing,
    }
}

pub fn message_parser(services: &[ServiceInfo], message: &Message) -> Option<MessageParser> {
    message_protocol(services, message).and_then(parser_for_protocol)
}

/// The browser-side Parsed view is available for protocols with a decoder.
pub fn message_has_parser(services: &[ServiceInfo], message: &Message) -> bool {
    message_parser(services, message).is_some()
}

/// Effective network IDs a service can be referenced by: alias and canonical
/// protocol/transport/entry key.
pub fn service_network_ids(service: &ServiceInfo) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(alias) = service.alias.as_deref()
        && !alias.is_empty()
    {
        ids.push(alias.to_string());
    }
    ids.push(format!(
        "{}/{}/{}",
        protocol_id_label(service.protocol),
        transport_id_label(service.transport),
        service.entry
    ));
    ids
}

/// Human label for a thing: title with optional location.
pub fn thing_label(info: &ThingInfo) -> String {
    match info
        .location
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(location) => format!("{} ({location})", info.title),
        None => info.title.clone(),
    }
}

/// Finds a thing bound to a Z-Wave node on the referenced service.
pub fn thing_for_zwave_node<'a>(
    things: &'a std::collections::BTreeMap<String, ThingInfo>,
    services: &[ServiceInfo],
    reference: &ServiceRef,
    node: u8,
) -> Option<&'a ThingInfo> {
    let service = find_service(services, reference);
    let mut network_ids = Vec::new();
    match reference {
        ServiceRef::Alias { alias } => network_ids.push(alias.clone()),
        ServiceRef::Key {
            protocol,
            transport,
            entry,
        } => network_ids.push(format!(
            "{}/{}/{}",
            protocol_id_label(*protocol),
            transport_id_label(*transport),
            entry
        )),
    }
    if let Some(service) = service {
        network_ids.extend(service_network_ids(service));
    }
    things
        .values()
        .find(|&info| {
            info.bindings.values().any(|binding| {
                binding.node == Some(node)
                    && network_ids
                        .iter()
                        .any(|network| network == &binding.network)
            })
        })
        .map(|v| v as _)
}

/// Known Z-Wave nodes derived from gateway things for the selected services.
pub fn known_zwave_nodes(
    things: &std::collections::BTreeMap<String, ThingInfo>,
    services: &[ServiceInfo],
    selected: &[ServiceRef],
) -> Vec<(u8, String)> {
    let chosen: Vec<&ServiceInfo> = if selected.is_empty() {
        services
            .iter()
            .filter(|service| service.protocol == catalog::PROTOCOL_ZWAVE)
            .collect()
    } else {
        let mut chosen = Vec::new();
        for reference in selected {
            if let Some(service) = find_service(services, reference) {
                if service.protocol == catalog::PROTOCOL_ZWAVE {
                    chosen.push(service);
                }
            } else if matches!(
                reference,
                ServiceRef::Key { protocol, .. } if *protocol == catalog::PROTOCOL_ZWAVE
            ) {
                // Unresolved key references still have a canonical network id.
                return known_zwave_nodes_unresolved(things, selected);
            }
        }
        chosen
    };
    let mut nodes: Vec<(u8, String)> = Vec::new();
    for service in chosen {
        let ids = service_network_ids(service);
        for info in things.values() {
            for binding in info.bindings.values() {
                let Some(node) = binding.node else {
                    continue;
                };
                if ids.iter().any(|id| id == &binding.network)
                    && !nodes.iter().any(|(known, _)| *known == node)
                {
                    nodes.push((node, thing_label(info)));
                }
            }
        }
    }
    nodes.sort_by_key(|(node, _)| *node);
    nodes
}

fn known_zwave_nodes_unresolved(
    things: &std::collections::BTreeMap<String, ThingInfo>,
    selected: &[ServiceRef],
) -> Vec<(u8, String)> {
    let mut network_ids = Vec::new();
    for reference in selected {
        match reference {
            ServiceRef::Alias { alias } => network_ids.push(alias.clone()),
            ServiceRef::Key {
                protocol,
                transport,
                entry,
            } => network_ids.push(format!(
                "{}/{}/{}",
                protocol_id_label(*protocol),
                transport_id_label(*transport),
                entry
            )),
        }
    }
    let mut nodes: Vec<(u8, String)> = Vec::new();
    for info in things.values() {
        for binding in info.bindings.values() {
            let Some(node) = binding.node else {
                continue;
            };
            if network_ids.iter().any(|id| id == &binding.network)
                && !nodes.iter().any(|(known, _)| *known == node)
            {
                nodes.push((node, thing_label(info)));
            }
        }
    }
    nodes.sort_by_key(|(node, _)| *node);
    nodes
}

/// Human label for a Z-Wave command class.
pub fn command_class_label(class: &definitions::CommandClassDef) -> String {
    if class.commands.is_empty() {
        format!("{} (0x{:02x}) · raw only", class.name, class.id)
    } else {
        format!("{} (0x{:02x})", class.name, class.id)
    }
}

/// Command-class choices for a picker, optionally followed by the raw-bytes
/// escape hatch.
pub fn command_class_items(include_raw: bool) -> Vec<(Option<u8>, String)> {
    let mut items: Vec<(Option<u8>, String)> = definitions::bundled()
        .command_classes
        .iter()
        .map(|class| (Some(class.id), command_class_label(class)))
        .collect();
    if include_raw {
        items.push((None, "Raw command class bytes".to_string()));
    }
    items
}

/// Command-class choices that always name a class (no raw-bytes entry).
pub fn command_class_choices() -> Vec<(u8, String)> {
    definitions::bundled()
        .command_classes
        .iter()
        .map(|class| (class.id, command_class_label(class)))
        .collect()
}

/// Commands in one command class, formatted for a picker.
pub fn command_items_for(class_id: u8) -> Vec<(u8, String)> {
    definitions::bundled()
        .command_class(class_id)
        .map(|class| {
            class
                .commands
                .iter()
                .map(|command| {
                    (
                        command.id,
                        format!("{} (0x{class_id:02x}/0x{:02x})", command.name, command.id),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
struct CachedSummary {
    time: DateTime<Utc>,
    state: MessageState,
    protocol: Option<ProtocolId>,
    summary: String,
}

/// Reuses decoded message summaries across frames. A message's payload and ID
/// are immutable; state/time changes or a protocol change invalidate the entry.
#[derive(Debug, Clone, Default)]
pub struct MessageSummaryCache {
    entries: HashMap<uuid::Uuid, CachedSummary>,
}

impl MessageSummaryCache {
    const LIMIT: usize = 4096;

    pub fn summary(&mut self, services: &[ServiceInfo], message: &Message) -> String {
        let protocol = message_protocol(services, message);
        if let Some(cached) = self.entries.get(&message.id)
            && cached.time == message.time
            && cached.state == message.state
            && cached.protocol == protocol
        {
            return cached.summary.clone();
        }
        let summary = message_summary(services, message);
        if self.entries.len() >= Self::LIMIT && !self.entries.contains_key(&message.id) {
            self.entries.clear();
        }
        self.entries.insert(
            message.id,
            CachedSummary {
                time: message.time,
                state: message.state,
                protocol,
                summary: summary.clone(),
            },
        );
        summary
    }
}

pub fn message_summary(services: &[ServiceInfo], message: &Message) -> String {
    let payload = message.payload.as_slice();
    if payload.is_empty() {
        return "Empty payload".to_string();
    }

    // Protocol-specific summaries are opt-in. Any other protocol (including
    // one the UI has never seen before) is displayed as raw bytes only.
    let Some(parser) = message_parser(services, message) else {
        return format!("Raw payload · {} bytes", payload.len());
    };

    let sample_len = payload.len().min(SUMMARY_DECODE_LIMIT);
    let decoded = parser(&payload[..sample_len], message_origin(message));
    let mut summary = if decoded.frames.is_empty() {
        "Raw payload".to_string()
    } else {
        decoded.summary
    };

    if summary.chars().count() > SUMMARY_MAX_CHARS {
        summary = summary.chars().take(SUMMARY_MAX_CHARS).collect();
        summary.push('…');
    }
    if sample_len < payload.len() {
        summary.push_str(&format!(" · {} bytes total", payload.len()));
    }
    summary
}

pub fn message_preview(message: &Message, limit: usize) -> String {
    hex_preview(message.payload.as_slice(), limit)
}

/// Formats raw bytes as lowercase-space hex, truncating beyond `limit` bytes.
pub fn hex_preview(bytes: &[u8], limit: usize) -> String {
    if bytes.len() <= limit {
        spaced_hex(bytes)
    } else {
        format!("{} …", spaced_hex(&bytes[..limit]))
    }
}

/// Pretty-prints a value as JSON with a safe fallback when serialization fails.
pub fn pretty_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|error| format!("{{unprintable: {error}}}"))
}

/// Converts the UI-side Z-Wave filter spec into protocol-neutral payload
/// expression leaves for the gateway.
pub fn to_payload_expr(
    spec: &hodeco_zwave::filter::FilterSpec,
) -> Result<PayloadExpr, hodeco_zwave::filter::FilterError> {
    let conditions = spec.conditions()?;
    Ok(PayloadExpr::or(
        conditions
            .into_iter()
            .map(|condition| {
                PayloadExpr::and(
                    condition
                        .leaves
                        .into_iter()
                        .map(|leaf| PayloadExpr::leaf(PayloadOffset::At(leaf.offset), leaf.bytes))
                        .collect(),
                )
            })
            .collect(),
    ))
}

/// ANDs non-empty expressions. An empty list has no predicate.
pub fn and_payloads(mut expressions: Vec<PayloadExpr>) -> Option<PayloadExpr> {
    match expressions.len() {
        0 => None,
        1 => expressions.pop(),
        _ => Some(PayloadExpr::and(expressions)),
    }
}

/// Parses a comma/space/semicolon separated node list. Empty means any node.
pub fn parse_node_list(text: &str) -> Result<Vec<u8>, String> {
    let mut nodes = Vec::new();
    for part in text.split([',', ' ', ';']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some(node) = parse_node_id(part)? else {
            continue;
        };
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    Ok(nodes)
}

/// Parses the optional node box in a protocol filter. Empty means "any node".
pub fn parse_node_id(text: &str) -> Result<Option<u8>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let parsed = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16)
    } else {
        text.parse::<u8>()
    };
    parsed
        .map(Some)
        .map_err(|_| format!("invalid node ID '{text}' (expected 0–255)"))
}

pub fn format_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%H:%M:%S").to_string()
}

pub fn format_datetime(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn format_uptime(started_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - started_at).num_seconds().max(0);
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m {seconds}s")
    }
}

/// Formats a duration as milliseconds, seconds, `1m 20s`, or `2h 5m`.
pub fn format_duration(duration: chrono::TimeDelta) -> String {
    let seconds = duration.num_seconds().max(0);
    if seconds < 1 {
        format!("{} ms", duration.num_milliseconds().max(0))
    } else if seconds < 60 {
        format!("{seconds} s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60)
    }
}

/// Formats an age with at most two units and omits zero lower units.
pub fn format_age_seconds(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const YEAR: u64 = 365 * DAY;

    if seconds < MINUTE {
        return format!("{seconds}s");
    }
    if seconds < HOUR {
        let minutes = seconds / MINUTE;
        let seconds = seconds % MINUTE;
        return if seconds == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {seconds}s")
        };
    }
    if seconds < DAY {
        let hours = seconds / HOUR;
        let minutes = (seconds % HOUR) / MINUTE;
        return if minutes == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {minutes}m")
        };
    }
    if seconds < YEAR {
        let days = seconds / DAY;
        let hours = (seconds % DAY) / HOUR;
        return if hours == 0 {
            format!("{days}d")
        } else {
            format!("{days}d {hours}h")
        };
    }
    let years = seconds / YEAR;
    let days = (seconds % YEAR) / DAY;
    if days == 0 {
        format!("{years}y")
    } else {
        format!("{years}y {days}d")
    }
}

pub fn short_id(id: uuid::Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::utils::Base64Bytes;
    use uuid::Uuid;

    fn service(alias: Option<&str>, entry: &str) -> ServiceInfo {
        ServiceInfo {
            alias: alias.map(str::to_string),
            protocol: catalog::PROTOCOL_ZWAVE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: entry.to_string(),
            status: hodeco_contract::domain::ServiceStatus {
                state: hodeco_contract::domain::ServiceState::Running,
                error: None,
                detail: None,
            },
            params: Default::default(),
        }
    }

    fn message(payload: Vec<u8>) -> Message {
        Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(payload),
        }
    }

    #[test]
    fn state_age_uses_compact_units() {
        assert_eq!(format_age_seconds(0), "0s");
        assert_eq!(format_age_seconds(59), "59s");
        assert_eq!(format_age_seconds(60), "1m");
        assert_eq!(format_age_seconds(90), "1m 30s");
        assert_eq!(format_age_seconds(600), "10m");
        assert_eq!(format_age_seconds(3_599), "59m 59s");
        assert_eq!(format_age_seconds(3_600), "1h");
        assert_eq!(format_age_seconds(3_660), "1h 1m");
        assert_eq!(format_age_seconds(47_020), "13h 3m");
        assert_eq!(format_age_seconds(86_399), "23h 59m");
        assert_eq!(format_age_seconds(86_400), "1d");
        assert_eq!(format_age_seconds(90_000), "1d 1h");
        assert_eq!(format_age_seconds(604_800), "7d");
        assert_eq!(format_age_seconds(31_536_000), "1y");
        assert_eq!(format_age_seconds(34_560_000), "1y 35d");
    }

    #[test]
    fn payload_modes_encode_their_declared_encoding() {
        assert_eq!(PayloadMode::Ascii.encode("Hi").unwrap(), b"Hi");
        assert_eq!(PayloadMode::Utf8.encode("é").unwrap(), "é".as_bytes());
        assert_eq!(PayloadMode::Utf16Le.encode("A").unwrap(), vec![0x41, 0x00]);
        assert_eq!(PayloadMode::Utf16Be.encode("A").unwrap(), vec![0x00, 0x41]);
        assert_eq!(
            PayloadMode::Binary.encode("01 03 00 15").unwrap(),
            vec![1, 3, 0, 21]
        );
        assert!(PayloadMode::Ascii.encode("é").is_err());
        assert!(PayloadMode::Binary.encode("0").is_err());
    }

    #[test]
    fn hex_text_normalization_discards_noise_and_groups_pairs() {
        assert_eq!(normalize_hex_text("0x010A zz 0013"), "01 0a 00 13");
        assert_eq!(normalize_hex_text("1"), "1");
        assert_eq!(normalize_hex_text(""), "");
    }

    #[test]
    fn text_encodings_decode_hex_view_rows() {
        let decode =
            |encoding: TextEncoding, bytes: &[u8]| encoding.decode_row(bytes, 0, bytes.len());
        assert_eq!(decode(TextEncoding::Ascii, b"Hi\x00"), "Hi.");
        assert_eq!(decode(TextEncoding::Utf8, "hé".as_bytes()), "hé");
        assert_eq!(
            decode(TextEncoding::Utf16Le, &[0x41, 0x00, 0x42, 0x00]),
            "AB"
        );
        assert_eq!(
            decode(TextEncoding::Utf16Be, &[0x00, 0x41, 0x00, 0x42]),
            "AB"
        );
    }

    fn decode_rows(encoding: TextEncoding, bytes: &[u8]) -> String {
        (0..bytes.len())
            .step_by(16)
            .map(|start| encoding.decode_row(bytes, start, (start + 16).min(bytes.len())))
            .collect()
    }

    #[test]
    fn row_decoding_keeps_multibyte_characters_intact() {
        let russian = "HTTP/1.1 200 OK\r\n\r\nПривет, hodeco!";
        assert!(decode_rows(TextEncoding::Utf8, russian.as_bytes()).contains("Привет, hodeco!"));

        let japanese = "こんにちは世界";
        assert_eq!(
            decode_rows(TextEncoding::Utf8, japanese.as_bytes()),
            japanese
        );

        let mut utf16le = vec![0xff, 0xfe];
        utf16le.extend(japanese.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_rows(TextEncoding::Utf16Le, &utf16le), japanese);

        let mut utf16be = vec![0xfe, 0xff];
        utf16be.extend(japanese.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_rows(TextEncoding::Utf16Be, &utf16be), japanese);
    }

    #[test]
    fn labels_fall_back_to_composite_keys() {
        let services = vec![service(None, "COM3")];
        let reference = service_ref(&services[0]);
        assert_eq!(service_ref_label(&reference), "zwave/COM3");
        assert_eq!(display_service(&services, &reference), "zwave/COM3");
        assert_eq!(service_key_label(&services[0]), "zwave/serial/COM3");
    }

    #[test]
    fn resolves_aliases_for_composite_message_refs() {
        let services = vec![service(Some("ZW"), "COM4")];
        let reference = ServiceRef::Key {
            protocol: catalog::PROTOCOL_ZWAVE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        assert_eq!(display_service(&services, &reference), "ZW");
    }

    #[test]
    fn matches_aliases_and_composite_keys_for_the_same_service() {
        let services = vec![service(Some("ZW"), "COM4")];
        let alias = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let key = ServiceRef::Key {
            protocol: catalog::PROTOCOL_ZWAVE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        let other = ServiceRef::Key {
            protocol: catalog::PROTOCOL_ZWAVE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: "COM5".to_string(),
        };

        assert!(refs_match(&services, &alias, &key));
        assert!(refs_match(&services, &key, &alias));
        assert!(refs_match(&services, &alias, &alias));
        assert!(!refs_match(&services, &alias, &other));
        let nodes = known_zwave_nodes(
            &std::collections::BTreeMap::from([(
                "lamp".to_string(),
                ThingInfo {
                    id: "lamp".to_string(),
                    title: "Lamp".to_string(),
                    description: String::new(),
                    location: Some("Office".to_string()),
                    scopes: Vec::new(),
                    metadata: Default::default(),
                    history: None,
                    bindings: std::collections::BTreeMap::from([(
                        "main".to_string(),
                        hodeco_contract::api::things::ThingBindingDefinition {
                            network: "ZW".to_string(),
                            node: Some(5),
                            eui64: None,
                            endpoint: None,
                        },
                    )]),
                    properties: Default::default(),
                    actions: Default::default(),
                    events: Default::default(),
                    property_order: Vec::new(),
                    action_order: Vec::new(),
                    event_order: Vec::new(),
                },
            )]),
            &services,
            std::slice::from_ref(&alias),
        );
        assert_eq!(nodes, vec![(5, "Lamp (Office)".to_string())]);
        assert_eq!(
            thing_for_zwave_node(
                &std::collections::BTreeMap::from([(
                    "lamp".to_string(),
                    ThingInfo {
                        id: "lamp".to_string(),
                        title: "Lamp".to_string(),
                        description: String::new(),
                        location: None,
                        scopes: Vec::new(),
                        metadata: Default::default(),
                        history: None,
                        bindings: std::collections::BTreeMap::from([(
                            "main".to_string(),
                            hodeco_contract::api::things::ThingBindingDefinition {
                                network: "zwave/serial/COM4".to_string(),
                                node: Some(5),
                                eui64: None,
                                endpoint: None,
                            },
                        )]),
                        properties: Default::default(),
                        actions: Default::default(),
                        events: Default::default(),
                        property_order: Vec::new(),
                        action_order: Vec::new(),
                        event_order: Vec::new(),
                    },
                )]),
                &services,
                &key,
                5,
            )
            .map(|thing| thing.id.as_str()),
            Some("lamp")
        );
    }

    #[test]
    fn previews_truncate_long_payloads() {
        let message = message((0..20).collect());
        assert!(message_preview(&message, 8).ends_with('…'));
        assert_eq!(message_preview(&message, 20).split(' ').count(), 20);
    }

    #[test]
    fn normalizes_task_and_state_services_to_aliases() {
        let services = vec![service(Some("ZW"), "COM4")];
        let key = ServiceRef::Key {
            protocol: catalog::PROTOCOL_ZWAVE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        let alias = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let mut task = hodeco_contract::domain::TaskDefinition {
            triggers: vec![hodeco_contract::domain::TaskTrigger::Message(
                hodeco_contract::domain::MessageTrigger {
                    id: "motion".to_string(),
                    services: vec![key.clone(), alias.clone(), key.clone()],
                    ..Default::default()
                },
            )],
            actions: vec![hodeco_contract::domain::TaskAction {
                id: "notify".to_string(),
                kind: hodeco_contract::domain::ActionKind::Message(
                    hodeco_contract::domain::MessageAction {
                        message: hodeco_contract::domain::MessageActionPayload {
                            service: key.clone(),
                            payload: Default::default(),
                            ttl: None,
                        },
                    },
                ),
            }],
            ..hodeco_contract::domain::TaskDefinition::default()
        };
        normalize_task_services(&services, &mut task);
        let hodeco_contract::domain::TaskTrigger::Message(trigger) = &task.triggers[0] else {
            panic!("expected a message trigger");
        };
        assert_eq!(trigger.services, vec![alias.clone()]);
        let hodeco_contract::domain::ActionKind::Message(action) = &task.actions[0].kind else {
            panic!("expected a message action");
        };
        assert_eq!(action.message.service, alias);

        let mut state = hodeco_contract::domain::StateDefinition {
            targets: vec![hodeco_contract::domain::StateTarget {
                id: "switches".to_string(),
                name: "Switches".to_string(),
                service: key,
                addresses: vec!["5".to_string()],
                interval: None,
                deprioritize_on_update: false,
                probes: Vec::new(),
            }],
            ..Default::default()
        };
        normalize_state_services(&services, &mut state);
        assert_eq!(state.targets[0].service, alias);
    }

    #[test]
    fn task_list_rows_keep_thing_actions() {
        use hodeco_contract::domain::{ThingInvokeAction, ThingWriteEntry};
        let row = TaskListRow {
            id: "climate".to_string(),
            name: "Climate".to_string(),
            description: String::new(),
            labels: Vec::new(),
            enabled: true,
            fail_fast: false,
            run_timeout: 30_000,
            max_runs_per_minute: 10,
            history: hodeco_contract::api::models::TaskHistoryDefinition {
                max_bytes: 0,
                max_rows: 0,
            },
            triggers: Vec::new(),
            actions: vec![
                TaskActionListRow {
                    id: "write".to_string(),
                    command: None,
                    args: Vec::new(),
                    output: hodeco_contract::domain::OutputMode::Ignore,
                    message: None,
                    delay: None,
                    jitter: None,
                    task_enabled: None,
                    thing_write: Some(vec![ThingWriteEntry {
                        thing: "thermostat".to_string(),
                        property: "setpoint".to_string(),
                        value: serde_json::json!(22),
                    }]),
                    thing_invoke: None,
                },
                TaskActionListRow {
                    id: "toggle".to_string(),
                    command: None,
                    args: Vec::new(),
                    output: hodeco_contract::domain::OutputMode::Ignore,
                    message: None,
                    delay: None,
                    jitter: None,
                    task_enabled: None,
                    thing_write: None,
                    thing_invoke: Some(ThingInvokeAction {
                        thing: "lamp".to_string(),
                        action: "toggle".to_string(),
                        input: None,
                    }),
                },
            ],
            next: Vec::new(),
        };
        let info = task_info_from_row(row, &[]);
        assert!(matches!(
            info.task.actions[0].kind,
            hodeco_contract::domain::ActionKind::ThingWrite(_)
        ));
        assert!(matches!(
            info.task.actions[1].kind,
            hodeco_contract::domain::ActionKind::ThingInvoke(_)
        ));
    }

    #[test]
    fn parses_node_lists_for_the_pattern_helper() {
        assert_eq!(parse_node_list("2, 7; 9").unwrap(), vec![2, 7, 9]);
        assert_eq!(parse_node_list("").unwrap(), Vec::<u8>::new());
        assert!(parse_node_list("2, nope").is_err());
    }

    #[test]
    fn parses_optional_node_ids() {
        assert_eq!(parse_node_id("").unwrap(), None);
        assert_eq!(parse_node_id("5").unwrap(), Some(5));
        assert_eq!(parse_node_id("0x0A").unwrap(), Some(10));
        assert!(parse_node_id("300").is_err());
        assert!(parse_node_id("office").is_err());
    }

    #[test]
    fn large_messages_keep_summaries_bounded() {
        let services = vec![service(Some("ZW"), "COM4")];
        let message = message(vec![b'A'; 100_000]);
        let summary = message_summary(&services, &message);
        assert!(summary.contains("100000 bytes total"));
        assert!(summary.chars().count() <= SUMMARY_MAX_CHARS + 32);
    }

    #[test]
    fn non_zwave_messages_use_raw_summaries() {
        let services = vec![ServiceInfo {
            alias: Some("HTTP".to_string()),
            protocol: catalog::PROTOCOL_HTTP,
            transport: catalog::TRANSPORT_TCP,
            entry: "api.example.test:443".to_string(),
            status: hodeco_contract::domain::ServiceStatus {
                state: hodeco_contract::domain::ServiceState::Running,
                error: None,
                detail: None,
            },
            params: Default::default(),
        }];
        let message = Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: "HTTP".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![0x04, 0x00, 0x04, 0x03, 0x20, 0x01, 0x2d]),
        };
        assert_eq!(
            message_protocol(&services, &message),
            Some(catalog::PROTOCOL_HTTP)
        );
        assert_eq!(
            message_summary(&services, &message),
            "Raw payload · 7 bytes"
        );

        let mut unresolved = services.clone();
        unresolved.clear();
        assert_eq!(message_protocol(&unresolved, &message), None);
        assert_eq!(
            message_summary(&unresolved, &message),
            "Raw payload · 7 bytes"
        );
    }

    #[test]
    fn zigbee_messages_use_the_zigbee_parser() {
        let services = vec![ServiceInfo {
            alias: Some("ZB".to_string()),
            protocol: catalog::PROTOCOL_ZIGBEE,
            transport: catalog::TRANSPORT_SERIAL,
            entry: "COM5".to_string(),
            status: hodeco_contract::domain::ServiceStatus {
                state: hodeco_contract::domain::ServiceState::Running,
                error: None,
                detail: Some("EZSP v4 · stack 0x5410".to_string()),
            },
            params: Default::default(),
        }];
        let version = Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: "ZB".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![0x00, 0x80, 0x01, 0x00, 0x00, 0x04, 0x02, 0x10, 0x54]),
        };
        assert_eq!(
            message_protocol(&services, &version),
            Some(catalog::PROTOCOL_ZIGBEE)
        );
        assert!(message_summary(&services, &version).contains("EZSP v4"));

        let ack = Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: "ZB".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![0x81, 0x60, 0x59, 0x7e]),
        };
        assert_eq!(message_summary(&services, &ack), "ASH ACK · ack 1");
    }
}
