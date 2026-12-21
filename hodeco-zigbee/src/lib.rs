//! ZigBee protocol crate.
//!
//! ZigBee Thing codecs are planned for 0.8.x/0.9. The crate currently exposes
//! the stable crate boundary used by the gateway and UI.

pub mod framing;

#[cfg(feature = "ui")]
pub mod definitions;

#[cfg(feature = "ui")]
#[path = "ui/zigbee.rs"]
pub mod zigbee;

use hodeco_contract::domain::CodecDef;

/// ZigBee Thing codec catalog. Empty in 0.8.0 (Z-Wave codecs ship first).
pub fn thing_codec_defs() -> Vec<CodecDef> {
    Vec::new()
}
