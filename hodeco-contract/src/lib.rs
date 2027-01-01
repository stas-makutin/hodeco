//! Wire types shared by the hodeco backend and the Rust/WASM frontend.
//!
//! This crate contains only serializable DTOs, enums, error codes, parameter
//! metadata, and the static protocol/transport catalog. It has no server,
//! tokio, or transport dependencies. The optional `demo` feature adds
//! fixture-only HTTP/TCP catalog entries for the UI demo server; the gateway
//! never enables it. The optional `ui` feature exposes human-readable enum and
//! schedule labels used by the frontend; the gateway never enables it.

#[cfg(all(feature = "demo", feature = "server-defaults"))]
compile_error!(
    "hodeco-contract features `demo` (UI-only) and `server-defaults` (backend-only) cannot be enabled together"
);

pub mod api;
pub mod catalog;
pub mod config;
pub mod defaults;
pub mod domain;
pub mod paging;
pub mod utils;
