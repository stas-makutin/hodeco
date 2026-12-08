pub mod envelope;
pub mod error;
pub mod examples;
pub mod methods;
pub mod notifications;
pub mod payloads;

/// JSON-RPC protocol version reported by `server.info` and checked by clients.
pub const PROTOCOL_VERSION: &str = "1.1";

pub use envelope::{ErrorResponse, Request, Response, SuccessResponse, empty_object};
pub use error::{ApiError, ErrorCode};
pub use examples::example_params;
pub use methods::Method;
pub use notifications::{Notification, NotificationMethod};
