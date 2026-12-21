//! ZigBee protocol crate.
//!
//! ZigBee Thing codecs are planned for a future release. The crate currently
//! exposes the stable crate boundary used by the gateway and UI.

pub mod framing;

#[cfg(feature = "ui")]
pub mod definitions;

#[cfg(feature = "ui")]
#[path = "ui/zigbee.rs"]
pub mod zigbee;

use hodeco_contract::domain::CodecDef;

/// ZigBee Thing codec catalog. Currently empty (Z-Wave codecs ship first).
pub fn thing_codec_defs() -> Vec<CodecDef> {
    Vec::new()
}
