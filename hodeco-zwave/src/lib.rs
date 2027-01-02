//! Z-Wave protocol core: TS-API framing, state frame matching, Thing
//! codecs/catalog, and controller profiles.
//!
//! The crate is pure and WASM-safe. UI-only static descriptor tables, display
//! metadata, node-info helpers, and builders/filters live behind the optional
//! `ui` feature so the gateway never links them; backend-required Thing codec
//! catalog metadata stays in the core modules.

pub mod catalog;
pub mod codec;
pub mod controller;
pub mod framing;
pub(crate) mod notification;
pub mod state;
pub use controller::ControllerProfile;

pub use catalog::{codec_defs, find_codec};
pub use codec::{
    PropertyPlan, ResolvedCodec, ZWaveCommand, build_send_data, build_send_data_multi,
    compile_property, decode_event, decode_property, encode_action, encode_property_write,
    event_command, incoming_command, incoming_command_with_source, outgoing_command, resolve_codec,
    thing_info, thing_summary, validate_action_input, validate_property_value, validate_value,
};

#[cfg(feature = "ui")]
pub mod definitions;

#[cfg(feature = "ui")]
pub mod node_info;

#[cfg(feature = "ui")]
#[path = "ui/builder.rs"]
pub mod builder;

#[cfg(feature = "ui")]
#[path = "ui/filter.rs"]
pub mod filter;

#[cfg(feature = "ui")]
#[path = "ui/zwave.rs"]
pub mod zwave;
