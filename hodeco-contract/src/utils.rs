pub mod base64_bytes;
pub mod size_time;
pub mod slug;

pub use base64_bytes::Base64Bytes;
pub use size_time::{FileMode, HumanDuration, ParseError, Size};
pub use slug::{generated_id, id_from_name, is_valid_id};

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

pub(crate) fn is_true(value: &bool) -> bool {
    *value
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}
