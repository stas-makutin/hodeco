use super::error::{ApiError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Method {
    #[serde(rename = "system.restart")]
    SystemRestart,
    #[serde(rename = "server.info")]
    ServerInfo,
    #[serde(rename = "config.get")]
    ConfigGet,
    #[serde(rename = "config.update")]
    ConfigUpdate,
    #[serde(rename = "protocols.catalog")]
    ProtocolsCatalog,
    #[serde(rename = "networks.list")]
    NetworksList,
    #[serde(rename = "networks.get")]
    NetworksGet,
    #[serde(rename = "things.catalog")]
    ThingsCatalog,
    #[serde(rename = "things.list")]
    ThingsList,
    #[serde(rename = "things.get")]
    ThingsGet,
    #[serde(rename = "things.add")]
    ThingsAdd,
    #[serde(rename = "things.update")]
    ThingsUpdate,
    #[serde(rename = "things.remove")]
    ThingsRemove,
    #[serde(rename = "things.status")]
    ThingsStatus,
    #[serde(rename = "things.latest")]
    ThingsLatest,
    #[serde(rename = "things.poll")]
    ThingsPoll,
    #[serde(rename = "things.write")]
    ThingsWrite,
    #[serde(rename = "things.writeMany")]
    ThingsWriteMany,
    #[serde(rename = "things.invoke")]
    ThingsInvoke,
    #[serde(rename = "things.log")]
    ThingsLog,
    #[serde(rename = "things.purgeLog")]
    ThingsPurgeLog,
    #[serde(rename = "discovery.start")]
    DiscoveryStart,
    #[serde(rename = "discovery.get")]
    DiscoveryGet,
    #[serde(rename = "discovery.cancel")]
    DiscoveryCancel,
    #[serde(rename = "services.list")]
    ServicesList,
    #[serde(rename = "services.add")]
    ServicesAdd,
    #[serde(rename = "services.remove")]
    ServicesRemove,
    #[serde(rename = "services.alias")]
    ServicesAlias,
    #[serde(rename = "services.status")]
    ServicesStatus,
    #[serde(rename = "services.params")]
    ServicesParams,
    #[serde(rename = "services.send")]
    ServicesSend,
    #[serde(rename = "messages.get")]
    MessagesGet,
    #[serde(rename = "messages.list")]
    MessagesList,
    #[serde(rename = "messages.find")]
    MessagesFind,
    #[serde(rename = "states.list")]
    StatesList,
    #[serde(rename = "states.get")]
    StatesGet,
    #[serde(rename = "states.add")]
    StatesAdd,
    #[serde(rename = "states.update")]
    StatesUpdate,
    #[serde(rename = "states.remove")]
    StatesRemove,
    #[serde(rename = "states.status")]
    StatesStatus,
    #[serde(rename = "states.latest")]
    StatesLatest,
    #[serde(rename = "states.log")]
    StatesLog,
    #[serde(rename = "states.findRecord")]
    StatesFindRecord,
    #[serde(rename = "states.poll")]
    StatesPoll,
    #[serde(rename = "states.purgeLog")]
    StatesPurgeLog,
    #[serde(rename = "tasks.list")]
    TasksList,
    #[serde(rename = "tasks.get")]
    TasksGet,
    #[serde(rename = "tasks.getRun")]
    TasksGetRun,
    #[serde(rename = "tasks.add")]
    TasksAdd,
    #[serde(rename = "tasks.update")]
    TasksUpdate,
    #[serde(rename = "tasks.remove")]
    TasksRemove,
    #[serde(rename = "tasks.fire")]
    TasksFire,
    #[serde(rename = "tasks.cancelRun")]
    TasksCancelRun,
    #[serde(rename = "tasks.status")]
    TasksStatus,
    #[serde(rename = "tasks.history")]
    TasksHistory,
    #[serde(rename = "tasks.runFeed")]
    TasksRunFeed,
    #[serde(rename = "tasks.purgeHistory")]
    TasksPurgeHistory,
    #[serde(rename = "schedules.list")]
    SchedulesList,
    #[serde(rename = "schedules.get")]
    SchedulesGet,
    #[serde(rename = "schedules.add")]
    SchedulesAdd,
    #[serde(rename = "schedules.update")]
    SchedulesUpdate,
    #[serde(rename = "schedules.remove")]
    SchedulesRemove,
    #[serde(rename = "schedules.status")]
    SchedulesStatus,
    #[serde(rename = "schedules.preview")]
    SchedulesPreview,
    #[serde(rename = "schedules.setDefaults")]
    SchedulesSetDefaults,
    #[serde(rename = "schedules.solarPreview")]
    SchedulesSolarPreview,
    #[serde(rename = "commands.list")]
    CommandsList,
    #[serde(rename = "commands.get")]
    CommandsGet,
    #[serde(rename = "commands.add")]
    CommandsAdd,
    #[serde(rename = "commands.update")]
    CommandsUpdate,
    #[serde(rename = "commands.remove")]
    CommandsRemove,
    #[serde(rename = "commands.status")]
    CommandsStatus,
    #[serde(rename = "events.subscribe")]
    EventsSubscribe,
    #[serde(rename = "events.unsubscribe")]
    EventsUnsubscribe,
}

impl Method {
    pub const ALL: [Self; 74] = [
        Self::SystemRestart,
        Self::ServerInfo,
        Self::ConfigGet,
        Self::ConfigUpdate,
        Self::ProtocolsCatalog,
        Self::NetworksList,
        Self::NetworksGet,
        Self::ThingsCatalog,
        Self::ThingsList,
        Self::ThingsGet,
        Self::ThingsAdd,
        Self::ThingsUpdate,
        Self::ThingsRemove,
        Self::ThingsStatus,
        Self::ThingsLatest,
        Self::ThingsPoll,
        Self::ThingsWrite,
        Self::ThingsWriteMany,
        Self::ThingsInvoke,
        Self::ThingsLog,
        Self::ThingsPurgeLog,
        Self::DiscoveryStart,
        Self::DiscoveryGet,
        Self::DiscoveryCancel,
        Self::ServicesList,
        Self::ServicesAdd,
        Self::ServicesRemove,
        Self::ServicesAlias,
        Self::ServicesStatus,
        Self::ServicesParams,
        Self::ServicesSend,
        Self::MessagesGet,
        Self::MessagesList,
        Self::MessagesFind,
        Self::StatesList,
        Self::StatesGet,
        Self::StatesAdd,
        Self::StatesUpdate,
        Self::StatesRemove,
        Self::StatesStatus,
        Self::StatesLatest,
        Self::StatesLog,
        Self::StatesFindRecord,
        Self::StatesPoll,
        Self::StatesPurgeLog,
        Self::TasksList,
        Self::TasksGet,
        Self::TasksGetRun,
        Self::TasksAdd,
        Self::TasksUpdate,
        Self::TasksRemove,
        Self::TasksFire,
        Self::TasksCancelRun,
        Self::TasksStatus,
        Self::TasksHistory,
        Self::TasksRunFeed,
        Self::TasksPurgeHistory,
        Self::SchedulesList,
        Self::SchedulesGet,
        Self::SchedulesAdd,
        Self::SchedulesUpdate,
        Self::SchedulesRemove,
        Self::SchedulesStatus,
        Self::SchedulesPreview,
        Self::SchedulesSetDefaults,
        Self::SchedulesSolarPreview,
        Self::CommandsList,
        Self::CommandsGet,
        Self::CommandsAdd,
        Self::CommandsUpdate,
        Self::CommandsRemove,
        Self::CommandsStatus,
        Self::EventsSubscribe,
        Self::EventsUnsubscribe,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SystemRestart => "system.restart",
            Self::ServerInfo => "server.info",
            Self::ConfigGet => "config.get",
            Self::ConfigUpdate => "config.update",
            Self::ProtocolsCatalog => "protocols.catalog",
            Self::NetworksList => "networks.list",
            Self::NetworksGet => "networks.get",
            Self::ThingsCatalog => "things.catalog",
            Self::ThingsList => "things.list",
            Self::ThingsGet => "things.get",
            Self::ThingsAdd => "things.add",
            Self::ThingsUpdate => "things.update",
            Self::ThingsRemove => "things.remove",
            Self::ThingsStatus => "things.status",
            Self::ThingsLatest => "things.latest",
            Self::ThingsPoll => "things.poll",
            Self::ThingsWrite => "things.write",
            Self::ThingsWriteMany => "things.writeMany",
            Self::ThingsInvoke => "things.invoke",
            Self::ThingsLog => "things.log",
            Self::ThingsPurgeLog => "things.purgeLog",
            Self::DiscoveryStart => "discovery.start",
            Self::DiscoveryGet => "discovery.get",
            Self::DiscoveryCancel => "discovery.cancel",
            Self::ServicesList => "services.list",
            Self::ServicesAdd => "services.add",
            Self::ServicesRemove => "services.remove",
            Self::ServicesAlias => "services.alias",
            Self::ServicesStatus => "services.status",
            Self::ServicesParams => "services.params",
            Self::ServicesSend => "services.send",
            Self::MessagesGet => "messages.get",
            Self::MessagesList => "messages.list",
            Self::MessagesFind => "messages.find",
            Self::StatesList => "states.list",
            Self::StatesGet => "states.get",
            Self::StatesAdd => "states.add",
            Self::StatesUpdate => "states.update",
            Self::StatesRemove => "states.remove",
            Self::StatesStatus => "states.status",
            Self::StatesLatest => "states.latest",
            Self::StatesLog => "states.log",
            Self::StatesFindRecord => "states.findRecord",
            Self::StatesPoll => "states.poll",
            Self::StatesPurgeLog => "states.purgeLog",
            Self::TasksList => "tasks.list",
            Self::TasksGet => "tasks.get",
            Self::TasksGetRun => "tasks.getRun",
            Self::TasksAdd => "tasks.add",
            Self::TasksUpdate => "tasks.update",
            Self::TasksRemove => "tasks.remove",
            Self::TasksFire => "tasks.fire",
            Self::TasksCancelRun => "tasks.cancelRun",
            Self::TasksStatus => "tasks.status",
            Self::TasksHistory => "tasks.history",
            Self::TasksRunFeed => "tasks.runFeed",
            Self::TasksPurgeHistory => "tasks.purgeHistory",
            Self::SchedulesList => "schedules.list",
            Self::SchedulesGet => "schedules.get",
            Self::SchedulesAdd => "schedules.add",
            Self::SchedulesUpdate => "schedules.update",
            Self::SchedulesRemove => "schedules.remove",
            Self::SchedulesStatus => "schedules.status",
            Self::SchedulesPreview => "schedules.preview",
            Self::SchedulesSetDefaults => "schedules.setDefaults",
            Self::SchedulesSolarPreview => "schedules.solarPreview",
            Self::CommandsList => "commands.list",
            Self::CommandsGet => "commands.get",
            Self::CommandsAdd => "commands.add",
            Self::CommandsUpdate => "commands.update",
            Self::CommandsRemove => "commands.remove",
            Self::CommandsStatus => "commands.status",
            Self::EventsSubscribe => "events.subscribe",
            Self::EventsUnsubscribe => "events.unsubscribe",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Method {
    type Err = ApiError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|method| method.as_str() == value)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::UnknownMethod,
                    format!("unknown method '{value}'"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_match_serialization() {
        for method in Method::ALL {
            let value = serde_json::to_value(method).expect("method serializes");
            assert_eq!(value.as_str(), Some(method.as_str()));
            assert_eq!(Method::from_str(method.as_str()).unwrap(), method);
        }
    }
}
