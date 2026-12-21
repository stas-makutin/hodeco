use super::ConfigBundle;
use super::loader::ConfigError;
use crate::services::catalog;
use chrono::Datelike;
use hodeco_contract::config::{Config, ServiceConfig, ServicesFile};
use hodeco_contract::domain::{
    ActionKind, CommandDefinition, DaySpec, MAX_ACTION_DELAY, MAX_THING_WRITES, NextCondition,
    ScheduleDate, ScheduleDefinition, ServiceRef, StateDefinition, TaskDefinition, TaskTrigger,
    validate_task_labels,
};
use hodeco_contract::utils::{Size, is_valid_id};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const MIN_MESSAGE_HISTORY_SIZE: Size = Size::from_bytes(8 * 1024);
const MIN_TASK_HISTORY_SIZE: Size = Size::from_bytes(1024);
const MIN_STATE_HISTORY_SIZE: Size = Size::from_bytes(1024);
const MIN_RUN_FEED_SIZE: Size = Size::from_bytes(1024 * 1024);
const MIN_PAYLOAD_SIZE: Size = Size::from_bytes(1);

pub fn validate(config: &Config) -> Result<(), ConfigError> {
    let mut errors = Vec::new();

    if config.working_dir.as_os_str().is_empty() {
        errors.push("workingDir must not be empty".to_string());
    }

    if config.log.dir.as_os_str().is_empty() {
        errors.push("log.dir must not be empty".to_string());
    }
    let log_file = config.log.file.trim();
    if log_file.is_empty() {
        errors.push("log.file must not be empty".to_string());
    } else if log_file == "."
        || log_file == ".."
        || log_file.contains(['/', '\\'])
        || std::path::Path::new(log_file).components().count() != 1
    {
        errors.push("log.file must be a file name, not a path".to_string());
    }

    if config.http_server.bind.trim().is_empty() {
        errors.push("httpServer.bind must not be empty".to_string());
    }
    if config.http_server.port == 0 {
        errors.push("httpServer.port must be greater than 0".to_string());
    }
    if config.http_server.read_timeout.as_std().is_zero() {
        errors.push("httpServer.readTimeout must be greater than 0".to_string());
    }
    if config.http_server.read_header_timeout.as_std().is_zero() {
        errors.push("httpServer.readHeaderTimeout must be greater than 0".to_string());
    }
    if config.http_server.write_timeout.as_std().is_zero() {
        errors.push("httpServer.writeTimeout must be greater than 0".to_string());
    }
    if config.http_server.idle_timeout.as_std().is_zero() {
        errors.push("httpServer.idleTimeout must be greater than 0".to_string());
    }
    if config.http_server.max_header_bytes == 0 {
        errors.push("httpServer.maxHeaderBytes must be greater than 0".to_string());
    }
    if config.http_server.static_assets.dir.as_os_str().is_empty() {
        errors.push("httpServer.static.dir must not be empty".to_string());
    }
    if config.http_server.static_assets.index.trim().is_empty() {
        errors.push("httpServer.static.index must not be empty".to_string());
    }

    if config.history.flush_interval.as_std().is_zero() {
        errors.push("history.flushInterval must be greater than 0".to_string());
    }
    if config.history.messages.dir.as_os_str().is_empty() {
        errors.push("history.messages.dir must not be empty".to_string());
    }
    if config.history.messages.memory_size < MIN_MESSAGE_HISTORY_SIZE {
        errors.push(format!(
            "history.messages.memorySize must be at least {}",
            MIN_MESSAGE_HISTORY_SIZE
        ));
    }
    if config.history.messages.history_size < MIN_MESSAGE_HISTORY_SIZE {
        errors.push(format!(
            "history.messages.historySize must be at least {}",
            MIN_MESSAGE_HISTORY_SIZE
        ));
    }
    if config.history.messages.segment_size.as_bytes() == 0 {
        errors.push("history.messages.segmentSize must be greater than 0".to_string());
    }
    if config.history.messages.pending_timeout.as_std().is_zero() {
        errors.push("history.messages.pendingTimeout must be greater than 0".to_string());
    }
    if config.history.tasks.dir.as_os_str().is_empty() {
        errors.push("history.tasks.dir must not be empty".to_string());
    }
    if config.history.tasks.segment_size.as_bytes() == 0 {
        errors.push("history.tasks.segmentSize must be greater than 0".to_string());
    }
    if config.history.states.dir.as_os_str().is_empty() {
        errors.push("history.states.dir must not be empty".to_string());
    }
    if config.history.states.segment_size.as_bytes() == 0 {
        errors.push("history.states.segmentSize must be greater than 0".to_string());
    }
    if config.history.things.dir.as_os_str().is_empty() {
        errors.push("history.things.dir must not be empty".to_string());
    }
    if config.history.things.segment_size.as_bytes() == 0 {
        errors.push("history.things.segmentSize must be greater than 0".to_string());
    }

    validate_file_path(&config.files.services, "files.services", &mut errors);
    validate_file_path(&config.files.tasks, "files.tasks", &mut errors);
    validate_file_path(&config.files.schedules, "files.schedules", &mut errors);
    validate_file_path(&config.files.commands, "files.commands", &mut errors);
    validate_file_path(&config.files.states, "files.states", &mut errors);
    validate_file_path(&config.files.things, "files.things", &mut errors);

    if config.task_engine.max_trigger_payload_size < MIN_PAYLOAD_SIZE {
        errors.push("taskEngine.maxTriggerPayloadSize must be greater than 0".to_string());
    }
    if config.task_engine.max_trigger_payload_size > Size::from_bytes(64 * 1024) {
        errors.push("taskEngine.maxTriggerPayloadSize must not exceed 64 KiB".to_string());
    }
    if config.task_engine.max_concurrent_runs == 0 {
        errors.push("taskEngine.maxConcurrentRuns must be greater than 0".to_string());
    }
    if config.task_engine.max_chain_depth == 0 {
        errors.push("taskEngine.maxChainDepth must be greater than 0".to_string());
    }
    if config.task_engine.max_fan_out == 0 {
        errors.push("taskEngine.maxFanOut must be greater than 0".to_string());
    }
    if config.task_engine.run_feed.max_rows == 0 {
        errors.push("taskEngine.runFeed.maxRows must be greater than 0".to_string());
    }
    if config.task_engine.run_feed.max_size < MIN_RUN_FEED_SIZE {
        errors.push(format!(
            "taskEngine.runFeed.maxSize must be at least {MIN_RUN_FEED_SIZE}"
        ));
    }

    if config.state_engine.min_poll_interval.as_std().is_zero() {
        errors.push("stateEngine.minPollInterval must be greater than 0".to_string());
    }
    if config.state_engine.response_timeout.as_std().is_zero() {
        errors.push("stateEngine.responseTimeout must be greater than 0".to_string());
    }

    finish(errors)
}

fn validate_file_path(path: &std::path::Path, field: &str, errors: &mut Vec<String>) {
    if path.as_os_str().is_empty() {
        errors.push(format!("{field} must not be empty"));
    } else if path.file_name().is_none() {
        errors.push(format!("{field} must include a file name"));
    }
}

