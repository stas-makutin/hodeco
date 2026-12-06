//! Store-event bridge for state collection.

use crate::app::AppState;
use crate::logging::warn;
use crate::messages::StoreEvent;
use hodeco_contract::domain::MessageState;

pub async fn handle_store_event(state: &AppState, event: &StoreEvent) {
    let records = match event {
        StoreEvent::New { key, message } if message.state == MessageState::Incoming => {
            state.state_runtime.observe_incoming(key, message)
        }
        StoreEvent::StateChanged { key, message } if message.state == MessageState::Outgoing => {
            state.state_runtime.observe_outgoing(key, message)
        }
        _ => return,
    };
    for record in records {
        if let Err(error) = state.state_history.append_async(record.clone()).await {
            warn!(error = %error, "unable to append state history");
        }
        if let Some(trim) = state.state_history.take_trim() {
            let _ = state.events.send(crate::events::Event::StateTrimmed {
                state_id: trim.state_id,
                before: trim.before,
                store_total: trim.store_total,
            });
        }
        let _ = state
            .events
            .send(crate::events::Event::StateRecordNew(record));
    }
}
