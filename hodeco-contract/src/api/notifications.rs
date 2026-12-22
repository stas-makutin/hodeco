use crate::api::payloads::{TaskRunFinishedNotification, TaskRunStartedNotification};
use crate::domain::{
    BindingState, DiscoveryInfo, Message, ServiceKey, ServiceStatus, StateRecord, StateSource,
    ThingState,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotificationMethod {
    #[serde(rename = "events.discoveryStarted")]
    DiscoveryStarted,
    #[serde(rename = "events.discoveryFinished")]
    DiscoveryFinished,
    #[serde(rename = "events.messageNew")]
    MessageNew,
    #[serde(rename = "events.messageTrimmed")]
    MessageTrimmed,
    #[serde(rename = "events.messageStateChanged")]
    MessageStateChanged,
    #[serde(rename = "events.stateRecordNew")]
    StateRecordNew,
    #[serde(rename = "events.stateTrimmed")]
    StateTrimmed,
    #[serde(rename = "events.serviceStateChanged")]
    ServiceStateChanged,
    #[serde(rename = "events.taskRunStarted")]
    TaskRunStarted,
    #[serde(rename = "events.taskRunFinished")]
    TaskRunFinished,
    #[serde(rename = "events.taskRunDropped")]
    TaskRunDropped,
    #[serde(rename = "events.thingPropertyChanged")]
    ThingPropertyChanged,
    #[serde(rename = "events.thingEvent")]
    ThingEvent,
    #[serde(rename = "events.thingStatusChanged")]
    ThingStatusChanged,
}

impl NotificationMethod {
    pub const ALL: [Self; 14] = [
        Self::DiscoveryStarted,
        Self::DiscoveryFinished,
        Self::MessageNew,
        Self::MessageTrimmed,
        Self::MessageStateChanged,
        Self::StateRecordNew,
        Self::StateTrimmed,
        Self::ServiceStateChanged,
        Self::TaskRunStarted,
        Self::TaskRunFinished,
        Self::TaskRunDropped,
        Self::ThingPropertyChanged,
        Self::ThingEvent,
        Self::ThingStatusChanged,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryStarted => "events.discoveryStarted",
            Self::DiscoveryFinished => "events.discoveryFinished",
            Self::MessageNew => "events.messageNew",
            Self::MessageTrimmed => "events.messageTrimmed",
            Self::MessageStateChanged => "events.messageStateChanged",
            Self::StateRecordNew => "events.stateRecordNew",
            Self::StateTrimmed => "events.stateTrimmed",
            Self::ServiceStateChanged => "events.serviceStateChanged",
            Self::TaskRunStarted => "events.taskRunStarted",
            Self::TaskRunFinished => "events.taskRunFinished",
            Self::TaskRunDropped => "events.taskRunDropped",
            Self::ThingPropertyChanged => "events.thingPropertyChanged",
            Self::ThingEvent => "events.thingEvent",
            Self::ThingStatusChanged => "events.thingStatusChanged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "q", content = "p")]
pub enum Notification {
    #[serde(rename = "events.discoveryStarted")]
    DiscoveryStarted(DiscoveryInfo),
    #[serde(rename = "events.discoveryFinished")]
    DiscoveryFinished(DiscoveryInfo),
    #[serde(rename = "events.messageNew")]
    MessageNew(Message),
    #[serde(rename = "events.messageTrimmed")]
    MessageTrimmed(MessageTrimmedNotification),
    #[serde(rename = "events.messageStateChanged")]
    MessageStateChanged(MessageStateChangedNotification),
    #[serde(rename = "events.stateRecordNew")]
    StateRecordNew(StateRecord),
    #[serde(rename = "events.stateTrimmed")]
    StateTrimmed(StateTrimmedNotification),
    #[serde(rename = "events.serviceStateChanged")]
    ServiceStateChanged(ServiceStateChangedNotification),
    #[serde(rename = "events.taskRunStarted")]
    TaskRunStarted(TaskRunStartedNotification),
    #[serde(rename = "events.taskRunFinished")]
    TaskRunFinished(TaskRunFinishedNotification),
    #[serde(rename = "events.taskRunDropped")]
    TaskRunDropped(TaskRunDroppedNotification),
    #[serde(rename = "events.thingPropertyChanged")]
    ThingPropertyChanged(ThingPropertyChangedNotification),
    #[serde(rename = "events.thingEvent")]
    ThingEvent(ThingEventNotification),
    #[serde(rename = "events.thingStatusChanged")]
    ThingStatusChanged(ThingStatusChangedNotification),
}

impl Notification {
    pub const fn method(&self) -> NotificationMethod {
        match self {
            Self::DiscoveryStarted(_) => NotificationMethod::DiscoveryStarted,
            Self::DiscoveryFinished(_) => NotificationMethod::DiscoveryFinished,
            Self::MessageNew(_) => NotificationMethod::MessageNew,
            Self::MessageTrimmed(_) => NotificationMethod::MessageTrimmed,
            Self::MessageStateChanged(_) => NotificationMethod::MessageStateChanged,
            Self::StateRecordNew(_) => NotificationMethod::StateRecordNew,
            Self::StateTrimmed(_) => NotificationMethod::StateTrimmed,
            Self::ServiceStateChanged(_) => NotificationMethod::ServiceStateChanged,
            Self::TaskRunStarted(_) => NotificationMethod::TaskRunStarted,
            Self::TaskRunFinished(_) => NotificationMethod::TaskRunFinished,
            Self::TaskRunDropped(_) => NotificationMethod::TaskRunDropped,
            Self::ThingPropertyChanged(_) => NotificationMethod::ThingPropertyChanged,
            Self::ThingEvent(_) => NotificationMethod::ThingEvent,
            Self::ThingStatusChanged(_) => NotificationMethod::ThingStatusChanged,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageTrimmedNotification {
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageStateChangedNotification {
    #[serde(rename = "i")]
    pub id: Uuid,
    #[serde(rename = "t")]
    pub time: DateTime<Utc>,
    #[serde(rename = "s")]
    pub state: crate::domain::MessageState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateTrimmedNotification {
    pub state_id: String,
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceStateChangedNotification {
    pub service: ServiceKey,
    pub status: ServiceStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRunDroppedNotification {
    pub ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingPropertyChangedNotification {
    pub thing: String,
    pub property: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Value>,
    pub source: StateSource,
    pub time: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingEventNotification {
    pub thing: String,
    pub event: String,
    pub data: Value,
    pub time: DateTime<Utc>,
    pub message_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingStatusBindingNotification {
    pub name: String,
    pub state: BindingState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThingStatusChangedNotification {
    pub thing: String,
    pub state: ThingState,
    pub bindings: Vec<ThingStatusBindingNotification>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{MessageState, ServiceRef};
    use crate::utils::Base64Bytes;

    fn message() -> Message {
        Message {
            id: Uuid::parse_str("3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d").unwrap(),
            time: DateTime::parse_from_rfc3339("2026-11-09T12:34:56.789Z")
                .unwrap()
                .with_timezone(&Utc),
            service: ServiceRef::Key {
                protocol: crate::catalog::PROTOCOL_ZWAVE,
                transport: crate::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![1, 2, 3]),
        }
    }

    #[test]
    fn serializes_message_notifications() {
        let notification = Notification::MessageNew(message());
        let value = serde_json::to_value(&notification).unwrap();
        assert_eq!(value["q"], "events.messageNew");
        assert_eq!(value["p"]["i"], "3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d");
        assert_eq!(value["p"]["p"], "AQID");
        assert_eq!(value["p"]["service"]["protocol"], 1);
        assert_eq!(notification.method(), NotificationMethod::MessageNew);
    }

    #[test]
    fn serializes_trimmed_notifications() {
        let notification = Notification::MessageTrimmed(MessageTrimmedNotification {
            before: DateTime::parse_from_rfc3339("2026-11-26T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            store_total: 123_456,
        });
        let value = serde_json::to_value(&notification).unwrap();
        assert_eq!(value["q"], "events.messageTrimmed");
        assert_eq!(value["p"]["before"], "2026-11-26T12:00:00Z");
        assert_eq!(value["p"]["storeTotal"], 123_456);
    }

    #[test]
    fn thing_property_changed_carries_optional_message_id() {
        let id = Uuid::parse_str("3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d").unwrap();
        let notification = ThingPropertyChangedNotification {
            thing: "hallway-dimmer".to_string(),
            property: "level".to_string(),
            value: serde_json::json!(25),
            previous: Some(serde_json::json!(10)),
            source: StateSource::Unsolicited,
            time: DateTime::parse_from_rfc3339("2026-11-09T12:34:56.789Z")
                .unwrap()
                .with_timezone(&Utc),
            message_id: Some(id),
        };
        let value = serde_json::to_value(&notification).unwrap();
        assert_eq!(value["messageId"], id.to_string());
        let roundtrip: ThingPropertyChangedNotification = serde_json::from_value(value).unwrap();
        assert_eq!(roundtrip.message_id, Some(id));

        let without = ThingPropertyChangedNotification {
            message_id: None,
            ..notification
        };
        let value = serde_json::to_value(&without).unwrap();
        assert!(value.get("messageId").is_none());
        let roundtrip: ThingPropertyChangedNotification = serde_json::from_value(value).unwrap();
        assert_eq!(roundtrip.message_id, None);
    }

    #[test]
    fn notification_method_names_match_serialization() {
        for method in NotificationMethod::ALL {
            assert_eq!(
                serde_json::to_value(method).unwrap(),
                serde_json::json!(method.as_str())
            );
        }
    }
}
