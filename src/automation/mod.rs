//! Protocol-agnostic task automation: catalogs, scheduler, and engine.

pub mod command;
pub mod engine;
pub mod feed;
pub(crate) mod run_list;
pub mod runtime;
pub mod scheduler;
pub mod store;

pub use feed::RunFeed;
pub use runtime::{AdmitError, TaskRuntime};
pub use store::{AutomationSnapshot, AutomationStore};
