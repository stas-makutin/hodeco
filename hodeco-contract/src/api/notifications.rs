use crate::api::payloads::TaskRunNotification;
use crate::domain::{DiscoveryInfo, Message, RunSummary, ServiceRef, ServiceStatus, StateRecord};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotificationMethod {
    #[serde(rename = "events.discoveryStarted")]
    DiscoveryStarted,
    #[serde(rename = "events.discoveryFinished")]
    DiscoveryFinished,
    #[serde(rename = "events.messageNew")]
    MessageNew,
    #[serde(rename = "events.messageDropped")]
    MessageDropped,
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
}

impl NotificationMethod {
    pub const ALL: [Self; 12] = [
        Self::DiscoveryStarted,
        Self::DiscoveryFinished,
        Self::MessageNew,
        Self::MessageDropped,
        Self::MessageTrimmed,
        Self::MessageStateChanged,
        Self::StateRecordNew,
        Self::StateTrimmed,
        Self::ServiceStateChanged,
        Self::TaskRunStarted,
        Self::TaskRunFinished,
        Self::TaskRunDropped,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryStarted => "events.discoveryStarted",
            Self::DiscoveryFinished => "events.discoveryFinished",
            Self::MessageNew => "events.messageNew",
            Self::MessageDropped => "events.messageDropped",
            Self::MessageTrimmed => "events.messageTrimmed",
            Self::MessageStateChanged => "events.messageStateChanged",
            Self::StateRecordNew => "events.stateRecordNew",
            Self::StateTrimmed => "events.stateTrimmed",
            Self::ServiceStateChanged => "events.serviceStateChanged",
            Self::TaskRunStarted => "events.taskRunStarted",
            Self::TaskRunFinished => "events.taskRunFinished",
            Self::TaskRunDropped => "events.taskRunDropped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Notification {
    #[serde(rename = "events.discoveryStarted")]
    DiscoveryStarted(DiscoveryNotification),
    #[serde(rename = "events.discoveryFinished")]
    DiscoveryFinished(DiscoveryNotification),
    #[serde(rename = "events.messageNew")]
    MessageNew(MessageNotification),
    #[serde(rename = "events.messageDropped")]
    MessageDropped(MessageDroppedNotification),
    #[serde(rename = "events.messageTrimmed")]
    MessageTrimmed(MessageTrimmedNotification),
    #[serde(rename = "events.messageStateChanged")]
    MessageStateChanged(MessageNotification),
    #[serde(rename = "events.stateRecordNew")]
    StateRecordNew(StateRecordNotification),
    #[serde(rename = "events.stateTrimmed")]
    StateTrimmed(StateTrimmedNotification),
    #[serde(rename = "events.serviceStateChanged")]
    ServiceStateChanged(ServiceStateChangedNotification),
    #[serde(rename = "events.taskRunStarted")]
    TaskRunStarted(TaskRunNotification),
    #[serde(rename = "events.taskRunFinished")]
    TaskRunFinished(TaskRunFinishedNotification),
    #[serde(rename = "events.taskRunDropped")]
    TaskRunDropped(TaskRunDroppedNotification),
}

impl Notification {
    pub const fn method(&self) -> NotificationMethod {
        match self {
            Self::DiscoveryStarted(_) => NotificationMethod::DiscoveryStarted,
            Self::DiscoveryFinished(_) => NotificationMethod::DiscoveryFinished,
            Self::MessageNew(_) => NotificationMethod::MessageNew,
            Self::MessageDropped(_) => NotificationMethod::MessageDropped,
            Self::MessageTrimmed(_) => NotificationMethod::MessageTrimmed,
            Self::MessageStateChanged(_) => NotificationMethod::MessageStateChanged,
            Self::StateRecordNew(_) => NotificationMethod::StateRecordNew,
            Self::StateTrimmed(_) => NotificationMethod::StateTrimmed,
            Self::ServiceStateChanged(_) => NotificationMethod::ServiceStateChanged,
            Self::TaskRunStarted(_) => NotificationMethod::TaskRunStarted,
            Self::TaskRunFinished(_) => NotificationMethod::TaskRunFinished,
            Self::TaskRunDropped(_) => NotificationMethod::TaskRunDropped,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DiscoveryNotification {
    pub discovery: DiscoveryInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageNotification {
    pub message: Message,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageDroppedNotification {
    pub message_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageTrimmedNotification {
    pub before: DateTime<Utc>,
    pub store_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StateRecordNotification {
    pub record: StateRecord,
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
    pub service: ServiceRef,
    pub status: ServiceStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRunFinishedNotification {
    pub run: RunSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskRunDroppedNotification {
    pub run_ids: Vec<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::MessageState;
    use crate::utils::Base64Bytes;
    use chrono::{DateTime, Utc};

    fn message() -> Message {
        Message {
            id: Uuid::parse_str("3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d").unwrap(),
            time: DateTime::parse_from_rfc3339("2026-11-09T12:34:56.789Z")
                .unwrap()
                .with_timezone(&Utc),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![1, 2, 3]),
        }
    }

    #[test]
    fn serializes_message_notifications() {
        let notification = Notification::MessageNew(MessageNotification { message: message() });
        let value = serde_json::to_value(&notification).unwrap();
        assert_eq!(value["method"], "events.messageNew");
        assert_eq!(value["params"]["message"]["payload"], "AQID");
        assert_eq!(notification.method(), NotificationMethod::MessageNew);
    }

    #[test]
    fn serializes_dropped_notifications() {
        let notification = Notification::MessageDropped(MessageDroppedNotification {
            message_ids: vec![Uuid::parse_str("3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d").unwrap()],
        });
        let value = serde_json::to_value(&notification).unwrap();
        assert_eq!(value["method"], "events.messageDropped");
        assert_eq!(
            value["params"]["messageIds"],
            serde_json::json!(["3f1d2c9a-8f7e-4a5b-9c0d-1e2f3a4b5c6d"])
        );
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
        assert_eq!(value["method"], "events.messageTrimmed");
        assert_eq!(value["params"]["before"], "2026-11-26T12:00:00Z");
        assert_eq!(value["params"]["storeTotal"], 123_456);
        assert_eq!(notification.method(), NotificationMethod::MessageTrimmed);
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