pub fn validate_bundle(bundle: &ConfigBundle) -> Result<(), ConfigError> {
    let mut errors = Vec::new();
    validate(&bundle.config)?;
    validate_services(&bundle.services, &mut errors);

    let schedule_ids: BTreeSet<String> = bundle
        .schedules
        .schedules
        .iter()
        .map(|schedule| schedule.id.clone())
        .collect();
    let command_ids: BTreeSet<String> = bundle
        .commands
        .commands
        .iter()
        .map(|command| command.id.clone())
        .collect();
    let (service_keys, service_protocols) = service_references(&bundle.services.services);
    check_unique(
        bundle.tasks.tasks.iter().map(|task| task.id.as_str()),
        "task",
        &mut errors,
    );
    check_unique(
        bundle.states.states.iter().map(|state| state.id.as_str()),
        "state",
        &mut errors,
    );
    check_unique(
        bundle
            .schedules
            .schedules
            .iter()
            .map(|schedule| schedule.id.as_str()),
        "schedule",
        &mut errors,
    );
    check_unique(
        bundle
            .commands
            .commands
            .iter()
            .map(|command| command.id.as_str()),
        "command",
        &mut errors,
    );

    for (index, schedule) in bundle.schedules.schedules.iter().enumerate() {
        validate_schedule_at(schedule, &bundle.schedules, index, &mut errors);
    }
    for (index, command) in bundle.commands.commands.iter().enumerate() {
        validate_command_at(command, index, &mut errors);
    }
    let thing_defs: BTreeMap<String, hodeco_contract::domain::ThingDefinition> = bundle
        .things
        .valid
        .iter()
        .map(|thing| (thing.id.clone(), thing.clone()))
        .collect();
    let all_tasks: Vec<&TaskDefinition> = bundle.tasks.tasks.iter().collect();
    for (index, task) in bundle.tasks.tasks.iter().enumerate() {
        validate_task_at(
            task,
            &all_tasks,
            &schedule_ids,
            &command_ids,
            &service_keys,
            &thing_defs,
            index,
            &mut errors,
        );
    }
    for (index, state) in bundle.states.states.iter().enumerate() {
        validate_state_at(state, &service_keys, &service_protocols, index, &mut errors);
    }

    if let Some(timezone) = &bundle.schedules.timezone
        && !timezone.trim().is_empty()
        && timezone.parse::<chrono_tz::Tz>().is_err()
    {
        errors.push(format!(
            "schedules.timezone '{timezone}' is not an IANA timezone"
        ));
    }
    if let Some(location) = bundle.schedules.location
        && !location.is_valid()
    {
        errors.push("schedules.location is not valid".to_string());
    }

    finish(errors)
}

fn validate_services(file: &ServicesFile, errors: &mut Vec<String>) {
    let mut aliases = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut network_ids = BTreeSet::new();
    for (index, service) in file.services.iter().enumerate() {
        if service.entry.trim().is_empty() {
            errors.push(format!("services[{index}].entry must not be empty"));
        }
        if let Some(alias) = &service.alias {
            if alias.trim().is_empty() {
                errors.push(format!("services[{index}].alias must not be empty"));
            } else if !aliases.insert(alias.clone()) {
                errors.push(format!("duplicate service alias '{alias}'"));
            }
        }
        let key = (service.protocol, service.transport, service.entry.clone());
        if !keys.insert(key.clone()) {
            errors.push(format!(
                "duplicate service key '{}:{}:{}'",
                key.0, key.1, key.2
            ));
        }
        if let Err(error) =
            catalog::validate_service(service.protocol, service.transport, &service.params)
        {
            errors.push(format!("services[{index}]: {error}"));
        }
        let network_id = crate::things::network_id(service);
        if !network_ids.insert(network_id.clone()) {
            errors.push(format!(
                "duplicate effective network id '{network_id}' (services[{index}])"
            ));
        }
    }
}

/// Builds the key and alias references used by task and state validation.
pub(crate) fn service_references(
    services: &[ServiceConfig],
) -> (
    BTreeSet<ServiceRef>,
    BTreeMap<ServiceRef, hodeco_contract::catalog::ProtocolId>,
) {
    let mut keys = BTreeSet::new();
    let mut protocols = BTreeMap::new();
    for service in services {
        let key = ServiceRef::Key {
            protocol: service.protocol,
            transport: service.transport,
            entry: service.entry.clone(),
        };
        keys.insert(key.clone());
        protocols.insert(key, service.protocol);
        if let Some(alias) = &service.alias {
            let reference = ServiceRef::Alias {
                alias: alias.clone(),
            };
            keys.insert(reference.clone());
            protocols.insert(reference, service.protocol);
        }
    }
    (keys, protocols)
}

pub fn validate_state(
    state: &StateDefinition,
    services: &BTreeSet<ServiceRef>,
    service_protocols: &BTreeMap<ServiceRef, hodeco_contract::catalog::ProtocolId>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    validate_state_at(state, services, service_protocols, 0, &mut errors);
    finish_inline(errors)
}

fn validate_state_at(
    state: &StateDefinition,
    service_keys: &BTreeSet<ServiceRef>,
    service_protocols: &BTreeMap<ServiceRef, hodeco_contract::catalog::ProtocolId>,
    index: usize,
    errors: &mut Vec<String>,
) {
    let prefix = format!("states[{index}]");
    if !is_valid_id(&state.id) {
        errors.push(format!(
            "{prefix}.id '{}' must match [a-z][a-z0-9_-]{{0,63}}",
            state.id
        ));
    }
    if state.name.trim().is_empty() {
        errors.push(format!("{prefix}.name must not be empty"));
    }
    if state.history.max_rows > 0
        && state.history.max_size.as_bytes() != 0
        && state.history.max_size < MIN_STATE_HISTORY_SIZE
    {
        errors.push(format!(
            "{prefix}.history.maxSize must be at least {MIN_STATE_HISTORY_SIZE}"
        ));
    }

    let mut target_ids = BTreeSet::new();
    for (target_index, target) in state.targets.iter().enumerate() {
        let target_prefix = format!("{prefix}.targets[{target_index}]");
        if !is_valid_id(&target.id) {
            errors.push(format!(
                "{target_prefix}.id '{}' must be an ASCII slug",
                target.id
            ));
        }
        if !target_ids.insert(target.id.clone()) {
            errors.push(format!(
                "{target_prefix}: duplicate target id '{}'",
                target.id
            ));
        }
        if target.name.trim().is_empty() {
            errors.push(format!("{target_prefix}.name must not be empty"));
        }
        validate_service_ref(&target.service, service_keys, &target_prefix, errors);
        match service_protocols.get(&target.service) {
            Some(protocol) if *protocol != crate::services::catalog::PROTOCOL_ZWAVE => {
                errors.push(format!(
                    "{target_prefix}.service uses protocol '{protocol}'; state collector supports Z-Wave only"
                ));
            }
            Some(_) => {}
            None => {}
        }

        if target.addresses.is_empty() {
            errors.push(format!("{target_prefix}.addresses must not be empty"));
        }
        let mut addresses = BTreeSet::new();
        for address in &target.addresses {
            match address.parse::<u8>() {
                Ok(node) if (1..=232).contains(&node) => {
                    if !addresses.insert(node) {
                        errors.push(format!(
                            "{target_prefix}: duplicate Z-Wave node ID {node}"
                        ));
                    }
                }
                _ => errors.push(format!(
                    "{target_prefix}.addresses contains '{address}', expected a Z-Wave node ID 1..232"
                )),
            }
        }

        if let Some(interval) = target.interval
            && interval.as_std().is_zero()
        {
            errors.push(format!("{target_prefix}.interval must be greater than 0"));
        }

        let has_request = target.probes.iter().any(|probe| probe.request.is_some());
        if has_request && target.interval.is_none() {
            errors.push(format!(
                "{target_prefix}.interval is required when a probe has a request"
            ));
        }

        let mut probe_ids = BTreeSet::new();
        for (probe_index, probe) in target.probes.iter().enumerate() {
            let probe_prefix = format!("{target_prefix}.probes[{probe_index}]");
            if !is_valid_id(&probe.id) {
                errors.push(format!(
                    "{probe_prefix}.id '{}' must be an ASCII slug",
                    probe.id
                ));
            }
            if !probe_ids.insert(probe.id.clone()) {
                errors.push(format!("{probe_prefix}: duplicate probe id '{}'", probe.id));
            }
            if probe.name.trim().is_empty() {
                errors.push(format!("{probe_prefix}.name must not be empty"));
            }
            if probe.request.is_none() && probe.responses.is_empty() && probe.updates.is_empty() {
                errors.push(format!(
                    "{probe_prefix} must have a request, at least one response, or at least one update"
                ));
            }
            if probe.request.is_some() && probe.responses.is_empty() {
                errors.push(format!(
                    "{probe_prefix} must have at least one response when it has a request"
                ));
            }
            if let Some(request) = &probe.request {
                validate_state_request(request, &probe_prefix, false, errors);
            }
            for (response_index, response) in probe.responses.iter().enumerate() {
                let response_prefix = format!("{probe_prefix}.responses[{response_index}]");
                validate_state_response(response, &response_prefix, errors);
            }
            for (update_index, update) in probe.updates.iter().enumerate() {
                let update_prefix = format!("{probe_prefix}.updates[{update_index}]");
                validate_state_request(update, &update_prefix, true, errors);
            }
        }
    }
}

