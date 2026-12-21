//! Z-Wave Serial API frame decoding.
//!
//! Frame grammar (control bytes, length, checksum) is handled here. Serial API
//! commands and command-class payloads are decoded from the bundled
//! [`definitions`](crate::definitions) table, so adding a command or field is a
//! data change rather than a decoder change.
//!
//! The decoder is deliberately tolerant: a payload may contain ACK/NAK bytes,
//! multiple concatenated frames, an incomplete frame, or arbitrary bytes. It
//! never panics on malformed input and always reports the raw ranges it saw.

use crate::definitions::{
    self, FieldDef, FieldFormat, FieldRole, FieldType, FrameDirection, LayoutField, PackedGroupDef,
    SerialCommandDef, ZWaveDefinitions,
};
pub use crate::framing::{
    FRAME_ACK, FRAME_CAN, FRAME_MAX_LENGTH, FRAME_MIN_LENGTH, FRAME_NAK, FRAME_REQUEST,
    FRAME_RESPONSE, FRAME_SOF, MAX_FRAME_BYTES, SERIAL_APPLICATION_COMMAND_HANDLER,
    SERIAL_GET_VERSION, SERIAL_SEND_DATA, SERIAL_SEND_DATA_MULTI, build_frame, checksum, request,
    response,
};
use hodeco_codec::hex::spaced_hex;
use hodeco_codec::parsed::{
    DecodeResult, DecodedField, DecodedFrame, FieldKind, FrameAddress, FrameKind, FrameOrigin,
};
use std::collections::BTreeMap;

pub fn serial_command_name(command: u8) -> Option<String> {
    let definitions = definitions::bundled();
    definitions
        .serial_command(command)
        .map(|definition| definition.name.to_string())
}

pub fn command_class_name(class: u8) -> Option<String> {
    let definitions = definitions::bundled();
    definitions
        .command_class(class)
        .map(|definition| definition.name.to_string())
}

/// Decodes a Z-Wave payload. The result is intended for display and never
/// fails; malformed sections are reported through `issues`.
pub fn decode(payload: &[u8]) -> DecodeResult {
    decode_internal(payload, None)
}

/// Decodes a Z-Wave payload with the message direction available. Outgoing
/// frames always use their request layout, even when their length also matches
/// a callback layout.
pub fn decode_with_origin(payload: &[u8], origin: FrameOrigin) -> DecodeResult {
    decode_internal(payload, Some(origin))
}

fn decode_internal(payload: &[u8], origin: Option<FrameOrigin>) -> DecodeResult {
    let definitions = definitions::bundled();
    let mut result = DecodeResult::default();
    let mut offset = 0;

    while offset < payload.len() {
        if payload[offset] == FRAME_SOF {
            if payload.len() - offset < 2 {
                result
                    .issues
                    .push(format!("incomplete frame header at offset 0x{offset:04x}"));
                result
                    .frames
                    .push(raw_frame(payload, offset, payload.len()));
                break;
            }

            let frame_length = payload[offset + 1] as usize;
            if !(FRAME_MIN_LENGTH..=FRAME_MAX_LENGTH).contains(&frame_length) {
                result.issues.push(format!(
                    "invalid frame length {frame_length} at offset 0x{offset:04x}"
                ));
                result.frames.push(raw_frame(payload, offset, offset + 1));
                offset += 1;
                continue;
            }

            let total = frame_length + 2;
            if payload.len() - offset < total {
                result.issues.push(format!(
                    "incomplete frame at offset 0x{offset:04x}: expected {total} bytes, found {}",
                    payload.len() - offset
                ));
                result
                    .frames
                    .push(raw_frame(payload, offset, payload.len()));
                break;
            }

            let frame_bytes = &payload[offset..offset + total];
            let checksum_index = total - 1;
            let expected = checksum(&frame_bytes[1..checksum_index]);
            let actual = frame_bytes[checksum_index];
            let checksum_ok = expected == actual;
            if !checksum_ok {
                result.issues.push(format!(
                    "invalid checksum at offset 0x{offset:04x}: expected 0x{expected:02x}, got 0x{actual:02x}"
                ));
            }
            result.frames.push(decode_data_frame(
                definitions,
                offset,
                frame_bytes,
                checksum_ok,
                origin,
                &mut result.issues,
            ));
            offset += total;
            continue;
        }

        if let Some(control) = definitions.control_frame(payload[offset]) {
            result
                .frames
                .push(control_frame(offset, control.name, control.kind));
            offset += 1;
            continue;
        }

        let start = offset;
        while offset < payload.len() && !is_frame_marker(definitions, payload[offset]) {
            offset += 1;
        }
        let skipped = offset - start;
        result.issues.push(format!(
            "unrecognised {skipped} byte(s) at offset 0x{start:04x}"
        ));
        result.frames.push(raw_frame(payload, start, offset));
    }

    result.summary = if result.frames.is_empty() {
        if payload.is_empty() {
            "Empty payload".to_string()
        } else {
            format!("Raw payload · {} bytes", payload.len())
        }
    } else {
        result
            .frames
            .iter()
            .map(|frame| frame.summary.clone())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    result
}

fn is_frame_marker(definitions: &ZWaveDefinitions, byte: u8) -> bool {
    byte == FRAME_SOF || definitions.control_frame(byte).is_some()
}

fn control_frame(offset: usize, name: &str, kind: definitions::ControlFrameKind) -> DecodedFrame {
    let kind = match kind {
        definitions::ControlFrameKind::Ack => FrameKind::Ack,
        definitions::ControlFrameKind::Nak => FrameKind::Nak,
        definitions::ControlFrameKind::Can => FrameKind::Can,
    };
    DecodedFrame {
        kind,
        range: offset..offset + 1,
        title: name.to_string(),
        summary: name.to_string(),
        checksum_ok: None,
        fields: vec![DecodedField {
            label: "Control".to_string(),
            value: name.to_string(),
            kind: FieldKind::Control,
            range: offset..offset + 1,
        }],
        address: FrameAddress::default(),
    }
}

fn raw_frame(payload: &[u8], start: usize, end: usize) -> DecodedFrame {
    let end = end.min(payload.len());
    DecodedFrame {
        kind: FrameKind::Unknown,
        range: start..end,
        title: "Unrecognised bytes".to_string(),
        summary: format!("Unrecognised bytes · {} byte(s)", end.saturating_sub(start)),
        checksum_ok: None,
        fields: vec![DecodedField {
            label: "Data".to_string(),
            value: spaced_hex(&payload[start..end]),
            kind: FieldKind::Value,
            range: start..end,
        }],
        address: FrameAddress::default(),
    }
}

fn decode_data_frame(
    definitions: &ZWaveDefinitions,
    offset: usize,
    frame: &[u8],
    checksum_ok: bool,
    origin: Option<FrameOrigin>,
    issues: &mut Vec<String>,
) -> DecodedFrame {
    let frame_length = frame[1] as usize;
    let frame_type = frame[2];
    let body = &frame[3..frame.len() - 1];
    let command = body.first().copied().unwrap_or_default();
    let data = body.get(1..).unwrap_or_default();
    let command_definition = definitions.serial_command(command);
    let command_name = command_definition
        .map(|definition| definition.name.to_string())
        .unwrap_or_else(|| format!("0x{command:02x}"));
    let type_name = frame_type_name(definitions, frame_type);
    let mut meta = DecodeMeta::default();

    let mut fields = vec![
        DecodedField {
            label: "SOF".to_string(),
            value: "0x01".to_string(),
            kind: FieldKind::Header,
            range: offset..offset + 1,
        },
        DecodedField {
            label: "Length".to_string(),
            value: frame_length.to_string(),
            kind: FieldKind::Length,
            range: offset + 1..offset + 2,
        },
        DecodedField {
            label: "Type".to_string(),
            value: format!("{type_name} (0x{frame_type:02x})"),
            kind: FieldKind::FrameType,
            range: offset + 2..offset + 3,
        },
        DecodedField {
            label: "Command".to_string(),
            value: format!("{command_name} (0x{command:02x})"),
            kind: FieldKind::Command,
            range: offset + 3..offset + 4,
        },
    ];

    let detail = decode_serial_command(
        definitions,
        &mut fields,
        command_definition,
        frame_type,
        data,
        offset + 4,
        origin,
        &mut meta,
        issues,
    );

    fields.push(DecodedField {
        label: "Checksum".to_string(),
        value: if checksum_ok {
            format!("0x{:02x} (valid)", frame[frame.len() - 1])
        } else {
            format!("0x{:02x} (invalid)", frame[frame.len() - 1])
        },
        kind: FieldKind::Checksum,
        range: offset + frame.len() - 1..offset + frame.len(),
    });

    let title = format!("{command_name} · {type_name}");
    DecodedFrame {
        kind: FrameKind::Data,
        range: offset..offset + frame.len(),
        summary: if detail.is_empty() {
            title.clone()
        } else {
            detail
        },
        title,
        checksum_ok: Some(checksum_ok),
        fields,
        address: FrameAddress {
            targets: meta.targets,
            source: meta.source,
            command_class: meta.command_class,
            command: meta.command,
        },
    }
}

/// Routing and command metadata populated while parsing fields.
#[derive(Debug, Default)]
struct DecodeMeta {
    targets: Vec<u8>,
    source: Option<u8>,
    command_class: Option<u8>,
    command: Option<u8>,
}

#[allow(clippy::too_many_arguments)]
fn decode_serial_command(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    command_definition: Option<&SerialCommandDef>,
    frame_type: u8,
    data: &[u8],
    data_offset: usize,
    origin: Option<FrameOrigin>,
    meta: &mut DecodeMeta,
    issues: &mut Vec<String>,
) -> String {
    let command_name = command_definition
        .map(|definition| definition.name)
        .unwrap_or("unknown command");
    let direction = definitions
        .frame_type(frame_type)
        .map(|definition| definition.direction);

    let Some(command_definition) = command_definition else {
        add_raw_data(fields, "Data", data, data_offset);
        return serial_fallback_summary(command_name, direction.map(LayoutKind::from));
    };

    let (layout, summary, kind) = match direction {
        Some(FrameDirection::Request) => {
            if origin != Some(FrameOrigin::Outgoing)
                && let Some(callback) = &command_definition.callback
                && callback.matches_length(data.len())
            {
                (callback.fields, callback.summary, LayoutKind::Callback)
            } else {
                (
                    command_definition.fields,
                    command_definition.request_summary,
                    LayoutKind::Request,
                )
            }
        }
        Some(FrameDirection::Response) => (
            command_definition.response_fields,
            command_definition.response_summary,
            LayoutKind::Response,
        ),
        None => {
            add_raw_data(fields, "Data", data, data_offset);
            return command_name.to_string();
        }
    };

    let context = format!("{} {kind}", command_definition.name);
    let parsed = decode_field_layout(
        definitions,
        fields,
        layout,
        data,
        data_offset,
        meta,
        issues,
        &context,
    );

    if layout.is_empty() && !data.is_empty() {
        add_raw_data(fields, "Data", data, data_offset);
    }

    if let Some(template) = summary {
        let rendered = render_template(template, &parsed.values, parsed.nested_summary.as_deref());
        if !rendered.is_empty() {
            return rendered;
        }
    }
    serial_fallback_summary(command_definition.name, Some(kind))
}

#[derive(Debug, Clone, Copy)]
enum LayoutKind {
    Request,
    Response,
    Callback,
}

impl From<FrameDirection> for LayoutKind {
    fn from(direction: FrameDirection) -> Self {
        match direction {
            FrameDirection::Request => Self::Request,
            FrameDirection::Response => Self::Response,
        }
    }
}

impl std::fmt::Display for LayoutKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request => formatter.write_str("request"),
            Self::Response => formatter.write_str("response"),
            Self::Callback => formatter.write_str("callback"),
        }
    }
}

