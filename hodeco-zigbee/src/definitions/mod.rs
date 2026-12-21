//! Static ZigBee/EZSP/ZCL descriptor definitions.
//!
//! The tables are generated from the former `zigbee.json` catalog into static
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

use crate::framing::EZSP_HEADER_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZigbeeDefinitions {
    pub version: u32,
    pub protocol: &'static str,
    pub stack: &'static str,
    pub commands: &'static [EzspCommandDef],
    pub general_commands: &'static [ZclGeneralCommandDef],
    pub zcl_frame: ZclFrameDef,
    pub clusters: &'static [ZclClusterDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EzspCommandDef {
    pub id: u16,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub priority: i32,
    /// Selected when the Send message dialog opens for this protocol.
    pub default_operation: bool,
    /// Highlight the operation in the Operation picker.
    pub emphasize: bool,
    pub incoming_only: bool,
    pub no_request_parameters: bool,
    pub fields: &'static [LayoutField],
    pub request_summary: Option<&'static str>,
    pub response_fields: &'static [LayoutField],
    pub response_summary: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ZclDirection {
    ClientToServer,
    ServerToClient,
    #[default]
    Both,
}

impl ZclDirection {
    pub fn matches(self, to_client: bool) -> bool {
        match self {
            Self::ClientToServer => !to_client,
            Self::ServerToClient => to_client,
            Self::Both => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZclGeneralCommandDef {
    pub id: u8,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub direction: ZclDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZclFrameDef {
    pub frame_type_mask: u8,
    pub general_frame_type: u8,
    pub cluster_frame_type: u8,
    pub direction_to_client_bit: u8,
    pub disable_default_response_bit: u8,
    pub manufacturer_specific_bit: u8,
    pub frame_control_mask: u8,
    pub manufacturer_code_length: usize,
    pub manufacturer_code_endian: Endian,
}

impl Default for ZclFrameDef {
    fn default() -> Self {
        Self {
            frame_type_mask: 0x03,
            general_frame_type: 0,
            cluster_frame_type: 1,
            direction_to_client_bit: 0x08,
            disable_default_response_bit: 0x10,
            manufacturer_specific_bit: 0x04,
            frame_control_mask: 0x1f,
            manufacturer_code_length: 2,
            manufacturer_code_endian: Endian::Little,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZclType {
    Bool,
    Uint8,
    Uint16,
    Uint24,
    Uint32,
    Int8,
    Int16,
    Int24,
    Int32,
    Enum8,
    Enum16,
    Bitmap8,
    Bitmap16,
    String,
    Hex,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZclClusterDef {
    pub id: u16,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub commands: &'static [ZclCommandDef],
    pub attributes: &'static [ZclAttributeDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZclCommandDef {
    pub id: u8,
    pub name: &'static str,
    pub description: Option<&'static str>,
    /// Command payload fields for client-to-server frames.
    pub fields: &'static [LayoutField],
    /// Optional one-line detail template rendered from the decoded fields.
    pub summary: Option<&'static str>,
    /// Command payload fields for server-to-client frames.
    pub response_fields: &'static [LayoutField],
    pub response_summary: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZclAttributeDef {
    pub id: u16,
    pub name: &'static str,
    pub kind: ZclType,
    pub description: Option<&'static str>,
}

pub(crate) fn layout_field_layout(
    layout: &[LayoutField],
    matches: impl Fn(&FieldDef) -> bool,
) -> Option<(usize, &FieldDef)> {
    let mut cursor = 0;
    for item in layout {
        if let LayoutField::Group(group) = item {
            cursor += group.length;
            continue;
        }
        let LayoutField::Field(field) = item else {
            return None;
        };
        if matches(field) {
            return Some((cursor, field));
        }
        if field.derived {
            continue;
        }
        if field.length_from.is_some() || field.count_from.is_some() || field.remaining {
            return None;
        }
        cursor += field.length.or_else(|| field.kind.fixed_width())?;
    }
    None
}

pub(crate) fn layout_field_offset(
    layout: &[LayoutField],
    matches: impl Fn(&FieldDef) -> bool,
) -> Option<usize> {
    layout_field_layout(layout, matches).map(|(offset, _)| offset)
}

pub(crate) fn layout_field_by_role(layout: &[LayoutField], role: FieldRole) -> Option<&FieldDef> {
    layout
        .iter()
        .filter_map(LayoutField::field)
        .find(|field| field.role == role)
}

pub(crate) fn layout_has_role(layout: &[LayoutField], role: FieldRole) -> bool {
    layout
        .iter()
        .filter_map(LayoutField::field)
        .any(|field| field.role == role)
}

impl ZigbeeDefinitions {
    pub fn command(&self, id: u16) -> Option<&EzspCommandDef> {
        self.commands.iter().find(|command| command.id == id)
    }

    pub fn general_command(&self, id: u8) -> Option<&ZclGeneralCommandDef> {
        self.general_commands
            .iter()
            .find(|command| command.id == id)
    }

    pub fn cluster(&self, id: u16) -> Option<&ZclClusterDef> {
        self.clusters.iter().find(|cluster| cluster.id == id)
    }

    /// Byte offset of a named field in a canonical EZSP frame.
    pub fn field_offset(&self, command_id: u16, field_name: &str) -> Option<usize> {
        let command = self.command(command_id)?;
        for layout in [command.fields, command.response_fields] {
            if let Some(offset) = layout_field_offset(layout, |field| field.name == field_name) {
                return Some(EZSP_HEADER_LEN + offset);
            }
        }
        None
    }

    /// Byte offset and definition of a semantic role in a canonical EZSP frame.
    pub fn field_layout_by_role(
        &self,
        command_id: u16,
        role: FieldRole,
    ) -> Option<(usize, &FieldDef)> {
        let command = self.command(command_id)?;
        for layout in [command.fields, command.response_fields] {
            if let Some((offset, field)) = layout_field_layout(layout, |field| field.role == role) {
                return Some((EZSP_HEADER_LEN + offset, field));
            }
        }
        None
    }

    /// Byte offset and definition of a filter slot in a canonical EZSP frame.
    pub fn field_layout_by_filter_slot(
        &self,
        command_id: u16,
        slot: FilterSlot,
    ) -> Option<(usize, &FieldDef)> {
        let command = self.command(command_id)?;
        for layout in [command.fields, command.response_fields] {
            if let Some((offset, field)) =
                layout_field_layout(layout, |field| field.filter_slot == Some(slot))
            {
                return Some((EZSP_HEADER_LEN + offset, field));
            }
        }
        None
    }

    /// Byte offset of a semantic role in a canonical EZSP frame.
    pub fn field_offset_by_role(&self, command_id: u16, role: FieldRole) -> Option<usize> {
        self.field_layout_by_role(command_id, role)
            .map(|(offset, _)| offset)
    }

    /// First request field with a semantic role. Builder fields come from the
    /// request layout, never from a response layout.
    pub fn request_field_by_role(&self, command_id: u16, role: FieldRole) -> Option<&FieldDef> {
        let command = self.command(command_id)?;
        layout_field_by_role(command.fields, role)
    }

    pub fn request_field_name_by_role(&self, command_id: u16, role: FieldRole) -> Option<&str> {
        self.request_field_by_role(command_id, role)
            .map(|field| field.name)
    }

    pub fn request_has_role(&self, command_id: u16, role: FieldRole) -> bool {
        self.command(command_id)
            .is_some_and(|command| layout_has_role(command.fields, role))
    }
}

/// Static bundled ZigBee definitions.
pub fn bundled() -> &'static ZigbeeDefinitions {
    &data::ZIGBEE_DEFINITIONS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_definitions_parse() {
        let definitions = bundled();
        assert_eq!(definitions.version, 1);
        assert_eq!(definitions.protocol, "zigbee");
        assert_eq!(definitions.stack, "ezsp");
        assert!(definitions.command(crate::framing::EZSP_VERSION).is_some());
        assert!(
            definitions
                .command(crate::framing::EZSP_INCOMING_MESSAGE_HANDLER)
                .is_some()
        );
        assert!(definitions.cluster(0x0006).is_some());
        assert_eq!(definitions.general_commands.len(), 21);
        assert_eq!(
            definitions
                .general_command(0x0a)
                .map(|command| command.name),
            Some("Report attributes")
        );
        assert_eq!(
            definitions
                .general_command(0x0a)
                .map(|command| command.direction),
            Some(ZclDirection::ServerToClient)
        );
        assert_eq!(definitions.zcl_frame.general_frame_type, 0);
        assert_eq!(definitions.zcl_frame.cluster_frame_type, 1);
    }
}
