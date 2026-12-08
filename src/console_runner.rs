use crate::logging::console_logger;
use crate::service_main::{self, ServiceOutcome};
use tokio_util::sync::CancellationToken;

pub fn run() -> bool {
    service_main::service_main(console_logger, CancellationToken::new()) == ServiceOutcome::Stopped
}
