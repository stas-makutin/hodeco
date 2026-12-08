//! Background scheduler for state probes.

use crate::app::AppState;
use crate::states::runtime::StateSelection;
use crate::states::{PROBE_REQUEST_GAP, zwave};
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::domain::{ServiceRef, ServiceState, StatePollReason};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub async fn run(state: AppState, cancel: CancellationToken) {
    let mut callback_id = 0_u8;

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
            send_selection(&state, selection, &mut callback_id, &cancel).await;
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
    let mut next = now + TimeDelta::seconds(5);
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
    // Avoid a zero-length sleep if a deadline is already in the past because
    // the service is still blocked by another condition.
    let earliest = next.max(now + TimeDelta::milliseconds(10));
    (earliest - now)
        .to_std()
        .unwrap_or(Duration::from_millis(10))
}

async fn send_selection(
    state: &AppState,
    selection: StateSelection,
    callback_id: &mut u8,
    cancel: &CancellationToken,
) {
    let state_engine = &state.config.state_engine;
    let Some(node) = selection.node.parse::<u8>().ok() else {
        let now = Utc::now();
        for key in &selection.keys {
            state
                .state_runtime
                .mark_failed(key, "invalid Z-Wave node ID".to_string(), now);
        }
        state.state_runtime.finish_attempt(&selection.service, now);
        return;
    };
    let service_ref = ServiceRef::from(&selection.service);
    let reason = if selection.manual {
        StatePollReason::Manual
    } else {
        StatePollReason::Scheduled
    };
    let mut sent_any = false;

    for (index, key) in selection.keys.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        if index > 0 {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(PROBE_REQUEST_GAP) => {}
            }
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
            continue;
        };
        *callback_id = callback_id.wrapping_add(1);
        if *callback_id == 0 {
            *callback_id = 1;
        }
        let Some(frame) =
            zwave::build_send_data(node, command_class, command, params, endpoint, *callback_id)
        else {
            state
                .state_runtime
                .mark_failed(key, "invalid Z-Wave request".to_string(), Utc::now());
            continue;
        };
        match state.registry.send(&service_ref, frame, None) {
            Ok(_) => {
                state.state_runtime.mark_sent(key, reason, Utc::now());
                sent_any = true;
            }
            Err(error) => {
                state
                    .state_runtime
                    .mark_failed(key, error.to_string(), Utc::now());
            }
        }
    }

    let now = Utc::now();
    if sent_any {
        state.state_runtime.mark_wait_started(
            &selection.service,
            now,
            state_engine.response_timeout.as_std(),
        );
    } else {
        state.state_runtime.finish_attempt(&selection.service, now);
    }
}
