//! Thing definitions, bindings, and the static codec catalog model.

use crate::domain::ParamDef;
use crate::utils::{HumanDuration, Size, is_false};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const DEFAULT_THING_HISTORY_SIZE: u64 = 10 * 1024 * 1024;
pub const DEFAULT_THING_HISTORY_ROWS: u32 = 10_000;
pub const MAX_THING_WRITES: usize = 256;
pub const MAX_THING_SCOPE_LEN: usize = 32;
pub const MAX_THING_SCOPES: usize = 32;
pub const MAX_CAPABILITY_KEY_LEN: usize = 64;

/// True when a scope token is lowercase letters, digits, `_`, or `-`.
pub fn is_valid_scope_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_THING_SCOPE_LEN
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Capability keys start with a lowercase letter and continue with ASCII
/// letters, digits, or underscores.
pub fn is_valid_capability_key(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && value.len() <= MAX_CAPABILITY_KEY_LEN
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Binding names are free-form map keys bounded to the same length as slugs.
pub fn is_valid_binding_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CAPABILITY_KEY_LEN
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingHistoryConfig {
    pub max_size: Size,
    pub max_rows: u32,
}

impl Default for ThingHistoryConfig {
    fn default() -> Self {
        Self {
            max_size: Size::from_bytes(DEFAULT_THING_HISTORY_SIZE),
            max_rows: DEFAULT_THING_HISTORY_ROWS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingBinding {
    pub network: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eui64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<HumanDuration>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub history: bool,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingActionDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingEventDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub binding: String,
    pub codec: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingDefinition {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<ThingHistoryConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, ThingBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ThingPropertyDef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, ThingActionDef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, ThingEventDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_order: Vec<String>,
}

impl ThingDefinition {
    pub fn has_capabilities(&self) -> bool {
        !self.properties.is_empty() || !self.actions.is_empty() || !self.events.is_empty()
    }

    pub fn history_enabled_properties(&self) -> usize {
        self.properties.values().filter(|p| p.history).count()
    }

    pub fn effective_history(&self) -> Option<ThingHistoryConfig> {
        if self.history_enabled_properties() == 0 {
            None
        } else {
            Some(self.history.clone().unwrap_or_default())
        }
    }

    pub fn ordered_property_keys(&self) -> Vec<String> {
        ordered_keys(&self.property_order, self.properties.keys())
    }

    pub fn ordered_action_keys(&self) -> Vec<String> {
        ordered_keys(&self.action_order, self.actions.keys())
    }

    pub fn ordered_event_keys(&self) -> Vec<String> {
        ordered_keys(&self.event_order, self.events.keys())
    }
}

/// Returns capability keys in explicit order first, then any remaining keys in
/// their map order. Unknown or duplicate order entries are ignored.
pub fn ordered_keys<'a>(order: &[String], keys: impl Iterator<Item = &'a String>) -> Vec<String> {
    let keys: Vec<&String> = keys.collect();
    let mut ordered = Vec::with_capacity(keys.len());
    for name in order {
        if keys.contains(&name) && !ordered.contains(name) {
            ordered.push(name.clone());
        }
    }
    for name in keys {
        if !ordered.contains(name) {
            ordered.push(name.clone());
        }
    }
    ordered
}

// ---------------------------------------------------------------------------
// Codec catalog / schemas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SchemaType {
    Number,
    Integer,
    String,
    Boolean,
    Object,
    Array,
}

/// Subset of WoT/JSON-Schema style schemas used by Thing codecs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ValueSchema {
    #[serde(rename = "type")]
    pub kind: SchemaType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u8>,
    #[serde(rename = "enum", default, skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<Value>,
    #[serde(
        rename = "enumLabels",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub enum_labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ValueSchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<ValueSchema>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
}

impl ValueSchema {
    pub const fn new(kind: SchemaType) -> Self {
        Self {
            kind,
            unit: None,
            precision: None,
            enum_values: Vec::new(),
            enum_labels: BTreeMap::new(),
            minimum: None,
            maximum: None,
            properties: BTreeMap::new(),
            required: Vec::new(),
            items: None,
            min_items: None,
            max_items: None,
        }
    }

    pub fn number() -> Self {
        Self::new(SchemaType::Number)
    }

    pub fn integer() -> Self {
        Self::new(SchemaType::Integer)
    }

    pub fn string() -> Self {
        Self::new(SchemaType::String)
    }

    pub fn boolean() -> Self {
        Self::new(SchemaType::Boolean)
    }

    pub fn with_unit(mut self, unit: &str) -> Self {
        self.unit = Some(unit.to_string());
        self
    }

    pub fn with_precision(mut self, precision: u8) -> Self {
        self.precision = Some(precision);
        self
    }

    pub fn with_min(mut self, minimum: f64) -> Self {
        self.minimum = Some(minimum);
        self
    }

    pub fn with_max(mut self, maximum: f64) -> Self {
        self.maximum = Some(maximum);
        self
    }

    pub fn with_enum(mut self, values: impl IntoIterator<Item = Value>) -> Self {
        self.enum_values = values.into_iter().collect();
        self
    }

    pub fn array_of(self) -> Self {
        let item = self;
        let mut schema = Self::new(SchemaType::Array);
        schema.items = Some(Box::new(item));
        schema
    }

    pub fn is_scalar(&self) -> bool {
        matches!(
            self.kind,
            SchemaType::Number | SchemaType::Integer | SchemaType::String | SchemaType::Boolean
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodecKind {
    Property,
    Action,
    Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodecOp {
    Read,
    Write,
    Observe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CodecVariant {
    pub params: BTreeMap<String, Value>,
    pub schema: ValueSchema,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CodecDef {
    pub id: String,
    pub kind: CodecKind,
    pub suggested_key: String,
    pub title: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<CodecOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<ValueSchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<CodecVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ValueSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ValueSchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamDef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UnitDef {
    pub name: String,
    pub symbol: String,
}

pub const UNITS: &[(&str, &str, &str)] = &[
    ("percent", "Percent", "%"),
    ("celsius", "Degrees Celsius", "°C"),
    ("fahrenheit", "Degrees Fahrenheit", "°F"),
    ("kelvin", "Kelvin", "K"),
    ("watt", "Watt", "W"),
    ("kilowatt", "Kilowatt", "kW"),
    ("wattHour", "Watt-hour", "Wh"),
    ("kilowattHour", "Kilowatt-hour", "kWh"),
    ("kilovoltAmpereHour", "Kilovolt-ampere-hour", "kVAh"),
    ("kilovar", "Kilovar", "kVar"),
    ("kilovarHour", "Kilovar-hour", "kVarh"),
    ("volt", "Volt", "V"),
    ("ampere", "Ampere", "A"),
    ("lux", "Lux", "lx"),
    ("kilopascal", "Kilopascal", "kPa"),
    ("ppm", "Parts per million", "ppm"),
    ("second", "Second", "s"),
    ("hour", "Hour", "h"),
    ("cubicMeter", "Cubic meter", "m³"),
    ("cubicFoot", "Cubic foot", "ft³"),
    ("usGallon", "US gallon", "US gal"),
];

pub fn unit_defs() -> BTreeMap<String, UnitDef> {
    UNITS
        .iter()
        .map(|(id, name, symbol)| {
            (
                (*id).to_string(),
                UnitDef {
                    name: (*name).to_string(),
                    symbol: (*symbol).to_string(),
                },
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Status enums
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum ThingState {
    Ready = 0,
    Partial = 1,
    Unavailable = 2,
}

impl From<ThingState> for u8 {
    fn from(value: ThingState) -> Self {
        value as Self
    }
}

impl TryFrom<u8> for ThingState {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Ready),
            1 => Ok(Self::Partial),
            2 => Ok(Self::Unavailable),
            other => Err(format!("invalid thing state code {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum BindingState {
    Ready = 0,
    Unavailable = 1,
    Unresolved = 2,
}

impl From<BindingState> for u8 {
    fn from(value: BindingState) -> Self {
        value as Self
    }
}

impl TryFrom<u8> for BindingState {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Ready),
            1 => Ok(Self::Unavailable),
            2 => Ok(Self::Unresolved),
            other => Err(format!("invalid binding state code {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_round_trips_enum_labels() {
        let mut schema = ValueSchema::integer()
            .with_enum([serde_json::json!(0), serde_json::json!(1)])
            .with_min(0.0)
            .with_max(1.0);
        schema
            .enum_labels
            .insert("0".to_string(), "Off".to_string());
        schema.enum_labels.insert("1".to_string(), "On".to_string());
        let text = serde_json::to_string(&schema).unwrap();
        assert!(text.contains("\"enumLabels\""), "{text}");
        let parsed: ValueSchema = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, schema);
    }

    #[test]
    fn schema_round_trips_scalar_array_and_object() {
        let schema = ValueSchema {
            kind: SchemaType::Object,
            properties: BTreeMap::from([
                ("scene".into(), ValueSchema::integer().with_min(1.0)),
                (
                    "nodes".into(),
                    ValueSchema::integer()
                        .with_min(1.0)
                        .with_max(232.0)
                        .array_of(),
                ),
            ]),
            required: vec!["scene".into()],
            ..ValueSchema::new(SchemaType::Object)
        };
        let json = serde_json::to_string(&schema).unwrap();
        let parsed: ValueSchema = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, schema);
    }
}
