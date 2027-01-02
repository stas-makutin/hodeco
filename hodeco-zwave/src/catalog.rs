//! Initial Z-Wave Thing codec catalog.

use hodeco_contract::domain::{
    CodecDef, CodecKind, CodecOp, CodecVariant, ParamDef, ParamType, SchemaType, ValueSchema,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::OnceLock;

fn param(name: &str, kind: ParamType, required: bool) -> ParamDef {
    ParamDef {
        name: name.to_string(),
        kind,
        default: None,
        required,
        is_const: false,
        enum_values: Vec::new(),
        enum_labels: BTreeMap::new(),
        allow_custom: false,
        min: None,
        max: None,
        description: None,
    }
}

fn uint_param(
    name: &str,
    default: Option<u64>,
    required: bool,
    min: u64,
    max: u64,
    description: &str,
) -> ParamDef {
    let mut p = param(name, ParamType::Uint, required);
    p.default = default.map(Value::from);
    p.min = Some(Value::from(min));
    p.max = Some(Value::from(max));
    p.description = Some(description.to_string());
    p
}

fn enum_param(
    name: &str,
    kind: ParamType,
    default: Option<Value>,
    required: bool,
    values: impl IntoIterator<Item = Value>,
    description: &str,
) -> ParamDef {
    let mut p = param(name, kind, required);
    p.default = default;
    p.enum_values = values.into_iter().collect();
    p.description = Some(description.to_string());
    p
}

fn with_enum_labels(mut p: ParamDef, labels: &[(&str, &str)]) -> ParamDef {
    p.enum_labels = labels
        .iter()
        .map(|(value, label)| ((*value).to_string(), (*label).to_string()))
        .collect();
    p
}

fn variants(entries: &[(&[(&str, Value)], ValueSchema)]) -> Vec<CodecVariant> {
    entries
        .iter()
        .map(|(params, schema)| CodecVariant {
            params: params
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.clone()))
                .collect(),
            schema: schema.clone(),
        })
        .collect()
}

fn number_unit(unit: &str) -> ValueSchema {
    ValueSchema::number().with_unit(unit)
}

fn enum_schema(values: &[&str]) -> ValueSchema {
    ValueSchema::string().with_enum(values.iter().map(|v| json!(v)))
}

fn notification_type_schema() -> ValueSchema {
    let mut schema = ValueSchema::integer()
        .with_min(0.0)
        .with_max(255.0)
        .with_allow_custom(true);
    for notification_type in crate::notification::NOTIFICATION_TYPES {
        schema.enum_values.push(json!(notification_type.value));
        schema.enum_labels.insert(
            notification_type.value.to_string(),
            notification_type.name.to_string(),
        );
    }
    schema
}

pub(crate) fn notification_event_schema(notification_type: Option<u8>) -> ValueSchema {
    let mut schema = ValueSchema::integer()
        .with_min(0.0)
        .with_max(255.0)
        .with_allow_custom(true);
    let mut events = BTreeMap::new();
    for event in crate::notification::NOTIFICATION_EVENTS {
        let matches = event.when.is_empty()
            || notification_type.is_some_and(|notification_type| {
                event.when.iter().all(|(field, values)| {
                    *field == "notificationType" && values.contains(&u64::from(notification_type))
                })
            });
        if matches {
            events.entry(event.value).or_insert(event.name);
        }
    }
    for (value, name) in events {
        schema.enum_values.push(json!(value));
        schema
            .enum_labels
            .insert(value.to_string(), name.to_string());
    }
    schema
}

fn notification_type_param() -> ParamDef {
    let mut param = uint_param(
        "notificationType",
        None,
        false,
        1,
        255,
        "Optional notification type filter; narrows event choices to that type. Integer values outside the known list are accepted.",
    );
    for notification_type in crate::notification::NOTIFICATION_TYPES {
        param.enum_values.push(json!(notification_type.value));
        param.enum_labels.insert(
            notification_type.value.to_string(),
            notification_type.name.to_string(),
        );
    }
    param.allow_custom = true;
    param
}