fn validate_state_request(
    request: &hodeco_contract::domain::StateRequest,
    prefix: &str,
    is_update: bool,
    errors: &mut Vec<String>,
) {
    match request {
        hodeco_contract::domain::StateRequest::ZWave(command) => {
            if command.endpoint.is_some_and(|endpoint| endpoint > 127) {
                errors.push(format!("{prefix}.endpoint must be between 0 and 127"));
            }
            if command.params.len() > 240 {
                errors.push(format!(
                    "{prefix}.params is too large for a Z-Wave SendData frame"
                ));
            }
            if !is_update && !command.mask.is_empty() {
                errors.push(format!("{prefix}.mask is only allowed for probe updates"));
            }
            if is_update && !command.mask.is_empty() && command.mask.len() > command.params.len() {
                errors.push(format!("{prefix}.mask must not be longer than params"));
            }
            if is_update
                && !command.mask.is_empty()
                && command.mask.as_slice().iter().all(|byte| *byte == 0)
            {
                errors.push(format!(
                    "{prefix}.mask must select at least one bit; omit it to match exact bytes"
                ));
            }
        }
    }
}

fn validate_state_response(
    response: &hodeco_contract::domain::StateResponse,
    prefix: &str,
    errors: &mut Vec<String>,
) {
    match response {
        hodeco_contract::domain::StateResponse::ZWave(command) => {
            if command.endpoint.is_some_and(|endpoint| endpoint > 127) {
                errors.push(format!("{prefix}.endpoint must be between 0 and 127"));
            }
            if command
                .params
                .as_ref()
                .is_some_and(|params| params.len() > 240)
            {
                errors.push(format!(
                    "{prefix}.params is too large for a Z-Wave response match"
                ));
            }
        }
    }
}

pub fn validate_catalog_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("catalog id must not be empty".to_string());
    }
    if !is_valid_id(id) {
        return Err(format!(
            "catalog id '{id}' must match [a-z][a-z0-9_-]{{0,63}}"
        ));
    }
    Ok(())
}

pub fn validate_task(
    task: &TaskDefinition,
    other_tasks: &[&TaskDefinition],
    schedules: &BTreeSet<String>,
    commands: &BTreeSet<String>,
    services: &BTreeSet<ServiceRef>,
    things: &BTreeMap<String, hodeco_contract::domain::ThingDefinition>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    validate_task_at(
        task,
        other_tasks,
        schedules,
        commands,
        services,
        things,
        0,
        &mut errors,
    );
    finish_inline(errors)
}

pub fn validate_schedule(
    schedule: &ScheduleDefinition,
    defaults: &hodeco_contract::config::SchedulesFile,
) -> Result<(), String> {
    let mut errors = Vec::new();
    validate_schedule_at(schedule, defaults, 0, &mut errors);
    finish_inline(errors)
}

pub fn validate_command(command: &CommandDefinition) -> Result<(), String> {
    let mut errors = Vec::new();
    validate_command_at(command, 0, &mut errors);
    finish_inline(errors)
}

