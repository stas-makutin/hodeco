//! Z-Wave Thing codec resolution, validation, encoding, and decoding.

use crate::catalog::{
    FAN_MODES, FAN_STATES, NOTIFICATION_STATUSES, OPERATING_STATES, PROTECTION_STATES, SCENE_KEYS,
    THERMOSTAT_MODES, WEEKDAYS, find_codec, setpoint_type_code,
};
use crate::framing::{
    SERIAL_APPLICATION_COMMAND_HANDLER, SERIAL_SEND_DATA, SERIAL_SEND_DATA_MULTI, TX_OPTIONS,
    build_send_data as framing_build_send_data,
    build_send_data_multi as framing_build_send_data_multi, serial_request,
};
use hodeco_contract::api::things::{
    ThingActionInfo, ThingBindingDefinition, ThingEventInfo, ThingHistoryDefinition, ThingInfo,
    ThingPropertyInfo, ThingSummary,
};
use hodeco_contract::domain::{
    CodecDef, CodecKind, CodecOp, StateRequest, StateResponse, StateZWaveCommand,
    StateZWaveResponse, ThingDefinition, ValueSchema,
};
use hodeco_contract::utils::Base64Bytes;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const CC_MULTI_CHANNEL: u8 = 0x60;
pub const MULTI_CHANNEL_ENCAPSULATION: u8 = 0x0D;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZWaveCommand {
    pub command_class: u8,
    pub command: u8,
    pub params: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCodec {
    pub def: &'static CodecDef,
    pub params: BTreeMap<String, Value>,
    pub schema: Option<ValueSchema>,
}

#[derive(Debug, Clone, Default)]
pub struct PropertyPlan {
    pub request: Option<StateRequest>,
    pub responses: Vec<StateResponse>,
    pub updates: Vec<StateRequest>,
}

fn zw_request(cc: u8, cmd: u8, params: &[u8]) -> StateRequest {
    StateRequest::ZWave(StateZWaveCommand {
        endpoint: None,
        command_class: cc,
        command: cmd,
        params: Base64Bytes::from(params.to_vec()),
        mask: Base64Bytes::default(),
    })
}

fn zw_response(cc: u8, cmd: u8, params: Option<Vec<u8>>) -> StateResponse {
    StateResponse::ZWave(StateZWaveResponse {
        endpoint: None,
        command_class: cc,
        command: cmd,
        params: params.map(Base64Bytes::from),
    })
}

pub fn resolve_codec(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    expected_kind: CodecKind,
) -> Result<ResolvedCodec, String> {
    let def = find_codec(codec_id).ok_or_else(|| format!("unknown Z-Wave codec '{codec_id}'"))?;
    if def.kind != expected_kind {
        return Err(format!(
            "codec '{codec_id}' is not a {:?} codec",
            expected_kind
        ));
    }
    let parsed = hodeco_contract::domain::parse_param_values(&def.params, params)
        .map_err(|error| format!("codec '{codec_id}' params: {error}"))?;
    let mut schema = if expected_kind != CodecKind::Property {
        match expected_kind {
            CodecKind::Action => def.input.clone(),
            CodecKind::Event => def.data.clone(),
            CodecKind::Property => unreachable!(),
        }
    } else if def.variants.is_empty() {
        def.schema.clone()
    } else {
        let matched: Vec<_> = def
            .variants
            .iter()
            .filter(|variant| {
                variant
                    .params
                    .iter()
                    .all(|(key, value)| parsed.get(key) == Some(value))
            })
            .collect();
        if matched.len() != 1 {
            return Err(format!(
                "codec '{codec_id}' params do not select exactly one schema variant"
            ));
        }
        Some(matched[0].schema.clone())
    };
    if expected_kind == CodecKind::Property
        && codec_id == "configuration"
        && let Some(options) = parsed.get("options")
    {
        let schema = schema
            .as_mut()
            .ok_or_else(|| "codec 'configuration' has no value schema".to_string())?;
        apply_configuration_options(options, schema)?;
    }
    if expected_kind == CodecKind::Event
        && codec_id == "notification"
        && let Some(notification_type) = parsed
            .get("notificationType")
            .and_then(Value::as_u64)
            .and_then(|value| u8::try_from(value).ok())
        && let Some(schema) = schema.as_mut()
        && let Some(event_schema) = schema.properties.get_mut("event")
    {
        *event_schema = crate::catalog::notification_event_schema(Some(notification_type));
    }
    Ok(ResolvedCodec {
        def,
        params: parsed,
        schema,
    })
}

fn apply_configuration_options(
    options: &Value,
    schema: &mut hodeco_contract::domain::ValueSchema,
) -> Result<(), String> {
    let map = options.as_object().ok_or_else(|| {
        "configuration param 'options' must be an object mapping integer values to labels"
            .to_string()
    })?;
    if map.is_empty() {
        return Err("configuration param 'options' must not be empty".to_string());
    }
    let min = schema.minimum.unwrap_or(f64::NEG_INFINITY);
    let max = schema.maximum.unwrap_or(f64::INFINITY);
    let mut entries = Vec::with_capacity(map.len());
    for (key, label) in map {
        let value = key
            .parse::<i64>()
            .map_err(|_| format!("configuration option value '{key}' is not an integer"))?;
        let label = label
            .as_str()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .ok_or_else(|| {
                format!("configuration option label for value '{key}' must be a non-empty string")
            })?;
        let number = value as f64;
        if number < min || number > max {
            return Err(format!(
                "configuration option value {value} is outside the range {min}..{max}"
            ));
        }
        entries.push((value, label.to_string()));
    }
    entries.sort_by_key(|(value, _)| *value);
    schema.minimum = entries.first().map(|(value, _)| *value as f64);
    schema.maximum = entries.last().map(|(value, _)| *value as f64);
    schema.enum_values = entries.iter().map(|(value, _)| json!(*value)).collect();
    schema.enum_labels = entries
        .into_iter()
        .map(|(value, label)| (value.to_string(), label))
        .collect();
    Ok(())
}

pub fn validate_value(schema: &ValueSchema, value: &Value) -> Result<(), String> {
    use hodeco_contract::domain::SchemaType;
    match schema.kind {
        SchemaType::Number => {
            let Some(n) = value.as_f64() else {
                return Err("expected a number".into());
            };
            if !n.is_finite() {
                return Err("number must be finite".into());
            }
            if !schema.allow_custom
                && !schema.enum_values.is_empty()
                && !schema.enum_values.contains(value)
            {
                return Err("number is not an allowed enum value".into());
            }
            if let Some(min) = schema.minimum
                && n < min
            {
                return Err(format!("number {n} is below minimum {min}"));
            }
            if let Some(max) = schema.maximum
                && n > max
            {
                return Err(format!("number {n} is above maximum {max}"));
            }
            if let Some(precision) = schema.precision {
                let text = number_text(value);
                let frac = fractional_digits(&text);
                if frac > precision as usize {
                    return Err(format!(
                        "number {text} has more than {precision} fractional digits"
                    ));
                }
            }
            Ok(())
        }
        SchemaType::Integer => {
            let ok = if let Some(i) = value.as_i64() {
                schema.minimum.is_none_or(|m| i as f64 >= m)
                    && schema.maximum.is_none_or(|m| i as f64 <= m)
            } else if let Some(u) = value.as_u64() {
                schema.minimum.is_none_or(|m| u as f64 >= m)
                    && schema.maximum.is_none_or(|m| u as f64 <= m)
            } else {
                false
            };
            if !ok {
                return Err("expected an integer in range".into());
            }
            if !schema.allow_custom
                && !schema.enum_values.is_empty()
                && !schema.enum_values.contains(value)
            {
                return Err("integer is not an allowed enum value".into());
            }
            Ok(())
        }
        SchemaType::String => {
            let Some(s) = value.as_str() else {
                return Err("expected a string".into());
            };
            if !schema.allow_custom
                && !schema.enum_values.is_empty()
                && !schema.enum_values.iter().any(|v| v.as_str() == Some(s))
            {
                return Err(format!("string '{s}' is not an allowed value"));
            }
            Ok(())
        }
        SchemaType::Boolean => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "expected a boolean".into()),
        SchemaType::Array => {
            let Some(items) = value.as_array() else {
                return Err("expected an array".into());
            };
            if let Some(min) = schema.min_items
                && items.len() < min as usize
            {
                return Err(format!("array has fewer than {min} items"));
            }
            if let Some(max) = schema.max_items
                && items.len() > max as usize
            {
                return Err(format!("array has more than {max} items"));
            }
            let Some(item_schema) = &schema.items else {
                return Err("array schema has no items".into());
            };
            for (index, item) in items.iter().enumerate() {
                validate_value(item_schema, item)
                    .map_err(|error| format!("item {index}: {error}"))?;
            }
            Ok(())
        }
        SchemaType::Object => {
            let Some(map) = value.as_object() else {
                return Err("expected an object".into());
            };
            for key in map.keys() {
                if !schema.properties.contains_key(key) {
                    return Err(format!("unknown field '{key}'"));
                }
            }
            for required in &schema.required {
                if !map.contains_key(required) {
                    return Err(format!("missing required field '{required}'"));
                }
            }
            for (key, field_schema) in &schema.properties {
                if let Some(field_value) = map.get(key) {
                    validate_value(field_schema, field_value)
                        .map_err(|error| format!("field '{key}': {error}"))?;
                }
            }
            Ok(())
        }
    }
}