fn serial_fallback_summary(command_name: &str, kind: Option<LayoutKind>) -> String {
    match kind {
        Some(LayoutKind::Request) => format!("{command_name} request"),
        Some(LayoutKind::Response) => format!("{command_name} response"),
        Some(LayoutKind::Callback) => format!("{command_name} callback"),
        None => command_name.to_string(),
    }
}

fn frame_type_name(definitions: &ZWaveDefinitions, frame_type: u8) -> String {
    definitions
        .frame_type(frame_type)
        .map(|definition| definition.name.to_string())
        .unwrap_or_else(|| "Unknown".to_string())
}

#[derive(Debug, Default)]
struct LayoutResult {
    values: BTreeMap<String, FieldValue>,
    nested_summary: Option<String>,
    consumed: usize,
}

#[derive(Debug, Clone, Default)]
struct FieldValue {
    text: String,
    number: Option<u64>,
}

#[derive(Debug, Default)]
struct NestedCommand {
    summary: Option<String>,
}

fn collect_layout_fields<'a>(layout: &'a [LayoutField], map: &mut BTreeMap<&'a str, &'a FieldDef>) {
    for item in layout {
        match item {
            LayoutField::Field(field) => {
                map.insert(field.name, field);
            }
            LayoutField::Group(group) => {
                for field in group.fields {
                    map.insert(field.name, field);
                }
            }
        }
    }
}

fn resolve_length(field: Option<&FieldDef>, raw: u64) -> usize {
    if let Some(field) = field
        && let Some(value) = field
            .values
            .iter()
            .find(|candidate| u64::from(candidate.value) == raw)
        && let Some(length) = value.length
    {
        return length;
    }
    raw as usize
}

fn signed_group_value(raw: u64, length: usize) -> i64 {
    match length {
        1 => i64::from(raw as i8),
        2 => i64::from(raw as i16),
        4 => i64::from(raw as i32),
        _ => raw as i64,
    }
}

fn decode_group_value(
    field: &FieldDef,
    raw: u64,
    length: usize,
    values: &BTreeMap<String, FieldValue>,
) -> FieldValue {
    match field.kind {
        FieldType::Bool => FieldValue {
            text: if raw == 0 { "Off" } else { "On" }.to_string(),
            number: Some(raw),
        },
        FieldType::Enum => enum_value(field, raw, length, values),
        FieldType::Flags => {
            let names = field
                .values
                .iter()
                .filter(|candidate| conditions_match(candidate.when, values))
                .filter(|candidate| raw & u64::from(candidate.value) != 0)
                .map(|candidate| candidate.name)
                .collect::<Vec<_>>();
            let text = if names.is_empty() {
                format!("0x{raw:0width$x}", width = length * 2)
            } else if field.raw_suffix {
                format!(
                    "{} (0x{raw:0width$x})",
                    names.join(", "),
                    width = length * 2
                )
            } else {
                names.join(", ")
            };
            FieldValue {
                text,
                number: Some(raw),
            }
        }
        FieldType::Int => {
            let value = signed_group_value(raw, length);
            FieldValue {
                text: signed_field_text(field, value, values),
                number: None,
            }
        }
        FieldType::Uint8
        | FieldType::Uint16
        | FieldType::Uint32
        | FieldType::Node
        | FieldType::Duration
        | FieldType::TxOptions
        | FieldType::CallbackId => numeric_value(field, Some(raw), length, values),
        _ => FieldValue {
            text: raw.to_string(),
            number: Some(raw),
        },
    }
}

fn enum_value(
    field: &FieldDef,
    raw: u64,
    length: usize,
    values: &BTreeMap<String, FieldValue>,
) -> FieldValue {
    let known = select_enum_name(field, raw, values);
    let text = match (known, field.raw_suffix) {
        (Some(name), true) => format!("{name} (0x{raw:0width$x})", width = length * 2),
        (Some(name), false) => name.to_string(),
        (None, _) => format!(
            "{} (0x{raw:0width$x})",
            field.unknown.unwrap_or("Unknown"),
            width = length * 2
        ),
    };
    FieldValue {
        text,
        number: Some(raw),
    }
}

fn select_enum_name<'a>(
    field: &'a FieldDef,
    raw: u64,
    values: &BTreeMap<String, FieldValue>,
) -> Option<&'a str> {
    let mut selected: Option<(&str, usize)> = None;
    for candidate in field.values {
        if u64::from(candidate.value) != raw || !conditions_match(candidate.when, values) {
            continue;
        }
        let specificity = candidate.when.len();
        if selected.is_none_or(|(_, current)| specificity > current) {
            selected = Some((candidate.name, specificity));
        }
    }
    selected.map(|(name, _)| name)
}

