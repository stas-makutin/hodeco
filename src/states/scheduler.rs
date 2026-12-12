//! Background scheduler for state probes.

use crate::app::AppState;
use crate::services::ServiceError;
use crate::services::zwave::TxOutcome;
use crate::states::runtime::{StateSelection, TxAttemptOutcome};
use crate::states::zwave;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::domain::{ServiceRef, ServiceState, StatePollReason};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Upper bound on an idle scheduler sleep so wall-clock changes and missed
/// wakeups are reconciled promptly without polling every target continuously.
const MAX_IDLE_WAIT: Duration = Duration::from_secs(5);
/// Avoid a zero-length sleep when a deadline is already in the past but the
/// service is still blocked by another condition.
const MIN_IDLE_WAIT: Duration = Duration::from_millis(10);

pub async fn run(state: AppState, cancel: CancellationToken) {
    loop {
        if cancel.is_cancelled() {
            break;
        }
        state.state_runtime.expire(Utc::now());
        let compiled = state.state_runtime.compiled();
        for service in compiled.targets_by_service.keys() {
            let service_ref = ServiceRef::from(service);
            if !state
                .registry
                .status(&service_ref)
                .is_ok_and(|status| status.state == ServiceState::Running)
            {
                continue;
            }
            let Some(selection) = state.state_runtime.select_node(Utc::now(), service) else {
                continue;
            };
            send_selection(&state, selection, &cancel).await;
            state.state_runtime.expire(Utc::now());
            if cancel.is_cancelled() {
                break;
            }
        }

        let wait = next_wait(&state, &compiled, Utc::now());
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = state.state_runtime.wait_for_wake() => {}
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

fn next_wait(
    state: &AppState,
    compiled: &crate::states::runtime::CompiledStates,
    now: DateTime<Utc>,
) -> Duration {
    let mut next = now + TimeDelta::from_std(MAX_IDLE_WAIT).unwrap_or_default();
    for service in compiled.targets_by_service.keys() {
        let service_ref = ServiceRef::from(service);
        if !state
            .registry
            .status(&service_ref)
            .is_ok_and(|status| status.state == ServiceState::Running)
        {
            continue;
        }
        if let Some(deadline) = state.state_runtime.poll_deadline(now, service) {
            next = next.min(deadline);
        }
    }
    let earliest = next.max(now + TimeDelta::from_std(MIN_IDLE_WAIT).unwrap_or_default());
    (earliest - now).to_std().unwrap_or(MIN_IDLE_WAIT)
}

async fn send_selection(state: &AppState, selection: StateSelection, cancel: &CancellationToken) {
    let response_timeout = state.config.state_engine.response_timeout.as_std();
    let deadline = Instant::now() + response_timeout;
    let service_ref = ServiceRef::from(&selection.service);
    let reason = if selection.manual {
        StatePollReason::Manual
    } else {
        StatePollReason::Scheduled
    };
    let Some(node) = selection.node.parse::<u8>().ok() else {
        let now = Utc::now();
        for key in &selection.keys {
            state
                .state_runtime
                .mark_failed(key, "invalid Z-Wave node ID".to_string(), now);
        }
        state.state_runtime.finish_attempt(
            &selection.service,
            selection.attempt_id,
            TxAttemptOutcome::Cancelled,
            now,
        );
        return;
    };

    let mut outcome = TxAttemptOutcome::Success;

    for key in &selection.keys {
        if cancel.is_cancelled() {
            outcome = TxAttemptOutcome::Cancelled;
            break;
        }
        if !state
            .state_runtime
            .attempt_is_active(&selection.service, selection.attempt_id)
        {
            // The catalog was reconfigured; drop the stale attempt.
            return;
        }
        if Instant::now() >= deadline {
            state
                .state_runtime
                .mark_failed(key, "poll attempt timeout".to_string(), Utc::now());
            outcome = TxAttemptOutcome::ControllerBusy;
            break;
        }

        let Some(request) = state.state_runtime.point_request(key) else {
            continue;
        };
        let Some((command_class, command, params, endpoint)) = zwave::request_parts(&request)
        else {
            state.state_runtime.mark_failed(
                key,
                "unsupported state request".to_string(),
                Utc::now(),
            );
            outcome = TxAttemptOutcome::Cancelled;
            break;
        };
        let tracked = state
            .registry
            .send_tracked_poll(&service_ref, None, |callback_id| {
                zwave::build_send_data(node, command_class, command, params, endpoint, callback_id)
            })
            .await;
        let tracked = match tracked {
            Ok(tracked) => tracked,
            Err(error) => {
                state
                    .state_runtime
                    .mark_failed(key, error.to_string(), Utc::now());
                // A build or payload error is local to this probe and must not
                // open the controller circuit; a busy queue or stopped service
                // is a controller-level condition.
                outcome = match error {
                    ServiceError::NotReady | ServiceError::InvalidPayload => {
                        TxAttemptOutcome::Cancelled
                    }
                    _ => TxAttemptOutcome::ControllerBusy,
                };
                break;
            }
        };
        state.state_runtime.mark_sent(key, reason, Utc::now());

        if !state
            .state_runtime
            .attempt_is_active(&selection.service, selection.attempt_id)
        {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            state
                .state_runtime
                .mark_failed(key, "poll attempt timeout".to_string(), Utc::now());
            outcome = TxAttemptOutcome::ControllerBusy;
            break;
        }

        let tx_outcome = tokio::select! {
            _ = cancel.cancelled() => TxOutcome::Cancelled,
            outcome = tracked.wait(remaining) => outcome,
        };
        match tx_outcome {
            TxOutcome::Complete => {}
            TxOutcome::NoRoute => {
                state.state_runtime.mark_failed(
                    key,
                    "send failed: No route".to_string(),
                    Utc::now(),
                );
                outcome = TxAttemptOutcome::NodeFailure;
                break;
            }
            TxOutcome::Fail => {
                state
                    .state_runtime
                    .mark_failed(key, "send failed: Fail".to_string(), Utc::now());
                outcome = TxAttemptOutcome::NodeFailure;
                break;
            }
            TxOutcome::Unknown(status) => {
                state.state_runtime.mark_failed(
                    key,
                    format!("send failed: unknown TX status 0x{status:02x}"),
                    Utc::now(),
                );
                outcome = TxAttemptOutcome::NodeFailure;
                break;
            }
            TxOutcome::NotIdle => {
                state.state_runtime.mark_failed(
                    key,
                    "send failed: Not idle".to_string(),
                    Utc::now(),
                );
                outcome = TxAttemptOutcome::ControllerBusy;
                break;
            }
            TxOutcome::Timeout => {
                state.state_runtime.mark_failed(
                    key,
                    "send callback timeout".to_string(),
                    Utc::now(),
                );
                outcome = TxAttemptOutcome::ControllerBusy;
                break;
            }
            TxOutcome::Cancelled => {
                state
                    .state_runtime
                    .mark_failed(key, "send cancelled".to_string(), Utc::now());
                outcome = TxAttemptOutcome::Cancelled;
                break;
            }
        }
    }

    if state
        .state_runtime
        .attempt_is_active(&selection.service, selection.attempt_id)
    {
        state.state_runtime.finish_attempt(
            &selection.service,
            selection.attempt_id,
            outcome,
            Utc::now(),
        );
    }
}