/// Validates a property value against its resolved codec schema plus
/// codec-specific constraints that are not expressible in the public schema
/// (for example unique association node IDs).
pub fn validate_property_value(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    value: &Value,
) -> Result<(), String> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Property)?;
    let Some(schema) = &resolved.schema else {
        return Err(format!("property codec '{codec_id}' has no value schema"));
    };
    validate_value(schema, value)?;
    if codec_id == "association" {
        let nodes = value
            .as_array()
            .ok_or_else(|| "expected an array of node IDs".to_string())?;
        let mut seen = std::collections::BTreeSet::new();
        for node in nodes {
            let Some(value) = node.as_u64() else {
                return Err("node IDs must be integers".to_string());
            };
            if !seen.insert(value) {
                return Err(format!("duplicate association node ID {value}"));
            }
        }
    }
    Ok(())
}

/// Builds the list summary of a Thing definition, preserving first-occurrence
/// network order and explicit capability ordering.
pub fn thing_summary(id: &str, definition: &ThingDefinition) -> ThingSummary {
    let mut networks = Vec::new();
    for binding in definition.bindings.values() {
        if !networks.contains(&binding.network) {
            networks.push(binding.network.clone());
        }
    }
    ThingSummary {
        id: id.to_string(),
        title: definition.title.clone(),
        location: definition.location.clone(),
        scopes: definition.scopes.clone(),
        metadata: definition.metadata.clone(),
        networks,
        properties: definition.ordered_property_keys(),
        actions: definition.ordered_action_keys(),
        events: definition.ordered_event_keys(),
    }
}

/// Builds the compiled API representation of a Thing definition. Shared by the
/// gateway `things.get` response and the UI demo server so both expose the same
/// resolved schemas, capabilities, and ordering.
pub fn thing_info(id: &str, definition: &ThingDefinition) -> ThingInfo {
    let mut properties = BTreeMap::new();
    for (name, property) in &definition.properties {
        let Ok(resolved) = resolve_codec(&property.codec, &property.params, CodecKind::Property)
        else {
            continue;
        };
        let Some(schema) = resolved.schema else {
            continue;
        };
        properties.insert(
            name.clone(),
            ThingPropertyInfo {
                title: property.title.clone(),
                description: property.description.clone(),
                poll: property.poll.map(|poll| poll.as_millis()),
                history: property.history,
                binding: property.binding.clone(),
                codec: property.codec.clone(),
                params: property.params.clone(),
                schema,
                ops: resolved.def.ops.clone(),
            },
        );
    }
    let mut actions = BTreeMap::new();
    for (name, action) in &definition.actions {
        let input = resolve_codec(&action.codec, &action.params, CodecKind::Action)
            .ok()
            .and_then(|resolved| resolved.schema);
        actions.insert(
            name.clone(),
            ThingActionInfo {
                title: action.title.clone(),
                description: action.description.clone(),
                binding: action.binding.clone(),
                codec: action.codec.clone(),
                params: action.params.clone(),
                input,
            },
        );
    }
    let mut events = BTreeMap::new();
    for (name, event) in &definition.events {
        let data = resolve_codec(&event.codec, &event.params, CodecKind::Event)
            .ok()
            .and_then(|resolved| resolved.schema);
        events.insert(
            name.clone(),
            ThingEventInfo {
                title: event.title.clone(),
                description: event.description.clone(),
                binding: event.binding.clone(),
                codec: event.codec.clone(),
                params: event.params.clone(),
                data,
            },
        );
    }
    ThingInfo {
        id: id.to_string(),
        title: definition.title.clone(),
        description: definition.description.clone(),
        location: definition.location.clone(),
        scopes: definition.scopes.clone(),
        metadata: definition.metadata.clone(),
        history: definition
            .history
            .as_ref()
            .map(ThingHistoryDefinition::from_domain),
        bindings: definition
            .bindings
            .iter()
            .map(|(name, binding)| {
                (
                    name.clone(),
                    ThingBindingDefinition {
                        network: binding.network.clone(),
                        node: binding.node,
                        eui64: binding.eui64.clone(),
                        endpoint: binding.endpoint,
                    },
                )
            })
            .collect(),
        properties,
        actions,
        events,
        property_order: definition.property_order.clone(),
        action_order: definition.action_order.clone(),
        event_order: definition.event_order.clone(),
    }
}

fn number_text(value: &Value) -> String {
    value
        .as_number()
        .map(|n| n.to_string())
        .unwrap_or_else(|| value.to_string())
}

/// Counts fractional decimal digits (trimming trailing zeros); handles exponent form.
fn fractional_digits(text: &str) -> usize {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(pos) => (&text[..pos], text[pos + 1..].parse::<i64>().unwrap_or(0)),
        None => (text, 0),
    };
    let mantissa = mantissa.trim_start_matches(['-', '+']);
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = format!("{int_part}{frac_part}");
    let mut scale = frac_part.len() as i64 - exponent;
    // Trim leading zeros that do not affect the fractional digit count.
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return 0;
    }
    digits = trimmed.to_string();
    // Trim trailing zeros while they are still after the decimal point.
    while scale > 0 && digits.ends_with('0') {
        digits.pop();
        scale -= 1;
    }
    if digits.is_empty() {
        0
    } else {
        scale.max(0) as usize
    }
}

fn scaled_to_value(raw: i64, precision: u8) -> Option<Value> {
    if precision == 0 {
        return Some(Value::from(raw));
    }
    let negative = raw < 0;
    let mut digits = raw.unsigned_abs().to_string();
    let precision = precision as usize;
    if digits.len() <= precision {
        digits = format!("{}{}", "0".repeat(precision + 1 - digits.len()), digits);
    }
    let split = digits.len() - precision;
    let text = format!(
        "{}{}.{}",
        if negative { "-" } else { "" },
        &digits[..split],
        &digits[split..]
    );
    let value = text.parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(json!(value))
}

fn decimal_to_scaled(value: &Value, precision: u8) -> Result<i64, String> {
    let text = number_text(value);
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(pos) => (
            &text[..pos],
            text[pos + 1..]
                .parse::<i32>()
                .map_err(|_| "invalid exponent".to_string())?,
        ),
        None => (text.as_str(), 0),
    };
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches(['-', '+']);
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part, frac_part),
        None => (mantissa, ""),
    };
    let mut digits = format!("{int_part}{frac_part}");
    let decimal_shift = frac_part.len() as i32 - exponent;
    // Normalize by shifting the decimal point so the result has `precision` places.
    let shift = decimal_shift - precision as i32;
    if shift > 0 {
        let shift = shift as usize;
        if shift >= digits.len() {
            if digits.chars().any(|c| c != '0') {
                return Err(format!(
                    "value {text} has more than {precision} fractional digits"
                ));
            }
            return Ok(0);
        }
        let check = &digits[digits.len() - shift..];
        if check.chars().any(|c| c != '0') {
            return Err(format!(
                "value {text} has more than {precision} fractional digits"
            ));
        }
        digits.truncate(digits.len() - shift);
    } else if shift < 0 {
        digits.push_str(&"0".repeat((-shift) as usize));
    }
    let magnitude = digits
        .parse::<i128>()
        .map_err(|_| format!("value {text} is out of range"))?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).map_err(|_| format!("value {text} is out of range"))
}

fn params_str<'a>(resolved: &'a ResolvedCodec, name: &str) -> Option<&'a str> {
    resolved.params.get(name).and_then(Value::as_str)
}

fn params_u64(resolved: &ResolvedCodec, name: &str) -> Option<u64> {
    resolved.params.get(name).and_then(Value::as_u64)
}

