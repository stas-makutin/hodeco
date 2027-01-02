//! Static Z-Wave descriptor definitions.
//!
//! The tables are generated from the former `zwave.json` catalog into static
//! Rust data with `&'static str` and `&'static [T]` slices. There is no runtime
//! JSON loading or override slot.
//!
//! This module is compiled only with the `ui` feature so the backend binary
//! does not link display metadata and full descriptor tables.

mod data;

pub use hodeco_codec::schema::{
    CombineSource, Endian, EnumValue, FieldDef, FieldDefExt, FieldFormat, FieldRole, FieldType,
    FilterSlot, LayoutField, PackedGroupDef, range_hint,
};

/// UI-only Notification Command Class status labels.
const NOTIFICATION_STATUSES: &[EnumValue] = &[
    EnumValue {
        value: 0,
        name: "Off",
        direct: false,
        length: None,
        when: &[],
    },
    EnumValue {
        value: 254,
        name: "No pending notifications",
        direct: false,
        length: None,
        when: &[],
    },
    EnumValue {
        value: 255,
        name: "On",
        direct: false,
        length: None,
        when: &[],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZWaveDefinitions {
    pub version: u32,
    pub protocol: &'static str,
    pub control_frames: &'static [ControlFrameDef],
    pub frame_types: &'static [FrameTypeDef],
    pub serial_commands: &'static [SerialCommandDef],
    pub command_classes: &'static [CommandClassDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlFrameDef {
    pub id: u8,
    pub name: &'static str,
    pub kind: ControlFrameKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlFrameKind {
    Ack,
    Nak,
    Can,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTypeDef {
    pub id: u8,
    pub name: &'static str,
    pub direction: FrameDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameDirection {
    Request,
    Response,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialCommandDef {
    pub id: u8,
    pub name: &'static str,
    pub description: Option<&'static str>,
    /// Operation-picker sort priority. Lower values appear first.
    pub priority: i32,
    /// Builder editor selected for this command. `generic` uses `fields`.
    pub builder: SerialBuilderKind,
    /// Incoming notifications are decoded but cannot be sent as requests.
    pub incoming_only: bool,
    /// Selected when the Send message dialog opens for this protocol.
    pub default_operation: bool,
    /// Highlight the operation in the Operation picker.
    pub emphasize: bool,
    /// Request fields. These are also the builder-facing field descriptors.
    pub fields: &'static [LayoutField],
    /// The command takes no request parameters. This is different from an
    /// empty `fields` list, which means no field layout is available yet.
    pub no_request_parameters: bool,
    pub request_summary: Option<&'static str>,
    pub response_fields: &'static [LayoutField],
    pub response_summary: Option<&'static str>,
    /// Some Serial API responses are callback frames with a different layout.
    pub callback: Option<SerialCallbackDef>,
}

impl SerialCommandDef {
    /// Label shared by the builder and every frame-condition picker.
    pub fn label(&self) -> String {
        format!("{} (0x{:02x})", self.name, self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialCallbackDef {
    /// Parameter-byte length that selects this layout. This is an exact length
    /// unless `variable_length` is set.
    pub data_length: usize,
    /// The callback may contain trailing data, such as an embedded node
    /// information frame. In that case `data_length` is a minimum.
    pub variable_length: bool,
    pub fields: &'static [LayoutField],
    pub summary: Option<&'static str>,
}

impl SerialCallbackDef {
    /// Returns true when a callback parameter payload of `length` bytes uses
    /// this layout.
    pub fn matches_length(&self, length: usize) -> bool {
        if self.variable_length {
            length >= self.data_length
        } else {
            length == self.data_length
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SerialBuilderKind {
    #[default]
    Generic,
    SendData,
    SendDataMulti,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandClassDef {
    pub id: u8,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub commands: &'static [CommandDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDef {
    pub id: u8,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub fields: &'static [LayoutField],
    /// Optional one-line detail template, for example `"{value}"`.
    pub summary: Option<&'static str>,
}

impl ZWaveDefinitions {
    pub fn control_frame(&self, id: u8) -> Option<&ControlFrameDef> {
        self.control_frames.iter().find(|frame| frame.id == id)
    }

    pub fn frame_type(&self, id: u8) -> Option<&FrameTypeDef> {
        self.frame_types
            .iter()
            .find(|frame_type| frame_type.id == id)
    }

    pub fn serial_command(&self, id: u8) -> Option<&SerialCommandDef> {
        self.serial_commands.iter().find(|command| command.id == id)
    }

    pub fn command_class(&self, id: u8) -> Option<&CommandClassDef> {
        self.command_classes.iter().find(|class| class.id == id)
    }

    pub fn command(&self, class: u8, command: u8) -> Option<&CommandDef> {
        self.command_class(class)?
            .commands
            .iter()
            .find(|definition| definition.id == command)
    }
}

/// Static bundled Z-Wave definitions.
pub fn bundled() -> &'static ZWaveDefinitions {
    &data::ZWAVE_DEFINITIONS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn bundled_definitions_parse() {
        let definitions = bundled();
        assert_eq!(definitions.version, 1);
        assert_eq!(definitions.protocol, "zwave");
        assert!(definitions.serial_command(0x15).is_some());
        assert!(definitions.serial_command(0x13).is_some());
        assert!(definitions.serial_command(0x14).is_some());
        assert!(definitions.control_frame(0x06).is_some());
        assert!(definitions.frame_type(0x00).is_some());
    }

    #[test]
    fn contains_the_supported_command_class_subset() {
        let definitions = bundled();
        for id in [0x20, 0x25, 0x26, 0x2b, 0x32] {
            assert!(
                definitions.command_class(id).is_some(),
                "missing command class 0x{id:02x}"
            );
        }
        assert_eq!(
            definitions.command(0x20, 0x01).map(|command| command.name),
            Some("Set")
        );
    }

    #[test]
    fn contains_the_extended_serial_and_command_catalog() {
        let definitions = bundled();

        for id in [0x02, 0x05, 0x07, 0x09, 0x41, 0x60, 0xBD] {
            assert!(
                definitions.serial_command(id).is_some(),
                "missing serial command 0x{id:02x}"
            );
        }

        for id in [
            0x30, 0x31, 0x40, 0x43, 0x44, 0x5B, 0x5E, 0x62, 0x70, 0x71, 0x72, 0x80, 0x84, 0x85,
            0x86, 0x9C,
        ] {
            assert!(
                definitions.command_class(id).is_some(),
                "missing command class 0x{id:02x}"
            );
        }

        for (class, command) in [
            (0x40, 0x01),
            (0x43, 0x03),
            (0x70, 0x06),
            (0x71, 0x05),
            (0x72, 0x05),
            (0x86, 0x12),
        ] {
            assert!(
                definitions.command(class, command).is_some(),
                "missing command 0x{class:02x}/0x{command:02x}"
            );
        }
    }

    #[test]
    fn covers_the_documented_serial_and_command_subset() {
        let definitions = bundled();
        for id in [0x04, 0x05, 0x0a, 0x13, 0x14, 0x15, 0x20] {
            assert!(
                definitions.serial_command(id).is_some(),
                "missing serial command 0x{id:02x}"
            );
        }
        for (class, command) in [
            (0x20, 0x01),
            (0x20, 0x02),
            (0x20, 0x03),
            (0x25, 0x01),
            (0x25, 0x02),
            (0x25, 0x03),
            (0x26, 0x01),
            (0x26, 0x02),
            (0x26, 0x03),
            (0x26, 0x04),
            (0x26, 0x05),
            (0x2b, 0x01),
            (0x32, 0x01),
            (0x32, 0x02),
            (0x32, 0x03),
            (0x32, 0x04),
            (0x32, 0x05),
        ] {
            assert!(
                definitions.command(class, command).is_some(),
                "missing command 0x{class:02x}/0x{command:02x}"
            );
        }
    }

    #[test]
    fn suc_and_return_route_commands_expose_documented_fields() {
        let definitions = bundled();
        let field_names = |id: u8| {
            definitions
                .serial_command(id)
                .unwrap_or_else(|| panic!("missing serial command 0x{id:02x}"))
                .fields
                .iter()
                .flat_map(LayoutField::fields)
                .map(|field| field.name)
                .collect::<Vec<_>>()
        };

        assert_eq!(field_names(0x46), ["srcNode", "dstNode", "callbackId"]);
        assert_eq!(field_names(0x47), ["nodeId", "callbackId"]);
        assert_eq!(
            field_names(0x4f),
            [
                "srcNode",
                "dstNode",
                "repeaters",
                "routeSpeed",
                "callbackId"
            ]
        );
        assert_eq!(field_names(0x50), ["mode", "learnPlus", "callbackId"]);
        assert_eq!(field_names(0x51), ["srcNode", "callbackId"]);
        assert_eq!(field_names(0x52), ["enable", "capabilities"]);
        assert_eq!(field_names(0x53), ["callbackId"]);
        assert_eq!(
            field_names(0x54),
            [
                "sucNodeId",
                "enable",
                "txOption",
                "capabilities",
                "callbackId"
            ]
        );
        assert_eq!(field_names(0x55), ["nodeId", "callbackId"]);
        assert_eq!(field_names(0x57), ["nodeId", "txOptions", "callbackId"]);
        assert_eq!(
            field_names(0x58),
            ["srcNode", "repeaters", "routeSpeed", "callbackId"]
        );
    }

    #[test]
    fn meter_commands_expose_rate_type_and_scale_fields() {
        let definitions = bundled();

        let get = definitions.command(0x32, 0x01).unwrap();
        for name in ["rateType", "scale"] {
            assert!(
                get.fields
                    .iter()
                    .flat_map(LayoutField::fields)
                    .any(|field| field.name == name),
                "Meter Get is missing {name}"
            );
        }

        let report = definitions.command(0x32, 0x02).unwrap();
        for name in [
            "meterType",
            "rateType",
            "scaleBit2",
            "size",
            "scale",
            "precision",
            "meterScale",
            "value",
        ] {
            assert!(
                report
                    .fields
                    .iter()
                    .flat_map(LayoutField::fields)
                    .any(|field| field.name == name),
                "Meter Report is missing {name}"
            );
        }
        let value = report
            .fields
            .iter()
            .flat_map(LayoutField::fields)
            .find(|field| field.name == "value")
            .unwrap();
        assert_eq!(value.precision_from, Some("precision"));
        let scale = report
            .fields
            .iter()
            .flat_map(LayoutField::fields)
            .find(|field| field.name == "meterScale")
            .unwrap();
        assert_eq!(scale.combine.len(), 2);
        assert!(scale.allow_custom);
        assert_eq!(
            scale
                .combine
                .iter()
                .map(|source| source.bits)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(2)]
        );
        assert_eq!(
            report.summary,
            Some("{meterType} {rateType} {value} {meterScale}")
        );

        let supported = definitions.command(0x32, 0x04).unwrap();
        for name in [
            "meterType",
            "supportedRateTypes",
            "meterReset",
            "supportedScales",
            "moreScaleTypes",
        ] {
            assert!(
                supported
                    .fields
                    .iter()
                    .flat_map(LayoutField::fields)
                    .any(|field| field.name == name),
                "Meter Supported Report is missing {name}"
            );
        }
    }

    #[test]
    fn metering_utility_commands_use_the_standard_ids() {
        let definitions = bundled();
        assert_eq!(
            definitions.command(0x90, 0x02).map(|command| command.name),
            Some("Get")
        );
        assert_eq!(
            definitions.command(0x90, 0x03).map(|command| command.name),
            Some("Report")
        );
        assert_eq!(
            definitions.command(0x35, 0x04).map(|command| command.name),
            Some("Get")
        );
        assert_eq!(
            definitions.command(0x35, 0x05).map(|command| command.name),
            Some("Report")
        );
        assert_eq!(
            definitions
                .command(0x35, 0x05)
                .unwrap()
                .fields
                .iter()
                .flat_map(LayoutField::fields)
                .find(|field| field.name == "pulseCount")
                .map(|field| field.kind),
            Some(FieldType::Uint32)
        );
    }

    #[test]
    fn configuration_and_setback_values_use_integer_types() {
        let definitions = bundled();
        for (command_id, field_name) in [(0x04, "value"), (0x06, "value")] {
            let command = definitions.command(0x70, command_id).unwrap();
            assert!(command.fields.iter().any(|item| {
                matches!(
                    item,
                    LayoutField::Field(field)
                        if field.name == field_name
                            && field.kind == FieldType::Int
                            && field.length_from == Some("size")
                )
            }));
        }

        let properties = definitions.command(0x70, 0x0F).unwrap();
        for name in ["minValue", "maxValue", "defaultValue"] {
            assert!(properties.fields.iter().any(|item| {
                matches!(
                    item,
                    LayoutField::Field(field)
                        if field.name == name && field.kind == FieldType::Int
                )
            }));
        }

        let setback = definitions.command(0x47, 0x01).unwrap();
        assert!(setback.fields.iter().any(|item| {
            matches!(
                item,
                LayoutField::Field(field)
                    if field.name == "value"
                        && field.kind == FieldType::Int
                        && field.length == Some(1)
            )
        }));
    }

    #[test]
    fn size_fields_use_literal_byte_counts() {
        let definitions = bundled();
        for (class, command_id) in [
            (0x31, 0x05),
            (0x32, 0x02),
            (0x43, 0x01),
            (0x43, 0x03),
            (0x64, 0x01),
            (0x64, 0x03),
            (0x70, 0x04),
            (0x70, 0x06),
            (0x70, 0x07),
            (0x70, 0x09),
            (0x70, 0x0F),
        ] {
            let command = definitions.command(class, command_id).unwrap();
            let size = command
                .fields
                .iter()
                .flat_map(LayoutField::fields)
                .find(|field| field.name == "size")
                .unwrap_or_else(|| panic!("0x{class:02x}/0x{command_id:02x} has no size field"));
            let mapped = size
                .values
                .iter()
                .filter_map(|value| value.length.map(|length| (value.value, length)))
                .collect::<Vec<_>>();
            assert_eq!(
                mapped,
                vec![(1, 1), (2, 2), (4, 4)],
                "0x{class:02x}/0x{command_id:02x} size field"
            );
            assert_eq!(
                size.mask,
                Some(7),
                "0x{class:02x}/0x{command_id:02x} size must use the low three bits"
            );
            assert_eq!(
                size.shift, 0,
                "0x{class:02x}/0x{command_id:02x} size must start at bit 0"
            );
            assert!(
                command.fields.iter().any(|item| match item {
                    LayoutField::Group(group) =>
                        group.fields.iter().any(|field| field.name == "size"),
                    LayoutField::Field(_) => false,
                }),
                "0x{class:02x}/0x{command_id:02x} size must be packed in a properties byte"
            );
        }
    }

    #[test]
    fn value_lengths_come_from_masked_size_fields() {
        let definitions = bundled();
        for class in definitions.command_classes {
            for command in class.commands {
                let fields = command
                    .fields
                    .iter()
                    .flat_map(LayoutField::fields)
                    .collect::<Vec<_>>();
                for field in &fields {
                    let Some(source) = field
                        .length_from
                        .filter(|source| source.to_ascii_lowercase().contains("size"))
                    else {
                        continue;
                    };
                    let source_field = fields
                        .iter()
                        .find(|field| field.name == source)
                        .unwrap_or_else(|| {
                            panic!(
                                "{} {} {} has lengthFrom {source} but no source field",
                                class.name, command.name, field.name
                            )
                        });
                    assert_eq!(
                        source_field.mask,
                        Some(7),
                        "{} {} {} must use the low three size bits",
                        class.name,
                        command.name,
                        source_field.name
                    );
                    assert_eq!(
                        source_field.shift, 0,
                        "{} {} {} size must start at bit 0",
                        class.name, command.name, source_field.name
                    );
                }
            }
        }
    }

    #[test]
    fn serial_field_references_resolve() {
        let definitions = bundled();
        for command in definitions.serial_commands {
            let fields: Vec<&FieldDef> = command
                .fields
                .iter()
                .flat_map(LayoutField::fields)
                .collect();
            let names: BTreeSet<&str> = fields.iter().map(|field| field.name).collect();
            assert_eq!(
                names.len(),
                fields.len(),
                "duplicate field name in serial command 0x{:02x}",
                command.id
            );
            if command.no_request_parameters {
                assert!(
                    command.fields.is_empty(),
                    "serial command 0x{:02x} has both noRequestParameters and fields",
                    command.id
                );
            }
            for field in fields {
                for reference in [field.length_from, field.count_from].into_iter().flatten() {
                    assert!(
                        names.contains(reference),
                        "serial command 0x{:02x} field '{}' references missing field '{}'",
                        command.id,
                        field.name,
                        reference
                    );
                }
                for (reference, kind) in [
                    (field.length_from, "lengthFrom"),
                    (field.count_from, "countFrom"),
                ] {
                    if let Some(target) = reference {
                        let target = command
                            .fields
                            .iter()
                            .flat_map(LayoutField::fields)
                            .find(|candidate| candidate.name == target)
                            .expect("reference was checked above");
                        assert!(
                            target.kind.fixed_width().is_some(),
                            "serial command 0x{:02x} field '{}' {kind} target '{}' is not numeric",
                            command.id,
                            field.name,
                            target.name
                        );
                    }
                }
            }
        }

        let node_info = definitions.serial_command(0x03).unwrap();
        assert!(!node_info.no_request_parameters);
        assert_eq!(node_info.fields.len(), 5);
        assert!(
            definitions
                .serial_command(0x05)
                .unwrap()
                .no_request_parameters
        );

        assert_eq!(definitions.serial_command(0x13).unwrap().priority, 10);
        assert_eq!(definitions.serial_command(0x14).unwrap().priority, 20);
        assert_eq!(definitions.serial_command(0x15).unwrap().priority, 1000);
        assert_eq!(definitions.serial_command(0x02).unwrap().priority, 1000);

        assert_eq!(
            definitions.serial_command(0x13).unwrap().builder,
            SerialBuilderKind::SendData
        );
        assert_eq!(
            definitions.serial_command(0x14).unwrap().builder,
            SerialBuilderKind::SendDataMulti
        );
        assert_eq!(
            definitions.serial_command(0x15).unwrap().builder,
            SerialBuilderKind::Generic
        );
        assert!(definitions.serial_command(0x13).unwrap().default_operation);
        assert!(definitions.serial_command(0x13).unwrap().emphasize);
        assert!(definitions.serial_command(0x14).unwrap().emphasize);
        assert!(!definitions.serial_command(0x15).unwrap().emphasize);
        assert!(definitions.serial_command(0x04).unwrap().incoming_only);
    }

    #[test]
    fn ids_and_names_are_unique() {
        let definitions = bundled();
        let mut serial_ids = BTreeSet::new();
        for command in definitions.serial_commands {
            assert!(
                serial_ids.insert(command.id),
                "duplicate serial command id 0x{:02x}",
                command.id
            );
        }

        let mut class_ids = BTreeSet::new();
        for class in definitions.command_classes {
            assert!(
                class_ids.insert(class.id),
                "duplicate command class id 0x{:02x}",
                class.id
            );
            let mut command_ids = BTreeSet::new();
            for command in class.commands {
                assert!(
                    command_ids.insert(command.id),
                    "duplicate command 0x{:02x}/0x{:02x}",
                    class.id,
                    command.id
                );
            }
        }

        let mut control_ids = BTreeSet::new();
        for frame in definitions.control_frames {
            assert!(control_ids.insert(frame.id), "duplicate control frame");
        }

        let mut frame_type_ids = BTreeSet::new();
        for frame in definitions.frame_types {
            assert!(frame_type_ids.insert(frame.id), "duplicate frame type");
        }
    }

    #[test]
    fn z_wave_names_match_api_constants() {
        let definitions = bundled();
        assert_eq!(
            definitions.command_class(0x25).unwrap().name,
            "SWITCH_BINARY"
        );
        assert_eq!(
            definitions.command_class(0x26).unwrap().name,
            "SWITCH_MULTILEVEL"
        );
        assert_eq!(
            definitions.command_class(0x2B).unwrap().name,
            "SCENE_ACTIVATION"
        );
        assert_eq!(
            definitions.command(0x26, 0x04).unwrap().name,
            "Start Level Change"
        );
        assert_eq!(
            definitions.command(0x26, 0x05).unwrap().name,
            "Stop Level Change"
        );
        assert_eq!(
            definitions.command(0x32, 0x03).unwrap().name,
            "Supported Get"
        );
        assert_eq!(
            definitions.command(0x32, 0x04).unwrap().name,
            "Supported Report"
        );
        assert_eq!(
            definitions.serial_command(0x49).unwrap().name,
            "ZW_APPLICATION_UPDATE"
        );
        assert_eq!(
            definitions.serial_command(0x13).unwrap().name,
            "ZW_SEND_DATA"
        );
    }

    #[test]
    fn command_field_values_and_defaults_are_consistent() {
        let definitions = bundled();
        for command in definitions.serial_commands {
            check_field_values(command.name, command.fields);
            check_field_values(
                &format!("{} response", command.name),
                command.response_fields,
            );
            if let Some(callback) = &command.callback {
                check_field_values(&format!("{} callback", command.name), callback.fields);
            }
        }
        for class in definitions.command_classes {
            for command in class.commands {
                check_field_values(&format!("{} {}", class.name, command.name), command.fields);
            }
        }
    }

    fn check_field_values(context: &str, layout: &[LayoutField]) {
        for field in layout.iter().flat_map(LayoutField::fields) {
            if field.values.is_empty() {
                continue;
            }
            let mut values = BTreeSet::new();
            let mut names = BTreeSet::new();
            for value in field.values {
                assert!(
                    values.insert((value.value, value.when)),
                    "{context}: field {} has duplicate value 0x{:02x} with the same conditions",
                    field.name,
                    value.value
                );
                assert!(
                    !value.name.trim().is_empty(),
                    "{context}: field {} has an empty value name",
                    field.name
                );
                assert!(
                    names.insert((value.name, value.when)),
                    "{context}: field {} has duplicate value name '{}' with the same conditions",
                    field.name,
                    value.name
                );
            }
            if let Some(default) = field.default_value {
                let default = default.trim();
                let number = default
                    .strip_prefix("0x")
                    .and_then(|text| u8::from_str_radix(text, 16).ok())
                    .or_else(|| default.parse::<u8>().ok());
                let is_flags = matches!(field.kind, FieldType::Flags | FieldType::TxOptions);
                let known_bits = field
                    .values
                    .iter()
                    .fold(0u8, |mask, value| mask | value.value);
                assert!(
                    field.values.iter().any(|value| value.name == default)
                        || number.is_some_and(|number| {
                            field.values.iter().any(|value| value.value == number)
                                || (is_flags && number & !known_bits == 0)
                        }),
                    "{context}: field {} default '{default}' is not one of its values",
                    field.name
                );
            }
        }
    }

    #[test]
    fn field_descriptors_reference_earlier_numeric_fields() {
        let definitions = bundled();
        for command in definitions.serial_commands {
            validate_layout(&format!("serial command {}", command.name), command.fields);
            validate_layout(
                &format!("{} response", command.name),
                command.response_fields,
            );
            if let Some(callback) = &command.callback {
                validate_layout(&format!("{} callback", command.name), callback.fields);
            }
        }
        for class in definitions.command_classes {
            for command in class.commands {
                validate_layout(&format!("{} {}", class.name, command.name), command.fields);
            }
        }
    }

    fn validate_layout(context: &str, layout: &[LayoutField]) {
        let mut names = BTreeSet::new();
        let mut numeric = BTreeSet::new();
        let mut fields = Vec::new();
        let mut groups = BTreeSet::new();
        for (index, item) in layout.iter().enumerate() {
            match item {
                LayoutField::Field(field) => {
                    fields.push(field);
                    if field.remaining {
                        assert_eq!(
                            index,
                            layout.len() - 1,
                            "{context}: remaining field {} must be last",
                            field.name
                        );
                    }
                }
                LayoutField::Group(group) => {
                    assert!(
                        groups.insert(group.group),
                        "{context}: duplicate group {}",
                        group.group
                    );
                    assert!(
                        (1..=8).contains(&group.length),
                        "{context}: group {} has unsupported length {}",
                        group.group,
                        group.length
                    );
                    assert!(
                        !group.fields.is_empty(),
                        "{context}: group {} has no fields",
                        group.group
                    );
                    let mut used_mask = 0u64;
                    for field in group.fields {
                        fields.push(field);
                        assert!(
                            !field.remaining,
                            "{context}: packed field {} cannot use remaining",
                            field.name
                        );
                        assert!(
                            field.length_from.is_none() && field.count_from.is_none(),
                            "{context}: packed field {} cannot use length/count references",
                            field.name
                        );
                        let mask = field.mask.expect("packed field must have a mask");
                        assert!(
                            mask != 0,
                            "{context}: packed field {} has zero mask",
                            field.name
                        );
                        let width = mask.count_ones() as usize;
                        assert!(
                            field.shift as usize + width <= group.length * 8,
                            "{context}: packed field {} exceeds group width",
                            field.name
                        );
                        let expected = (u64::MAX >> (64 - width)) << field.shift;
                        assert_eq!(
                            mask, expected,
                            "{context}: packed field {} mask must be contiguous and match shift",
                            field.name
                        );
                        assert_eq!(
                            used_mask & mask,
                            0,
                            "{context}: packed field {} overlaps another field",
                            field.name
                        );
                        used_mask |= mask;
                    }
                }
            }
        }

        for field in &fields {
            assert!(
                names.insert(field.name),
                "{context}: duplicate field name {}",
                field.name
            );
            if field.remaining {
                assert!(
                    !field.derived,
                    "{context}: remaining field {} cannot be derived",
                    field.name
                );
            }
            if let Some(source) = field.length_from {
                assert!(
                    numeric.contains(source),
                    "{context}: {} references unknown length field {source}",
                    field.name
                );
                assert!(
                    field.kind.fixed_width().is_none(),
                    "{context}: fixed-width field {} cannot use lengthFrom",
                    field.name
                );
            }
            if let Some(source) = field.count_from {
                assert!(
                    numeric.contains(source),
                    "{context}: {} references unknown count field {source}",
                    field.name
                );
                assert_eq!(
                    field.kind,
                    FieldType::NodeList,
                    "{context}: countFrom is only valid for nodeList fields"
                );
            }
            if let Some(source) = field.precision_from {
                assert!(
                    numeric.contains(source),
                    "{context}: {} references unknown or later precision field {source}",
                    field.name
                );
                assert!(
                    matches!(field.kind, FieldType::Int | FieldType::Uint),
                    "{context}: precisionFrom is only valid for int/uint fields"
                );
            }
            if field.role != FieldRole::NodeBitmask {
                assert!(
                    field.node_base.is_none()
                        && field.node_base_from.is_none()
                        && field.node_base_multiplier.is_none(),
                    "{context}: nodeBase settings are only valid for nodeBitmask fields"
                );
            }
            if let Some(source) = field.node_base_from {
                assert!(
                    numeric.contains(source),
                    "{context}: {} references unknown or later node base field {source}",
                    field.name
                );
            }
            if let Some(multiplier) = field.node_base_multiplier {
                assert!(
                    multiplier > 0,
                    "{context}: {} has a zero node base multiplier",
                    field.name
                );
            }
            if !field.combine.is_empty() {
                assert!(
                    field.length.is_none()
                        && field.length_from.is_none()
                        && field.count_from.is_none()
                        && !field.remaining,
                    "{context}: combined field {} cannot also consume bytes",
                    field.name
                );
                for source in field.combine {
                    assert!(
                        numeric.contains(source.field),
                        "{context}: {} combines unknown or later field {}",
                        field.name,
                        source.field
                    );
                    assert!(
                        source.shift < 64,
                        "{context}: {} combine shift {} is out of range",
                        field.name,
                        source.shift
                    );
                    if let Some(bits) = source.bits {
                        assert!(
                            (1..=64).contains(&bits),
                            "{context}: {} combine width {} is out of range",
                            field.name,
                            bits
                        );
                        assert!(
                            u16::from(source.shift) + u16::from(bits) <= 64,
                            "{context}: {} combine source {} exceeds 64 bits",
                            field.name,
                            source.field
                        );
                    }
                }
            }
            if field.allow_custom {
                assert_eq!(
                    field.kind,
                    FieldType::Enum,
                    "{context}: allowCustom is only valid for enum fields"
                );
            }
            if matches!(field.kind, FieldType::Enum | FieldType::Flags) {
                assert!(
                    !field.values.is_empty(),
                    "{context}: enum/flags field {} has no values",
                    field.name
                );
                let mut values = BTreeSet::new();
                let mut lengths = BTreeSet::new();
                for value in field.values {
                    assert!(
                        values.insert((value.value, value.when)),
                        "{context}: enum field {} has duplicate value {} with the same conditions",
                        field.name,
                        value.value
                    );
                    for (source, expected) in value.when {
                        assert!(
                            numeric.contains(source),
                            "{context}: enum field {} value '{}' references unknown or later field {}",
                            field.name,
                            value.name,
                            source
                        );
                        assert!(
                            !expected.is_empty(),
                            "{context}: enum field {} value '{}' has an empty condition for {}",
                            field.name,
                            value.name,
                            source
                        );
                    }
                    if let Some(length) = value.length {
                        assert!(
                            length > 0,
                            "{context}: enum field {} has zero length",
                            field.name
                        );
                        assert!(
                            lengths.insert(length),
                            "{context}: enum field {} has duplicate length {length}",
                            field.name
                        );
                    }
                }
            }
            if let (Some(min), Some(max)) = (field.min, field.max) {
                assert!(min <= max, "{context}: {} has min > max", field.name);
            }
            if field.kind.is_numeric() {
                numeric.insert(field.name);
            }
        }
    }
}
