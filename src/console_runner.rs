use crate::logging::{ServiceLogLevel, console_logger};
use crate::service_main::{self, ServiceOutcome};
use tokio_util::sync::CancellationToken;

pub fn run() -> bool {
    service_main::service_main(console_log, CancellationToken::new()) == ServiceOutcome::Stopped
}

fn console_log(level: ServiceLogLevel, message: &str) {
    console_logger(level, message);
}