fn params_bool(resolved: &ResolvedCodec, name: &str) -> bool {
    resolved
        .params
        .get(name)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn enum_index(values: &[&str], name: &str) -> Option<u8> {
    values.iter().position(|v| *v == name).map(|i| i as u8)
}

fn enum_name<'a>(values: &'a [&'a str], code: u8) -> Option<&'a str> {
    values.get(code as usize).copied()
}

fn thermostat_mode_code(name: &str) -> Option<u8> {
    // Z-Wave reserves code 14 for Full Power; Manufacturer Specific is 15.
    if name == "manufacturerSpecific" {
        return Some(15);
    }
    enum_index(THERMOSTAT_MODES, name)
}

fn thermostat_mode_name(code: u8) -> Option<&'static str> {
    if code == 15 {
        return Some("manufacturerSpecific");
    }
    if code == 14 {
        return None;
    }
    enum_name(THERMOSTAT_MODES, code)
}

pub fn compile_property(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
) -> Result<PropertyPlan, String> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Property)?;
    let mut plan = PropertyPlan::default();
    let read = resolved.def.ops.contains(&CodecOp::Read);
    let write = resolved.def.ops.contains(&CodecOp::Write);
    let sensor_type = || params_u64(&resolved, "sensorType").unwrap_or(1) as u8;
    let group = || params_u64(&resolved, "group").unwrap_or(1) as u8;
    match codec_id {
        "onOff" => {
            plan.responses.push(zw_response(0x25, 0x03, None));
            // Devices may answer Switch Binary Get with Basic Report and may
            // report state changes with Basic Report.
            plan.responses.push(zw_response(0x20, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x25, 0x02, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x25, 0x01, &[]));
                // Basic Set is a common control path for switch devices.
                plan.updates.push(zw_request(0x20, 0x01, &[]));
            }
        }
        "multilevelSwitch" => {
            plan.responses.push(zw_response(0x26, 0x03, None));
            // Devices may answer Switch Multilevel Get with Basic Report and
            // may report state changes with Basic Report.
            plan.responses.push(zw_response(0x20, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x26, 0x02, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x26, 0x01, &[]));
                // Basic Set is a common control path for switch devices.
                plan.updates.push(zw_request(0x20, 0x01, &[]));
            }
        }
        "binarySensor" => {
            plan.responses.push(zw_response(0x30, 0x03, None));
            // Notification Report is the modern replacement for Sensor Binary
            // Report and is what many water/smoke/CO sensors send for alarms.
            plan.responses.push(zw_response(0x71, 0x05, None));
            if read {
                plan.request = Some(zw_request(0x30, 0x02, &[]));
            }
        }
        "multilevelSensor" => {
            let st = sensor_type();
            plan.responses.push(zw_response(0x31, 0x05, Some(vec![st])));
            if read {
                plan.request = Some(zw_request(0x31, 0x04, &[st]));
            }
        }
        "meter" => {
            plan.responses.push(zw_response(0x32, 0x02, None));
            if read {
                let rate = params_u64(&resolved, "rateType").unwrap_or(0) as u8;
                let scale = params_u64(&resolved, "scale").unwrap_or(0) as u8;
                let mut params = vec![((rate & 0x03) << 6) | ((scale.min(7) & 0x07) << 3)];
                if scale >= 7 {
                    params.push(scale - 7);
                }
                plan.request = Some(zw_request(0x32, 0x01, &params));
            }
        }
        "battery" => {
            plan.responses.push(zw_response(0x80, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x80, 0x02, &[]));
            }
        }
        "clock" => {
            plan.responses.push(zw_response(0x81, 0x06, None));
            if read {
                plan.request = Some(zw_request(0x81, 0x05, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x81, 0x04, &[]));
            }
        }
        "indicator" => {
            let id = params_u64(&resolved, "indicatorId").unwrap_or(0) as u8;
            plan.responses.push(zw_response(0x87, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x87, 0x02, &[id]));
            }
            if write {
                plan.updates.push(zw_request(0x87, 0x01, &[id]));
            }
        }
        "protection" => {
            plan.responses.push(zw_response(0x75, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x75, 0x02, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x75, 0x01, &[]));
            }
        }
        "thermostatMode" => {
            plan.responses.push(zw_response(0x40, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x40, 0x02, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x40, 0x01, &[]));
            }
        }
        "thermostatOperatingState" => {
            plan.responses.push(zw_response(0x42, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x42, 0x02, &[]));
            }
        }
        "thermostatFanMode" => {
            plan.responses.push(zw_response(0x44, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x44, 0x02, &[]));
            }
            if write {
                plan.updates.push(zw_request(0x44, 0x01, &[]));
            }
        }
        "thermostatFanState" => {
            plan.responses.push(zw_response(0x45, 0x03, None));
            if read {
                plan.request = Some(zw_request(0x45, 0x02, &[]));
            }
        }
        "thermostatSetpoint" => {
            let st = params_str(&resolved, "setpointType")
                .and_then(setpoint_type_code)
                .ok_or_else(|| {
                    "codec 'thermostatSetpoint' needs a valid setpointType".to_string()
                })?;
            plan.responses.push(zw_response(0x43, 0x03, Some(vec![st])));
            if read {
                plan.request = Some(zw_request(0x43, 0x02, &[st]));
            }
            if write {
                plan.updates.push(zw_request(0x43, 0x01, &[st]));
            }
        }
        "configuration" => {
            let p = params_u64(&resolved, "parameter").unwrap_or(1) as u8;
            plan.responses.push(zw_response(0x70, 0x06, Some(vec![p])));
            if read {
                plan.request = Some(zw_request(0x70, 0x05, &[p]));
            }
            if write {
                plan.updates.push(zw_request(0x70, 0x04, &[p]));
            }
        }
        "association" => {
            let g = group();
            plan.responses.push(zw_response(0x85, 0x03, Some(vec![g])));
            if read {
                plan.request = Some(zw_request(0x85, 0x02, &[g]));
            }
            if write {
                plan.updates.push(zw_request(0x85, 0x01, &[g]));
                plan.updates.push(zw_request(0x85, 0x04, &[g]));
            }
        }
        "associationGroupName" => {
            let g = group();
            plan.responses.push(zw_response(0x59, 0x02, Some(vec![g])));
            if read {
                plan.request = Some(zw_request(0x59, 0x01, &[g]));
            }
        }
        "associationGroupCommands" => {
            let g = group();
            plan.responses.push(zw_response(0x59, 0x06, Some(vec![g])));
            if read {
                plan.request = Some(zw_request(0x59, 0x05, &[g]));
            }
        }
        _ => return Err(format!("codec '{codec_id}' has no property mapping")),
    }
    Ok(plan)
}

pub fn encode_property_write(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    value: &Value,
) -> Result<ZWaveCommand, String> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Property)?;
    if !resolved.def.ops.contains(&CodecOp::Write) {
        return Err(format!("property codec '{codec_id}' is not writable"));
    }
    validate_property_value(codec_id, params, value)?;
    encode_property_value(&resolved, value)
}

fn encode_property_value(resolved: &ResolvedCodec, value: &Value) -> Result<ZWaveCommand, String> {
    match resolved.def.id.as_str() {
        "onOff" => {
            let on = value.as_bool().ok_or("expected boolean")?;
            Ok(ZWaveCommand {
                command_class: 0x25,
                command: 0x01,
                params: vec![if on { 0xff } else { 0x00 }],
            })
        }
        "multilevelSwitch" => {
            let level = value.as_i64().ok_or("expected integer level")?;
            if !(0..=99).contains(&level) {
                return Err("level must be 0..99".into());
            }
            Ok(ZWaveCommand {
                command_class: 0x26,
                command: 0x01,
                params: vec![level as u8],
            })
        }
        "clock" => {
            let obj = value.as_object().ok_or("expected object")?;
            let weekday = obj
                .get("weekday")
                .and_then(Value::as_str)
                .and_then(|name| enum_index(WEEKDAYS, name))
                .ok_or("invalid weekday")?;
            let hour = obj
                .get("hour")
                .and_then(Value::as_i64)
                .ok_or("invalid hour")?;
            let minute = obj
                .get("minute")
                .and_then(Value::as_i64)
                .ok_or("invalid minute")?;
            Ok(ZWaveCommand {
                command_class: 0x81,
                command: 0x04,
                params: vec![weekday, hour as u8, minute as u8],
            })
        }
        "indicator" => {
            let v = value.as_i64().ok_or("expected integer")?;
            let id = params_u64(resolved, "indicatorId").unwrap_or(0) as u8;
            Ok(ZWaveCommand {
                command_class: 0x87,
                command: 0x01,
                params: vec![id, v as u8],
            })
        }
        "protection" => {
            let state = value.as_str().ok_or("expected string protection state")?;
            let code = enum_index(PROTECTION_STATES, state).ok_or("invalid protection state")?;
            Ok(ZWaveCommand {
                command_class: 0x75,
                command: 0x01,
                params: vec![code],
            })
        }
        "thermostatMode" => {
            let mode = value.as_str().ok_or("expected string mode")?;
            let code = thermostat_mode_code(mode).ok_or("invalid thermostat mode")?;
            Ok(ZWaveCommand {
                command_class: 0x40,
                command: 0x01,
                params: vec![code],
            })
        }
        "thermostatFanMode" => {
            let mode = value.as_str().ok_or("expected string mode")?;
            let code = enum_index(FAN_MODES, mode).ok_or("invalid fan mode")?;
            Ok(ZWaveCommand {
                command_class: 0x44,
                command: 0x01,
                params: vec![code],
            })
        }
        "thermostatSetpoint" => {
            let type_name = params_str(resolved, "setpointType").ok_or("missing setpointType")?;
            let type_code = setpoint_type_code(type_name).ok_or("invalid setpointType")?;
            let scale = if params_str(resolved, "unit").unwrap_or("celsius") == "fahrenheit" {
                1u8
            } else {
                0u8
            };
            let raw = decimal_to_scaled(value, 1)?;
            let size = if (-128..=127).contains(&raw) {
                1u8
            } else if (-32768..=32767).contains(&raw) {
                2u8
            } else {
                4u8
            };
            let mut params = vec![type_code, (size & 0x07) | (scale << 3) | (1 << 5)];
            push_int(&mut params, raw, size as usize, true);
            Ok(ZWaveCommand {
                command_class: 0x43,
                command: 0x01,
                params,
            })
        }
        "configuration" => {
            let parameter = params_u64(resolved, "parameter").ok_or("missing parameter")? as u8;
            let size = params_u64(resolved, "size").unwrap_or(1) as usize;
            let signed = params_bool(resolved, "signed");
            let value_i = if signed {
                value.as_i64().ok_or("expected signed integer")?
            } else {
                value.as_u64().ok_or("expected unsigned integer")? as i64
            };
            let mut params = vec![parameter, size as u8];
            push_int(&mut params, value_i, size, signed);
            Ok(ZWaveCommand {
                command_class: 0x70,
                command: 0x04,
                params,
            })
        }
        "association" => {
            let group = params_u64(resolved, "group").ok_or("missing group")? as u8;
            let nodes = value.as_array().ok_or("expected array of node IDs")?;
            if nodes.is_empty() {
                Ok(ZWaveCommand {
                    command_class: 0x85,
                    command: 0x04,
                    params: vec![group],
                })
            } else {
                let mut params = vec![group];
                for node in nodes {
                    params.push(node.as_u64().ok_or("node must be integer")? as u8);
                }
                Ok(ZWaveCommand {
                    command_class: 0x85,
                    command: 0x01,
                    params,
                })
            }
        }
        other => Err(format!("codec '{other}' does not support writes")),
    }
}

