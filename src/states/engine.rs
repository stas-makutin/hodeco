//! Store-event bridge for state collection.

use crate::app::AppState;
use crate::logging::warn;
use crate::messages::StoreEvent;
use hodeco_contract::domain::{MessageState, StateRecord};
use std::sync::Arc;

/// Appends logged state records, publishes trim events, and emits the raw
/// record notifications shared by polled, unsolicited, and optimistic records.
pub async fn publish_state_records(state: &AppState, records: &[StateRecord]) {
    if records.is_empty() {
        return;
    }
    let logged: Vec<StateRecord> = records
        .iter()
        .filter(|record| state.state_runtime.record_is_logged(record))
        .cloned()
        .collect();
    if !logged.is_empty() {
        let logged: Arc<[StateRecord]> = logged.into();
        if let Err(error) = state.state_history.append_many_async(logged).await {
            warn!(error = %error, "unable to append state history");
        }
    }
    for trim in state.state_history.take_trims() {
        let _ = state.events.send(crate::events::Event::StateTrimmed {
            state_id: trim.state_id,
            before: trim.before,
            store_total: trim.store_total,
        });
    }
    for record in records {
        let _ = state
            .events
            .send(crate::events::Event::StateRecordNew(record.clone()));
    }
}

pub async fn handle_store_events(state: &AppState, events: &[StoreEvent]) {
    let mut records = Vec::new();
    for event in events {
        match event {
            StoreEvent::New { key, message } if message.state == MessageState::Incoming => {
                records.extend(state.state_runtime.observe_incoming(key, message));
            }
            StoreEvent::StateChanged { key, message }
                if message.state == MessageState::Outgoing =>
            {
                records.extend(state.state_runtime.observe_outgoing(key, message));
            }
            _ => {}
        }
    }
    let property_changes = state.thing_runtime.observe_records(state, &records);
    let thing_events = state.thing_runtime.observe_incoming_messages(state, events);
    for notification in &thing_events {
        let _ = state
            .events
            .send(crate::events::Event::ThingEvent(notification.clone()));
    }
    publish_state_records(state, &records).await;
    for change in &property_changes {
        let _ = state
            .events
            .send(crate::events::Event::ThingPropertyChanged(
                crate::things::runtime::ThingRuntime::property_changed_notification(change),
            ));
    }
    if !property_changes.is_empty() {
        crate::automation::engine::handle_thing_property_changes(
            state,
            &property_changes,
            &thing_events,
        );
    } else if !thing_events.is_empty() {
        crate::automation::engine::handle_thing_events(state, &thing_events);
    }
}