#[allow(clippy::too_many_arguments)]
fn validate_task_at(
    task: &TaskDefinition,
    other_tasks: &[&TaskDefinition],
    schedule_ids: &BTreeSet<String>,
    command_ids: &BTreeSet<String>,
    service_keys: &BTreeSet<ServiceRef>,
    things: &BTreeMap<String, hodeco_contract::domain::ThingDefinition>,
    index: usize,
    errors: &mut Vec<String>,
) {
    let prefix = format!("tasks[{index}]");
    if !is_valid_id(&task.id) {
        errors.push(format!(
            "{prefix}.id '{}' must match [a-z][a-z0-9_-]{{0,63}}",
            task.id
        ));
    }
    if task.name.trim().is_empty() {
        errors.push(format!("{prefix}.name must not be empty"));
    }
    if task.run_timeout.as_std().is_zero() {
        errors.push(format!("{prefix}.runTimeout must be greater than 0"));
    }
    if task.max_runs_per_minute == 0 {
        errors.push(format!("{prefix}.maxRunsPerMinute must be greater than 0"));
    }
    if task.history.max_rows > 0 && task.history.max_size < MIN_TASK_HISTORY_SIZE {
        errors.push(format!(
            "{prefix}.history.maxSize must be at least {}",
            MIN_TASK_HISTORY_SIZE
        ));
    }
    if let Err(error) = validate_task_labels(&task.labels) {
        errors.push(format!("{prefix}.labels: {error}"));
    }

    let mut trigger_ids = BTreeSet::new();
    let mut http_triggers = 0;
    for (trigger_index, trigger) in task.triggers.iter().enumerate() {
        let trigger_prefix = format!("{prefix}.triggers[{trigger_index}]");
        if !is_valid_id(trigger.id()) {
            errors.push(format!(
                "{trigger_prefix}.id '{}' must be an ASCII slug",
                trigger.id()
            ));
        }
        if !trigger_ids.insert(trigger.id().to_string()) {
            errors.push(format!(
                "{trigger_prefix}: duplicate trigger id '{}'",
                trigger.id()
            ));
        }
        match trigger {
            TaskTrigger::Message(trigger) => {
                for service in &trigger.services {
                    validate_service_ref(service, service_keys, &trigger_prefix, errors);
                }
                for protocol in &trigger.protocols {
                    if hodeco_contract::catalog::protocol_id(protocol).is_none() {
                        errors.push(format!(
                            "{trigger_prefix}.protocols contains unknown protocol '{protocol}'"
                        ));
                    }
                }
                for transport in &trigger.transports {
                    if hodeco_contract::catalog::transport_id(transport).is_none() {
                        errors.push(format!(
                            "{trigger_prefix}.transports contains unknown transport '{transport}'"
                        ));
                    }
                }
            }
            TaskTrigger::Schedule(trigger) => {
                if !schedule_ids.contains(&trigger.schedule) {
                    errors.push(format!(
                        "{trigger_prefix}.schedule '{}' does not exist",
                        trigger.schedule
                    ));
                }
                if trigger.max_runs == Some(0) {
                    errors.push(format!("{trigger_prefix}.maxRuns must be greater than 0"));
                }
            }
            TaskTrigger::Http(trigger) => {
                http_triggers += 1;
                if let Some(secret) = &trigger.secret
                    && secret.is_empty()
                {
                    errors.push(format!("{trigger_prefix}.secret must not be empty"));
                }
            }
            TaskTrigger::Thing(trigger) => {
                validate_thing_trigger(trigger, things, &trigger_prefix, errors);
            }
        }
    }
    if http_triggers > 1 {
        errors.push(format!("{prefix}: only one HTTP trigger is allowed"));
    }

    let mut target_ids: BTreeSet<String> = other_tasks.iter().map(|task| task.id.clone()).collect();
    target_ids.insert(task.id.clone());

    let mut action_ids = BTreeSet::new();
    let mut total_delay = Duration::ZERO;
    for (action_index, action) in task.actions.iter().enumerate() {
        let action_prefix = format!("{prefix}.actions[{action_index}]");
        if !is_valid_id(&action.id) {
            errors.push(format!(
                "{action_prefix}.id '{}' must be an ASCII slug",
                action.id
            ));
        }
        if !action_ids.insert(action.id.clone()) {
            errors.push(format!(
                "{action_prefix}: duplicate action id '{}'",
                action.id
            ));
        }
        match &action.kind {
            ActionKind::Command(action) => {
                if !command_ids.contains(&action.command) {
                    errors.push(format!(
                        "{action_prefix}.command '{}' does not exist",
                        action.command
                    ));
                }
            }
            ActionKind::Message(action) => {
                validate_service_ref(
                    &action.message.service,
                    service_keys,
                    &action_prefix,
                    errors,
                );
                if action.message.ttl.is_some_and(|ttl| ttl.as_std().is_zero()) {
                    errors.push(format!(
                        "{action_prefix}.message.ttl must be greater than 0"
                    ));
                }
            }
            ActionKind::Delay(action) => {
                let delay = action.delay.as_std();
                if delay.is_zero() {
                    errors.push(format!("{action_prefix}.delay must be greater than 0"));
                }
                if delay > MAX_ACTION_DELAY {
                    errors.push(format!("{action_prefix}.delay must not exceed 24 hours"));
                }
                match action.jitter {
                    Some(jitter) => {
                        let jitter = jitter.as_std();
                        if jitter.is_zero() {
                            errors.push(format!("{action_prefix}.jitter must be greater than 0"));
                        }
                        if jitter > delay {
                            errors.push(format!("{action_prefix}.jitter must not exceed delay"));
                        }
                        let combined = delay.saturating_add(jitter);
                        if combined > MAX_ACTION_DELAY {
                            errors.push(format!(
                                "{action_prefix}.delay plus jitter must not exceed 24 hours"
                            ));
                        }
                        total_delay = total_delay.saturating_add(combined);
                    }
                    None => {
                        total_delay = total_delay.saturating_add(delay);
                    }
                }
            }
            ActionKind::TaskEnabled(action) => {
                if !target_ids.contains(&action.task) {
                    errors.push(format!(
                        "{action_prefix}.taskEnabled.task '{}' does not exist",
                        action.task
                    ));
                }
            }
            ActionKind::ThingWrite(writes) => {
                validate_thing_writes(writes, things, &action_prefix, errors);
            }
            ActionKind::ThingInvoke(action) => {
                validate_thing_invoke(action, things, &action_prefix, errors);
            }
        }
    }
    if total_delay >= task.run_timeout.as_std() {
        errors.push(format!(
            "{prefix}: delay actions must total less than runTimeout"
        ));
    }

    let mut command_result = 0;
    for (rule_index, rule) in task.next.iter().enumerate() {
        let rule_prefix = format!("{prefix}.next[{rule_index}]");
        match rule.when {
            NextCondition::CommandResult => {
                command_result += 1;
                if rule.command.as_deref().is_none_or(str::is_empty) {
                    errors.push(format!("{rule_prefix}.command must be set"));
                } else if let Some(command) = &rule.command
                    && !command_ids.contains(command)
                {
                    errors.push(format!("{rule_prefix}.command '{command}' does not exist"));
                }
                if !rule.tasks.is_empty() {
                    errors.push(format!(
                        "{rule_prefix}: command-result uses cases, not tasks"
                    ));
                }
                if rule.cases.contains_key(&255) {
                    errors.push(format!("{rule_prefix}.cases: exit code 255 is reserved"));
                }
                for (code, targets) in &rule.cases {
                    if *code == 255 {
                        continue;
                    }
                    for target in targets.iter() {
                        if !target_ids.contains(target) {
                            errors.push(format!(
                                "{rule_prefix}.cases[{code}]: task '{target}' does not exist"
                            ));
                        } else if target == &task.id {
                            errors.push(format!(
                                "{rule_prefix}.cases[{code}]: task '{target}' cannot target itself"
                            ));
                        }
                    }
                }
            }
            _ => {
                if rule.tasks.is_empty() {
                    errors.push(format!("{rule_prefix}.tasks must not be empty"));
                }
                if rule.command.is_some() || !rule.cases.is_empty() {
                    errors.push(format!(
                        "{rule_prefix}: command and cases are only valid for command-result"
                    ));
                }
                for target in rule.tasks.iter() {
                    if !target_ids.contains(target) {
                        errors.push(format!("{rule_prefix}: task '{target}' does not exist"));
                    } else if target == &task.id {
                        errors.push(format!(
                            "{rule_prefix}: task '{target}' cannot target itself"
                        ));
                    }
                }
            }
        }
    }
    if command_result > 1 {
        errors.push(format!("{prefix}: only one command-result rule is allowed"));
    }
}

fn check_unique<'a>(values: impl Iterator<Item = &'a str>, kind: &str, errors: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value) {
            errors.push(format!("duplicate {kind} id '{value}'"));
        }
    }
}

fn validate_service_ref(
    _service: &ServiceRef,
    _services: &BTreeSet<ServiceRef>,
    _prefix: &str,
    _errors: &mut Vec<String>,
) {
    // Unresolved service references are accepted and become runtime/status
    // issues that can be fixed later by editing the definition or service.
}

fn thing_property_schema(
    thing: &hodeco_contract::domain::ThingDefinition,
    property: &str,
) -> Option<hodeco_contract::domain::ValueSchema> {
    let property_def = thing.properties.get(property)?;
    hodeco_zwave::resolve_codec(
        &property_def.codec,
        &property_def.params,
        hodeco_contract::domain::CodecKind::Property,
    )
    .ok()?
    .schema
}

fn validate_thing_condition(
    condition: &hodeco_contract::domain::ThingCondition,
    schema: &hodeco_contract::domain::ValueSchema,
    allow_field: bool,
    prefix: &str,
    errors: &mut Vec<String>,
) {
    if !allow_field && condition.field.is_some() {
        errors.push(format!(
            "{prefix}: field is not valid for property triggers"
        ));
    }
    let ordering = matches!(
        condition.op,
        hodeco_contract::domain::ThingConditionOp::Gt
            | hodeco_contract::domain::ThingConditionOp::Gte
            | hodeco_contract::domain::ThingConditionOp::Lt
            | hodeco_contract::domain::ThingConditionOp::Lte
    );
    if ordering
        && !matches!(
            schema.kind,
            hodeco_contract::domain::SchemaType::Number
                | hodeco_contract::domain::SchemaType::Integer
        )
    {
        errors.push(format!("{prefix}: operator requires a numeric schema"));
    }
    if let Err(error) = hodeco_zwave::validate_value(schema, &condition.value) {
        errors.push(format!("{prefix}: {error}"));
    }
}