fn push_int(out: &mut Vec<u8>, value: i64, size: usize, signed: bool) {
    let bytes = if signed {
        match size {
            1 => vec![value as i8 as u8],
            2 => (value as i16).to_be_bytes().to_vec(),
            _ => (value as i32).to_be_bytes().to_vec(),
        }
    } else {
        let value = value as u64;
        match size {
            1 => vec![value as u8],
            2 => (value as u16).to_be_bytes().to_vec(),
            _ => (value as u32).to_be_bytes().to_vec(),
        }
    };
    out.extend_from_slice(&bytes);
}

fn read_int(bytes: &[u8], size: usize, signed: bool) -> Option<i64> {
    if size == 0 || bytes.len() < size {
        return None;
    }
    Some(match (size, signed) {
        (1, true) => bytes[0] as i8 as i64,
        (1, false) => bytes[0] as i64,
        (2, true) => i16::from_be_bytes([bytes[0], bytes[1]]) as i64,
        (2, false) => u16::from_be_bytes([bytes[0], bytes[1]]) as i64,
        (4, true) => i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i64,
        (4, false) => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i64,
        _ => return None,
    })
}

pub fn decode_property(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    command: &ZWaveCommand,
) -> Option<Value> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Property).ok()?;
    let p = command.params.as_slice();
    match (
        resolved.def.id.as_str(),
        command.command_class,
        command.command,
    ) {
        ("onOff", 0x25, 0x03)
        | ("onOff", 0x25, 0x01)
        | ("onOff", 0x20, 0x03)
        | ("onOff", 0x20, 0x01) => p.first().map(|v| json!(*v != 0)),
        ("multilevelSwitch", 0x26, 0x03)
        | ("multilevelSwitch", 0x26, 0x01)
        | ("multilevelSwitch", 0x20, 0x03)
        | ("multilevelSwitch", 0x20, 0x01) => p.first().map(|v| json!((*v).min(99))),
        ("binarySensor", 0x30, 0x03) => p.first().map(|v| json!(*v != 0)),
        ("binarySensor", 0x71, 0x05) => {
            let report = parse_notification_report(p)?;
            // Some devices (for example Neo Coolcam water sensors) send a
            // clear report with the idle/no-event value while keeping the
            // notification status byte at On.
            if matches!(report.event, 0x00 | 0xfe) {
                return Some(json!(false));
            }
            match report.status {
                0x00 => Some(json!(false)),
                0xff => Some(json!(true)),
                _ => None,
            }
        }
        ("multilevelSensor", 0x31, 0x05) => {
            let sensor_type = params_u64(&resolved, "sensorType")? as u8;
            let scale_param = params_u64(&resolved, "scale")? as u8;
            if p.len() < 2 || p[0] != sensor_type {
                return None;
            }
            let size = (p[1] & 0x07) as usize;
            let scale = (p[1] >> 3) & 0x03;
            let precision = (p[1] >> 5) & 0x07;
            if scale != scale_param || !matches!(size, 1 | 2 | 4) {
                return None;
            }
            let raw = read_int(&p[2..], size, true)?;
            scaled_to_value(raw, precision)
        }
        ("meter", 0x32, 0x02) => {
            let meter_type = params_u64(&resolved, "type").unwrap_or(1) as u8;
            let rate_type = params_u64(&resolved, "rateType").unwrap_or(0) as u8;
            let scale_param = params_u64(&resolved, "scale")?;
            if p.len() < 3 {
                return None;
            }
            let found_type = p[0] & 0x1f;
            let found_rate = (p[0] >> 5) & 0x03;
            let scale_bit2 = (p[0] >> 7) & 1;
            let size = (p[1] & 0x07) as usize;
            let scale_low = (p[1] >> 3) & 0x03;
            let precision = (p[1] >> 5) & 0x07;
            if !matches!(size, 1 | 2 | 4) {
                return None;
            }
            let scale1 = scale_low | (scale_bit2 << 2);
            // For extended scales the wire scale1 is 7 and the byte after the
            // value carries the high part (scale2); the effective scale is
            // scale1 + scale2.
            let raw = read_int(&p[2..], size, true)?;
            let scale = if scale1 == 7 {
                7u64 + u64::from(*p.get(2 + size)?)
            } else {
                u64::from(scale1)
            };
            if found_type != meter_type || found_rate != rate_type || scale != scale_param {
                return None;
            }
            scaled_to_value(raw, precision)
        }
        ("battery", 0x80, 0x03) => p.first().filter(|v| **v <= 100).map(|v| json!(*v)),
        ("clock", 0x81, 0x06) | ("clock", 0x81, 0x04) => {
            if p.len() < 3 {
                return None;
            }
            let weekday = enum_name(WEEKDAYS, p[0])?;
            if p[1] > 23 || p[2] > 59 {
                return None;
            }
            Some(json!({ "weekday": weekday, "hour": p[1], "minute": p[2] }))
        }
        ("indicator", 0x87, 0x03) | ("indicator", 0x87, 0x01) => p.last().map(|v| json!(*v)),
        ("protection", 0x75, 0x03) | ("protection", 0x75, 0x01) => {
            let state = enum_name(PROTECTION_STATES, *p.first()? & 0x0f)?;
            Some(json!(state))
        }
        ("thermostatMode", 0x40, 0x03) | ("thermostatMode", 0x40, 0x01) => {
            let name = thermostat_mode_name(*p.first()?)?;
            Some(json!(name))
        }
        ("thermostatOperatingState", 0x42, 0x03) => {
            let name = enum_name(OPERATING_STATES, *p.first()?)?;
            Some(json!(name))
        }
        ("thermostatFanMode", 0x44, 0x03) | ("thermostatFanMode", 0x44, 0x01) => {
            let name = enum_name(FAN_MODES, *p.first()?)?;
            Some(json!(name))
        }
        ("thermostatFanState", 0x45, 0x03) => {
            let name = enum_name(FAN_STATES, *p.first()?)?;
            Some(json!(name))
        }
        ("thermostatSetpoint", 0x43, 0x03) | ("thermostatSetpoint", 0x43, 0x01) => {
            let type_name = params_str(&resolved, "setpointType")?;
            let type_code = setpoint_type_code(type_name)?;
            let unit = params_str(&resolved, "unit").unwrap_or("celsius");
            let expected_scale = if unit == "fahrenheit" { 1u8 } else { 0u8 };
            if p.len() < 2 || p[0] != type_code {
                return None;
            }
            let size = (p[1] & 0x07) as usize;
            let scale = (p[1] >> 3) & 0x03;
            let precision = (p[1] >> 5) & 0x07;
            if scale != expected_scale || !matches!(size, 1 | 2 | 4) {
                return None;
            }
            let raw = read_int(&p[2..], size, true)?;
            scaled_to_value(raw, precision)
        }
        ("configuration", 0x70, 0x06) | ("configuration", 0x70, 0x04) => {
            let parameter = params_u64(&resolved, "parameter")? as u8;
            let signed = params_bool(&resolved, "signed");
            if p.len() < 2 || p[0] != parameter {
                return None;
            }
            let size = (p[1] & 0x07) as usize;
            if !matches!(size, 1 | 2 | 4) {
                return None;
            }
            let raw = read_int(&p[2..], size, signed)?;
            Some(Value::from(raw))
        }
        ("association", 0x85, 0x03) => {
            let group = params_u64(&resolved, "group")? as u8;
            // Report: group, max nodes supported, reports to follow, node IDs...
            if p.len() < 3 || p[0] != group {
                return None;
            }
            let nodes: Vec<Value> = p[3..].iter().map(|v| json!(*v)).collect();
            Some(Value::Array(nodes))
        }
        ("association", 0x85, 0x01) => {
            let group = params_u64(&resolved, "group")? as u8;
            // Set: group, node ID 1..N (a single-node Set is only 2 bytes).
            if p.len() < 2 || p[0] != group {
                return None;
            }
            let nodes: Vec<Value> = p[1..].iter().map(|v| json!(*v)).collect();
            Some(Value::Array(nodes))
        }
        ("association", 0x85, 0x04) => {
            let group = params_u64(&resolved, "group")? as u8;
            (p.first() == Some(&group)).then_some(Value::Array(Vec::new()))
        }
        ("associationGroupName", 0x59, 0x02) => {
            let group = params_u64(&resolved, "group")? as u8;
            if p.len() < 2 || p[0] != group {
                return None;
            }
            let len = p[1] as usize;
            let bytes = p.get(2..2 + len)?;
            Some(Value::String(String::from_utf8_lossy(bytes).into_owned()))
        }
        ("associationGroupCommands", 0x59, 0x06) => {
            let group = params_u64(&resolved, "group")? as u8;
            if p.len() < 2 || p[0] != group {
                return None;
            }
            let len = p[1] as usize;
            let bytes = p.get(2..2 + len)?;
            Some(Value::Array(bytes.iter().map(|v| json!(*v)).collect()))
        }
        _ => None,
    }
}

