use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "u16", try_from = "u16")]
#[repr(u16)]
pub enum ErrorCode {
    InvalidRequest = 1,
    UnknownMethod = 2,
    InvalidParams = 3,
    InternalError = 4,
    ConfigInvalid = 5,
    ConfigWriteFailed = 6,
    UnknownProtocol = 7,
    UnknownTransport = 8,
    TransportError = 9,
    ServiceNotFound = 10,
    ServiceAlreadyExists = 11,
    ServiceAliasConflict = 12,
    ServiceNotReady = 13,
    ServiceSendFailed = 14,
    DiscoveryNotFound = 15,
    DiscoveryBusy = 16,
    MessageNotFound = 17,
    StateNotFound = 18,
    StateDisabled = 19,
    TaskNotFound = 20,
    TaskDisabled = 21,
    TaskBusy = 22,
    TaskLimitExceeded = 23,
    TriggerNotFound = 24,
    ScheduleNotFound = 25,
    ScheduleInUse = 26,
    CommandNotFound = 27,
    CommandInUse = 28,
    PayloadTooLarge = 29,
    RunNotFound = 30,
    ServerShuttingDown = 31,
    UnsupportedTransport = 32,
    ServiceInUse = 33,
    TaskRateLimited = 34,
    AlreadyExists = 35,
    ThingNotFound = 36,
    ThingCapabilityNotFound = 37,
    ThingOperationUnsupported = 38,
    ThingUnavailable = 39,
    ThingInUse = 40,
    NetworkNotFound = 41,
}

impl ErrorCode {
    /// Stable camelCase name used by clients and diagnostics. The numeric code
    /// is the wire value; this name is for display and documentation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalidRequest",
            Self::UnknownMethod => "unknownMethod",
            Self::InvalidParams => "invalidParams",
            Self::InternalError => "internalError",
            Self::ConfigInvalid => "configInvalid",
            Self::ConfigWriteFailed => "configWriteFailed",
            Self::UnknownProtocol => "unknownProtocol",
            Self::UnknownTransport => "unknownTransport",
            Self::TransportError => "transportError",
            Self::ServiceNotFound => "serviceNotFound",
            Self::ServiceAlreadyExists => "serviceAlreadyExists",
            Self::ServiceAliasConflict => "serviceAliasConflict",
            Self::ServiceNotReady => "serviceNotReady",
            Self::ServiceSendFailed => "serviceSendFailed",
            Self::DiscoveryNotFound => "discoveryNotFound",
            Self::DiscoveryBusy => "discoveryBusy",
            Self::MessageNotFound => "messageNotFound",
            Self::StateNotFound => "stateNotFound",
            Self::StateDisabled => "stateDisabled",
            Self::TaskNotFound => "taskNotFound",
            Self::TaskDisabled => "taskDisabled",
            Self::TaskBusy => "taskBusy",
            Self::TaskLimitExceeded => "taskLimitExceeded",
            Self::TriggerNotFound => "triggerNotFound",
            Self::ScheduleNotFound => "scheduleNotFound",
            Self::ScheduleInUse => "scheduleInUse",
            Self::CommandNotFound => "commandNotFound",
            Self::CommandInUse => "commandInUse",
            Self::PayloadTooLarge => "payloadTooLarge",
            Self::RunNotFound => "runNotFound",
            Self::ServerShuttingDown => "serverShuttingDown",
            Self::UnsupportedTransport => "unsupportedTransport",
            Self::ServiceInUse => "serviceInUse",
            Self::TaskRateLimited => "taskRateLimited",
            Self::AlreadyExists => "alreadyExists",
            Self::ThingNotFound => "thingNotFound",
            Self::ThingCapabilityNotFound => "thingCapabilityNotFound",
            Self::ThingOperationUnsupported => "thingOperationUnsupported",
            Self::ThingUnavailable => "thingUnavailable",
            Self::ThingInUse => "thingInUse",
            Self::NetworkNotFound => "networkNotFound",
        }
    }
}

impl From<ErrorCode> for u16 {
    fn from(code: ErrorCode) -> Self {
        code as Self
    }
}

impl TryFrom<u16> for ErrorCode {
    type Error = String;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::InvalidRequest),
            2 => Ok(Self::UnknownMethod),
            3 => Ok(Self::InvalidParams),
            4 => Ok(Self::InternalError),
            5 => Ok(Self::ConfigInvalid),
            6 => Ok(Self::ConfigWriteFailed),
            7 => Ok(Self::UnknownProtocol),
            8 => Ok(Self::UnknownTransport),
            9 => Ok(Self::TransportError),
            10 => Ok(Self::ServiceNotFound),
            11 => Ok(Self::ServiceAlreadyExists),
            12 => Ok(Self::ServiceAliasConflict),
            13 => Ok(Self::ServiceNotReady),
            14 => Ok(Self::ServiceSendFailed),
            15 => Ok(Self::DiscoveryNotFound),
            16 => Ok(Self::DiscoveryBusy),
            17 => Ok(Self::MessageNotFound),
            18 => Ok(Self::StateNotFound),
            19 => Ok(Self::StateDisabled),
            20 => Ok(Self::TaskNotFound),
            21 => Ok(Self::TaskDisabled),
            22 => Ok(Self::TaskBusy),
            23 => Ok(Self::TaskLimitExceeded),
            24 => Ok(Self::TriggerNotFound),
            25 => Ok(Self::ScheduleNotFound),
            26 => Ok(Self::ScheduleInUse),
            27 => Ok(Self::CommandNotFound),
            28 => Ok(Self::CommandInUse),
            29 => Ok(Self::PayloadTooLarge),
            30 => Ok(Self::RunNotFound),
            31 => Ok(Self::ServerShuttingDown),
            32 => Ok(Self::UnsupportedTransport),
            33 => Ok(Self::ServiceInUse),
            34 => Ok(Self::TaskRateLimited),
            35 => Ok(Self::AlreadyExists),
            36 => Ok(Self::ThingNotFound),
            37 => Ok(Self::ThingCapabilityNotFound),
            38 => Ok(Self::ThingOperationUnsupported),
            39 => Ok(Self::ThingUnavailable),
            40 => Ok(Self::ThingInUse),
            41 => Ok(Self::NetworkNotFound),
            other => Err(format!("invalid error code {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[error("{message}")]
pub struct ApiError {
    #[serde(rename = "c")]
    pub code: ErrorCode,
    #[serde(rename = "m")]
    pub message: String,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_contiguous_and_have_stable_names() {
        let mut names = std::collections::BTreeSet::new();
        for code in 1..=41 {
            let error = ErrorCode::try_from(code).expect("contiguous error code");
            assert_eq!(u16::from(error), code);
            assert!(names.insert(error.as_str()), "duplicate error name");
        }
        assert!(ErrorCode::try_from(0).is_err());
    }
}