fn validate_thing_trigger(
    trigger: &hodeco_contract::domain::ThingTrigger,
    things: &BTreeMap<String, hodeco_contract::domain::ThingDefinition>,
    prefix: &str,
    errors: &mut Vec<String>,
) {
    let Some(thing) = things.get(&trigger.thing) else {
        errors.push(format!(
            "{prefix}: thing '{}' does not exist",
            trigger.thing
        ));
        return;
    };
    match (&trigger.property, &trigger.event) {
        (Some(_), Some(_)) | (None, None) => {
            errors.push(format!(
                "{prefix}: exactly one of property or event is required"
            ));
        }
        (Some(property), None) => {
            if !thing.properties.contains_key(property) {
                errors.push(format!("{prefix}: property '{property}' does not exist"));
                return;
            }
            let Some(schema) = thing_property_schema(thing, property) else {
                errors.push(format!(
                    "{prefix}: property '{property}' schema is unavailable"
                ));
                return;
            };
            if !schema.is_scalar() && !trigger.conditions.is_empty() {
                errors.push(format!(
                    "{prefix}: conditions require a scalar property schema"
                ));
            }
            let has_conditions = !trigger.conditions.is_empty();
            if trigger.mode.is_some() && !has_conditions {
                errors.push(format!("{prefix}: mode requires at least one condition"));
            }
            if matches!(
                trigger.mode,
                Some(hodeco_contract::domain::ThingTriggerMode::Match)
            ) && trigger.for_duration.is_some()
            {
                errors.push(format!("{prefix}: 'for' is not valid with mode match"));
            }
            if trigger.for_duration.is_some_and(|d| d.as_std().is_zero()) {
                errors.push(format!("{prefix}: 'for' must be greater than 0"));
            }
            if schema.is_scalar() {
                for (index, condition) in trigger.conditions.iter().enumerate() {
                    let condition_prefix = format!("{prefix}.conditions[{index}]");
                    validate_thing_condition(condition, &schema, false, &condition_prefix, errors);
                }
            }
        }
        (None, Some(event)) => {
            let Some(event_def) = thing.events.get(event) else {
                errors.push(format!("{prefix}: event '{event}' does not exist"));
                return;
            };
            if trigger.mode.is_some() || trigger.for_duration.is_some() {
                errors.push(format!(
                    "{prefix}: mode and 'for' are not valid for event triggers"
                ));
            }
            let data_schema = hodeco_zwave::resolve_codec(
                &event_def.codec,
                &event_def.params,
                hodeco_contract::domain::CodecKind::Event,
            )
            .ok()
            .and_then(|resolved| resolved.schema);
            for (index, condition) in trigger.conditions.iter().enumerate() {
                let condition_prefix = format!("{prefix}.conditions[{index}]");
                let Some(data_schema) = &data_schema else {
                    errors.push(format!(
                        "{condition_prefix}: event data schema is unavailable"
                    ));
                    continue;
                };
                if data_schema.kind == hodeco_contract::domain::SchemaType::Object {
                    let Some(field) = condition.field.as_deref() else {
                        errors.push(format!(
                            "{condition_prefix}: field is required for object event data"
                        ));
                        continue;
                    };
                    let Some(field_schema) = data_schema.properties.get(field) else {
                        errors.push(format!(
                            "{condition_prefix}: unknown event data field '{field}'"
                        ));
                        continue;
                    };
                    validate_thing_condition(
                        condition,
                        field_schema,
                        true,
                        &condition_prefix,
                        errors,
                    );
                } else if !data_schema.is_scalar() {
                    errors.push(format!(
                        "{condition_prefix}: conditions require scalar event data"
                    ));
                } else {
                    validate_thing_condition(
                        condition,
                        data_schema,
                        false,
                        &condition_prefix,
                        errors,
                    );
                }
            }
        }
    }
}

fn validate_thing_writes(
    writes: &[hodeco_contract::domain::ThingWriteEntry],
    things: &BTreeMap<String, hodeco_contract::domain::ThingDefinition>,
    prefix: &str,
    errors: &mut Vec<String>,
) {
    if writes.is_empty() || writes.len() > MAX_THING_WRITES {
        errors.push(format!(
            "{prefix}.thingWrite must contain 1..{MAX_THING_WRITES} entries"
        ));
        return;
    }
    let mut seen = BTreeSet::new();
    for (index, write) in writes.iter().enumerate() {
        let write_prefix = format!("{prefix}.thingWrite[{index}]");
        if !seen.insert((write.thing.clone(), write.property.clone())) {
            errors.push(format!("{write_prefix}: duplicate thing/property pair"));
        }
        let Some(thing) = things.get(&write.thing) else {
            errors.push(format!(
                "{write_prefix}: thing '{}' does not exist",
                write.thing
            ));
            continue;
        };
        let Some(property_def) = thing.properties.get(&write.property) else {
            errors.push(format!(
                "{write_prefix}: property '{}' does not exist",
                write.property
            ));
            continue;
        };
        let Ok(resolved) = hodeco_zwave::resolve_codec(
            &property_def.codec,
            &property_def.params,
            hodeco_contract::domain::CodecKind::Property,
        ) else {
            continue;
        };
        if !resolved
            .def
            .ops
            .contains(&hodeco_contract::domain::CodecOp::Write)
        {
            errors.push(format!(
                "{write_prefix}: property '{}' is not writable",
                write.property
            ));
        }
        if let Err(error) = hodeco_zwave::validate_property_value(
            &property_def.codec,
            &property_def.params,
            &write.value,
        ) {
            errors.push(format!("{write_prefix}: {error}"));
        }
    }
}

fn validate_thing_invoke(
    action: &hodeco_contract::domain::ThingInvokeAction,
    things: &BTreeMap<String, hodeco_contract::domain::ThingDefinition>,
    prefix: &str,
    errors: &mut Vec<String>,
) {
    let Some(thing) = things.get(&action.thing) else {
        errors.push(format!(
            "{prefix}.thingInvoke: thing '{}' does not exist",
            action.thing
        ));
        return;
    };
    let Some(action_def) = thing.actions.get(&action.action) else {
        errors.push(format!(
            "{prefix}.thingInvoke: action '{}' does not exist",
            action.action
        ));
        return;
    };
    if let Err(error) = hodeco_zwave::validate_action_input(
        &action_def.codec,
        &action_def.params,
        action.input.as_ref(),
    ) {
        errors.push(format!("{prefix}.thingInvoke: {error}"));
    }
}

fn validate_schedule_at(
    schedule: &ScheduleDefinition,
    defaults: &hodeco_contract::config::SchedulesFile,
    index: usize,
    errors: &mut Vec<String>,
) {
    let prefix = format!("schedules[{index}]");
    if !is_valid_id(&schedule.id) {
        errors.push(format!(
            "{prefix}.id '{}' must match [a-z][a-z0-9_-]{{0,63}}",
            schedule.id
        ));
    }
    if schedule.name.trim().is_empty() {
        errors.push(format!("{prefix}.name must not be empty"));
    }
    if let Some(timezone) = &schedule.timezone
        && timezone.parse::<chrono_tz::Tz>().is_err()
    {
        errors.push(format!(
            "{prefix}.timezone '{timezone}' is not an IANA timezone"
        ));
    }
    if let Some(location) = schedule.location
        && !location.is_valid()
    {
        errors.push(format!("{prefix}.location is not valid"));
    }
    let has_location = schedule.location.is_some() || defaults.location.is_some();

    if schedule.at.is_empty() && schedule.every.is_none() && schedule.from.is_none() {
        errors.push(format!("{prefix}: from, at, or every is required"));
    }
    if let Some(from) = schedule.from
        && let Some(until) = schedule.until
        && from.as_date() > until.as_date()
    {
        errors.push(format!("{prefix}.until must not be before from"));
    }
    for (field, value) in [("from", schedule.from), ("until", schedule.until)] {
        if let Some(value) = value {
            validate_schedule_date(value, &prefix, field, errors);
        }
    }
    if let Some(every) = schedule.every {
        if every.duration().is_some_and(|duration| duration.is_zero()) {
            errors.push(format!("{prefix}.every must be greater than 0"));
        }
        if schedule.from.is_none() {
            errors.push(format!("{prefix}.every requires from"));
        }
        if every.uses_elapsed_time() {
            if !schedule.at.is_empty() {
                errors.push(format!(
                    "{prefix}.at is not allowed for second, minute, or hour intervals"
                ));
            }
            if !schedule.days.is_empty()
                || !schedule.months.is_empty()
                || !schedule.years.is_empty()
            {
                errors.push(format!(
                    "{prefix}: date filters are not allowed for second, minute, or hour intervals"
                ));
            }
        }
    }
    for (at_index, at) in schedule.at.iter().enumerate() {
        match at.parse() {
            Ok(hodeco_contract::domain::ParsedAt::Solar { event, .. }) => {
                if !has_location {
                    errors.push(format!(
                        "{prefix}.at[{at_index}]: {event:?} requires a location"
                    ));
                }
            }
            Ok(_) => {}
            Err(error) => errors.push(format!("{prefix}.at[{at_index}]: {error}")),
        }
    }
    for (day_index, day) in schedule.days.iter().enumerate() {
        if let Err(error) = validate_day(day) {
            errors.push(format!("{prefix}.days[{day_index}]: {error}"));
        }
    }
    for year in &schedule.years {
        if !(1..=9999).contains(year) {
            errors.push(format!("{prefix}.years: {year} is out of range"));
        }
    }
    for (range_index, range) in schedule.except.iter().enumerate() {
        if range.from > range.to {
            errors.push(format!("{prefix}.except[{range_index}] is reversed"));
        }
        for (field, value) in [("from", range.from), ("to", range.to)] {
            let year = value.year();
            if !(1..=9999).contains(&year) {
                errors.push(format!(
                    "{prefix}.except[{range_index}].{field}: year {year} is out of range"
                ));
            }
        }
    }
    if !schedule.repeat_at.is_empty() {
        let mut seen = BTreeSet::new();
        for (index, offset) in schedule.repeat_at.iter().enumerate() {
            let duration = offset.as_std();
            if duration.is_zero() {
                errors.push(format!("{prefix}.repeatAt[{index}] must be greater than 0"));
            } else if duration > Duration::from_secs(100 * 366 * 24 * 60 * 60) {
                errors.push(format!(
                    "{prefix}.repeatAt[{index}] must not exceed 100 years"
                ));
            } else if !seen.insert(duration) {
                errors.push(format!("{prefix}.repeatAt must not contain duplicates"));
            }
        }
    }
    if let Some(jitter) = schedule.jitter
        && jitter.as_std() > std::time::Duration::from_secs(24 * 60 * 60)
    {
        errors.push(format!("{prefix}.jitter must not exceed 24 hours"));
    }
}

