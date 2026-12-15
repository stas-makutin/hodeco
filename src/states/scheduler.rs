//! Background scheduler for state probes.

use crate::app::AppState;
use crate::logging::warn;
use crate::services::ServiceError;
use crate::services::zwave::TxOutcome;
use crate::states::runtime::{StateSelection, TxAttemptOutcome};
use crate::states::zwave;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::domain::{ServiceRef, ServiceState, StatePollReason};
use std::time::Duration;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// Upper bound on an idle scheduler sleep so wall-clock changes and missed
/// wakeups are reconciled promptly without polling every target continuously.
const MAX_IDLE_WAIT: Duration = Duration::from_secs(5);
/// Avoid a zero-length sleep when a deadline is already in the past but the
/// service is still blocked by another condition.
const MIN_IDLE_WAIT: Duration = Duration::from_millis(10);

pub async fn run(state: AppState, cancel: CancellationToken) {
    let mut tasks = JoinSet::new();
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
            let state = state.clone();
            let cancel = cancel.clone();
            tasks.spawn(async move {
                send_selection(&state, selection, &cancel).await;
                state.state_runtime.wake();
            });
        }

        let wait = next_wait(&state, &compiled, Utc::now());
        tokio::select! {
            _ = cancel.cancelled() => break,
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(error)) = result {
                    warn!(error = %error, "state poll task failed");
                }
                continue;
            }
            _ = state.state_runtime.wait_for_wake() => {}
            _ = tokio::time::sleep(wait) => {}
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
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
        let Some(payload) = zwave::build_send_data(
            node,
            command_class,
            command,
            params,
            endpoint,
            zwave::random_callback_id(),
        ) else {
            state.state_runtime.mark_failed(
                key,
                "unable to build Z-Wave poll frame".to_string(),
                Utc::now(),
            );
            outcome = TxAttemptOutcome::Cancelled;
            break;
        };
        let tracked = state
            .registry
            .send_tracked_poll(&service_ref, payload, None)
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

        let tx_outcome = tokio::select! {
            _ = cancel.cancelled() => TxOutcome::Cancelled,
            outcome = tracked.wait() => outcome,
        };
        let (message, attempt_outcome) = match tx_outcome {
            TxOutcome::Complete => continue,
            TxOutcome::NoAck => (
                "send failed: No ACK".to_string(),
                TxAttemptOutcome::NodeFailure,
            ),
            TxOutcome::NoRoute => (
                "send failed: No route".to_string(),
                TxAttemptOutcome::NodeFailure,
            ),
            TxOutcome::Fail => (
                "send failed: Fail".to_string(),
                TxAttemptOutcome::NodeFailure,
            ),
            TxOutcome::Unknown(status) => (
                format!("send failed: unknown TX status 0x{status:02x}"),
                TxAttemptOutcome::NodeFailure,
            ),
            TxOutcome::Expired => (
                "send expired in the service queue".to_string(),
                TxAttemptOutcome::NodeFailure,
            ),
            TxOutcome::NotIdle => (
                "send failed: Not idle".to_string(),
                TxAttemptOutcome::ControllerBusy,
            ),
            TxOutcome::Timeout => (
                "send callback timeout".to_string(),
                TxAttemptOutcome::ControllerBusy,
            ),
            TxOutcome::Cancelled => ("send cancelled".to_string(), TxAttemptOutcome::Cancelled),
        };
        state.state_runtime.mark_failed(key, message, Utc::now());
        outcome = attempt_outcome;
        break;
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
