pub mod envelope;
pub mod error;
pub mod examples;
pub mod methods;
pub mod models;
pub mod notifications;
pub mod payloads;
pub mod rows;

/// API version reported by `server.info` and checked by clients.
pub const API_VERSION: &str = "1.0";

pub use envelope::{ErrorResponse, Request, Response, SuccessResponse, empty_object};
pub use error::{ApiError, ErrorCode};
pub use examples::example_params;
pub use methods::Method;
pub use notifications::{Notification, NotificationMethod};
