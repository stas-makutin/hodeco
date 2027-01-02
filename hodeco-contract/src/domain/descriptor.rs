//! Shared protocol descriptor metadata used by core codecs and UI tables.

/// One enum or flag value in a protocol field definition.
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
