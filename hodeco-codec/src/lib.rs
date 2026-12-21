//! Protocol-neutral codec primitives for Hodeco.
//!
//! This crate intentionally has no `egui` dependency and no protocol-specific
//! strings or tables. It keeps shared hex helpers, semantic decode result
//! types, and descriptor schema types used by the protocol crates and UI.

pub mod hex;
pub mod parsed;
pub mod schema;

/// Maximum payload bytes decoded for compact summaries.
pub const SUMMARY_DECODE_LIMIT: usize = 4 * 1024;
/// Maximum characters kept in a compact message summary.
pub const SUMMARY_MAX_CHARS: usize = 160;

pub use hex::{DumpRow, HexError, dump, parse_hex, spaced_hex};
pub use parsed::{DecodeResult, DecodedField, DecodedFrame, FieldKind, FrameKind};