fn validate_schedule_date(date: ScheduleDate, prefix: &str, field: &str, errors: &mut Vec<String>) {
    let year = date.as_date().year();
    if !(1..=9999).contains(&year) {
        errors.push(format!("{prefix}.{field}: year {year} is out of range"));
    }
}

fn validate_day(day: &DaySpec) -> Result<(), String> {
    match day {
        DaySpec::Weekday(_) | DaySpec::LastDay | DaySpec::LastWeekday => Ok(()),
        DaySpec::MonthDay(day) | DaySpec::NearestWeekday(day) => {
            if (1..=31).contains(day) {
                Ok(())
            } else {
                Err(format!("month day {day} is out of range"))
            }
        }
        DaySpec::NthWeekday { nth, .. } => {
            if (1..=5).contains(&nth.unsigned_abs()) {
                Ok(())
            } else {
                Err(format!("nth weekday {nth} is out of range"))
            }
        }
    }
}

fn validate_command_at(command: &CommandDefinition, index: usize, errors: &mut Vec<String>) {
    let prefix = format!("commands[{index}]");
    if !is_valid_id(&command.id) {
        errors.push(format!(
            "{prefix}.id '{}' must match [a-z][a-z0-9_-]{{0,63}}",
            command.id
        ));
    }
    if command.name.trim().is_empty() {
        errors.push(format!("{prefix}.name must not be empty"));
    }
    if command.executable.as_os_str().is_empty() {
        errors.push(format!("{prefix}.executable must not be empty"));
    }
    if command.timeout.as_std().is_zero() {
        errors.push(format!("{prefix}.timeout must be greater than 0"));
    }
    if command
        .working_dir
        .as_ref()
        .is_some_and(|path| path.as_os_str().is_empty())
    {
        errors.push(format!("{prefix}.workingDir must not be empty"));
    }
    for (arg_index, arg) in command.args.iter().enumerate() {
        if arg.contains('\0') {
            errors.push(format!("{prefix}.args[{arg_index}] contains a NUL byte"));
        }
    }
}

fn finish(errors: Vec<String>) -> Result<(), ConfigError> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ConfigError::Validation(errors.join("; ")))
    }
}

