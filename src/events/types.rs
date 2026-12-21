use crate::messages::StoreEvent;
use crate::services::discovery::DiscoveryEvent;
use hodeco_contract::api::notifications::{
    ThingEventNotification, ThingPropertyChangedNotification, ThingStatusChangedNotification,
};
use hodeco_contract::api::payloads::{TaskRunFinishedNotification, TaskRunStartedNotification};
use hodeco_contract::domain::{DiscoveryInfo, Message, ServiceKey, ServiceStatus, StateRecord};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Topic {
    Messages,
    Discovery,
    Services,
    Tasks,
    States,
    Things,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    DiscoveryStarted(DiscoveryInfo),
    DiscoveryFinished(DiscoveryInfo),
    MessageNew(Message),
    MessageTrimmed {
        before: chrono::DateTime<chrono::Utc>,
        store_total: u64,
    },
    MessageStateChanged(Message),
    StateRecordNew(StateRecord),
    StateTrimmed {
        state_id: String,
        before: chrono::DateTime<chrono::Utc>,
        store_total: u64,
    },
    ServiceStateChanged {
        service: ServiceKey,
        status: ServiceStatus,
    },
    TaskRunStarted(TaskRunStartedNotification),
    TaskRunFinished(TaskRunFinishedNotification),
    TaskRunDropped {
        run_ids: Vec<Uuid>,
    },
    ThingPropertyChanged(ThingPropertyChangedNotification),
    ThingEvent(ThingEventNotification),
    ThingStatusChanged(ThingStatusChangedNotification),
}

impl Event {
    pub fn topic(&self) -> Topic {
        match self {
            Self::DiscoveryStarted(_) | Self::DiscoveryFinished(_) => Topic::Discovery,
            Self::MessageNew(_) | Self::MessageTrimmed { .. } | Self::MessageStateChanged(_) => {
                Topic::Messages
            }
            Self::StateRecordNew(_) | Self::StateTrimmed { .. } => Topic::States,
            Self::ServiceStateChanged { .. } => Topic::Services,
            Self::TaskRunStarted(_) | Self::TaskRunFinished(_) | Self::TaskRunDropped { .. } => {
                Topic::Tasks
            }
            Self::ThingPropertyChanged(_) | Self::ThingEvent(_) | Self::ThingStatusChanged(_) => {
                Topic::Things
            }
        }
    }
}

impl From<StoreEvent> for Event {
    fn from(event: StoreEvent) -> Self {
        match event {
            StoreEvent::New { message, .. } => Self::MessageNew(message),
            StoreEvent::StateChanged { message, .. } => Self::MessageStateChanged(message),
        }
    }
}

impl From<DiscoveryEvent> for Event {
    fn from(event: DiscoveryEvent) -> Self {
        match event {
            DiscoveryEvent::Started(info) => Self::DiscoveryStarted(info),
            DiscoveryEvent::Finished(info) => Self::DiscoveryFinished(info),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use hodeco_contract::domain::{DiscoveryState, MessageState, ServiceRef};
    use hodeco_contract::utils::Base64Bytes;

    fn message() -> Message {
        Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Key {
                protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
                transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![1]),
        }
    }

    #[test]
    fn maps_store_events() {
        let key = hodeco_contract::domain::ServiceKey {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        assert_eq!(
            Event::from(StoreEvent::New {
                key: key.clone(),
                message: message()
            })
            .topic(),
            Topic::Messages
        );
        assert_eq!(
            Event::from(StoreEvent::StateChanged {
                key,
                message: message()
            })
            .topic(),
            Topic::Messages
        );
    }

    #[test]
    fn maps_discovery_events() {
        let info = DiscoveryInfo {
            id: Uuid::new_v4(),
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            state: DiscoveryState::Running,
            error: None,
            entries: Vec::new(),
        };
        assert_eq!(
            Event::from(DiscoveryEvent::Started(info.clone())).topic(),
            Topic::Discovery
        );
        assert_eq!(
            Event::from(DiscoveryEvent::Finished(info)).topic(),
            Topic::Discovery
        );
    }
}