pub fn validate_action_input(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    input: Option<&Value>,
) -> Result<(), String> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Action)?;
    match (&resolved.schema, input) {
        (Some(schema), Some(value)) => validate_value(schema, value),
        (None, None) => Ok(()),
        (None, Some(Value::Null)) => Ok(()),
        (None, Some(_)) => Err(format!("action codec '{codec_id}' takes no input")),
        (Some(_), None) => Err(format!("action codec '{codec_id}' requires input")),
    }
}

pub fn encode_action(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    input: Option<&Value>,
) -> Result<ZWaveCommand, String> {
    validate_action_input(codec_id, params, input)?;
    match codec_id {
        "multilevelSwitchSet" => {
            let level = input
                .and_then(Value::as_i64)
                .ok_or("expected integer level")?;
            if !(0..=99).contains(&level) {
                return Err("level must be 0..99".into());
            }
            Ok(ZWaveCommand {
                command_class: 0x26,
                command: 0x01,
                params: vec![level as u8],
            })
        }
        "multilevelSwitchToggle" => Ok(ZWaveCommand {
            command_class: 0x29,
            command: 0x01,
            params: Vec::new(),
        }),
        other => Err(format!("codec '{other}' has no Z-Wave action mapping")),
    }
}

struct NotificationReport<'a> {
    status: u8,
    notification_type: u8,
    event: u8,
    parameters: &'a [u8],
    sequence: Option<u8>,
}

fn notification_status_name(status: u8) -> &'static str {
    let index = match status {
        0x00 => 0,
        0xfe => 1,
        0xff => 2,
        _ => 3,
    };
    NOTIFICATION_STATUSES[index]
}

fn parse_notification_report(params: &[u8]) -> Option<NotificationReport<'_>> {
    // Notification Report v2+: three legacy alarm bytes, status, type, event,
    // event control (sequence-present bit + parameter length), parameters, and
    // optional sequence number.
    if params.len() < 6 {
        return None;
    }
    let mut event_parameters = &[][..];
    let mut sequence = None;
    if let Some(control) = params.get(6) {
        let length = usize::from(control & 0x1f);
        let end = 7usize.checked_add(length)?;
        event_parameters = params.get(7..end)?;
        if control & 0x80 != 0 {
            sequence = params.get(end).copied();
        }
    }
    Some(NotificationReport {
        status: params[3],
        notification_type: params[4],
        event: params[5],
        parameters: event_parameters,
        sequence,
    })
}

pub fn decode_event(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
    command: &ZWaveCommand,
) -> Option<Value> {
    let resolved = resolve_codec(codec_id, params, CodecKind::Event).ok()?;
    match (codec_id, command.command_class, command.command) {
        ("centralScene", 0x5b, 0x03) => {
            // Central Scene Notification: sequence, key attributes, scene number.
            let p = &command.params;
            if p.len() < 3 || p[2] == 0 {
                return None;
            }
            let key = enum_name(SCENE_KEYS, p[1] & 0x07)?;
            let scene = p[2] as u64;
            Some(json!({ "scene": scene, "key": key }))
        }
        ("notification", 0x71, 0x05) => {
            let report = parse_notification_report(&command.params)?;
            if let Some(expected) = params_u64(&resolved, "notificationType")
                && u64::from(report.notification_type) != expected
            {
                return None;
            }
            let mut data = serde_json::Map::from_iter([
                (
                    "status".to_string(),
                    json!(notification_status_name(report.status)),
                ),
                ("type".to_string(), json!(report.notification_type)),
                ("event".to_string(), json!(report.event)),
                ("parameters".to_string(), json!(report.parameters)),
            ]);
            if let Some(sequence) = report.sequence {
                data.insert("sequence".to_string(), json!(sequence));
            }
            Some(Value::Object(data))
        }
        _ => None,
    }
}

