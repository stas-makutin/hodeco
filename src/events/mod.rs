pub mod types;

pub use types::{Event, Topic};

use tokio::sync::broadcast;

const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Creates the gateway event bus. There is no bootstrap receiver; WebSocket
/// clients subscribe through their own connections.
pub fn channel() -> broadcast::Sender<Event> {
    broadcast::channel(EVENT_CHANNEL_CAPACITY).0
}
