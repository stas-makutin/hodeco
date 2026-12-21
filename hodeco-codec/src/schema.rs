//! Static descriptor schema shared by the protocol crates.
//!
//! Protocol crates build their definition tables from these types using
//! `&'static str` and `&'static [T]` slices so the tables live entirely in
//! read-only data. This module owns the shared schema shapes, display labels
//! carried by descriptors, and byte-order helpers used by the UI support layer.

/// A field layout entry: either a normal field or a packed group of fields
/// sharing one big-endian integer value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum LayoutField {
    Field(FieldDef),
    Group(PackedGroupDef),
}

impl LayoutField {
    pub fn field(&self) -> Option<&FieldDef> {
        match self {
            Self::Field(field) => Some(field),
            Self::Group(_) => None,
        }
    }

    pub fn fields(&self) -> std::slice::Iter<'_, FieldDef> {
        match self {
            Self::Field(field) => std::slice::from_ref(field).iter(),
            Self::Group(group) => group.fields.iter(),
        }
    }
}

/// A group of fields packed into a fixed-width big-endian integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedGroupDef {
    /// Diagnostic name; not rendered.
    pub group: &'static str,
    /// Width of the packed value in bytes.
    pub length: usize,
    pub fields: &'static [FieldDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDef {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: FieldType,
    pub description: Option<&'static str>,
    /// Initial builder value, parsed according to the field kind. Useful for
    /// protocol defaults such as the ZigBee HA profile.
    pub default_value: Option<&'static str>,
    pub required: bool,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub values: &'static [EnumValue],
    /// Bit mask applied before looking up an enum value, or within a packed
    /// group field.
    pub mask: Option<u64>,
    /// Right-shift applied after `mask` within a packed group field.
    pub shift: u8,
    /// Append the raw byte value to enum and flag labels.
    pub raw_suffix: bool,
    /// Text used when no enum value or flag matches.
    pub unknown: Option<&'static str>,
    /// Semantic role for address extraction, field colouring, and protocol UI
    /// capabilities.
    pub role: FieldRole,
    /// First node ID represented by bit 0 of a `nodeBitmask` field. Defaults
    /// to 1.
    pub node_base: Option<u64>,
    /// Earlier numeric field that offsets `nodeBase`. Used by segmented node
    /// ID spaces such as Z-Wave Long Range.
    pub node_base_from: Option<&'static str>,
    /// Multiplier applied to `nodeBaseFrom`. Defaults to 1.
    pub node_base_multiplier: Option<u64>,
    /// Optional payload-filter slot. The ZigBee filter uses this instead of
    /// deriving categories from field names.
    pub filter_slot: Option<FilterSlot>,
    /// How a decoded value is rendered. `default` renders the natural value.
    pub format: FieldFormat,
    /// Fixed length in bytes for variable-width fields such as text and hex.
    pub length: Option<usize>,
    /// Length in bytes comes from an earlier numeric field.
    pub length_from: Option<&'static str>,
    /// Element count comes from an earlier numeric field.
    pub count_from: Option<&'static str>,
    /// Decimal precision comes from an earlier numeric field. The decoded
    /// value is divided by 10^precision and rendered with fixed decimal places.
    pub precision_from: Option<&'static str>,
    /// Build this field from earlier numeric fields instead of consuming wire
    /// bytes. Used for values split across bytes, such as a meter scale.
    pub combine: &'static [CombineSource],
    /// Enum fields may accept a numeric value outside `values`. The builder
    /// shows the predefined choices plus an editable custom value.
    pub allow_custom: bool,
    /// Consume all remaining bytes.
    pub remaining: bool,
    /// The field is derived from another field and is not a builder input.
    pub derived: bool,
    /// Multi-byte integer byte order. Z-Wave defaults to big-endian; EZSP and
    /// ZCL use little-endian.
    pub endian: Endian,
}

impl AsRef<FieldDef> for FieldDef {
    fn as_ref(&self) -> &FieldDef {
        self
    }
}

/// Display helper used by the builder and filter editors.
pub trait FieldDefExt {
    fn range_hint(&self) -> String;
}

impl FieldDefExt for FieldDef {
    fn range_hint(&self) -> String {
        range_hint(self)
    }
}