fn conditions_match(conditions: &[(&str, &[u64])], values: &BTreeMap<String, FieldValue>) -> bool {
    conditions.iter().all(|(name, expected)| {
        values
            .get(*name)
            .and_then(|value| value.number)
            .is_some_and(|value| expected.contains(&value))
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_group(
    group: &PackedGroupDef,
    fields: &mut Vec<DecodedField>,
    data: &[u8],
    data_offset: usize,
    parsed: &mut LayoutResult,
    issues: &mut Vec<String>,
    context: &str,
) -> usize {
    let length = group.length;
    if length == 0 || length > 8 {
        issues.push(format!(
            "{context}: group '{}' has unsupported length {length}",
            group.group
        ));
        return 0;
    }
    if data.len() < length {
        issues.push(format!(
            "{context}: group '{}' needs {length} byte(s) at offset 0x{:04x}, found {}",
            group.group,
            data_offset,
            data.len()
        ));
        return data.len();
    }
    let mut raw = 0u64;
    for byte in &data[..length] {
        raw = (raw << 8) | u64::from(*byte);
    }
    for field in group.fields {
        let Some(mask) = field.mask else {
            issues.push(format!(
                "{context}: packed field '{}' has no mask",
                field.name
            ));
            continue;
        };
        if mask == 0 || field.shift >= 64 {
            issues.push(format!(
                "{context}: packed field '{}' has an invalid mask/shift",
                field.name
            ));
            continue;
        }
        let value = (raw & mask) >> field.shift;
        let decoded = decode_group_value(field, value, length, &parsed.values);
        fields.push(DecodedField {
            label: field.label.to_string(),
            value: decoded.text.clone(),
            kind: field_kind(field),
            range: data_offset..data_offset + length,
        });
        if !field.name.is_empty() {
            parsed.values.insert(field.name.to_string(), decoded);
        }
    }
    length
}

#[allow(clippy::too_many_arguments)]
fn decode_field_layout(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    layout: &[LayoutField],
    data: &[u8],
    data_offset: usize,
    meta: &mut DecodeMeta,
    issues: &mut Vec<String>,
    context: &str,
) -> LayoutResult {
    let mut parsed = LayoutResult::default();
    let mut cursor = 0;
    let mut field_lookup = BTreeMap::new();
    collect_layout_fields(layout, &mut field_lookup);

    for item in layout {
        let field = match item {
            LayoutField::Field(field) => field,
            LayoutField::Group(group) => {
                let length = decode_group(
                    group,
                    fields,
                    &data[cursor..],
                    data_offset + cursor,
                    &mut parsed,
                    issues,
                    context,
                );
                cursor = cursor.saturating_add(length).min(data.len());
                continue;
            }
        };

        if !field.combine.is_empty() {
            let Some(value) = combine_value(field, &parsed.values) else {
                issues.push(format!(
                    "{context}: cannot compute {} from earlier fields",
                    field.label
                ));
                continue;
            };
            let decoded = decode_group_value(field, value, 1, &parsed.values);
            fields.push(DecodedField {
                label: field.label.to_string(),
                value: decoded.text.clone(),
                kind: field_kind(field),
                range: data_offset + cursor..data_offset + cursor,
            });
            if !field.name.is_empty() {
                parsed.values.insert(field.name.to_string(), decoded);
            }
            continue;
        }

        if field.remaining {
            let bytes = &data[cursor..];
            if field.required && bytes.is_empty() {
                issues.push(format!(
                    "{context}: missing {} at offset 0x{:04x}",
                    field.label,
                    data_offset + cursor
                ));
            }
            if !bytes.is_empty()
                && let Some(summary) = decode_field_payload(
                    definitions,
                    fields,
                    field,
                    bytes,
                    data_offset + cursor,
                    &mut parsed,
                    meta,
                    issues,
                    context,
                )
            {
                parsed.nested_summary = Some(summary);
            }
            cursor = data.len();
            continue;
        }

        let mut length = match field.kind.fixed_width() {
            Some(width) => width,
            None => {
                if let Some(source) = field.length_from {
                    match parsed.values.get(source).and_then(|value| value.number) {
                        Some(length) => resolve_length(field_lookup.get(source).copied(), length),
                        None => {
                            issues.push(format!(
                                "{context}: {} has unknown length source '{source}'",
                                field.label
                            ));
                            break;
                        }
                    }
                } else if let Some(source) = field.count_from {
                    match parsed.values.get(source).and_then(|value| value.number) {
                        Some(count) => count as usize,
                        None => {
                            issues.push(format!(
                                "{context}: {} has unknown count source '{source}'",
                                field.label
                            ));
                            break;
                        }
                    }
                } else if let Some(length) = field.length {
                    length
                } else {
                    // Unconstrained byte fields consume the rest of the layout.
                    data.len().saturating_sub(cursor)
                }
            }
        };

        let available = data.len().saturating_sub(cursor);
        let fixed_width = field.kind.fixed_width();
        if length > available {
            if available > 0 || field.required {
                issues.push(format!(
                    "{context}: {} needs {length} byte(s) at offset 0x{:04x}, found {available}",
                    field.label,
                    data_offset + cursor
                ));
            }
            if fixed_width.is_some() {
                // A partial fixed-width value cannot be decoded without guessing.
                break;
            }
            length = available;
        }

        if fixed_width.is_some() && length == 0 {
            if field.required {
                issues.push(format!(
                    "{context}: missing {} at offset 0x{:04x}",
                    field.label,
                    data_offset + cursor
                ));
            }
            break;
        }

        if fixed_width.is_none() && length == 0 {
            if field.required {
                issues.push(format!(
                    "{context}: missing {} at offset 0x{:04x}",
                    field.label,
                    data_offset + cursor
                ));
            }
            continue;
        }

        let bytes = &data[cursor..cursor + length];
        if let Some(summary) = decode_field_payload(
            definitions,
            fields,
            field,
            bytes,
            data_offset + cursor,
            &mut parsed,
            meta,
            issues,
            context,
        ) {
            parsed.nested_summary = Some(summary);
        }

        cursor += length;
    }

    parsed.consumed = cursor;
    parsed
}

#[allow(clippy::too_many_arguments)]
fn decode_field_payload(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    offset: usize,
    parsed: &mut LayoutResult,
    meta: &mut DecodeMeta,
    issues: &mut Vec<String>,
    context: &str,
) -> Option<String> {
    match field.role {
        FieldRole::NodeInfo => decode_node_info(
            definitions,
            fields,
            field,
            bytes,
            offset,
            parsed,
            issues,
            context,
        ),
        FieldRole::CommandClassList => {
            decode_command_class_list(definitions, fields, field, bytes, offset, parsed)
        }
        FieldRole::NodeBitmask => decode_node_bitmask(fields, field, bytes, offset, parsed),
        FieldRole::FunctionBitmask => {
            decode_function_bitmask(definitions, fields, field, bytes, offset, parsed)
        }
        _ => {
            if field.kind == FieldType::CommandClassData {
                let nested =
                    decode_command_class(definitions, fields, bytes, offset, meta, issues, context);
                return nested.summary;
            }
            push_field(fields, field, bytes, offset, parsed, meta);
        }
    }
    None
}

fn push_field(
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    offset: usize,
    parsed: &mut LayoutResult,
    meta: &mut DecodeMeta,
) {
    let value = decode_field_value(field, bytes, &parsed.values);
    fields.push(DecodedField {
        label: field.label.to_string(),
        value: value.text.clone(),
        kind: field_kind(field),
        range: offset..offset + bytes.len(),
    });

    if !field.name.is_empty() {
        parsed.values.insert(field.name.to_string(), value);
    }

    match field.role {
        FieldRole::Target | FieldRole::Broadcast => {
            if let Some(node) = bytes.first() {
                meta.targets.push(*node);
            }
        }
        FieldRole::Targets => {
            meta.targets.extend_from_slice(bytes);
        }
        FieldRole::Source => {
            meta.source = bytes.first().copied();
        }
        FieldRole::Value
        | FieldRole::Length
        | FieldRole::CommandClass
        | FieldRole::Cluster
        | FieldRole::Profile
        | FieldRole::Group
        | FieldRole::SourceEndpoint
        | FieldRole::DestinationEndpoint
        | FieldRole::Payload
        | FieldRole::DestinationType
        | FieldRole::RxStatus
        | FieldRole::TxStatus
        | FieldRole::NodeInfo
        | FieldRole::CommandClassList
        | FieldRole::NodeBitmask
        | FieldRole::FunctionBitmask => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_node_info(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    data_offset: usize,
    parsed: &mut LayoutResult,
    issues: &mut Vec<String>,
    context: &str,
) {
    if bytes.is_empty() {
        if field.required {
            issues.push(format!(
                "{context}: missing {} at offset 0x{:04x}",
                field.label, data_offset
            ));
        }
        return;
    }

    let status = parsed.values.get("status").and_then(|value| value.number);
    // ApplicationUpdate carries a node information frame at 0x84. Add, remove,
    // and controller-change callbacks carry one at adding/removing slave or
    // controller statuses.
    let carries_node_info = status.is_none_or(|status| matches!(status, 0x03 | 0x04 | 0x84));
    if !carries_node_info {
        push_raw_node_info(fields, field, bytes, data_offset, parsed);
        return;
    }
    if bytes.len() < 3 {
        issues.push(format!(
            "{context}: {} needs at least 3 bytes at offset 0x{:04x}, found {}",
            field.label,
            data_offset,
            bytes.len()
        ));
        push_raw_node_info(fields, field, bytes, data_offset, parsed);
        return;
    }

    let basic = bytes[0];
    let generic = bytes[1];
    let specific = bytes[2];
    fields.push(DecodedField {
        label: "Basic device class".to_string(),
        value: named_device_class(basic_device_class_name(basic), basic),
        kind: FieldKind::Value,
        range: data_offset..data_offset + 1,
    });
    fields.push(DecodedField {
        label: "Generic device class".to_string(),
        value: named_device_class(generic_device_class_name(generic), generic),
        kind: FieldKind::Value,
        range: data_offset + 1..data_offset + 2,
    });
    fields.push(DecodedField {
        label: "Specific device class".to_string(),
        value: format!("0x{specific:02x}"),
        kind: FieldKind::Value,
        range: data_offset + 2..data_offset + 3,
    });

    let classes = &bytes[3..];
    let control_mark = classes.iter().position(|class| *class == 0xEF);
    let supported_end = control_mark.unwrap_or(classes.len());
    let supported = &classes[..supported_end];
    if !supported.is_empty() {
        fields.push(DecodedField {
            label: "Command classes".to_string(),
            value: command_class_list(definitions, supported),
            kind: FieldKind::CommandClass,
            range: data_offset + 3..data_offset + 3 + supported.len(),
        });
    }
    if let Some(mark) = control_mark {
        let controlled = &classes[mark + 1..];
        if !controlled.is_empty() {
            fields.push(DecodedField {
                label: "Controlled command classes".to_string(),
                value: command_class_list(definitions, controlled),
                kind: FieldKind::CommandClass,
                range: data_offset + 3 + mark + 1..data_offset + bytes.len(),
            });
        }
    }

    if !field.name.is_empty() {
        parsed.values.insert(
            field.name.to_string(),
            FieldValue {
                text: spaced_hex(bytes),
                number: None,
            },
        );
    }
}

fn push_raw_node_info(
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    data_offset: usize,
    parsed: &mut LayoutResult,
) {
    fields.push(DecodedField {
        label: field.label.to_string(),
        value: spaced_hex(bytes),
        kind: FieldKind::Value,
        range: data_offset..data_offset + bytes.len(),
    });
    if !field.name.is_empty() {
        parsed.values.insert(
            field.name.to_string(),
            FieldValue {
                text: spaced_hex(bytes),
                number: None,
            },
        );
    }
}

fn named_device_class(name: Option<&str>, value: u8) -> String {
    match name {
        Some(name) => format!("{name} (0x{value:02x})"),
        None => format!("0x{value:02x}"),
    }
}

fn basic_device_class_name(value: u8) -> Option<&'static str> {
    match value {
        0x01 => Some("Controller"),
        0x02 => Some("Static Controller"),
        0x03 => Some("Slave"),
        0x04 => Some("Routing Slave"),
        _ => None,
    }
}

fn generic_device_class_name(value: u8) -> Option<&'static str> {
    match value {
        0x01 => Some("Generic Controller"),
        0x02 => Some("Static Controller"),
        0x03 => Some("AV Control Point"),
        0x04 => Some("Display"),
        0x05 => Some("Network Extender"),
        0x06 => Some("Appliance"),
        0x07 => Some("Sensor Notification"),
        0x08 => Some("Thermostat"),
        0x09 => Some("Window Covering"),
        0x0F => Some("Repeater Slave"),
        0x10 => Some("Binary Switch"),
        0x11 => Some("Multilevel Switch"),
        0x12 => Some("Remote Switch"),
        0x13 => Some("Toggle Switch"),
        0x15 => Some("ZIP Node"),
        0x16 => Some("Ventilation"),
        0x17 => Some("Security Panel"),
        0x18 => Some("Wall Controller"),
        0x20 => Some("Binary Sensor"),
        0x21 => Some("Multilevel Sensor"),
        0x30 => Some("Pulse Meter"),
        0x31 => Some("Meter"),
        0x40 => Some("Entry Control"),
        0x50 => Some("Semi-Interoperable"),
        0xA1 => Some("Alarm Sensor"),
        0xFF => Some("Non-Interoperable"),
        _ => None,
    }
}

fn decode_command_class_list(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    offset: usize,
    parsed: &mut LayoutResult,
) {
    let control_mark = bytes.iter().position(|class| *class == 0xEF);
    let supported_end = control_mark.unwrap_or(bytes.len());
    let supported = &bytes[..supported_end];
    if !supported.is_empty() {
        fields.push(DecodedField {
            label: "Command classes".to_string(),
            value: command_class_list(definitions, supported),
            kind: FieldKind::CommandClass,
            range: offset..offset + supported.len(),
        });
    }
    if let Some(mark) = control_mark {
        let controlled = &bytes[mark + 1..];
        if !controlled.is_empty() {
            fields.push(DecodedField {
                label: "Controlled command classes".to_string(),
                value: command_class_list(definitions, controlled),
                kind: FieldKind::CommandClass,
                range: offset + mark + 1..offset + bytes.len(),
            });
        }
    }
    if !field.name.is_empty() {
        parsed.values.insert(
            field.name.to_string(),
            FieldValue {
                text: spaced_hex(bytes),
                number: None,
            },
        );
    }
}

fn decode_node_bitmask(
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    offset: usize,
    parsed: &mut LayoutResult,
) {
    let base = field.node_base.unwrap_or(1).saturating_add(
        field
            .node_base_from
            .and_then(|name| parsed.values.get(name))
            .and_then(|value| value.number)
            .unwrap_or(0)
            .saturating_mul(field.node_base_multiplier.unwrap_or(1)),
    );
    let nodes = bytes
        .iter()
        .enumerate()
        .flat_map(|(byte_index, byte)| {
            let byte = *byte;
            (0..8u32).filter_map(move |bit| {
                (byte & (1u8 << bit) != 0)
                    .then_some(base + (byte_index as u64) * 8 + u64::from(bit))
            })
        })
        .collect::<Vec<_>>();
    let text = if nodes.is_empty() {
        "None".to_string()
    } else {
        nodes
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    fields.push(DecodedField {
        label: field.label.to_string(),
        value: text.clone(),
        kind: FieldKind::Node,
        range: offset..offset + bytes.len(),
    });
    if !field.name.is_empty() {
        parsed
            .values
            .insert(field.name.to_string(), FieldValue { text, number: None });
    }
}

fn decode_function_bitmask(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    field: &FieldDef,
    bytes: &[u8],
    offset: usize,
    parsed: &mut LayoutResult,
) {
    let functions = bytes
        .iter()
        .enumerate()
        .flat_map(|(byte_index, byte)| {
            let byte = *byte;
            (0..8u32).filter_map(move |bit| {
                (byte & (1u8 << bit) != 0).then_some(byte_index * 8 + bit as usize + 1)
            })
        })
        .map(|function| {
            u8::try_from(function)
                .ok()
                .and_then(|id| definitions.serial_command(id))
                .map(|definition| definition.name.to_string())
                .unwrap_or_else(|| format!("0x{function:02x}"))
        })
        .collect::<Vec<_>>();
    let text = if functions.is_empty() {
        "None".to_string()
    } else {
        functions.join(", ")
    };
    fields.push(DecodedField {
        label: field.label.to_string(),
        value: text.clone(),
        kind: FieldKind::Value,
        range: offset..offset + bytes.len(),
    });
    if !field.name.is_empty() {
        parsed
            .values
            .insert(field.name.to_string(), FieldValue { text, number: None });
    }
}

fn command_class_list(definitions: &ZWaveDefinitions, classes: &[u8]) -> String {
    classes
        .iter()
        .map(|class| {
            definitions
                .command_class(*class)
                .map(|definition| definition.name.to_string())
                .unwrap_or_else(|| format!("0x{class:02x}"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn decode_field_value(
    field: &FieldDef,
    bytes: &[u8],
    values: &BTreeMap<String, FieldValue>,
) -> FieldValue {
    match field.kind {
        FieldType::Node => numeric_value(field, bytes.first().copied().map(u64::from), 1, values),
        FieldType::Uint8 => numeric_value(field, bytes.first().copied().map(u64::from), 1, values),
        FieldType::Uint16 => {
            let value = (bytes.len() >= 2).then(|| {
                let mut value = [0u8; 2];
                value.copy_from_slice(&bytes[..2]);
                field.endian.read_unsigned(&value)
            });
            numeric_value(field, value, 2, values)
        }
        FieldType::Uint32 => {
            let value = (bytes.len() >= 4).then(|| {
                let mut value = [0u8; 4];
                value.copy_from_slice(&bytes[..4]);
                field.endian.read_unsigned(&value)
            });
            numeric_value(field, value, 4, values)
        }
        FieldType::Int => {
            let value = if matches!(bytes.len(), 1 | 2 | 4) {
                Some(field.endian.read_signed(bytes))
            } else {
                None
            };
            value.map_or_else(
                || FieldValue {
                    text: spaced_hex(bytes),
                    number: None,
                },
                |value| FieldValue {
                    text: signed_field_text(field, value, values),
                    number: None,
                },
            )
        }
        FieldType::Uint => {
            let value = field.endian.read_unsigned(bytes);
            numeric_value(field, Some(value), bytes.len().max(1), values)
        }
        FieldType::Bool => {
            let value = bytes.first().copied().unwrap_or_default();
            FieldValue {
                text: if value == 0 { "Off" } else { "On" }.to_string(),
                number: Some(u64::from(value)),
            }
        }
        FieldType::Enum => {
            let value = bytes.first().copied().unwrap_or_default();
            match field.format {
                FieldFormat::Hex => FieldValue {
                    text: format!("0x{value:02x}"),
                    number: Some(u64::from(value)),
                },
                FieldFormat::Decimal => FieldValue {
                    text: value.to_string(),
                    number: Some(u64::from(value)),
                },
                _ => {
                    let masked = u64::from(value) & field.mask.unwrap_or(u64::from(u8::MAX));
                    enum_value(field, masked, 1, values)
                }
            }
        }
        FieldType::Flags => {
            let value = bytes.first().copied().unwrap_or_default();
            let names = field
                .values
                .iter()
                .filter(|candidate| conditions_match(candidate.when, values))
                .filter(|candidate| value & candidate.value != 0)
                .map(|candidate| candidate.name)
                .collect::<Vec<_>>();
            let text = if names.is_empty() {
                format!("0x{value:02x}")
            } else if field.raw_suffix {
                format!("{} (0x{value:02x})", names.join(", "))
            } else {
                names.join(", ")
            };
            FieldValue {
                text,
                number: Some(u64::from(value)),
            }
        }
        FieldType::Duration => {
            numeric_value(field, bytes.first().copied().map(u64::from), 1, values)
        }
        FieldType::TxOptions | FieldType::CallbackId => {
            numeric_value(field, bytes.first().copied().map(u64::from), 1, values)
        }
        FieldType::NodeList => FieldValue {
            text: bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            number: None,
        },
        FieldType::Text => FieldValue {
            text: String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .trim_end()
                .to_string(),
            number: None,
        },
        FieldType::Hex | FieldType::CommandClassData => FieldValue {
            text: spaced_hex(bytes),
            number: None,
        },
    }
}

fn numeric_value(
    field: &FieldDef,
    value: Option<u64>,
    width: usize,
    values: &BTreeMap<String, FieldValue>,
) -> FieldValue {
    let Some(value) = value else {
        return FieldValue::default();
    };
    FieldValue {
        text: format_numeric(field, value, width, values),
        number: Some(value),
    }
}

fn format_numeric(
    field: &FieldDef,
    value: u64,
    width: usize,
    values: &BTreeMap<String, FieldValue>,
) -> String {
    let format = match field.format {
        FieldFormat::Default => match field.kind {
            FieldType::Duration => FieldFormat::Duration,
            FieldType::TxOptions => FieldFormat::TxOptions,
            FieldType::CallbackId => FieldFormat::Hex,
            _ => FieldFormat::Decimal,
        },
        format => format,
    };
    match format {
        FieldFormat::Hex => format!("0x{value:0width$x}", width = width * 2),
        FieldFormat::TxOptions => {
            let names = field
                .values
                .iter()
                .filter(|candidate| conditions_match(candidate.when, values))
                .filter(|candidate| value & u64::from(candidate.value) != 0)
                .map(|candidate| candidate.name)
                .collect::<Vec<_>>();
            let raw = format!("0x{value:0width$x}", width = width * 2);
            if names.is_empty() {
                raw
            } else {
                format!("{} ({raw})", names.join(", "))
            }
        }
        FieldFormat::Level => level_value(value as u8),
        FieldFormat::Duration => dimming_duration(value as u8),
        FieldFormat::MeterRateScale => meter_rate_scale(value as u8),
        FieldFormat::ZWavePlusIcon => format_z_wave_plus_icon(field, value),
        FieldFormat::Decimal | FieldFormat::Default => match decimal_precision(field, values) {
            Some(precision) => format_scaled(i128::from(value), precision),
            None => value.to_string(),
        },
    }
}

fn signed_field_text(
    field: &FieldDef,
    value: i64,
    values: &BTreeMap<String, FieldValue>,
) -> String {
    match decimal_precision(field, values) {
        Some(precision) => format_scaled(i128::from(value), precision),
        None => value.to_string(),
    }
}

fn decimal_precision(field: &FieldDef, values: &BTreeMap<String, FieldValue>) -> Option<u32> {
    let source = field.precision_from?;
    let precision = values.get(source)?.number?;
    u32::try_from(precision)
        .ok()
        .filter(|precision| *precision <= 18)
}

fn format_scaled(value: i128, precision: u32) -> String {
    if precision == 0 {
        return value.to_string();
    }
    // Insert the decimal point into the integer's text form. The value never
    // passes through a floating-point type, so no rounding can occur.
    let sign = if value < 0 { "-" } else { "" };
    let precision = precision as usize;
    let mut digits = value.unsigned_abs().to_string();
    if digits.len() <= precision {
        digits.insert_str(0, &"0".repeat(precision + 1 - digits.len()));
    }
    let point = digits.len() - precision;
    digits.insert(point, '.');
    format!("{sign}{digits}")
}

fn combine_value(field: &FieldDef, values: &BTreeMap<String, FieldValue>) -> Option<u64> {
    let mut result = 0u64;
    for source in field.combine {
        let value = values.get(source.field)?.number?;
        result |= value.checked_shl(u32::from(source.shift))?;
    }
    Some(result)
}

fn field_kind(field: &FieldDef) -> FieldKind {
    match field.role {
        FieldRole::Length => FieldKind::Length,
        FieldRole::Target | FieldRole::Targets | FieldRole::Source | FieldRole::Broadcast => {
            FieldKind::Node
        }
        FieldRole::CommandClass => FieldKind::CommandClass,
        FieldRole::Value
        | FieldRole::Cluster
        | FieldRole::Profile
        | FieldRole::Group
        | FieldRole::SourceEndpoint
        | FieldRole::DestinationEndpoint
        | FieldRole::Payload
        | FieldRole::DestinationType
        | FieldRole::RxStatus
        | FieldRole::TxStatus
        | FieldRole::NodeInfo
        | FieldRole::CommandClassList
        | FieldRole::NodeBitmask
        | FieldRole::FunctionBitmask => match field.kind {
            FieldType::Node | FieldType::NodeList => FieldKind::Node,
            FieldType::CommandClassData => FieldKind::CommandClass,
            _ => FieldKind::Value,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_command_class(
    definitions: &ZWaveDefinitions,
    fields: &mut Vec<DecodedField>,
    data: &[u8],
    data_offset: usize,
    meta: &mut DecodeMeta,
    issues: &mut Vec<String>,
    context: &str,
) -> NestedCommand {
    let Some(class) = data.first().copied() else {
        return NestedCommand::default();
    };
    let class_definition = definitions.command_class(class);
    let class_name = class_definition
        .map(|definition| definition.name.to_string())
        .unwrap_or_else(|| format!("Unknown 0x{class:02x}"));
    meta.command_class = Some(class);
    fields.push(DecodedField {
        label: "Command class".to_string(),
        value: format!("{class_name} (0x{class:02x})"),
        kind: FieldKind::CommandClass,
        range: data_offset..data_offset + 1,
    });

    let Some(command) = data.get(1).copied() else {
        return NestedCommand {
            summary: Some(class_name),
        };
    };
    let command_definition = class_definition.and_then(|definition| {
        definition
            .commands
            .iter()
            .find(|candidate| candidate.id == command)
    });
    let command_name = command_definition
        .map(|definition| definition.name.to_string())
        .unwrap_or_else(|| format!("0x{command:02x}"));
    meta.command = Some(command);
    fields.push(DecodedField {
        label: "CC command".to_string(),
        value: format!("{command_name} (0x{command:02x})"),
        kind: FieldKind::CommandClass,
        range: data_offset + 1..data_offset + 2,
    });

    let values = &data[2..];
    let Some(command_definition) = command_definition else {
        add_raw_data(fields, "CC data", values, data_offset + 2);
        return NestedCommand {
            summary: Some(format!("{class_name} {command_name}")),
        };
    };

    let command_context = format!("{context}: {class_name} {command_name}");
    let parsed = decode_field_layout(
        definitions,
        fields,
        command_definition.fields,
        values,
        data_offset + 2,
        meta,
        issues,
        &command_context,
    );
    let leftover = values.len().saturating_sub(parsed.consumed);
    if leftover > 0 {
        add_raw_data(
            fields,
            "CC data",
            &values[parsed.consumed..],
            data_offset + 2 + parsed.consumed,
        );
    }

    let detail = command_definition
        .summary
        .map(|template| render_template(template, &parsed.values, None))
        .unwrap_or_default();
    let summary = if detail.is_empty() {
        format!("{class_name} {command_name}")
    } else {
        format!("{class_name} {command_name} · {detail}")
    };
    NestedCommand {
        summary: Some(summary),
    }
}

fn add_raw_data(fields: &mut Vec<DecodedField>, label: &str, data: &[u8], offset: usize) {
    if data.is_empty() {
        return;
    }
    fields.push(DecodedField {
        label: label.to_string(),
        value: spaced_hex(data),
        kind: FieldKind::Value,
        range: offset..offset + data.len(),
    });
}

fn render_template(
    template: &str,
    values: &BTreeMap<String, FieldValue>,
    nested_summary: Option<&str>,
) -> String {
    let mut result = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        let Some(end) = rest[start + 1..].find('}') else {
            result.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let token = &rest[start + 1..start + 1 + end];
        let (name, modifier) = token
            .split_once(':')
            .map_or((token, None), |(name, modifier)| (name, Some(modifier)));
        let value = if name == "commandClassSummary" {
            nested_summary.unwrap_or_default().to_string()
        } else if let Some(field) = values.get(name) {
            match modifier {
                Some("number") => field
                    .number
                    .map(|number| number.to_string())
                    .unwrap_or_else(|| field.text.clone()),
                Some("hex") => field
                    .number
                    .map(|number| format!("0x{number:02x}"))
                    .unwrap_or_else(|| field.text.clone()),
                _ => field.text.clone(),
            }
        } else {
            String::new()
        };
        result.push_str(&value);
        rest = &rest[start + 1 + end + 1..];
    }
    result.push_str(rest);
    trim_summary(result)
}

fn trim_summary(mut text: String) -> String {
    loop {
        text = text.trim().to_string();
        let trimmed = text
            .trim_end_matches(|character: char| {
                character.is_whitespace() || matches!(character, '·' | ',' | ':')
            })
            .to_string();
        if trimmed == text {
            return text;
        }
        text = trimmed;
    }
}

fn level_value(value: u8) -> String {
    match value {
        0x00 => "Off (0%)".to_string(),
        0xff => "On (100%)".to_string(),
        value if value <= 99 => format!("{value}%"),
        value => format!("0x{value:02x}"),
    }
}

fn dimming_duration(value: u8) -> String {
    match value {
        0x00 => "instant".to_string(),
        0x01..=0x7f => format!("{value} s"),
        0x80..=0xfe => format!("{} min", value - 0x7f),
        _ => "factory default".to_string(),
    }
}

fn meter_rate_scale(value: u8) -> String {
    format!("rate {}, scale {}", value & 0x03, (value >> 2) & 0x07)
}

fn format_z_wave_plus_icon(field: &FieldDef, value: u64) -> String {
    let Ok(icon) = u16::try_from(value) else {
        return format!("0x{value:04x}");
    };
    match z_wave_plus_icon_name(icon) {
        Some(name) if field.raw_suffix => format!("{name} (0x{icon:04x})"),
        Some(name) => name.to_string(),
        None => format!("{} (0x{icon:04x})", field.unknown.unwrap_or("Unknown icon")),
    }
}

fn z_wave_plus_icon_name(value: u16) -> Option<&'static str> {
    match value {
        0x0000 => Some("Unassigned"),
        0x0100 => Some("Central controller"),
        0x0200 => Some("Simple display"),
        0x0300 => Some("Door lock keypad"),
        0x0400 => Some("Fan switch"),
        0x0500 => Some("Gateway"),
        0x0600 => Some("Light dimmer switch"),
        0x0601 => Some("Light dimmer plug-in"),
        0x0602 => Some("Light dimmer switch wall outlet"),
        0x0603 => Some("Light dimmer switch ceiling outlet"),
        0x0604 => Some("Light dimmer switch wall lamp"),
        0x0605 => Some("Light dimmer switch lamp post high"),
        0x0606 => Some("Light dimmer switch lamp post low"),
        0x0607 => Some("Light dimmer switch DIN rail module"),
        0x0700 => Some("On/off power switch"),
        0x0701 => Some("On/off power switch plug-in"),
        0x0702 => Some("On/off power switch wall outlet"),
        0x0703 => Some("On/off power switch ceiling outlet"),
        0x0704 => Some("On/off power switch wall lamp"),
        0x0705 => Some("On/off power switch lamp post high"),
        0x0706 => Some("On/off power switch lamp post low"),
        0x0707 => Some("On/off power switch DIN rail module"),
        0x0800 => Some("Power strip"),
        0x08FF => Some("Power strip individual outlet"),
        0x0900 => Some("AV remote control"),
        0x0A00 => Some("Multi-purpose remote control"),
        0x0B00 => Some("Remote control simple"),
        0x0B01 => Some("Remote control simple keyfob"),
        0x0C00 => Some("Sensor notification"),
        0x0C01 => Some("Sensor notification smoke alarm"),
        0x0C02 => Some("Sensor notification CO alarm"),
        0x0C03 => Some("Sensor notification CO2 alarm"),
        0x0C04 => Some("Sensor notification heat alarm"),
        0x0C05 => Some("Sensor notification water alarm"),
        0x0C06 => Some("Door/window notification sensor"),
        0x0C07 => Some("Sensor notification motion alarm"),
        0x0C08 => Some("Sensor notification power management"),
        0x0C09 => Some("Sensor notification system"),
        0x0C0A => Some("Sensor notification emergency alarm"),
        0x0C0B => Some("Sensor notification clock"),
        0x0C0C => Some("Sensor notification appliance"),
        0x0C0D => Some("Sensor notification home health"),
        0x0C0E => Some("Sensor notification siren"),
        0x0C0F => Some("Sensor notification water valve"),
        0x0C10 => Some("Sensor notification weather alarm"),
        0x0C11 => Some("Sensor notification irrigation"),
        0x0C12 => Some("Sensor notification gas alarm"),
        0x0C13 => Some("Sensor notification pest control"),
        0x0C14 => Some("Sensor notification light sensor"),
        0x0CFF => Some("Multi-device notification sensor"),
        0x0D00 => Some("Sensor multilevel"),
        0x0D01 => Some("Sensor multilevel air temperature"),
        0x0D02 => Some("Sensor multilevel general purpose value"),
        0x0D03 => Some("Sensor multilevel luminance"),
        0x0D04 => Some("Sensor multilevel power"),
        0x0D05 => Some("Sensor multilevel humidity"),
        0x0D06 => Some("Sensor multilevel velocity"),
        0x0D07 => Some("Sensor multilevel direction"),
        0x0D08 => Some("Sensor multilevel atmospheric pressure"),
        0x0D09 => Some("Sensor multilevel barometric pressure"),
        0x0D0A => Some("Sensor multilevel solar radiation"),
        0x0D0B => Some("Sensor multilevel dew point"),
        0x0D0C => Some("Sensor multilevel rain rate"),
        0x0D0D => Some("Sensor multilevel tide level"),
        0x0D0E => Some("Sensor multilevel weight"),
        0x0D0F => Some("Sensor multilevel voltage"),
        0x0D10 => Some("Sensor multilevel current"),
        0x0D11 => Some("Sensor multilevel CO2 level"),
        0x0D12 => Some("Sensor multilevel air flow"),
        0x0D13 => Some("Sensor multilevel tank capacity"),
        0x0D14 => Some("Sensor multilevel distance"),
        0x0D15 => Some("Sensor multilevel angle position"),
        0x0D16 => Some("Sensor multilevel rotation"),
        0x0D17 => Some("Sensor multilevel water temperature"),
        0x0D18 => Some("Sensor multilevel soil temperature"),
        0x0D19 => Some("Sensor multilevel seismic intensity"),
        0x0D1A => Some("Sensor multilevel seismic magnitude"),
        0x0D1B => Some("Sensor multilevel ultraviolet"),
        0x0D1C => Some("Sensor multilevel electrical resistivity"),
        0x0D1D => Some("Sensor multilevel electrical conductivity"),
        0x0D1E => Some("Sensor multilevel loudness"),
        0x0D1F => Some("Sensor multilevel moisture"),
        0x0D20 => Some("Sensor multilevel frequency"),
        0x0D21 => Some("Sensor multilevel time"),
        0x0D22 => Some("Sensor multilevel target temperature"),
        0x0D23 => Some("PM2.5 multilevel sensor"),
        0x0D24 => Some("Sensor multilevel formaldehyde CH2O level"),
        0x0D25 => Some("Sensor multilevel radon concentration"),
        0x0D26 => Some("Sensor multilevel methane density"),
        0x0D27 => Some("Sensor multilevel volatile organic compound level"),
        0x0D28 => Some("Sensor multilevel carbon monoxide level"),
        0x0D29 => Some("Sensor multilevel soil humidity"),
        0x0D2A => Some("Sensor multilevel soil reactivity"),
        0x0D2B => Some("Sensor multilevel soil salinity"),
        0x0D2C => Some("Sensor multilevel heart rate"),
        0x0D2D => Some("Sensor multilevel blood pressure"),
        0x0D2E => Some("Sensor multilevel muscle mass"),
        0x0D2F => Some("Sensor multilevel fat mass"),
        0x0D30 => Some("Sensor multilevel bone mass"),
        0x0D31 => Some("Sensor multilevel total body water"),
        0x0D32 => Some("Sensor multilevel basis metabolic rate"),
        0x0D33 => Some("Sensor multilevel body mass index"),
        0x0D34 => Some("Sensor multilevel acceleration x axis"),
        0x0D35 => Some("Sensor multilevel acceleration y axis"),
        0x0D36 => Some("Sensor multilevel acceleration z axis"),
        0x0D37 => Some("Sensor multilevel smoke density"),
        0x0D38 => Some("Sensor multilevel water flow"),
        0x0D39 => Some("Sensor multilevel water density"),
        0x0D3A => Some("Sensor multilevel RF signal strength"),
        0x0D3B => Some("PM10 multilevel sensor"),
        0x0D3C => Some("Sensor multilevel respiratory rate"),
        0x0D3D => Some("Sensor multilevel relative modulation level"),
        0x0D3E => Some("Sensor multilevel boiler water temperature"),
        0x0D3F => Some("Sensor multilevel domestic hot water temperature"),
        0x0D40 => Some("Sensor multilevel outside temperature"),
        0x0D41 => Some("Sensor multilevel exhaust temperature"),
        0x0D42 => Some("Sensor multilevel water chlorine level"),
        0x0D43 => Some("Sensor multilevel water acidity"),
        0x0D44 => Some("Sensor multilevel water oxidation reduction potential"),
        0x0DFF => Some("Multi-device multilevel sensor"),
        0x0E00 => Some("Set-top box"),
        0x0F00 => Some("Siren"),
        0x1000 => Some("Sub energy meter"),
        0x1100 => Some("Sub system controller"),
        0x1200 => Some("Thermostat"),
        0x1201 => Some("Thermostat line voltage"),
        0x1202 => Some("Thermostat setback"),
        0x1300 => Some("Obsolete thermostat setback"),
        0x1400 => Some("TV"),
        0x1500 => Some("Open/close valve"),
        0x1600 => Some("Wall controller"),
        0x1700 => Some("Simple whole-home meter"),
        0x1800 => Some("Window covering without position (endpoint)"),
        0x1900 => Some("Window covering (endpoint-aware)"),
        0x1A00 => Some("Window covering with position (endpoint-aware)"),
        0x1B00 => Some("Repeater"),
        0x1B01 => Some("Repeater end node"),
        0x1B03 => Some("IR repeater"),
        0x1C00 => Some("Dimmer wall switch"),
        0x1C01 => Some("Dimmer wall switch one button"),
        0x1C02 => Some("Dimmer wall switch two buttons"),
        0x1C03 => Some("Dimmer wall switch three buttons"),
        0x1C04 => Some("Dimmer wall switch four buttons"),
        0x1CF1 => Some("Dimmer wall switch one rotary"),
        0x1D00 => Some("On/off wall switch"),
        0x1D01 => Some("On/off wall switch one button"),
        0x1D02 => Some("On/off wall switch two buttons"),
        0x1D03 => Some("On/off wall switch three buttons"),
        0x1D04 => Some("On/off wall switch four buttons"),
        0x1DE1 => Some("On/off wall switch doorbell"),
        0x1DF1 => Some("On/off wall switch one rotary"),
        0x1E00 => Some("Barrier"),
        0x1F00 => Some("Irrigation"),
        0x2000 => Some("Entry control"),
        0x2001 => Some("Entry control keypad 0-9"),
        0x2002 => Some("Entry control RFID tag reader (no button)"),
        0x2003 => Some("Entry control keypad 0-9, OK/Cancel"),
        0x2004 => Some("Entry control keypad 0-9, OK/Cancel/Home/Stay/Away"),
        0x2100 => Some("Home security notification sensor"),
        0x2101 => Some("Home security intrusion sensor"),
        0x2102 => Some("Home security glass breakage sensor"),
        0x2200 => Some("Sound switch"),
        0x2201 => Some("Doorbell"),
        0x2202 => Some("Chime"),
        0x2203 => Some("Alarm clock"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{CC_BASIC, CC_METER, CC_SWITCH_BINARY, CC_SWITCH_MULTILEVEL};
    use crate::definitions::Endian;
    use hodeco_codec::hex::compact_hex;
    use hodeco_codec::parsed::FrameKind;

    #[test]
    fn version_frame_round_trips() {
        let frame = response(&[
            SERIAL_GET_VERSION,
            b'Z',
            b'-',
            b'W',
            b'a',
            b'v',
            b'e',
            b' ',
            b'4',
            b'.',
            b'0',
            b'5',
            0,
            1,
        ]);
        assert_eq!(compact_hex(&frame), "011001155a2d5761766520342e3035000197");
        let decoded = decode(&frame);
        assert_eq!(decoded.frames.len(), 1);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.frames[0].checksum_ok, Some(true));
        assert_eq!(decoded.frames[0].title, "ZW_GET_VERSION · Response");
        assert_eq!(decoded.summary, "ZW_GET_VERSION · Z-Wave 4.05");
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Library version" && field.value == "Z-Wave 4.05")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Library type" && field.value == "Static controller")
        );
        assert!(!fields.iter().any(|field| field.label == "Version data"));
    }

    #[test]
    fn decodes_controller_capabilities() {
        let decoded = decode(&[0x01, 0x04, 0x01, 0x05, 0x3c, 0xc3]);
        assert!(decoded.issues.is_empty());
        assert_eq!(
            decoded.summary,
            "Controller capabilities · SIS present, was real primary, SUC, no nodes included (0x3c)"
        );
    }

    #[test]
    fn decodes_serial_api_capabilities() {
        let frame = [
            0x01, 0x2b, 0x01, 0x07, 0x03, 0x07, 0x00, 0x86, 0x00, 0x02, 0x00, 0x01, 0xfe, 0x80,
            0xfe, 0x88, 0x0f, 0x00, 0x00, 0x00, 0xfb, 0x97, 0x7f, 0x82, 0x07, 0x00, 0x00, 0x80,
            0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xc2,
        ];
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.summary, "Serial API 3.7 · 0x0086");
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Manufacturer ID" && field.value == "0x0086")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Product type" && field.value == "0x0002")
        );
    }

    #[test]
    fn decodes_zwave_plus_info_report() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            5,
            9,
            0x5E,
            0x02,
            0x02,
            0x05,
            0x00,
            0x12,
            0x00,
            0x07,
            0x01,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        assert_eq!(
            decoded.summary,
            "ZWAVEPLUS_INFO Report · v2 · Always-on slave · Z-Wave Plus node"
        );
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Z-Wave Plus version", "2"),
            ("Role type", "Always-on slave"),
            ("Node type", "Z-Wave Plus node"),
            ("Installer icon", "Thermostat"),
            ("User icon", "On/off power switch plug-in"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
    }

    #[test]
    fn unknown_zwave_plus_icon_keeps_the_raw_value() {
        assert_eq!(
            format_z_wave_plus_icon(&icon_field(), 0x9999),
            "Unknown icon (0x9999)"
        );
    }

    fn icon_field() -> FieldDef {
        FieldDef {
            name: "icon",
            label: "Icon",
            kind: FieldType::Uint16,
            description: None,
            default_value: None,
            required: true,
            min: None,
            max: None,
            values: &[],
            mask: None,
            shift: 0,
            raw_suffix: false,
            unknown: Some("Unknown icon"),
            role: FieldRole::Value,
            node_base: None,
            node_base_from: None,
            node_base_multiplier: None,
            filter_slot: None,
            format: FieldFormat::ZWavePlusIcon,
            length: None,
            length_from: None,
            count_from: None,
            precision_from: None,
            combine: &[],
            allow_custom: false,
            remaining: false,
            derived: false,
            endian: Endian::Big,
        }
    }

    #[test]
    fn decodes_notification_report_type_event_and_status() {
        let frame = [
            0x01, 0x0f, 0x00, 0x04, 0x00, 0x7a, 0x09, 0x71, 0x05, 0x00, 0x00, 0x00, 0xff, 0x05,
            0x02, 0x00, 0x0b,
        ];
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        assert_eq!(
            decoded.summary,
            "NOTIFICATION Report · On · Water alarm · Water leak detected"
        );
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Source node", "122"),
            ("Command class", "NOTIFICATION (0x71)"),
            ("CC command", "Report (0x05)"),
            ("Notification status", "On"),
            ("Notification type", "Water alarm"),
            ("Notification event", "Water leak detected"),
            ("Event parameter length", "0"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "CC data"));
    }

    #[test]
    fn decodes_notification_events_per_type() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            7,
            9,
            0x71,
            0x05,
            0x00,
            0x00,
            0x00,
            0xff,
            0x01,
            0x02,
            0x00,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        let fields = &decoded.frames[0].fields;
        assert!(
            fields.iter().any(|field| {
                field.label == "Notification type" && field.value == "Smoke alarm"
            })
        );
        assert!(fields.iter().any(|field| {
            field.label == "Notification event" && field.value == "Smoke detected"
        }));
    }

    #[test]
    fn decodes_configuration_report_with_zero_size() {
        let frame = [
            0x01, 0x0a, 0x00, 0x04, 0x00, 0x79, 0x04, 0x70, 0x06, 0x00, 0x00, 0xfa,
        ];
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Parameter" && field.value == "0")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Size" && field.value == "0 bytes (no value)")
        );
        assert!(!fields.iter().any(|field| field.label == "Value"));
    }

    #[test]
    fn decodes_configuration_get_parameter() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            3,
            0x70,
            0x05,
            0x05,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Parameter" && field.value == "5"),
            "fields={fields:?}"
        );
    }

    #[test]
    fn decodes_configuration_set_level_bits() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            5,
            0x70,
            0x04,
            0x05,
            0x81,
            0x2A,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Parameter", "5"),
            ("Size", "1 byte (8 bits)"),
            ("Reset to default", "On"),
            ("Value", "42"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
    }

    #[test]
    fn decodes_thermostat_mode_report() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            4,
            3,
            0x40,
            0x03,
            0x01,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.frames.len(), 1);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Mode" && field.value == "Heat")
        );
    }

    #[test]
    fn decodes_thermostat_setpoint_report() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            6,
            0x43,
            0x03,
            0x01,
            0x22,
            0x00,
            0x15,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Setpoint type" && field.value == "Heating")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Size" && field.value == "2 bytes (16 bits)")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Scale" && field.value == "Celsius")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Precision" && field.value == "1")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Value" && field.value == "2.1")
        );
    }

    #[test]
    fn decodes_thermostat_setpoint_one_byte_value() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            5,
            0x43,
            0x03,
            0x01,
            0x01,
            0x15,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Size" && field.value == "1 byte (8 bits)")
        );
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Value" && field.value == "21")
        );
    }

    #[test]
    fn request_version_frame() {
        let frame = request(&[SERIAL_GET_VERSION]);
        assert_eq!(compact_hex(&frame), "01030015e9");
        let decoded = decode(&frame);
        assert_eq!(decoded.frames[0].summary, "ZW_GET_VERSION request");
        assert!(decoded.issues.is_empty());
    }

    #[test]
    fn decodes_application_command_basic_set() {
        let frame = request(&[SERIAL_APPLICATION_COMMAND_HANDLER, 0, 4, 3, CC_BASIC, 1, 45]);
        let decoded = decode(&frame);
        assert_eq!(decoded.frames.len(), 1);
        assert!(decoded.summary.contains("BASIC Set"));
        assert!(decoded.summary.contains("45%"));
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Source node" && field.value == "4")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Command class" && field.value == "BASIC (0x20)")
        );
    }

    #[test]
    fn decodes_configuration_values_as_signed_integers() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            8,
            6,
            0x70,
            0x06,
            0x01,
            0x02,
            0xFF,
            0xFB,
        ]);
        let decoded = decode(&frame);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Size" && field.value == "2 bytes (16 bits)")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Value" && field.value == "-5")
        );

        let properties = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            8,
            11,
            0x70,
            0x0F,
            0x00,
            0x01,
            0x01,
            0x00,
            0x64,
            0x00,
            0x00,
            0x02,
            0x00,
        ]);
        let decoded = decode(&properties);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Format" && field.value == "Signed integer")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Maximum value" && field.value == "100")
        );
    }

    #[test]
    fn decodes_application_controller_update_node_info() {
        let frame = request(&[0x49, 0x84, 4, 3, 0x04, 0x11, 0x06]);
        let decoded = decode(&frame);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Update status"
                    && field.value == "Node info received (0x84)")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Node" && field.value == "4")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Basic device class"
                    && field.value == "Routing Slave (0x04)")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Generic device class"
                    && field.value == "Multilevel Switch (0x11)")
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Specific device class" && field.value == "0x06")
        );
    }

    #[test]
    fn decodes_application_controller_update_command_classes() {
        let frame = request(&[
            0x49, 0x84, 4, 8, 0x04, 0x11, 0x06, 0x25, 0x70, 0xEF, 0x20, 0x25,
        ]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        assert!(fields.iter().any(|field| {
            field.label == "Command classes" && field.value == "SWITCH_BINARY, CONFIGURATION"
        }));
        assert!(fields.iter().any(|field| {
            field.label == "Controlled command classes" && field.value == "BASIC, SWITCH_BINARY"
        }));
    }

    #[test]
    fn application_controller_update_keeps_other_status_payloads_raw() {
        let frame = request(&[0x49, 0x85, 0, 3, 0x00, 0x12, 0x34]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        assert!(fields.iter().any(|field| {
            field.label == "Update status" && field.value == "Smart Start home ID received (0x85)"
        }));
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Node information" && field.value == "00 12 34")
        );
    }

    #[test]
    fn decodes_serial_api_started_command_classes() {
        let frame = request(&[
            0x0A, 0x00, 0x01, 0x01, 0x11, 0x06, 0x04, 0x25, 0x70, 0xEF, 0x20, 0x00,
        ]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        assert!(fields.iter().any(|field| {
            field.label == "Command classes" && field.value == "SWITCH_BINARY, CONFIGURATION"
        }));
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Controlled command classes" && field.value == "BASIC")
        );
    }

    #[test]
    fn decodes_multi_channel_capability_command_classes() {
        let frame = request(&[
            0x04, 0x00, 0x05, 0x07, 0x60, 0x0A, 0x01, 0x11, 0x06, 0x25, 0x70,
        ]);
        let decoded = decode(&frame);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Command classes"
                    && field.value == "SWITCH_BINARY, CONFIGURATION")
        );
    }

    #[test]
    fn decodes_association_report_counts_separately_from_nodes() {
        let frame = [
            0x01, 0x0c, 0x00, 0x04, 0x00, 0x74, 0x06, 0x85, 0x03, 0x01, 0x09, 0x00, 0x01, 0x0a,
        ];
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.summary, "ASSOCIATION Report");
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Group", "1"),
            ("Max nodes", "9"),
            ("Reports to follow", "0"),
            ("Nodes", "1"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "CC data"));
    }

    #[test]
    fn decodes_neighbor_update_callback_and_request_by_origin() {
        let callback = [0x01, 0x05, 0x00, 0x48, 0x20, 0x21, 0xb3];
        let decoded = decode_with_origin(&callback, FrameOrigin::Incoming);
        assert!(decoded.issues.is_empty());
        assert_eq!(
            decoded.summary,
            "ZW_REQUEST_NODE_NEIGHBOR_UPDATE callback · Started (0x21)"
        );
        let fields = &decoded.frames[0].fields;
        for (label, value) in [("Callback ID", "0x20"), ("Status", "Started (0x21)")] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "Node"));

        let outgoing = [0x01, 0x05, 0x00, 0x48, 0x05, 0x21, 0x96];
        let decoded = decode_with_origin(&outgoing, FrameOrigin::Outgoing);
        assert!(decoded.issues.is_empty());
        let fields = &decoded.frames[0].fields;
        for (label, value) in [("Node", "5"), ("Callback ID", "0x21")] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "Status"));

        let response = decode(&response(&[0x48, 0x01]));
        assert!(response.issues.is_empty());
        assert_eq!(
            response.summary,
            "ZW_REQUEST_NODE_NEIGHBOR_UPDATE · Started (0x01)"
        );
    }

    #[test]
    fn decodes_add_node_callback_and_request_by_origin() {
        let callback = [0x01, 0x07, 0x00, 0x4a, 0x0f, 0x01, 0x00, 0x00, 0xbc];
        let decoded = decode_with_origin(&callback, FrameOrigin::Incoming);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.frames[0].checksum_ok, Some(true));
        assert_eq!(
            decoded.summary,
            "ZW_ADD_NODE_TO_NETWORK callback · Learn ready (0x01)"
        );
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Callback ID", "0x0f"),
            ("Status", "Learn ready (0x01)"),
            ("Source node", "0"),
            ("Node info length", "0"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "Mode"));
        assert!(!fields.iter().any(|field| field.label == "High power"));

        let outgoing = request(&[0x4a, 0x01, 0x0f]);
        let decoded = decode_with_origin(&outgoing, FrameOrigin::Outgoing);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.summary, "ZW_ADD_NODE_TO_NETWORK request");
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Mode", "Any (0x01)"),
            ("High power", "Off"),
            ("Network wide", "Off"),
            ("Callback ID", "0x0f"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "Status"));
    }

    #[test]
    fn decodes_learn_mode_callbacks_with_node_information() {
        for (command, name, status) in [
            (0x4a, "ZW_ADD_NODE_TO_NETWORK", "Adding controller (0x04)"),
            (
                0x4b,
                "ZW_REMOVE_NODE_FROM_NETWORK",
                "Removing controller (0x04)",
            ),
            (
                0x4c,
                "ZW_ADD_CTRL_AND_ASSIGN_PRIMARY_CTRL",
                "Adding controller (0x04)",
            ),
            (0x4d, "ZW_CONTROLLER_CHANGE", "Adding controller (0x04)"),
        ] {
            let frame = request(&[
                command, 0x20, 0x04, 0x05, 0x05, 0x04, 0x11, 0x06, 0x25, 0x70,
            ]);
            let decoded = decode_with_origin(&frame, FrameOrigin::Incoming);
            assert!(decoded.issues.is_empty(), "{name}: {:?}", decoded.issues);
            assert_eq!(decoded.summary, format!("{name} callback · {status}"));
            let fields = &decoded.frames[0].fields;
            for (label, value) in [
                ("Callback ID", "0x20"),
                ("Status", status),
                ("Source node", "5"),
                ("Basic device class", "Routing Slave (0x04)"),
                ("Generic device class", "Multilevel Switch (0x11)"),
                ("Specific device class", "0x06"),
                ("Command classes", "SWITCH_BINARY, CONFIGURATION"),
            ] {
                assert!(
                    fields
                        .iter()
                        .any(|field| field.label == label && field.value == value),
                    "{name}: missing {label}: {value}; fields={fields:?}"
                );
            }
        }
    }

    #[test]
    fn decodes_multi_channel_association_get_and_report() {
        let get = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            0x74,
            3,
            0x8e,
            0x02,
            0x01,
        ]);
        let decoded = decode(&get);
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.summary, "MULTI_CHANNEL_ASSOCIATION Get");
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Group" && field.value == "1")
        );
        assert!(
            !decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "CC data")
        );

        let report = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            0x74,
            9,
            0x8e,
            0x03,
            0x01,
            0x05,
            0x00,
            0x02,
            0x00,
            0x03,
            0x01,
        ]);
        let decoded = decode(&report);
        assert!(decoded.issues.is_empty());
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Group", "1"),
            ("Max nodes", "5"),
            ("Reports to follow", "0"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
        assert!(!fields.iter().any(|field| field.label == "CC data"));
    }

    #[test]
    fn decodes_empty_association_remove_without_issues() {
        for (class, name) in [(0x85, "ASSOCIATION"), (0x8e, "MULTI_CHANNEL_ASSOCIATION")] {
            let frame = request(&[
                SERIAL_APPLICATION_COMMAND_HANDLER,
                0,
                0x74,
                3,
                class,
                0x04,
                0x01,
            ]);
            let decoded = decode(&frame);
            assert!(decoded.issues.is_empty(), "{name}: {:?}", decoded.issues);
            let fields = &decoded.frames[0].fields;
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == "Group" && field.value == "1")
            );
            assert!(!fields.iter().any(|field| field.label == "CC data"));
        }
    }

    #[test]
    fn decodes_ip_association_with_endpoint() {
        let address = [
            0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ];
        let decode_command = |command: u8, fields: &[u8]| {
            let mut body = vec![
                SERIAL_APPLICATION_COMMAND_HANDLER,
                0,
                0x74,
                2 + fields.len() as u8,
                0x5c,
                command,
            ];
            body.extend_from_slice(fields);
            decode(&request(&body))
        };

        let mut destination = vec![0x01];
        destination.extend_from_slice(&address);
        destination.push(0x02);

        let set = decode_command(0x01, &destination);
        assert!(set.issues.is_empty());
        assert!(
            set.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Endpoint" && field.value == "2")
        );
        assert!(
            !set.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "CC data")
        );

        let remove = decode_command(0x04, &destination);
        assert!(remove.issues.is_empty());
        assert!(
            remove.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Endpoint" && field.value == "2")
        );
        assert!(
            !remove.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "CC data")
        );

        let mut report = vec![0x01, 0x01, 0x03];
        report.extend_from_slice(&address);
        report.push(0x02);
        let decoded = decode_command(0x03, &report);
        assert!(decoded.issues.is_empty());
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Endpoint" && field.value == "2")
        );
        assert!(!fields.iter().any(|field| field.label == "CC data"));
    }

    #[test]
    fn decodes_init_data_node_list_bitmask() {
        let frame = response(&[0x02, 0x01, 0x00, 0x02, 0x03, 0x04, 0x04, 0x00]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        assert!(
            fields
                .iter()
                .any(|field| field.label == "Node list" && field.value == "1, 2, 11")
        );
    }

    #[test]
    fn decodes_neighbor_table_line_node_bitmask() {
        let frame = response(&[0x80, 0x05, 0x00]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Neighbors" && field.value == "1, 3")
        );
    }

    #[test]
    fn decodes_bridge_multicast_node_bitmask() {
        let frame = request(&[
            0xa8, // APPLICATION_COMMAND_HANDLER_BRIDGE
            0x04, // multicast RX status
            0x00, // destination node
            0x02, // source node
            0x03, // command length
            0x20, 0x01, 0xff, // BASIC Set
            0x01, // multicast node mask length
            0x05, // node mask
        ]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Multicast nodes" && field.value == "1, 3")
        );
    }

    #[test]
    fn decodes_virtual_nodes_bitmask() {
        let mut body = vec![0xa5];
        let mut mask = [0u8; 29];
        mask[0] = 0x06;
        body.extend_from_slice(&mask);
        let frame = response(&body);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Virtual nodes" && field.value == "2, 3")
        );
    }

    #[test]
    fn decodes_long_range_node_bitmask_with_segment_base() {
        let request_frame = request(&[0xda, 0x02]);
        let decoded = decode(&request_frame);
        assert!(decoded.issues.is_empty());
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Bitmask offset" && field.value == "2")
        );

        let frame = response(&[0xda, 0x00, 0x02, 0x02, 0x01, 0x02]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("More nodes", "Off"),
            ("Bitmask offset", "2"),
            ("Bitmask length", "2"),
            ("LR nodes", "2304, 2313"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
    }

    #[test]
    fn accepts_empty_init_data_node_list_for_end_devices() {
        let frame = response(&[0x02, 0x01, 0x00, 0x00, 0x04, 0x00]);
        let decoded = decode(&frame);
        assert!(decoded.issues.is_empty());
        assert!(
            !decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Node list")
        );
    }

    #[test]
    fn decodes_capabilities_supported_functions() {
        let frame = response(&[
            0x07, 0x01, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00, 0x05, 0x06, 0x00, 0x00,
        ]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        assert!(fields.iter().any(|field| {
            field.label == "Supported functions"
                && field.value == "SERIAL_API_GET_INIT_DATA, SERIAL_API_APPL_NODE_INFORMATION"
        }));
    }

    #[test]
    fn decodes_node_protocol_info_flags_and_device_classes() {
        let frame = response(&[0x41, 0xCB, 0xDD, 0x01, 0x04, 0x40, 0x01]);
        let decoded = decode(&frame);
        let fields = &decoded.frames[0].fields;
        for (label, value) in [
            ("Listening", "On"),
            ("Routing", "On"),
            ("Supports 40 kbps", "Off"),
            ("Supports 9600 bps", "On"),
            ("Protocol version", "3"),
            ("Optional functionality", "On"),
            ("Frequent listening", "1000 ms"),
            ("Beaming", "On"),
            ("Controller node", "Off"),
            ("Routing end node", "On"),
            ("Has specific device class", "On"),
            ("Security", "On"),
            ("Supports 100 kbps", "On"),
            ("Basic device class", "Routing Slave (0x04)"),
            ("Generic device class", "Entry Control (0x40)"),
            ("Specific device class", "0x01"),
        ] {
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == label && field.value == value),
                "missing {label}: {value}; fields={fields:?}"
            );
        }
    }

    #[test]
    fn decodes_multilevel_and_meter() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            7,
            4,
            CC_SWITCH_MULTILEVEL,
            3,
            72,
            5,
        ]);
        let decoded = decode(&frame);
        assert_eq!(decoded.summary, "SWITCH_MULTILEVEL Report · 72% · 5 s");

        let sensor = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            6,
            6,
            0x31,
            0x05,
            0x01,
            0x42,
            0x07,
            0xD1,
        ]);
        let decoded = decode(&sensor);
        assert!(decoded.summary.contains("SENSOR_MULTILEVEL"));
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Size" && field.value == "2 bytes (16 bits)" })
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Precision" && field.value == "2" })
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Scale" && field.value == "Celsius" })
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Value" && field.value == "20.01" })
        );

        let meter = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            8,
            CC_METER,
            2,
            0x01,
            0x04,
            0,
            0,
            0x30,
            0x39,
        ]);
        let decoded = decode(&meter);
        assert!(decoded.summary.contains("12345"));
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Rate type" && field.value == "Default (0x00)" })
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| { field.label == "Size" && field.value == "4 bytes (32 bits)" })
        );
    }

    #[test]
    fn scaled_decimal_formatting_inserts_the_point_without_rounding() {
        assert_eq!(format_scaled(1234, 1), "123.4");
        assert_eq!(format_scaled(-5, 1), "-0.5");
        assert_eq!(format_scaled(5, 3), "0.005");
        assert_eq!(format_scaled(0, 2), "0.00");
        assert_eq!(format_scaled(i128::MAX, 0), i128::MAX.to_string());
    }

    #[test]
    fn meter_report_combines_scale_and_applies_precision() {
        for (type_byte, properties, value, scale, text) in [
            (0x01u8, 0x32u8, [0x04u8, 0xD2], "W", "123.4"),
            (0x02, 0x22, [0x00, 0x7B], "Cubic meters", "12.3"),
            (0x81, 0x22, [0x08, 0xFC], "V", "230.0"),
        ] {
            let frame = request(&[
                SERIAL_APPLICATION_COMMAND_HANDLER,
                0,
                9,
                6,
                CC_METER,
                2,
                type_byte,
                properties,
                value[0],
                value[1],
            ]);
            let decoded = decode(&frame);
            assert!(decoded.issues.is_empty(), "{:?}", decoded.issues);
            let fields = &decoded.frames[0].fields;
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == "Scale" && field.value == scale),
                "missing scale {scale}; fields={fields:?}"
            );
            assert!(
                fields
                    .iter()
                    .any(|field| field.label == "Value" && field.value == text),
                "missing value {text}; fields={fields:?}"
            );
            assert!(decoded.summary.contains(text), "{:?}", decoded.summary);
            assert!(decoded.summary.contains(scale), "{:?}", decoded.summary);
        }
    }

    #[test]
    fn flags_are_rendered_from_definitions() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0x03,
            4,
            2,
            CC_BASIC,
            0x02,
        ]);
        let decoded = decode(&frame);
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "RX status"
                    && field.value == "low power, no route (0x03)")
        );
    }

    #[test]
    fn optional_trailing_fields_do_not_leave_separators() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            7,
            3,
            CC_SWITCH_MULTILEVEL,
            3,
            72,
        ]);
        let decoded = decode(&frame);
        assert_eq!(decoded.summary, "SWITCH_MULTILEVEL Report · 72%");
        assert!(decoded.issues.is_empty());
    }

    #[test]
    fn decodes_send_data_callback_and_nested_command() {
        let outgoing = request(&[
            SERIAL_SEND_DATA,
            5,
            3,
            CC_SWITCH_BINARY,
            0x01,
            0xff,
            0x25,
            0x01,
        ]);
        let decoded = decode(&outgoing);
        assert_eq!(
            decoded.summary,
            "ZW_SEND_DATA → node 5 · SWITCH_BINARY Set · On"
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "CC command" && field.value == "Set (0x01)")
        );
        assert!(decoded.frames[0].fields.iter().any(|field| {
            field.label == "TX options" && field.value == "ACK, AUTO_ROUTE, EXPLORE (0x25)"
        }));

        let callback = request(&[SERIAL_SEND_DATA, 0x21, 0x00]);
        let decoded = decode(&callback);
        assert_eq!(
            decoded.summary,
            "ZW_SEND_DATA callback · Complete OK (0x00)"
        );
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Callback ID" && field.value == "0x21")
        );

        for (status, label) in [(0x01, "No ACK (0x01)"), (0x04, "No route (0x04)")] {
            let decoded = decode(&request(&[SERIAL_SEND_DATA, 0x22, status]));
            assert!(
                decoded.frames[0]
                    .fields
                    .iter()
                    .any(|field| field.label == "TX status" && field.value == label),
                "{decoded:?}"
            );
        }
    }

    #[test]
    fn decodes_send_data_response_return_value() {
        let decoded = decode(&response(&[SERIAL_SEND_DATA, 1]));
        assert_eq!(decoded.summary, "ZW_SEND_DATA · Success (0x01)");
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Return value" && field.value == "Success (0x01)")
        );
    }

    #[test]
    fn extracts_routing_and_command_metadata() {
        let send = request(&[
            SERIAL_SEND_DATA,
            5,
            3,
            CC_SWITCH_BINARY,
            0x01,
            0xff,
            0x01,
            0x01,
        ]);
        let address = &decode(&send).frames[0].address;
        assert_eq!(address.targets, vec![5]);
        assert_eq!(address.source, None);
        assert_eq!(address.command_class, Some(CC_SWITCH_BINARY));
        assert_eq!(address.command, Some(0x01));

        let multi = request(&[
            SERIAL_SEND_DATA_MULTI,
            2,
            5,
            7,
            3,
            CC_SWITCH_MULTILEVEL,
            0x03,
            72,
            0x01,
            0x01,
        ]);
        let decoded = decode(&multi);
        let address = &decoded.frames[0].address;
        assert_eq!(address.targets, vec![5, 7]);
        assert_eq!(address.command_class, Some(CC_SWITCH_MULTILEVEL));
        assert_eq!(address.command, Some(0x03));
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "Nodes" && field.value == "5, 7")
        );

        let incoming = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            9,
            3,
            CC_BASIC,
            0x03,
            0xff,
        ]);
        let address = &decode(&incoming).frames[0].address;
        assert_eq!(address.targets, Vec::<u8>::new());
        assert_eq!(address.source, Some(9));
        assert_eq!(address.command_class, Some(CC_BASIC));
        assert_eq!(address.command, Some(0x03));

        let empty = &decode(&request(&[SERIAL_GET_VERSION])).frames[0].address;
        assert!(empty.targets.is_empty());
        assert!(empty.source.is_none());
        assert!(empty.command_class.is_none());
        assert!(empty.command.is_none());
    }

    #[test]
    fn unknown_command_keeps_raw_bytes() {
        let frame = request(&[
            SERIAL_APPLICATION_COMMAND_HANDLER,
            0,
            4,
            4,
            CC_BASIC,
            0x7f,
            0xaa,
            0xbb,
        ]);
        let decoded = decode(&frame);
        assert!(decoded.summary.contains("BASIC 0x7f"));
        assert!(
            decoded.frames[0]
                .fields
                .iter()
                .any(|field| field.label == "CC data" && field.value == "aa bb")
        );
    }

    #[test]
    fn truncated_fields_are_reported() {
        let frame = request(&[SERIAL_APPLICATION_COMMAND_HANDLER, 0, 4, 2, CC_BASIC, 1]);
        let decoded = decode(&frame);
        assert!(
            decoded
                .issues
                .iter()
                .any(|issue| issue.contains("Value needs 1 byte"))
        );
        assert!(decoded.summary.contains("BASIC Set"));
    }

    #[test]
    fn reports_bad_checksums_without_failing() {
        let mut frame = request(&[SERIAL_GET_VERSION]);
        *frame.last_mut().unwrap() ^= 0xff;
        let decoded = decode(&frame);
        assert_eq!(decoded.frames[0].checksum_ok, Some(false));
        assert!(decoded.issues[0].contains("invalid checksum"));
    }

    #[test]
    fn handles_controls_and_unknown_bytes() {
        let mut payload = vec![FRAME_ACK, 0xaa, 0xbb];
        payload.extend_from_slice(&request(&[SERIAL_GET_VERSION]));
        payload.push(FRAME_NAK);
        let decoded = decode(&payload);
        assert_eq!(decoded.frames[0].kind, FrameKind::Ack);
        assert_eq!(decoded.frames[1].kind, FrameKind::Unknown);
        assert_eq!(decoded.frames[2].kind, FrameKind::Data);
        assert_eq!(decoded.frames[3].kind, FrameKind::Nak);
        assert!(!decoded.issues.is_empty());
    }

    #[test]
    fn reports_incomplete_frames() {
        let frame = request(&[SERIAL_GET_VERSION]);
        let decoded = decode(&frame[..3]);
        assert_eq!(decoded.frames[0].kind, FrameKind::Unknown);
        assert!(decoded.issues[0].contains("incomplete frame"));
    }

    #[test]
    fn empty_payload_is_not_an_error() {
        let decoded = decode(&[]);
        assert!(decoded.frames.is_empty());
        assert!(decoded.issues.is_empty());
        assert_eq!(decoded.summary, "Empty payload");
    }

    #[test]
    fn definitions_supply_command_names() {
        assert_eq!(
            serial_command_name(SERIAL_GET_VERSION).as_deref(),
            Some("ZW_GET_VERSION")
        );
        assert_eq!(command_class_name(CC_METER).as_deref(), Some("METER"));
        assert_eq!(serial_command_name(0xfe), None);
    }
}
