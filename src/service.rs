use crate::command_line::ServiceOptions;
use std::time::{Duration, Instant};

#[cfg(unix)]
#[path = "linux_service.rs"]
pub mod service_factory;
#[cfg(windows)]
#[path = "windows_service.rs"]
pub mod service_factory;

pub trait ServiceManager {
    fn install(&self, options: &ServiceOptions) -> bool;
    fn uninstall(&self) -> bool;
    fn start(&self) -> bool;
    fn stop(&self) -> bool;
    fn status(&self) -> bool;
}

pub const SERVICE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
pub const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Polls a service-state probe until it reaches the target state, reports a
/// terminal result, or the deadline passes. The probe returns:
/// - `Some(true)`: the target state was reached.
/// - `Some(false)`: a terminal result; stop polling.
/// - `None`: still in a transitional state; keep polling until the deadline.
///
/// This runs on the synchronous service-management CLI, before or beside the
/// Tokio runtime, so a thread sleep is intentional here.
pub fn poll_for_state(deadline: Instant, mut probe: impl FnMut() -> Option<bool>) -> bool {
    loop {
        match probe() {
            Some(true) => return true,
            Some(false) => return false,
            None => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(SERVICE_POLL_INTERVAL);
            }
        }
    }
}