pub fn event_command(codec_id: &str) -> Option<(u8, u8)> {
    match codec_id {
        "centralScene" => Some((0x5b, 0x03)),
        "notification" => Some((0x71, 0x05)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Serial API framing helpers
// ---------------------------------------------------------------------------

fn command_data(
    command_class: u8,
    command: u8,
    params: &[u8],
    endpoint: Option<u8>,
) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(2 + params.len() + 4);
    if let Some(endpoint) = endpoint {
        if endpoint > 127 {
            return None;
        }
        data.extend_from_slice(&[CC_MULTI_CHANNEL, MULTI_CHANNEL_ENCAPSULATION, 0, endpoint]);
    }
    data.push(command_class);
    data.push(command);
    data.extend_from_slice(params);
    Some(data)
}

pub fn build_send_data(
    node: u8,
    command_class: u8,
    command: u8,
    params: &[u8],
    endpoint: Option<u8>,
    callback_id: u8,
) -> Option<Vec<u8>> {
    let data = command_data(command_class, command, params, endpoint)?;
    framing_build_send_data(node, &data, TX_OPTIONS, callback_id).ok()
}

/// Builds a `ZW_SEND_DATA_MULTI` Serial API request.
pub fn build_send_data_multi(
    nodes: &[u8],
    command_class: u8,
    command: u8,
    params: &[u8],
    endpoint: Option<u8>,
    callback_id: u8,
) -> Option<Vec<u8>> {
    let data = command_data(command_class, command, params, endpoint)?;
    framing_build_send_data_multi(nodes, &data, TX_OPTIONS, callback_id).ok()
}

fn unwrap_encapsulation(data: &[u8]) -> Option<ZWaveCommand> {
    if data.len() < 2 {
        return None;
    }
    if data[0] == CC_MULTI_CHANNEL && data[1] == MULTI_CHANNEL_ENCAPSULATION {
        if data.len() >= 6 {
            // 0x60 0x0D <source-or-zero> <endpoint> <cc> <cmd> <params...>
            return Some(ZWaveCommand {
                command_class: data[4],
                command: data[5],
                params: data[6..].to_vec(),
            });
        }
        return None;
    }
    Some(ZWaveCommand {
        command_class: data[0],
        command: data[1],
        params: data[2..].to_vec(),
    })
}

/// Extracts the command carried by an incoming ApplicationCommandHandler frame.
pub fn incoming_command(payload: &[u8]) -> Option<(u8, ZWaveCommand)> {
    incoming_command_with_source(payload).map(|(node, _, command)| (node, command))
}

/// Like [`incoming_command`], also returning the Multi Channel source
/// endpoint when the command is encapsulated.
pub fn incoming_command_with_source(payload: &[u8]) -> Option<(u8, Option<u8>, ZWaveCommand)> {
    if !serial_request(payload, 5, SERIAL_APPLICATION_COMMAND_HANDLER) || payload.len() < 9 {
        return None;
    }
    let node = payload[5];
    let data_len = payload[6] as usize;
    let data = payload.get(7..7 + data_len)?;
    let source =
        if data.len() >= 6 && data[0] == CC_MULTI_CHANNEL && data[1] == MULTI_CHANNEL_ENCAPSULATION
        {
            Some(data[2])
        } else {
            None
        };
    Some((node, source, unwrap_encapsulation(data)?))
}

/// Extracts nodes and command carried by an outgoing SendData/SendDataMulti frame.
pub fn outgoing_command(payload: &[u8]) -> Option<(Vec<u8>, ZWaveCommand)> {
    if serial_request(payload, 5, SERIAL_SEND_DATA) && payload.len() >= 8 {
        let node = payload[4];
        let data_len = payload[5] as usize;
        let data = payload.get(6..6 + data_len)?;
        return Some((vec![node], unwrap_encapsulation(data)?));
    }
    if serial_request(payload, 5, SERIAL_SEND_DATA_MULTI) && payload.len() >= 8 {
        let count = payload[4] as usize;
        if count == 0 {
            return None;
        }
        let nodes = payload.get(5..5 + count)?;
        let data_len = *payload.get(5 + count)? as usize;
        let data = payload.get(6 + count..6 + count + data_len)?;
        return Some((nodes.to_vec(), unwrap_encapsulation(data)?));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_conversion_round_trips() {
        for (raw, precision, text) in [(2150i64, 2u8, 21.5f64), (1, 1, 0.1), (-500, 1, -50.0)] {
            let value = scaled_to_value(raw, precision).unwrap();
            assert_eq!(value.as_f64().unwrap(), text);
            assert_eq!(decimal_to_scaled(&value, precision).unwrap(), raw);
        }
        assert!(decimal_to_scaled(&json!(0.25), 1).is_err());
        assert!(decimal_to_scaled(&json!(0.001), 2).is_err());
        assert_eq!(decimal_to_scaled(&json!(0.00), 2).unwrap(), 0);
    }

    #[test]
    fn resolves_meter_variants() {
        let params = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(2)),
        ]);
        let resolved = resolve_codec("meter", &params, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("watt"));
        let missing = BTreeMap::from([("type".to_string(), json!(1))]);
        assert!(resolve_codec("meter", &missing, CodecKind::Property).is_err());

        let pulse = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(3)),
        ]);
        let resolved = resolve_codec("meter", &pulse, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit, None);

        let power_factor = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(6)),
        ]);
        let resolved = resolve_codec("meter", &power_factor, CodecKind::Property).unwrap();
        let schema = resolved.schema.unwrap();
        assert_eq!(schema.unit, None);
        assert_eq!(schema.minimum, Some(-1.0));
        assert_eq!(schema.maximum, Some(1.0));

        let gas_reserved = BTreeMap::from([
            ("type".to_string(), json!(2)),
            ("scale".to_string(), json!(2)),
        ]);
        assert!(resolve_codec("meter", &gas_reserved, CodecKind::Property).is_err());
        let water = BTreeMap::from([
            ("type".to_string(), json!(3)),
            ("scale".to_string(), json!(2)),
        ]);
        let resolved = resolve_codec("meter", &water, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("usGallon"));
        for meter_type in [4, 5, 6] {
            let params = BTreeMap::from([
                ("type".to_string(), json!(meter_type)),
                ("scale".to_string(), json!(0)),
            ]);
            let resolved = resolve_codec("meter", &params, CodecKind::Property).unwrap();
            assert_eq!(
                resolved.schema.unwrap().unit.as_deref(),
                Some("kilowattHour")
            );
        }
        let submeter_volt = BTreeMap::from([
            ("type".to_string(), json!(6)),
            ("scale".to_string(), json!(4)),
        ]);
        let resolved = resolve_codec("meter", &submeter_volt, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("volt"));
        let reactive = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(8)),
        ]);
        let resolved = resolve_codec("meter", &reactive, CodecKind::Property).unwrap();
        assert_eq!(
            resolved.schema.unwrap().unit.as_deref(),
            Some("kilovarHour")
        );

        let def = find_codec("meter").unwrap();
        let type_param = def.params.iter().find(|p| p.name == "type").unwrap();
        let rate_param = def.params.iter().find(|p| p.name == "rateType").unwrap();
        assert_eq!(
            type_param.enum_labels.get("1").map(String::as_str),
            Some("Electric")
        );
        assert_eq!(
            type_param.enum_labels.get("6").map(String::as_str),
            Some("Electric sub-meter")
        );
        assert_eq!(
            rate_param.enum_labels.get("0").map(String::as_str),
            Some("Unspecified")
        );
        let scale_param = def.params.iter().find(|p| p.name == "scale").unwrap();
        assert_eq!(
            scale_param.enum_labels.get("0").map(String::as_str),
            Some("kWh / m³")
        );
        assert_eq!(
            scale_param.enum_labels.get("3").map(String::as_str),
            Some("Pulse count")
        );
        let sensor = find_codec("multilevelSensor").unwrap();
        let sensor_type = sensor
            .params
            .iter()
            .find(|p| p.name == "sensorType")
            .unwrap();
        assert_eq!(
            sensor_type.enum_labels.get("1").map(String::as_str),
            Some("Air temperature")
        );
        let sensor_scale = sensor.params.iter().find(|p| p.name == "scale").unwrap();
        assert_eq!(
            sensor_scale.enum_labels.get("0").map(String::as_str),
            Some("Primary scale")
        );
        assert_eq!(
            sensor_scale.enum_labels.get("1").map(String::as_str),
            Some("Secondary scale")
        );
    }

    #[test]
    fn meter_extended_scale_get_and_decode_use_scale2_byte() {
        let params = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(8)),
        ]);
        let plan = compile_property("meter", &params).unwrap();
        let Some(StateRequest::ZWave(request)) = plan.request else {
            panic!("meter get request");
        };
        assert_eq!((request.command_class, request.command), (0x32, 0x01));
        assert_eq!(request.params.as_slice(), &[0x38, 0x01]);

        let report = ZWaveCommand {
            command_class: 0x32,
            command: 0x02,
            // electric type 1, scale bit2 1, scale low bits 3 -> scale1 = 7,
            // precision 0, size 1, value 5, trailing scale2 = 1 -> scale 8
            params: vec![0x81, 0x19, 0x05, 0x01],
        };
        assert_eq!(decode_property("meter", &params, &report), Some(json!(5)));
    }

    #[test]
    fn decodes_fixed_point_sensor_meter_and_setpoint() {
        use hodeco_contract::domain::CodecKind;
        let sensor_params = BTreeMap::from([
            ("sensorType".to_string(), json!(1)),
            ("scale".to_string(), json!(0)),
        ]);
        let resolved =
            resolve_codec("multilevelSensor", &sensor_params, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("celsius"));
        let report = ZWaveCommand {
            command_class: 0x31,
            command: 0x05,
            // type 1, size 2, scale 0, precision 2, value 2150 (21.5)
            params: vec![1, 0x02 | (2 << 5), 0x08, 0x66],
        };
        assert_eq!(
            decode_property("multilevelSensor", &sensor_params, &report).unwrap(),
            json!(21.5)
        );

        let meter_params = BTreeMap::from([
            ("type".to_string(), json!(1)),
            ("scale".to_string(), json!(2)),
        ]);
        let report = ZWaveCommand {
            command_class: 0x32,
            command: 0x02,
            // type 1, rate 0, scale bit2 0; size 2, scale 2, precision 1; value 1234
            params: vec![0x01, 0x02 | (2 << 3) | (1 << 5), 0x04, 0xd2],
        };
        assert_eq!(
            decode_property("meter", &meter_params, &report).unwrap(),
            json!(123.4)
        );

        let sp_params = BTreeMap::from([("setpointType".to_string(), json!("heating"))]);
        let resolved =
            resolve_codec("thermostatSetpoint", &sp_params, CodecKind::Property).unwrap();
        assert_eq!(resolved.params.get("unit"), Some(&json!("celsius")));
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("celsius"));
        let cmd = encode_property_write("thermostatSetpoint", &sp_params, &json!(21.5)).unwrap();
        assert_eq!(cmd.command_class, 0x43);
        assert_eq!(cmd.command, 0x01);
        assert_eq!(cmd.params[0], 1);
        assert_eq!(cmd.params[1] & (1 << 3), 0);
        assert_eq!(
            decode_property("thermostatSetpoint", &sp_params, &cmd).unwrap(),
            json!(21.5)
        );
        let fahrenheit = BTreeMap::from([
            ("setpointType".to_string(), json!("heating")),
            ("unit".to_string(), json!("fahrenheit")),
        ]);
        let resolved =
            resolve_codec("thermostatSetpoint", &fahrenheit, CodecKind::Property).unwrap();
        assert_eq!(resolved.params.get("unit"), Some(&json!("fahrenheit")));
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("fahrenheit"));
        let cmd = encode_property_write("thermostatSetpoint", &fahrenheit, &json!(70.7)).unwrap();
        assert_ne!(cmd.params[1] & (1 << 3), 0);
        assert_eq!(
            decode_property("thermostatSetpoint", &fahrenheit, &cmd).unwrap(),
            json!(70.7)
        );
    }

    #[test]
    fn configuration_options_define_enum_schema_and_validate_writes() {
        use hodeco_contract::domain::CodecKind;
        let params = BTreeMap::from([
            ("parameter".to_string(), json!(14)),
            ("signed".to_string(), json!(true)),
            (
                "options".to_string(),
                json!({"10": "Ten", "2": "Two", "0": "Zero"}),
            ),
        ]);
        let resolved = resolve_codec("configuration", &params, CodecKind::Property).unwrap();
        let schema = resolved.schema.unwrap();
        assert_eq!(schema.enum_values, vec![json!(0), json!(2), json!(10)]);
        assert_eq!(
            schema.enum_labels.get("0").map(String::as_str),
            Some("Zero")
        );
        assert_eq!(
            schema.enum_labels.get("10").map(String::as_str),
            Some("Ten")
        );
        assert_eq!(schema.minimum, Some(0.0));
        assert_eq!(schema.maximum, Some(10.0));
        assert!(validate_property_value("configuration", &params, &json!(2)).is_ok());
        assert!(validate_property_value("configuration", &params, &json!(1)).is_err());
        let cmd = encode_property_write("configuration", &params, &json!(2)).unwrap();
        assert_eq!(cmd.params, vec![14, 1, 2]);
        assert_eq!(
            decode_property("configuration", &params, &cmd).unwrap(),
            json!(2)
        );

        for options in [
            json!([]),
            json!({}),
            json!({"not-a-number": "Bad"}),
            json!({"1": ""}),
            json!({"200": "Out of signed byte range"}),
        ] {
            let invalid = BTreeMap::from([
                ("parameter".to_string(), json!(14)),
                ("signed".to_string(), json!(true)),
                ("options".to_string(), options),
            ]);
            assert!(
                resolve_codec("configuration", &invalid, CodecKind::Property).is_err(),
                "accepted invalid options"
            );
        }
    }

    #[test]
    fn encodes_configuration_and_association() {
        use hodeco_contract::domain::CodecKind;
        let cfg_params = BTreeMap::from([
            ("parameter".to_string(), json!(7)),
            ("size".to_string(), json!(2)),
            ("signed".to_string(), json!(true)),
        ]);
        let resolved = resolve_codec("configuration", &cfg_params, CodecKind::Property).unwrap();
        assert!(validate_value(&resolved.schema.clone().unwrap(), &json!(-5)).is_ok());
        assert!(validate_value(&resolved.schema.unwrap(), &json!(40000)).is_err());
        let cmd = encode_property_write("configuration", &cfg_params, &json!(-5)).unwrap();
        assert_eq!(cmd.params[0], 7);
        assert_eq!(cmd.params[1], 2);
        assert_eq!(
            decode_property("configuration", &cfg_params, &cmd).unwrap(),
            json!(-5)
        );

        let assoc_params = BTreeMap::from([("group".to_string(), json!(2))]);
        let cmd = encode_property_write("association", &assoc_params, &json!([4, 7])).unwrap();
        assert_eq!((cmd.command_class, cmd.command), (0x85, 0x01));
        assert_eq!(
            decode_property("association", &assoc_params, &cmd).unwrap(),
            json!([4, 7])
        );
        let single = encode_property_write("association", &assoc_params, &json!([4])).unwrap();
        assert_eq!(single.params, vec![2, 4]);
        assert_eq!(
            decode_property("association", &assoc_params, &single).unwrap(),
            json!([4])
        );
        let report = ZWaveCommand {
            command_class: 0x85,
            command: 0x03,
            params: vec![2, 5, 0, 4, 7],
        };
        assert_eq!(
            decode_property("association", &assoc_params, &report).unwrap(),
            json!([4, 7])
        );
    }

    #[test]
    fn decodes_central_scene_event() {
        let params = BTreeMap::new();
        let cmd = ZWaveCommand {
            command_class: 0x5b,
            command: 0x03,
            params: vec![0x01, 0x00, 2],
        };
        assert_eq!(
            decode_event("centralScene", &params, &cmd).unwrap(),
            json!({"scene": 2, "key": "pressed"})
        );
        let held = ZWaveCommand {
            command_class: 0x5b,
            command: 0x03,
            params: vec![0x02, 0x02, 5],
        };
        assert_eq!(
            decode_event("centralScene", &params, &held).unwrap(),
            json!({"scene": 5, "key": "held"})
        );
        let short = ZWaveCommand {
            command_class: 0x5b,
            command: 0x03,
            params: vec![0x01, 0x00],
        };
        assert!(decode_event("centralScene", &params, &short).is_none());
    }

    #[test]
    fn decodes_notification_event() {
        let params = BTreeMap::new();
        assert_eq!(event_command("notification"), Some((0x71, 0x05)));
        let live = ZWaveCommand {
            command_class: 0x71,
            command: 0x05,
            params: vec![0x00, 0x00, 0x00, 0xff, 0x05, 0x00, 0x01, 0x02],
        };
        assert_eq!(
            decode_event("notification", &params, &live).unwrap(),
            json!({
                "status": "on",
                "type": 5,
                "event": 0,
                "parameters": [2]
            })
        );
        let compliant = ZWaveCommand {
            command_class: 0x71,
            command: 0x05,
            params: vec![0x00, 0x00, 0x00, 0x00, 0x05, 0x02, 0x00],
        };
        assert_eq!(
            decode_event("notification", &params, &compliant).unwrap(),
            json!({
                "status": "off",
                "type": 5,
                "event": 2,
                "parameters": []
            })
        );
        let sequenced = ZWaveCommand {
            command_class: 0x71,
            command: 0x05,
            params: vec![0x00, 0x00, 0x00, 0xfe, 0x08, 0x00, 0x81, 0x03, 0x07],
        };
        assert_eq!(
            decode_event("notification", &params, &sequenced).unwrap(),
            json!({
                "status": "noPendingNotifications",
                "type": 8,
                "event": 0,
                "parameters": [3],
                "sequence": 7
            })
        );
        let type_params = BTreeMap::from([("notificationType".to_string(), json!(5))]);
        assert_eq!(
            decode_event("notification", &type_params, &live).unwrap(),
            json!({
                "status": "on",
                "type": 5,
                "event": 0,
                "parameters": [2]
            })
        );
        let wrong_type = BTreeMap::from([("notificationType".to_string(), json!(1))]);
        assert!(decode_event("notification", &wrong_type, &live).is_none());
        let unknown = ZWaveCommand {
            command_class: 0x71,
            command: 0x05,
            params: vec![0x00, 0x00, 0x00, 0xff, 0xfa, 0xf0, 0x00],
        };
        assert_eq!(
            decode_event("notification", &params, &unknown).unwrap(),
            json!({
                "status": "on",
                "type": 250,
                "event": 240,
                "parameters": []
            })
        );
        assert!(
            decode_event(
                "notification",
                &params,
                &ZWaveCommand {
                    command_class: 0x71,
                    command: 0x05,
                    params: vec![0x00, 0x00, 0x00, 0xff, 0x05],
                }
            )
            .is_none()
        );
    }

    #[test]
    fn resolves_event_schema_and_scalar_and_object_variants() {
        let resolved = resolve_codec("centralScene", &BTreeMap::new(), CodecKind::Event).unwrap();
        let schema = resolved.schema.unwrap();
        assert_eq!(schema.kind, hodeco_contract::domain::SchemaType::Object);
        assert!(schema.properties.contains_key("scene"));
        assert!(schema.properties.contains_key("key"));

        let resolved = resolve_codec("notification", &BTreeMap::new(), CodecKind::Event).unwrap();
        let schema = resolved.schema.unwrap();
        assert_eq!(schema.kind, hodeco_contract::domain::SchemaType::Object);
        assert!(schema.properties.contains_key("status"));
        assert!(schema.properties.contains_key("type"));
        assert!(schema.properties.contains_key("event"));
        assert!(schema.properties.contains_key("parameters"));
        assert!(schema.properties.contains_key("sequence"));
        let type_schema = &schema.properties["type"];
        assert!(type_schema.allow_custom);
        assert_eq!(type_schema.enum_values.len(), 22);
        assert_eq!(
            type_schema.enum_labels.get("5").map(String::as_str),
            Some("Water alarm")
        );
        assert!(validate_value(type_schema, &json!(250)).is_ok());
        let event_schema = &schema.properties["event"];
        assert!(event_schema.allow_custom);
        assert_eq!(
            event_schema.enum_labels.get("0").map(String::as_str),
            Some("Idle")
        );
        assert!(validate_value(event_schema, &json!(240)).is_ok());

        let water = BTreeMap::from([("notificationType".to_string(), json!(5))]);
        let resolved = resolve_codec("notification", &water, CodecKind::Event).unwrap();
        let schema = resolved.schema.unwrap();
        let event_schema = &schema.properties["event"];
        assert!(event_schema.enum_values.contains(&json!(2)));
        assert_eq!(
            event_schema.enum_labels.get("2").map(String::as_str),
            Some("Water leak detected")
        );
        assert_eq!(
            event_schema.enum_labels.get("5").map(String::as_str),
            Some("Replace water filter")
        );
        assert!(validate_value(event_schema, &json!(200)).is_ok());
        let future = BTreeMap::from([("notificationType".to_string(), json!(200))]);
        assert!(resolve_codec("notification", &future, CodecKind::Event).is_ok());

        let params = BTreeMap::from([
            ("sensorType".to_string(), json!(1)),
            ("scale".to_string(), json!(1)),
        ]);
        let resolved = resolve_codec("multilevelSensor", &params, CodecKind::Property).unwrap();
        assert_eq!(resolved.schema.unwrap().unit.as_deref(), Some("fahrenheit"));
    }

    #[test]
    fn validates_association_uniqueness_and_clears_with_remove() {
        let params = BTreeMap::from([("group".to_string(), json!(2))]);
        assert!(validate_property_value("association", &params, &json!([1, 2])).is_ok());
        assert!(validate_property_value("association", &params, &json!([1, 1])).is_err());
        assert!(validate_property_value("association", &params, &json!([0])).is_err());
        let cmd = encode_property_write("association", &params, &json!([])).unwrap();
        assert_eq!((cmd.command_class, cmd.command), (0x85, 0x04));
        assert_eq!(
            decode_property("association", &params, &cmd).unwrap(),
            json!([])
        );
    }

    #[test]
    fn protection_encodes_decodes_and_reads_reports() {
        let params = BTreeMap::new();
        let plan = compile_property("protection", &params).unwrap();
        let hodeco_contract::domain::StateRequest::ZWave(request) =
            plan.request.expect("protection get request");
        assert_eq!((request.command_class, request.command), (0x75, 0x02));
        assert!(request.params.as_slice().is_empty());
        assert_eq!(plan.responses.len(), 1);
        let hodeco_contract::domain::StateResponse::ZWave(response) = &plan.responses[0];
        assert_eq!((response.command_class, response.command), (0x75, 0x03));
        assert_eq!(plan.updates.len(), 1);

        let cmd =
            encode_property_write("protection", &params, &json!("protectedBySequence")).unwrap();
        assert_eq!((cmd.command_class, cmd.command), (0x75, 0x01));
        assert_eq!(cmd.params, vec![1]);
        assert_eq!(
            decode_property("protection", &params, &cmd).unwrap(),
            json!("protectedBySequence")
        );

        let report = ZWaveCommand {
            command_class: 0x75,
            command: 0x03,
            params: vec![0x02],
        };
        assert_eq!(
            decode_property("protection", &params, &report).unwrap(),
            json!("noOperationPossible")
        );
        assert_eq!(
            decode_property(
                "protection",
                &params,
                &ZWaveCommand {
                    command_class: 0x75,
                    command: 0x03,
                    params: vec![0x81, 0x00], // V2 local state + RF state
                }
            )
            .unwrap(),
            json!("protectedBySequence")
        );
        assert!(
            decode_property(
                "protection",
                &params,
                &ZWaveCommand {
                    command_class: 0x75,
                    command: 0x03,
                    params: vec![0x03],
                }
            )
            .is_none()
        );
        assert!(encode_property_write("protection", &params, &json!("invalid")).is_err());
        assert!(validate_property_value("protection", &params, &json!("unprotected")).is_ok());
    }

    #[test]
    fn indicator_and_clock_edges() {
        let params = BTreeMap::from([("indicatorId".to_string(), json!(3))]);
        let cmd = encode_property_write("indicator", &params, &json!(7)).unwrap();
        assert_eq!(cmd.params, vec![3, 7]);
        assert_eq!(
            decode_property("indicator", &params, &cmd).unwrap(),
            json!(7)
        );

        let bad_clock = ZWaveCommand {
            command_class: 0x81,
            command: 0x06,
            params: vec![0, 24, 0],
        };
        assert!(decode_property("clock", &BTreeMap::new(), &bad_clock).is_none());

        let mode = encode_property_write(
            "thermostatMode",
            &BTreeMap::new(),
            &json!("manufacturerSpecific"),
        )
        .unwrap();
        assert_eq!(mode.params, vec![15]);
        assert_eq!(
            decode_property("thermostatMode", &BTreeMap::new(), &mode).unwrap(),
            json!("manufacturerSpecific")
        );
        let full_power = ZWaveCommand {
            command_class: 0x40,
            command: 0x03,
            params: vec![14],
        };
        assert!(decode_property("thermostatMode", &BTreeMap::new(), &full_power).is_none());
    }

    #[test]
    fn counts_fractional_digits_exactly() {
        assert_eq!(fractional_digits("1.2300"), 2);
        assert_eq!(fractional_digits("1e-7"), 7);
        assert_eq!(fractional_digits("1.20e+1"), 0);
        assert_eq!(fractional_digits("12.0"), 0);
        assert_eq!(fractional_digits("-0.010"), 2);
    }

    #[test]
    fn encodes_multilevel_actions_and_validates_level_input() {
        use hodeco_contract::domain::CodecKind;
        let params = BTreeMap::new();
        let resolved = resolve_codec("multilevelSwitchSet", &params, CodecKind::Action).unwrap();
        let schema = resolved.schema.expect("set-level input schema");
        assert_eq!(schema.unit.as_deref(), Some("percent"));
        assert_eq!(schema.minimum, Some(0.0));
        assert_eq!(schema.maximum, Some(99.0));
        assert!(validate_action_input("multilevelSwitchSet", &params, Some(&json!(42))).is_ok());
        assert!(validate_action_input("multilevelSwitchSet", &params, None).is_err());
        assert!(validate_action_input("multilevelSwitchSet", &params, Some(&json!(100))).is_err());
        let cmd = encode_action("multilevelSwitchSet", &params, Some(&json!(42))).unwrap();
        assert_eq!((cmd.command_class, cmd.command), (0x26, 0x01));
        assert_eq!(cmd.params, vec![42]);
        let toggle = encode_action("multilevelSwitchToggle", &params, None).unwrap();
        assert_eq!((toggle.command_class, toggle.command), (0x29, 0x01));
        assert!(toggle.params.is_empty());
    }

    #[test]
    fn encodes_and_decodes_on_off_frames() {
        let params = BTreeMap::new();
        let cmd = encode_property_write("onOff", &params, &json!(true)).unwrap();
        assert_eq!((cmd.command_class, cmd.command), (0x25, 0x01));
        assert_eq!(
            decode_property("onOff", &params, &cmd).unwrap(),
            json!(true)
        );
        let frame = build_send_data(5, 0x25, 0x01, &[0xff], None, 1).unwrap();
        let (nodes, parsed) = outgoing_command(&frame).unwrap();
        assert_eq!(nodes, vec![5]);
        assert_eq!(parsed.params, vec![0xff]);
    }

    #[test]
    fn binary_sensor_accepts_sensor_binary_and_notification_reports() {
        let params = BTreeMap::new();
        let plan = compile_property("binarySensor", &params).unwrap();
        let responses: Vec<(u8, u8)> = plan
            .responses
            .iter()
            .map(|response| {
                let hodeco_contract::domain::StateResponse::ZWave(response) = response;
                (response.command_class, response.command)
            })
            .collect();
        assert_eq!(responses, vec![(0x30, 0x03), (0x71, 0x05)]);

        let sensor_report = |value: u8| ZWaveCommand {
            command_class: 0x30,
            command: 0x03,
            params: vec![value],
        };
        assert_eq!(
            decode_property("binarySensor", &params, &sensor_report(0x00)),
            Some(json!(false))
        );
        assert_eq!(
            decode_property("binarySensor", &params, &sensor_report(0xff)),
            Some(json!(true))
        );

        let notification = |status: u8, event: u8, event_control: u8, parameter: u8| ZWaveCommand {
            command_class: 0x71,
            command: 0x05,
            params: vec![
                0x00,
                0x00,
                0x00,
                status,
                0x05,
                event,
                event_control,
                parameter,
            ],
        };
        let active = notification(0xff, 0x02, 0x00, 0x00);
        assert_eq!(
            decode_property("binarySensor", &params, &active),
            Some(json!(true))
        );
        let cleared = notification(0xff, 0x00, 0x01, 0x02);
        assert_eq!(
            decode_property("binarySensor", &params, &cleared),
            Some(json!(false))
        );
        assert_eq!(
            decode_property(
                "binarySensor",
                &params,
                &notification(0x00, 0x02, 0x00, 0x00)
            ),
            Some(json!(false))
        );
        assert_eq!(
            decode_property(
                "binarySensor",
                &params,
                &notification(0xfe, 0x02, 0x00, 0x00)
            ),
            None
        );
    }

    #[test]
    fn switch_codecs_accept_basic_reports_and_sets() {
        let params = BTreeMap::new();
        for (codec, native_report, native_set) in [
            ("onOff", (0x25, 0x03), (0x25, 0x01)),
            ("multilevelSwitch", (0x26, 0x03), (0x26, 0x01)),
        ] {
            let plan = compile_property(codec, &params).unwrap();
            let responses: Vec<(u8, u8)> = plan
                .responses
                .iter()
                .map(|response| {
                    let hodeco_contract::domain::StateResponse::ZWave(response) = response;
                    (response.command_class, response.command)
                })
                .collect();
            assert_eq!(responses, vec![native_report, (0x20, 0x03)]);
            let updates: Vec<(u8, u8)> = plan
                .updates
                .iter()
                .map(|update| {
                    let hodeco_contract::domain::StateRequest::ZWave(update) = update;
                    (update.command_class, update.command)
                })
                .collect();
            assert_eq!(updates, vec![native_set, (0x20, 0x01)]);
        }

        let basic_report = |value: u8| ZWaveCommand {
            command_class: 0x20,
            command: 0x03,
            params: vec![value],
        };
        let basic_set = |value: u8| ZWaveCommand {
            command_class: 0x20,
            command: 0x01,
            params: vec![value],
        };
        assert_eq!(
            decode_property("onOff", &params, &basic_report(0x00)),
            Some(json!(false))
        );
        assert_eq!(
            decode_property("onOff", &params, &basic_report(0xff)),
            Some(json!(true))
        );
        assert_eq!(
            decode_property("onOff", &params, &basic_set(0xff)),
            Some(json!(true))
        );
        assert_eq!(
            decode_property("onOff", &params, &basic_set(0x00)),
            Some(json!(false))
        );
        assert_eq!(
            decode_property("multilevelSwitch", &params, &basic_report(0x00)),
            Some(json!(0))
        );
        assert_eq!(
            decode_property("multilevelSwitch", &params, &basic_report(0x32)),
            Some(json!(50))
        );
        assert_eq!(
            decode_property("multilevelSwitch", &params, &basic_report(0xff)),
            Some(json!(99))
        );
        assert_eq!(
            decode_property("multilevelSwitch", &params, &basic_set(0x2a)),
            Some(json!(42))
        );
    }
}
