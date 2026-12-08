//! Background state collector: compiled definitions, scheduling, and
//! Z-Wave command matching.

pub mod engine;
pub mod runtime;
pub mod scheduler;
pub mod zwave;

pub use runtime::{CompiledStates, PointKey, StateRuntime};

/// Minimum spacing between probe requests sent for one node.
pub const PROBE_REQUEST_GAP: std::time::Duration = std::time::Duration::from_millis(250);
