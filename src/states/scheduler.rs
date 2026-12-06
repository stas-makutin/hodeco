//! Background scheduler for state probes.

use crate::app::AppState;
use crate::states::runtime::StateSelection;
use crate::states::zwave;
use chrono::Utc;
use hodeco_contract::domain::{ServiceRef, ServiceState, StatePollReason};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub async fn run(state: AppState, cancel: CancellationToken) {
    let interval = state.config.state_engine.min_poll_interval.as_std();
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(10)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut callback_id = 0_u8;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        state.state_runtime.expire(Utc::now());
        let compiled = state.state_runtime.compiled();
        for service in compiled.points_by_service.keys() {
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
            if cancel.is_cancelled() {
                break;
            }
        }

        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = state.state_runtime.wait_for_wake() => {}
            _ = ticker.tick() => {}
        }
    }
}

async fn send_selection(
    state: &AppState,
    selection: StateSelection,
    callback_id: &mut u8,
    cancel: &CancellationToken,
) {
    let state_engine = &state.config.state_engine;
    let Some(node) = selection.node.device.parse::<u8>().ok() else {
        for key in &selection.keys {
            state
                .state_runtime
                .mark_failed(key, "invalid Z-Wave node ID".to_string(), Utc::now());
        }
        return;
    };
    let service_ref = ServiceRef::from(&selection.service);
    let reason = if selection.manual {
        StatePollReason::Manual
    } else {
        StatePollReason::Scheduled
    };

    for (index, key) in selection.keys.iter().enumerate() {
        if cancel.is_cancelled() {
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
                state.state_runtime.mark_sent(
                    key,
                    reason,
                    Utc::now(),
                    state_engine.response_timeout.as_std(),
                );
            }
            Err(error) => {
                state
                    .state_runtime
                    .mark_failed(key, error.to_string(), Utc::now());
            }
        }
        if index + 1 < selection.keys.len() {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(state_engine.request_gap.as_std()) => {}
            }
        }
    }
}