/// Compact numeric bounds hint shared by builder and filter editors.
pub fn range_hint(field: &FieldDef) -> String {
    match (field.min, field.max) {
        (Some(min), Some(max)) => format!("{min}–{max}"),
        (Some(min), None) => format!("min {min}"),
        (None, Some(max)) => format!("max {max}"),
        (None, None) => "number".to_string(),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Endian {
    #[default]
    Big,
    Little,
}

impl Endian {
    pub fn read_unsigned(self, bytes: &[u8]) -> u64 {
        match self {
            Self::Big => bytes
                .iter()
                .fold(0u64, |value, byte| (value << 8) | u64::from(*byte)),
            Self::Little => bytes
                .iter()
                .rev()
                .fold(0u64, |value, byte| (value << 8) | u64::from(*byte)),
        }
    }

    pub fn read_signed(self, bytes: &[u8]) -> i64 {
        match bytes.len() {
            0 => 0,
            1 => i64::from(bytes[0] as i8),
            2 => {
                let value = self.read_unsigned(bytes) as u16;
                i64::from(value as i16)
            }
            4 => {
                let value = self.read_unsigned(bytes) as u32;
                i64::from(value as i32)
            }
            _ => self.read_unsigned(bytes) as i64,
        }
    }

    pub fn encode_unsigned(self, value: u64, width: usize) -> Vec<u8> {
        let mut bytes = value.to_be_bytes().to_vec();
        match self {
            Self::Big => bytes.split_off(8 - width.min(8)),
            Self::Little => {
                let mut bytes = bytes.split_off(8 - width.min(8));
                bytes.reverse();
                bytes
            }
        }
    }

    pub fn encode_signed(self, value: i64, width: usize) -> Vec<u8> {
        self.encode_unsigned(value as u64, width)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Node,
    NodeList,
    Uint8,
    Uint16,
    Uint32,
    Bool,
    Enum,
    Flags,
    Hex,
    Duration,
    Text,
    TxOptions,
    CallbackId,
    CommandClassData,
    /// Signed integer. Width normally comes from `lengthFrom`.
    Int,
    /// Unsigned integer. Width normally comes from `lengthFrom`.
    Uint,
}

impl FieldType {
    /// Fixed width in bytes, or `None` for length/count/remaining-driven fields.
    pub fn fixed_width(self) -> Option<usize> {
        match self {
            Self::Node
            | Self::Uint8
            | Self::Bool
            | Self::Enum
            | Self::Flags
            | Self::Duration
            | Self::TxOptions
            | Self::CallbackId => Some(1),
            Self::Uint16 => Some(2),
            Self::Uint32 => Some(4),
            Self::NodeList
            | Self::Hex
            | Self::Text
            | Self::CommandClassData
            | Self::Int
            | Self::Uint => None,
        }
    }

    /// Numeric fields can be referenced by `lengthFrom` and `countFrom`.
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::Uint8
                | Self::Uint16
                | Self::Uint32
                | Self::Node
                | Self::Bool
                | Self::Enum
                | Self::Flags
                | Self::Duration
                | Self::TxOptions
                | Self::CallbackId
                | Self::Int
                | Self::Uint
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSlot {
    Network,
    Group,
    Cluster,
    Endpoint,
    Payload,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FieldRole {
    #[default]
    Value,
    Length,
    Target,
    Targets,
    Broadcast,
    Source,
    CommandClass,
    Cluster,
    Profile,
    Group,
    SourceEndpoint,
    DestinationEndpoint,
    Payload,
    DestinationType,
    RxStatus,
    TxStatus,
    /// A node information frame: basic/generic/specific device classes and
    /// supported/controlled command classes.
    NodeInfo,
    /// A repeated list of command class IDs, optionally split by the 0xEF
    /// support/control marker.
    CommandClassList,
    /// A node-ID bitmask; bit 0 of byte 0 is node 1 unless `nodeBase` says
    /// otherwise.
    NodeBitmask,
    /// A Serial API function-ID bitmask; bit 0 of byte 0 is function 1.
    FunctionBitmask,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FieldFormat {
    #[default]
    Default,
    Hex,
    Decimal,
    Level,
    Duration,
    MeterRateScale,
    TxOptions,
    /// Z-Wave Plus installer/user icon type, rendered by name.
    ZWavePlusIcon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumValue {
    pub value: u8,
    pub name: &'static str,
    /// This enum value enables the known-device picker for a destination
    /// type field.
    pub direct: bool,
    /// Wire length in bytes for enum values that select a field width.
    pub length: Option<usize>,
    /// Conditions on earlier fields. All listed fields must match one of their
    /// listed values. Empty conditions always match.
    pub when: &'static [(&'static str, &'static [u64])],
}

/// One source for a field built from earlier decoded values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombineSource {
    /// Earlier numeric field name.
    pub field: &'static str,
    /// Left shift applied to the source value before it is OR-ed into the
    /// combined value.
    pub shift: u8,
    /// Width in bits when the builder splits a combined value back into this
    /// source field. Defaults to the source field's full width.
    pub bits: Option<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endian_round_trips_signed_and_unsigned_values() {
        assert_eq!(Endian::Big.read_unsigned(&[0x12, 0x34]), 0x1234);
        assert_eq!(Endian::Little.read_unsigned(&[0x34, 0x12]), 0x1234);
        assert_eq!(Endian::Big.read_signed(&[0xff]), -1);
        assert_eq!(Endian::Little.read_signed(&[0xff, 0xff]), -1);
        assert_eq!(Endian::Big.encode_unsigned(0x1234, 2), vec![0x12, 0x34]);
        assert_eq!(Endian::Little.encode_unsigned(0x1234, 2), vec![0x34, 0x12]);
        assert_eq!(Endian::Big.encode_signed(-2, 1), vec![0xfe]);
    }

    #[test]
    fn layout_field_iterates_fields_and_groups() {
        static FIELDS: [FieldDef; 1] = [FieldDef {
            name: "value",
            label: "Value",
            kind: FieldType::Uint8,
            description: None,
            default_value: None,
            required: true,
            min: None,
            max: None,
            values: &[],
            mask: None,
            shift: 0,
            raw_suffix: false,
            unknown: None,
            role: FieldRole::Value,
            node_base: None,
            node_base_from: None,
            node_base_multiplier: None,
            filter_slot: None,
            format: FieldFormat::Default,
            length: None,
            length_from: None,
            count_from: None,
            precision_from: None,
            combine: &[],
            allow_custom: false,
            remaining: false,
            derived: false,
            endian: Endian::Big,
        }];
        let group = LayoutField::Group(PackedGroupDef {
            group: "bits",
            length: 1,
            fields: &FIELDS,
        });
        assert!(group.field().is_none());
        assert_eq!(group.fields().count(), 1);

        let field = LayoutField::Field(FIELDS[0]);
        assert_eq!(field.field().map(|field| field.name), Some("value"));
        assert_eq!(FieldType::Uint16.fixed_width(), Some(2));
        assert_eq!(FieldType::Uint8.fixed_width(), Some(1));
    }
}