fn finish_inline(errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod automation_tests {
    use super::*;
    use hodeco_contract::config::{
        CommandsFile, Config, SchedulesFile, ServiceConfig, ServicesFile, StatesFile, TasksFile,
    };
    use hodeco_contract::domain::{
        ActionKind, AtSpec, CommandAction, CommandDefinition, DelayAction, HttpMethod, HttpTrigger,
        MessageTrigger, NextCondition, NextRule, OneOrMany, ScheduleDefinition, ScheduleEvery,
        ScheduleTrigger, StateDefinition, StateProbe, StateRequest, StateResponse, StateTarget,
        StateZWaveCommand, StateZWaveResponse, TaskAction, TaskDefinition, TaskEnabledAction,
        TaskTrigger,
    };
    use hodeco_contract::utils::{Base64Bytes, HumanDuration};
    use std::time::Duration;

    fn bundle() -> ConfigBundle {
        ConfigBundle {
            config: Config::default(),
            services: ServicesFile::default(),
            tasks: TasksFile::default(),
            schedules: SchedulesFile {
                timezone: Some("UTC".to_string()),
                ..SchedulesFile::default()
            },
            commands: CommandsFile {
                commands: vec![CommandDefinition {
                    id: "meter".to_string(),
                    name: "Meter".to_string(),
                    executable: "meter".into(),
                    ..CommandDefinition::default()
                }],
            },
            states: StatesFile::default(),
            things: crate::things::ThingCatalog::default(),
        }
    }

    fn schedule(id: &str) -> ScheduleDefinition {
        ScheduleDefinition {
            id: id.to_string(),
            name: id.to_string(),
            at: OneOrMany::One(AtSpec::Text("09:00".to_string())),
            ..ScheduleDefinition::default()
        }
    }

    fn task(id: &str) -> TaskDefinition {
        TaskDefinition {
            id: id.to_string(),
            name: id.to_string(),
            ..TaskDefinition::default()
        }
    }

    #[test]
    fn accepts_a_valid_automation_bundle() {
        let mut bundle = bundle();
        bundle.schedules.schedules.push(schedule("morning"));
        let mut evening = task("evening");
        evening
            .triggers
            .push(TaskTrigger::Schedule(ScheduleTrigger {
                id: "sunset".to_string(),
                schedule: "morning".to_string(),
                max_runs: Some(10),
            }));
        evening.actions.push(TaskAction {
            id: "poll".to_string(),
            kind: ActionKind::Command(CommandAction {
                command: "meter".to_string(),
                args: vec!["--json".to_string()],
                output: Default::default(),
            }),
        });
        evening.next.push(NextRule {
            when: NextCondition::AllSucceeded,
            tasks: OneOrMany::One("log".to_string()),
            ..NextRule::default()
        });
        evening.actions.push(TaskAction {
            id: "settle".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(1)),
                jitter: Some(HumanDuration::from_std(Duration::from_millis(100))),
            }),
        });
        evening.actions.push(TaskAction {
            id: "disable-log".to_string(),
            kind: ActionKind::TaskEnabled(TaskEnabledAction {
                task: "log".to_string(),
                enabled: false,
            }),
        });
        bundle.tasks.tasks.push(task("log"));
        bundle.tasks.tasks.push(evening);
        validate_bundle(&bundle).unwrap();
    }

    #[test]
    fn validates_delay_actions_and_toggle_targets() {
        let mut valid_bundle = self::bundle();
        let mut valid_task = self::task("delayed");
        valid_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(60)),
                jitter: Some(HumanDuration::from_std(Duration::from_secs(10))),
            }),
        });
        valid_task.actions.push(TaskAction {
            id: "toggle-helper".to_string(),
            kind: ActionKind::TaskEnabled(TaskEnabledAction {
                task: "helper".to_string(),
                enabled: true,
            }),
        });
        valid_bundle.tasks.tasks.push(self::task("helper"));
        valid_bundle.tasks.tasks.push(valid_task);
        validate_bundle(&valid_bundle).unwrap();

        let mut zero_bundle = self::bundle();
        let mut zero_task = self::task("invalid");
        zero_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::ZERO),
                jitter: None,
            }),
        });
        zero_bundle.tasks.tasks.push(zero_task);
        let error = validate_bundle(&zero_bundle).unwrap_err().to_string();
        assert!(error.contains("delay must be greater than 0"), "{error}");

        let mut long_bundle = self::bundle();
        let mut long_task = self::task("invalid");
        long_task.run_timeout = HumanDuration::from_std(Duration::from_secs(60));
        long_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(60)),
                jitter: None,
            }),
        });
        long_bundle.tasks.tasks.push(long_task);
        let error = validate_bundle(&long_bundle).unwrap_err().to_string();
        assert!(
            error.contains("delay actions must total less than runTimeout"),
            "{error}"
        );

        let mut jitter_bundle = self::bundle();
        let mut jitter_task = self::task("invalid");
        jitter_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(10)),
                jitter: Some(HumanDuration::from_std(Duration::from_secs(20))),
            }),
        });
        jitter_bundle.tasks.tasks.push(jitter_task);
        let error = validate_bundle(&jitter_bundle).unwrap_err().to_string();
        assert!(error.contains("jitter must not exceed delay"), "{error}");

        let mut long_delay_bundle = self::bundle();
        let mut long_delay_task = self::task("invalid");
        long_delay_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(25 * 60 * 60)),
                jitter: None,
            }),
        });
        long_delay_bundle.tasks.tasks.push(long_delay_task);
        let error = validate_bundle(&long_delay_bundle).unwrap_err().to_string();
        assert!(error.contains("delay must not exceed 24 hours"), "{error}");

        let mut combined_bundle = self::bundle();
        let mut combined_task = self::task("invalid");
        combined_task.run_timeout = HumanDuration::from_std(Duration::from_secs(30 * 60 * 60));
        combined_task.actions.push(TaskAction {
            id: "wait".to_string(),
            kind: ActionKind::Delay(DelayAction {
                delay: HumanDuration::from_std(Duration::from_secs(20 * 60 * 60)),
                jitter: Some(HumanDuration::from_std(Duration::from_secs(5 * 60 * 60))),
            }),
        });
        combined_bundle.tasks.tasks.push(combined_task);
        let error = validate_bundle(&combined_bundle).unwrap_err().to_string();
        assert!(
            error.contains("delay plus jitter must not exceed 24 hours"),
            "{error}"
        );

        let mut sum_bundle = self::bundle();
        let mut sum_task = self::task("invalid");
        sum_task.run_timeout = HumanDuration::from_std(Duration::from_secs(10));
        for (id, seconds) in [("first", 5), ("second", 5)] {
            sum_task.actions.push(TaskAction {
                id: id.to_string(),
                kind: ActionKind::Delay(DelayAction {
                    delay: HumanDuration::from_std(Duration::from_secs(seconds)),
                    jitter: None,
                }),
            });
        }
        sum_bundle.tasks.tasks.push(sum_task);
        let error = validate_bundle(&sum_bundle).unwrap_err().to_string();
        assert!(
            error.contains("delay actions must total less than runTimeout"),
            "{error}"
        );

        let mut missing_bundle = self::bundle();
        let mut missing_task = self::task("invalid");
        missing_task.actions.push(TaskAction {
            id: "toggle".to_string(),
            kind: ActionKind::TaskEnabled(TaskEnabledAction {
                task: "missing".to_string(),
                enabled: true,
            }),
        });
        missing_bundle.tasks.tasks.push(missing_task);
        let error = validate_bundle(&missing_bundle).unwrap_err().to_string();
        assert!(error.contains("taskEnabled.task 'missing'"), "{error}");
    }

    #[test]
    fn rejects_direct_self_targets_in_next_rules() {
        let mut bundle = self::bundle();
        let mut task = self::task("evening");
        task.next.push(NextRule {
            when: NextCondition::AllSucceeded,
            tasks: OneOrMany::One("evening".to_string()),
            ..NextRule::default()
        });
        bundle.tasks.tasks.push(task);
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("cannot target itself"), "{error}");

        let mut bundle = self::bundle();
        let mut task = self::task("evening");
        task.next.push(NextRule {
            when: NextCondition::CommandResult,
            command: Some("meter".to_string()),
            cases: std::collections::BTreeMap::from([(0, OneOrMany::One("evening".to_string()))]),
            ..NextRule::default()
        });
        bundle.tasks.tasks.push(task);
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("cannot target itself"), "{error}");
    }

    #[test]
    fn rejects_missing_catalog_references() {
        let mut bundle = bundle();
        let mut task = task("evening");
        task.triggers.push(TaskTrigger::Schedule(ScheduleTrigger {
            id: "sunset".to_string(),
            schedule: "missing".to_string(),
            max_runs: None,
        }));
        task.actions.push(TaskAction {
            id: "poll".to_string(),
            kind: ActionKind::Command(CommandAction {
                command: "missing".to_string(),
                args: Vec::new(),
                output: Default::default(),
            }),
        });
        task.next.push(NextRule {
            when: NextCondition::Always,
            tasks: OneOrMany::One("missing-task".to_string()),
            ..NextRule::default()
        });
        bundle.tasks.tasks.push(task);
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("schedule 'missing'"), "{error}");
        assert!(error.contains("command 'missing'"), "{error}");
        assert!(error.contains("task 'missing-task'"), "{error}");
    }

    #[test]
    fn rejects_invalid_trigger_and_next_shapes() {
        let mut bundle = bundle();
        let mut task = task("evening");
        task.triggers.push(TaskTrigger::Http(HttpTrigger {
            id: "one".to_string(),
            methods: vec![HttpMethod::Get],
            secret: None,
        }));
        task.triggers.push(TaskTrigger::Http(HttpTrigger {
            id: "two".to_string(),
            methods: vec![HttpMethod::Post],
            secret: None,
        }));
        task.next.push(NextRule {
            when: NextCondition::CommandResult,
            command: Some("meter".to_string()),
            ..NextRule::default()
        });
        task.next.push(NextRule {
            when: NextCondition::CommandResult,
            command: Some("meter".to_string()),
            ..NextRule::default()
        });
        bundle.tasks.tasks.push(task);
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("only one HTTP trigger"), "{error}");
        assert!(error.contains("only one command-result"), "{error}");

        let mut protocol_bundle = self::bundle();
        let mut protocol_task = self::task("protocol");
        protocol_task
            .triggers
            .push(TaskTrigger::Message(MessageTrigger {
                id: "message".to_string(),
                protocols: vec!["999".to_string()],
                transports: vec!["999".to_string()],
                ..MessageTrigger::default()
            }));
        protocol_bundle.tasks.tasks.push(protocol_task);
        let error = validate_bundle(&protocol_bundle).unwrap_err().to_string();
        assert!(error.contains("unknown protocol '999'"), "{error}");
        assert!(error.contains("unknown transport '999'"), "{error}");
    }

    #[test]
    fn validates_task_labels() {
        let mut valid_bundle = bundle();
        let mut valid_task = task("labeled");
        valid_task.labels = vec!["automated".to_string(), "lighting".to_string()];
        valid_bundle.tasks.tasks.push(valid_task);
        validate_bundle(&valid_bundle).unwrap();

        let mut duplicate_bundle = bundle();
        let mut duplicate_task = task("labeled");
        duplicate_task.labels = vec!["Automated".to_string(), "automated".to_string()];
        duplicate_bundle.tasks.tasks.push(duplicate_task);
        let error = validate_bundle(&duplicate_bundle).unwrap_err().to_string();
        assert!(error.contains("duplicate label"), "{error}");

        let mut empty_bundle = bundle();
        let mut empty_task = task("labeled");
        empty_task.labels = vec![String::new()];
        empty_bundle.tasks.tasks.push(empty_task);
        let error = validate_bundle(&empty_bundle).unwrap_err().to_string();
        assert!(error.contains("must not be empty"), "{error}");

        let mut long_bundle = bundle();
        let mut long_task = task("labeled");
        long_task.labels = vec!["x".repeat(hodeco_contract::domain::MAX_TASK_LABEL_LEN + 1)];
        long_bundle.tasks.tasks.push(long_task);
        let error = validate_bundle(&long_bundle).unwrap_err().to_string();
        assert!(error.contains("at most"), "{error}");

        let mut count_bundle = bundle();
        let mut count_task = task("labeled");
        count_task.labels = (0..=hodeco_contract::domain::MAX_TASK_LABELS)
            .map(|index| format!("label-{index}"))
            .collect();
        count_bundle.tasks.tasks.push(count_task);
        let error = validate_bundle(&count_bundle).unwrap_err().to_string();
        assert!(error.contains("at most"), "{error}");
    }

    #[test]
    fn accepts_repeat_after_a_one_shot() {
        let mut schedule = schedule("repeat");
        schedule.at = OneOrMany::Many(Vec::new());
        schedule.from =
            Some(hodeco_contract::domain::ScheduleDate::parse("2026-11-17T09:00:00Z").unwrap());
        schedule.repeat_at = OneOrMany::One(HumanDuration::from_std(Duration::from_secs(20 * 60)));
        validate_schedule(&schedule, &SchedulesFile::default()).unwrap();
    }

    #[test]
    fn rejects_repeat_without_a_base_occurrence() {
        let mut schedule = schedule("repeat");
        schedule.at = OneOrMany::Many(Vec::new());
        schedule.repeat_at = OneOrMany::One(HumanDuration::from_std(Duration::from_secs(20 * 60)));
        let error = validate_schedule(&schedule, &SchedulesFile::default()).unwrap_err();
        assert!(error.contains("from, at, or every is required"), "{error}");
    }

    #[test]
    fn rejects_invalid_repeat_offsets() {
        let mut schedule = schedule("repeat");
        schedule.repeat_at = OneOrMany::Many(vec![
            HumanDuration::from_std(Duration::ZERO),
            HumanDuration::from_std(Duration::from_secs(20 * 60)),
            HumanDuration::from_std(Duration::from_secs(20 * 60)),
        ]);
        let error = validate_schedule(&schedule, &SchedulesFile::default()).unwrap_err();
        assert!(
            error.contains("repeatAt[0] must be greater than 0"),
            "{error}"
        );
        assert!(
            error.contains("repeatAt must not contain duplicates"),
            "{error}"
        );
    }

    #[test]
    fn rejects_invalid_schedule_rules() {
        let mut bundle = bundle();
        let mut invalid = schedule("bad");
        invalid.name = " ".to_string();
        invalid.at = OneOrMany::Many(Vec::new());
        invalid.every = Some(ScheduleEvery::Days(2));
        bundle.schedules.schedules.push(invalid);
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("name must not be empty"), "{error}");
        assert!(error.contains("requires from"), "{error}");

        let mut far = self::bundle();
        let mut out_of_range = schedule("far");
        out_of_range.from = Some(ScheduleDate::Date(
            chrono::NaiveDate::from_ymd_opt(10_000, 1, 1).unwrap(),
        ));
        far.schedules.schedules.push(out_of_range);
        let error = validate_bundle(&far).unwrap_err().to_string();
        assert!(error.contains("year 10000 is out of range"), "{error}");
    }

    #[test]
    fn rejects_invalid_history_limits() {
        let mut invalid_memory = bundle();
        invalid_memory.config.history.messages.memory_size = Size::from_bytes(1024);
        let error = validate_bundle(&invalid_memory).unwrap_err().to_string();
        assert!(error.contains("history.messages.memorySize"), "{error}");

        let mut invalid_segment = bundle();
        invalid_segment.config.history.messages.segment_size = Size::from_bytes(0);
        let error = validate_bundle(&invalid_segment).unwrap_err().to_string();
        assert!(error.contains("history.messages.segmentSize"), "{error}");

        let mut invalid_timeout = bundle();
        invalid_timeout.config.history.messages.pending_timeout =
            HumanDuration::from_std(Duration::ZERO);
        let error = validate_bundle(&invalid_timeout).unwrap_err().to_string();
        assert!(error.contains("history.messages.pendingTimeout"), "{error}");

        let mut invalid_tasks = bundle();
        invalid_tasks.config.history.tasks.segment_size = Size::from_bytes(0);
        let error = validate_bundle(&invalid_tasks).unwrap_err().to_string();
        assert!(error.contains("history.tasks.segmentSize"), "{error}");
    }

    #[test]
    fn rejects_invalid_run_feed_limits() {
        let mut invalid_rows = bundle();
        invalid_rows.config.task_engine.run_feed.max_rows = 0;
        let error = validate_bundle(&invalid_rows).unwrap_err().to_string();
        assert!(error.contains("runFeed.maxRows"), "{error}");

        let mut invalid_size = bundle();
        invalid_size.config.task_engine.run_feed.max_size = Size::from_bytes(1024);
        let error = validate_bundle(&invalid_size).unwrap_err().to_string();
        assert!(error.contains("runFeed.maxSize"), "{error}");
    }

    fn state_definition() -> StateDefinition {
        StateDefinition {
            id: "dashboard".to_string(),
            name: "Dashboard".to_string(),
            targets: vec![StateTarget {
                id: "switches".to_string(),
                name: "Switches".to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                addresses: vec!["5".to_string()],
                interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
                deprioritize_on_update: false,
                probes: vec![StateProbe {
                    id: "switch".to_string(),
                    name: "Switch".to_string(),
                    history: true,
                    request: Some(StateRequest::ZWave(StateZWaveCommand {
                        endpoint: None,
                        command_class: 0x25,
                        command: 0x02,
                        params: Base64Bytes::default(),
                        mask: Base64Bytes::default(),
                    })),
                    responses: vec![StateResponse::ZWave(StateZWaveResponse {
                        endpoint: None,
                        command_class: 0x25,
                        command: 0x03,
                        params: None,
                    })],
                    updates: Vec::new(),
                }],
            }],
            ..StateDefinition::default()
        }
    }

    fn state_bundle(protocol: hodeco_contract::catalog::ProtocolId) -> ConfigBundle {
        let mut bundle = bundle();
        bundle.services.services.push(ServiceConfig {
            alias: Some("ZW".to_string()),
            protocol,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "COM3".to_string(),
            params: Default::default(),
        });
        bundle.states.states.push(state_definition());
        bundle
    }

    #[test]
    fn validates_state_targets_and_rejects_non_zwave_services() {
        validate_bundle(&state_bundle(crate::services::catalog::PROTOCOL_ZWAVE)).unwrap();

        let error = validate_bundle(&state_bundle(crate::services::catalog::PROTOCOL_ZIGBEE))
            .unwrap_err()
            .to_string();
        assert!(error.contains("supports Z-Wave only"), "{error}");

        let mut invalid = state_bundle(crate::services::catalog::PROTOCOL_ZWAVE);
        invalid.states.states[0].targets[0].addresses = vec!["0".to_string()];
        let error = validate_bundle(&invalid).unwrap_err().to_string();
        assert!(error.contains("expected a Z-Wave node ID"), "{error}");

        let mut invalid = state_bundle(crate::services::catalog::PROTOCOL_ZWAVE);
        invalid.states.states[0].targets[0].probes[0]
            .responses
            .clear();
        let error = validate_bundle(&invalid).unwrap_err().to_string();
        assert!(error.contains("at least one response"), "{error}");
    }

    #[test]
    fn validates_update_masks() {
        let mut bundle = state_bundle(crate::services::catalog::PROTOCOL_ZWAVE);
        bundle.states.states[0].targets[0].probes[0]
            .updates
            .push(StateRequest::ZWave(StateZWaveCommand {
                endpoint: None,
                command_class: 0x25,
                command: 0x01,
                params: Base64Bytes::from(vec![0xff]),
                mask: Base64Bytes::from(vec![0x00]),
            }));
        let error = validate_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("must select at least one bit"), "{error}");

        bundle.states.states[0].targets[0].probes[0].updates[0] =
            StateRequest::ZWave(StateZWaveCommand {
                endpoint: None,
                command_class: 0x25,
                command: 0x01,
                params: Base64Bytes::from(vec![0xff]),
                mask: Base64Bytes::from(vec![0xf0]),
            });
        validate_bundle(&bundle).unwrap();
    }
}