pub(crate) const WEEKDAYS: &[&str] = &[
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

pub(crate) const THERMOSTAT_MODES: &[&str] = &[
    "off",
    "heat",
    "cool",
    "auto",
    "auxiliary",
    "resume",
    "fanOnly",
    "furnace",
    "dryAir",
    "moistAir",
    "autoChangeover",
    "energySaveHeat",
    "energySaveCool",
    "away",
    "manufacturerSpecific",
];

pub(crate) const OPERATING_STATES: &[&str] = &[
    "idle",
    "heating",
    "cooling",
    "fanOnly",
    "pendingHeat",
    "pendingCool",
    "vent",
];

pub(crate) const FAN_MODES: &[&str] = &[
    "autoLow",
    "onLow",
    "autoHigh",
    "onHigh",
    "circulate",
    "humidity",
];

pub(crate) const FAN_STATES: &[&str] = &["idle", "running", "runningHigh"];

const SETPOINT_TYPES: &[(&str, u64)] = &[
    ("heating", 1),
    ("cooling", 2),
    ("furnace", 7),
    ("dryAir", 8),
    ("moistAir", 9),
    ("autoChangeover", 10),
    ("heatingEconomy", 11),
    ("coolingEconomy", 12),
    ("awayHeating", 13),
    ("awayCooling", 14),
    ("fullPower", 15),
];

pub(crate) const SCENE_KEYS: &[&str] = &["pressed", "released", "held", "pressed2", "pressed3"];
pub(crate) const NOTIFICATION_STATUSES: &[&str] =
    &["off", "noPendingNotifications", "on", "unknown"];
pub(crate) const PROTECTION_STATES: &[&str] =
    &["unprotected", "protectedBySequence", "noOperationPossible"];

fn mk(id: &str, kind: CodecKind, title: &str, description: &str) -> CodecDef {
    CodecDef {
        id: id.to_string(),
        kind,
        title: title.to_string(),
        description: description.to_string(),
        ops: Vec::new(),
        schema: None,
        variants: Vec::new(),
        input: None,
        data: None,
        params: Vec::new(),
    }
}

fn build_catalog() -> Vec<CodecDef> {
    let mut codecs = Vec::new();

    // --- onOff ------------------------------------------------------------
    let mut c = mk(
        "onOff",
        CodecKind::Property,
        "On/off",
        "Binary switch state.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(ValueSchema::boolean());
    codecs.push(c);

    // --- multilevelSwitch ------------------------------------------------
    let mut c = mk(
        "multilevelSwitch",
        CodecKind::Property,
        "Multilevel switch",
        "Dimmable level, 0-99% (99 represents full/100% on the Z-Wave wire).",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(
        ValueSchema::integer()
            .with_min(0.0)
            .with_max(99.0)
            .with_unit("percent"),
    );
    codecs.push(c);

    // --- binarySensor ----------------------------------------------------
    let mut c = mk(
        "binarySensor",
        CodecKind::Property,
        "Binary sensor",
        "Binary sensor state from Sensor Binary Report (0x30) or Notification Report (0x71) On/Off status.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(ValueSchema::boolean());
    codecs.push(c);

    // --- multilevelSensor ------------------------------------------------
    let mut c = mk(
        "multilevelSensor",
        CodecKind::Property,
        "Multilevel sensor",
        "Numeric multilevel sensor report.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(ValueSchema::number());
    c.params = vec![
        with_enum_labels(
            enum_param(
                "sensorType",
                ParamType::Uint,
                None,
                true,
                [1, 2, 3, 4, 5, 8, 15, 16, 17].into_iter().map(Value::from),
                "Z-Wave multilevel sensor type.",
            ),
            &[
                ("1", "Air temperature"),
                ("2", "General purpose"),
                ("3", "Luminance"),
                ("4", "Power"),
                ("5", "Humidity"),
                ("8", "Atmospheric pressure"),
                ("15", "Voltage"),
                ("16", "Current"),
                ("17", "Carbon dioxide"),
            ],
        ),
        with_enum_labels(
            enum_param(
                "scale",
                ParamType::Uint,
                None,
                true,
                [0, 1].into_iter().map(Value::from),
                "Sensor scale index for the selected sensor type (for example air temperature 0 = °C, 1 = °F; luminance 1 = lux).",
            ),
            &[("0", "Primary scale"), ("1", "Secondary scale")],
        ),
    ];
    c.variants = variants(&[
        (
            &[("sensorType", json!(1)), ("scale", json!(0))],
            number_unit("celsius"),
        ),
        (
            &[("sensorType", json!(1)), ("scale", json!(1))],
            number_unit("fahrenheit"),
        ),
        (
            &[("sensorType", json!(2)), ("scale", json!(0))],
            number_unit("percent"),
        ),
        (
            &[("sensorType", json!(3)), ("scale", json!(1))],
            number_unit("lux"),
        ),
        (
            &[("sensorType", json!(4)), ("scale", json!(0))],
            number_unit("watt"),
        ),
        (
            &[("sensorType", json!(5)), ("scale", json!(0))],
            number_unit("percent"),
        ),
        (
            &[("sensorType", json!(8)), ("scale", json!(0))],
            number_unit("kilopascal"),
        ),
        (
            &[("sensorType", json!(15)), ("scale", json!(0))],
            number_unit("volt"),
        ),
        (
            &[("sensorType", json!(16)), ("scale", json!(0))],
            number_unit("ampere"),
        ),
        (
            &[("sensorType", json!(17)), ("scale", json!(0))],
            number_unit("ppm"),
        ),
    ]);
    codecs.push(c);

    // --- meter -----------------------------------------------------------
    let mut c = mk(
        "meter",
        CodecKind::Property,
        "Meter",
        "Electric, gas, or water meter value.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(ValueSchema::number());
    c.params = vec![
        with_enum_labels(
            enum_param(
                "type",
                ParamType::Uint,
                Some(json!(1)),
                false,
                [1, 2, 3, 4, 5, 6].into_iter().map(Value::from),
                "Meter type: 1 electric, 2 gas, 3 water, 4 heating, 5 cooling, 6 electric sub-meter.",
            ),
            &[
                ("1", "Electric"),
                ("2", "Gas"),
                ("3", "Water"),
                ("4", "Heating"),
                ("5", "Cooling"),
                ("6", "Electric sub-meter"),
            ],
        ),
        with_enum_labels(
            enum_param(
                "rateType",
                ParamType::Uint,
                Some(json!(0)),
                false,
                [0, 1, 2].into_iter().map(Value::from),
                "Meter rate type: 0 unspecified, 1 import/consumed, 2 export/produced.",
            ),
            &[
                ("0", "Unspecified"),
                ("1", "Import / consumed"),
                ("2", "Export / produced"),
            ],
        ),
        with_enum_labels(
            enum_param(
                "scale",
                ParamType::Uint,
                None,
                true,
                (0..=8).map(Value::from),
                "Meter scale/unit selector: electric/sub-meter 0 kWh, 1 kVAh, 2 W, 3 pulse count, 4 V, 5 A, 6 power factor (-1..1), 7 kVar, 8 kVarh (extended); gas 0 m³, 1 ft³, 3 pulse count; water 0 m³, 1 ft³, 2 US gal, 3 pulse count; heating/cooling 0 kWh.",
            ),
            &[
                ("0", "kWh / m³"),
                ("1", "kVAh / ft³"),
                ("2", "W / US gal"),
                ("3", "Pulse count"),
                ("4", "Voltage (V)"),
                ("5", "Current (A)"),
                ("6", "Power factor"),
                ("7", "kVar (extended)"),
                ("8", "kVarh (extended)"),
            ],
        ),
    ];
    let mut meter_variants = Vec::new();
    for meter_type in [1, 6] {
        for (scale, schema) in [
            (0, number_unit("kilowattHour")),
            (1, number_unit("kilovoltAmpereHour")),
            (2, number_unit("watt")),
            (3, ValueSchema::number()),
            (4, number_unit("volt")),
            (5, number_unit("ampere")),
            (6, ValueSchema::number().with_min(-1.0).with_max(1.0)),
            (7, number_unit("kilovar")),
            (8, number_unit("kilovarHour")),
        ] {
            meter_variants.push(CodecVariant {
                params: BTreeMap::from([
                    ("type".to_string(), json!(meter_type)),
                    ("scale".to_string(), json!(scale)),
                ]),
                schema,
            });
        }
    }
    for (scale, unit) in [(0, "cubicMeter"), (1, "cubicFoot")] {
        meter_variants.push(CodecVariant {
            params: BTreeMap::from([
                ("type".to_string(), json!(2)),
                ("scale".to_string(), json!(scale)),
            ]),
            schema: number_unit(unit),
        });
    }
    meter_variants.push(CodecVariant {
        params: BTreeMap::from([
            ("type".to_string(), json!(2)),
            ("scale".to_string(), json!(3)),
        ]),
        schema: ValueSchema::number(),
    });
    for (scale, unit) in [(0, "cubicMeter"), (1, "cubicFoot"), (2, "usGallon")] {
        meter_variants.push(CodecVariant {
            params: BTreeMap::from([
                ("type".to_string(), json!(3)),
                ("scale".to_string(), json!(scale)),
            ]),
            schema: number_unit(unit),
        });
    }
    meter_variants.push(CodecVariant {
        params: BTreeMap::from([
            ("type".to_string(), json!(3)),
            ("scale".to_string(), json!(3)),
        ]),
        schema: ValueSchema::number(),
    });
    for meter_type in [4, 5] {
        meter_variants.push(CodecVariant {
            params: BTreeMap::from([
                ("type".to_string(), json!(meter_type)),
                ("scale".to_string(), json!(0)),
            ]),
            schema: number_unit("kilowattHour"),
        });
    }
    c.variants = meter_variants;
    codecs.push(c);

    // --- battery ---------------------------------------------------------
    let mut c = mk(
        "battery",
        CodecKind::Property,
        "Battery",
        "Battery level percentage.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(
        ValueSchema::integer()
            .with_min(0.0)
            .with_max(100.0)
            .with_unit("percent"),
    );
    codecs.push(c);

    // --- clock -----------------------------------------------------------
    let mut c = mk(
        "clock",
        CodecKind::Property,
        "Clock",
        "Device clock (weekday, hour, minute).",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(ValueSchema {
        kind: SchemaType::Object,
        properties: BTreeMap::from([
            ("weekday".into(), enum_schema(WEEKDAYS)),
            (
                "hour".into(),
                ValueSchema::integer().with_min(0.0).with_max(23.0),
            ),
            (
                "minute".into(),
                ValueSchema::integer().with_min(0.0).with_max(59.0),
            ),
        ]),
        required: vec!["weekday".into(), "hour".into(), "minute".into()],
        ..ValueSchema::new(SchemaType::Object)
    });
    codecs.push(c);

    // --- indicator -------------------------------------------------------
    let mut c = mk(
        "indicator",
        CodecKind::Property,
        "Indicator",
        "Device indicator value.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(ValueSchema::integer().with_min(0.0).with_max(255.0));
    c.params = vec![uint_param(
        "indicatorId",
        Some(0),
        false,
        0,
        255,
        "Indicator identifier.",
    )];
    codecs.push(c);

    // --- protection ------------------------------------------------------
    let mut c = mk(
        "protection",
        CodecKind::Property,
        "Protection",
        "Local protection state (COMMAND_CLASS_PROTECTION 0x75).",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(enum_schema(PROTECTION_STATES));
    codecs.push(c);

    // --- thermostat modes/states ----------------------------------------
    let mut c = mk(
        "thermostatMode",
        CodecKind::Property,
        "Thermostat mode",
        "Thermostat operating mode.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(enum_schema(THERMOSTAT_MODES));
    codecs.push(c);

    let mut c = mk(
        "thermostatOperatingState",
        CodecKind::Property,
        "Thermostat operating state",
        "Thermostat operating state.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(enum_schema(OPERATING_STATES));
    codecs.push(c);

    let mut c = mk(
        "thermostatFanMode",
        CodecKind::Property,
        "Thermostat fan mode",
        "Thermostat fan mode.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(enum_schema(FAN_MODES));
    codecs.push(c);

    let mut c = mk(
        "thermostatFanState",
        CodecKind::Property,
        "Thermostat fan state",
        "Thermostat fan state.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(enum_schema(FAN_STATES));
    codecs.push(c);

    // --- thermostatSetpoint ---------------------------------------------
    let mut c = mk(
        "thermostatSetpoint",
        CodecKind::Property,
        "Thermostat setpoint",
        "Thermostat setpoint temperature.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(ValueSchema::number().with_precision(1));
    c.params = vec![
        enum_param(
            "setpointType",
            ParamType::String,
            None,
            true,
            SETPOINT_TYPES.iter().map(|(name, _)| json!(name)),
            "Thermostat setpoint type.",
        ),
        enum_param(
            "unit",
            ParamType::String,
            Some(json!("celsius")),
            false,
            [json!("celsius"), json!("fahrenheit")],
            "Setpoint temperature unit/scale.",
        ),
    ];
    c.variants = variants(&[
        (
            &[("unit", json!("celsius"))],
            ValueSchema::number().with_unit("celsius").with_precision(1),
        ),
        (
            &[("unit", json!("fahrenheit"))],
            ValueSchema::number()
                .with_unit("fahrenheit")
                .with_precision(1),
        ),
    ]);
    codecs.push(c);

    // --- configuration ---------------------------------------------------
    let mut c = mk(
        "configuration",
        CodecKind::Property,
        "Configuration parameter",
        "Z-Wave Configuration command class parameter.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(ValueSchema::integer());
    c.params = vec![
        uint_param(
            "parameter",
            None,
            true,
            1,
            255,
            "Configuration parameter number.",
        ),
        with_enum_labels(
            enum_param(
                "size",
                ParamType::Uint,
                Some(json!(1)),
                false,
                [1, 2, 4].into_iter().map(Value::from),
                "Encoded integer size in bytes.",
            ),
            &[("1", "byte"), ("2", "bytes"), ("4", "bytes")],
        ),
        {
            let mut p = param("signed", ParamType::Bool, false);
            p.default = Some(json!(false));
            p.description = Some("Interpret the value as signed.".into());
            p
        },
        {
            let mut p = param("options", ParamType::Json, false);
            p.description =
                Some("Optional enum options as an object mapping integer values to labels.".into());
            p
        },
    ];
    let mut cfg_variants = Vec::new();
    for size in [1u32, 2, 4] {
        let bits = size * 8;
        for signed in [false, true] {
            let (min, max) = if signed {
                (
                    -(2_f64.powi((bits - 1) as i32)),
                    2_f64.powi((bits - 1) as i32) - 1.0,
                )
            } else {
                (0.0, 2_f64.powi(bits as i32) - 1.0)
            };
            cfg_variants.push(CodecVariant {
                params: BTreeMap::from([
                    ("size".to_string(), json!(size)),
                    ("signed".to_string(), json!(signed)),
                ]),
                schema: ValueSchema::integer().with_min(min).with_max(max),
            });
        }
    }
    c.variants = cfg_variants;
    codecs.push(c);

    // --- association -----------------------------------------------------
    let mut c = mk(
        "association",
        CodecKind::Property,
        "Association group",
        "Node IDs associated with a group.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe];
    c.schema = Some(
        ValueSchema::integer()
            .with_min(1.0)
            .with_max(232.0)
            .array_of(),
    );
    if let Some(schema) = &mut c.schema {
        schema.min_items = Some(0);
        schema.max_items = Some(232);
    }
    c.params = vec![uint_param(
        "group",
        None,
        true,
        1,
        255,
        "Association group ID.",
    )];
    codecs.push(c);

    let mut c = mk(
        "associationGroupName",
        CodecKind::Property,
        "Association group name",
        "Z-Wave association group name.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(ValueSchema::string());
    c.params = vec![uint_param(
        "group",
        None,
        true,
        1,
        255,
        "Association group ID.",
    )];
    codecs.push(c);

    let mut c = mk(
        "associationGroupCommands",
        CodecKind::Property,
        "Association group commands",
        "Command classes sent by an association group.",
    );
    c.ops = vec![CodecOp::Read, CodecOp::Observe];
    c.schema = Some(
        ValueSchema::integer()
            .with_min(0.0)
            .with_max(255.0)
            .array_of(),
    );
    c.params = vec![uint_param(
        "group",
        None,
        true,
        1,
        255,
        "Association group ID.",
    )];
    codecs.push(c);

    // --- actions ---------------------------------------------------------
    let mut c = mk(
        "multilevelSwitchSet",
        CodecKind::Action,
        "Set multilevel switch level",
        "Set a multilevel switch level, 0-99% (99 represents full/100% on the Z-Wave wire).",
    );
    c.input = Some(
        ValueSchema::integer()
            .with_min(0.0)
            .with_max(99.0)
            .with_unit("percent"),
    );
    codecs.push(c);

    let c = mk(
        "multilevelSwitchToggle",
        CodecKind::Action,
        "Toggle multilevel switch",
        "Toggle a multilevel switch between its last levels.",
    );
    codecs.push(c);

    // --- events ----------------------------------------------------------
    let mut c = mk(
        "centralScene",
        CodecKind::Event,
        "Central scene",
        "Central Scene Notification (COMMAND_CLASS_CENTRAL_SCENE 0x5B, NOTIFICATION 0x03).",
    );
    c.data = Some(ValueSchema {
        kind: SchemaType::Object,
        properties: BTreeMap::from([
            (
                "scene".into(),
                ValueSchema::integer().with_min(1.0).with_max(255.0),
            ),
            ("key".into(), enum_schema(SCENE_KEYS)),
        ]),
        required: vec!["scene".into(), "key".into()],
        ..ValueSchema::new(SchemaType::Object)
    });
    codecs.push(c);

    let mut c = mk(
        "notification",
        CodecKind::Event,
        "Notification",
        "Z-Wave Notification Report (COMMAND_CLASS_NOTIFICATION 0x71, REPORT 0x05).",
    );
    c.params = vec![notification_type_param()];
    let mut parameters = ValueSchema::integer()
        .with_min(0.0)
        .with_max(255.0)
        .array_of();
    parameters.min_items = Some(0);
    parameters.max_items = Some(31);
    c.data = Some(ValueSchema {
        kind: SchemaType::Object,
        properties: BTreeMap::from([
            ("status".into(), enum_schema(NOTIFICATION_STATUSES)),
            ("type".into(), notification_type_schema()),
            ("event".into(), notification_event_schema(None)),
            ("parameters".into(), parameters),
            (
                "sequence".into(),
                ValueSchema::integer().with_min(0.0).with_max(255.0),
            ),
        ]),
        required: vec![
            "status".into(),
            "type".into(),
            "event".into(),
            "parameters".into(),
        ],
        ..ValueSchema::new(SchemaType::Object)
    });
    codecs.push(c);

    codecs
}

/// The Z-Wave Thing codec catalog (static, initialized once).
pub fn codec_defs() -> &'static [CodecDef] {
    static CODECS: OnceLock<Vec<CodecDef>> = OnceLock::new();
    CODECS.get_or_init(build_catalog)
}

pub fn find_codec(id: &str) -> Option<&'static CodecDef> {
    codec_defs().iter().find(|codec| codec.id == id)
}

pub fn setpoint_type_code(name: &str) -> Option<u8> {
    SETPOINT_TYPES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, id)| *id as u8)
}
