//! Compact codec for task run records (TLOG v2).
//!
//! Records are independent: every block carries its own fields, service keys
//! are numeric, and the owning task ID comes from the per-task partition
//! rather than the record body.

use crate::history::HistoryError;
use chrono::{DateTime, Utc};
use hodeco_contract::catalog::{ProtocolId, TransportId};
use hodeco_contract::domain::{
    ActionOutcome, HttpMethodCode, MessageState, NextConditionCode, NextSkipReason, NextSkipRecord,
    NextTaskRecord, RunAction, RunChain, RunCommandAction, RunDelayAction, RunError,
    RunMessageAction, RunOutcome, RunStage, RunSummary, RunTaskEnabledAction, RunTrigger,
    SelectorOutcome, SelectorResult, TaskRun, TriggerRef, TriggerType,
};
use hodeco_contract::utils::Base64Bytes;
use uuid::Uuid;

pub(crate) const RUN_CORE: u8 = 0x01;
const CHAIN: u8 = 0x02;
pub(crate) const NEXT_TASKS: u8 = 0x41;
const TRIGGER_MESSAGE: u8 = 0x10;
const TRIGGER_SCHEDULE: u8 = 0x11;
const TRIGGER_HTTP: u8 = 0x12;
const TRIGGER_TASK: u8 = 0x14;
const TRIGGER_MANUAL: u8 = 0x15;
const TRIGGER_THING_PROPERTY: u8 = 0x16;
const TRIGGER_THING_EVENT: u8 = 0x17;
const ACTION_COMMAND: u8 = 0x30;
const ACTION_MESSAGE: u8 = 0x31;
const ACTION_DELAY: u8 = 0x32;
const ACTION_TASK_ENABLED: u8 = 0x33;
const ACTION_THING_WRITE: u8 = 0x34;
const ACTION_THING_INVOKE: u8 = 0x35;
const SELECTOR_RESULT: u8 = 0x40;
const NEXT_SKIPPED: u8 = 0x42;
const ERROR: u8 = 0x50;

const FLAG_ERROR: u16 = 1 << 0;
const FLAG_DELAYED: u16 = 1 << 1;
const FLAG_MESSAGE_ID: u16 = 1 << 2;
const FLAG_TTL: u16 = 1 << 3;
const FLAG_JITTER: u16 = 1 << 4;
const FLAG_ENABLED: u16 = 1 << 5;
const FLAG_CHANGED: u16 = 1 << 6;
const FLAG_EXIT_CODE: u16 = 1 << 7;
const FLAG_STDOUT: u16 = 1 << 8;
const FLAG_OUTPUT_TRUNCATED: u16 = 1 << 9;

pub(crate) fn encode_run(run: &TaskRun) -> Result<Vec<u8>, HistoryError> {
    let mut blocks: Vec<(u8, Vec<u8>)> = Vec::new();

    let mut core = Writer::default();
    core.uuid(run.summary.id);
    core.string(&run.summary.trigger.id);
    core.time(run.summary.time);
    core.time(run.summary.started_at);
    let mut core_flags = 0_u16;
    if run.summary.delayed_until.is_some() {
        core_flags |= FLAG_DELAYED;
    }
    if run.summary.error.is_some() {
        core_flags |= FLAG_ERROR;
    }
    core.u16(core_flags);
    if let Some(delayed) = run.summary.delayed_until {
        core.time(delayed);
    }
    core.time(run.summary.finished_at);
    core.u8(run.summary.outcome as u8);
    if let Some(error) = &run.summary.error {
        core.string(error);
    }
    blocks.push((RUN_CORE, core.finish()));

    let mut chain = Writer::default();
    chain.uuid(run.chain.chain_id);
    chain.opt_uuid(run.chain.parent_run_id);
    chain.u32(run.chain.depth);
    blocks.push((CHAIN, chain.finish()));

    match &run.trigger {
        RunTrigger::Message(trigger) => {
            let mut block = Writer::default();
            block.uuid(trigger.message_id);
            block.time(trigger.time);
            block.service_key(&trigger.service)?;
            block.u8(trigger.state as u8);
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_MESSAGE, block.finish()));
        }
        RunTrigger::Schedule(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.schedule_id);
            block.time(trigger.occurrence_at);
            blocks.push((TRIGGER_SCHEDULE, block.finish()));
        }
        RunTrigger::Http(trigger) => {
            let mut block = Writer::default();
            block.u8(trigger.method as u8);
            block.string(&trigger.path);
            let mut flags = 0_u16;
            if trigger.query.is_some() {
                flags |= 1 << 0;
            }
            if trigger.remote.is_some() {
                flags |= 1 << 1;
            }
            if trigger.payload.is_some() {
                flags |= 1 << 2;
            }
            block.u16(flags);
            if let Some(query) = &trigger.query {
                block.string(query);
            }
            if let Some(remote) = &trigger.remote {
                block.string(remote);
            }
            block.string(&serde_json::to_string(&trigger.headers).unwrap_or_else(|_| "{}".into()));
            if let Some(payload) = &trigger.payload {
                block.bytes(payload.as_slice());
            }
            blocks.push((TRIGGER_HTTP, block.finish()));
        }
        RunTrigger::Manual(trigger) => {
            let mut block = Writer::default();
            block.string(&serde_json::to_string(&trigger.metadata).unwrap_or_else(|_| "{}".into()));
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_MANUAL, block.finish()));
        }
        RunTrigger::Task(trigger) => {
            let mut block = Writer::default();
            block.u8(trigger.rule as u8);
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_TASK, block.finish()));
        }
        RunTrigger::ThingProperty(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.thing);
            block.string(&trigger.property);
            block.string(&serde_json::to_string(&trigger.value).unwrap_or_else(|_| "null".into()));
            block.opt_string(
                trigger
                    .previous
                    .as_ref()
                    .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".into()))
                    .as_deref(),
            );
            block.u8(trigger.source as u8);
            block.time(trigger.time);
            block.opt_uuid(trigger.message_id);
            blocks.push((TRIGGER_THING_PROPERTY, block.finish()));
        }
        RunTrigger::ThingEvent(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.thing);
            block.string(&trigger.event);
            block.string(&serde_json::to_string(&trigger.data).unwrap_or_else(|_| "null".into()));
            block.time(trigger.time);
            block.uuid(trigger.message_id);
            blocks.push((TRIGGER_THING_EVENT, block.finish()));
        }
    }

    for action in &run.actions {
        let mut block = Writer::default();
        block.string(&action.id);
        block.time(action.started_at);
        block.time(action.finished_at);
        block.u8(action.status as u8);
        let mut flags = 0_u16;
        if action.error.is_some() {
            flags |= FLAG_ERROR;
        }
        match (
            &action.command,
            &action.message,
            &action.delay,
            &action.task_enabled,
        ) {
            (Some(command), None, None, None) => {
                if command.exit_code.is_some() {
                    flags |= FLAG_EXIT_CODE;
                }
                if command.stdout.is_some() {
                    flags |= FLAG_STDOUT;
                }
                if command.output_truncated {
                    flags |= FLAG_OUTPUT_TRUNCATED;
                }
                block.u16(flags);
                block.string(&command.command_id);
                block.string(&command.executable);
                block.strings(&command.args);
                if let Some(exit_code) = command.exit_code {
                    block.i32(exit_code);
                }
                if let Some(stdout) = &command.stdout {
                    block.bytes(stdout.as_slice());
                }
                if let Some(error) = &action.error {
                    block.string(error);
                }
                blocks.push((ACTION_COMMAND, block.finish()));
            }
            (None, Some(message), None, None) => {
                if message.message_id.is_some() {
                    flags |= FLAG_MESSAGE_ID;
                }
                if message.ttl.is_some() {
                    flags |= FLAG_TTL;
                }
                block.u16(flags);
                block.service_key(&message.service)?;
                block.bytes(message.payload.as_slice());
                if let Some(message_id) = message.message_id {
                    block.uuid(message_id);
                }
                if let Some(ttl) = message.ttl {
                    block.u64(u64::try_from(ttl.as_std().as_nanos()).map_err(|_| {
                        HistoryError::Corrupt("message TTL is too large".to_string())
                    })?);
                }
                if let Some(error) = &action.error {
                    block.string(error);
                }
                blocks.push((ACTION_MESSAGE, block.finish()));
            }
            (None, None, Some(delay), None) => {
                if delay.jitter.is_some() {
                    flags |= FLAG_JITTER;
                }
                block.u16(flags);
                block.u64(
                    u64::try_from(delay.duration.as_std().as_nanos())
                        .map_err(|_| HistoryError::Corrupt("delay is too large".to_string()))?,
                );
                if let Some(jitter) = delay.jitter {
                    block.u64(
                        u64::try_from(jitter.as_std().as_nanos()).map_err(|_| {
                            HistoryError::Corrupt("jitter is too large".to_string())
                        })?,
                    );
                }
                if let Some(error) = &action.error {
                    block.string(error);
                }
                blocks.push((ACTION_DELAY, block.finish()));
            }
            (None, None, None, Some(task)) => {
                if task.enabled {
                    flags |= FLAG_ENABLED;
                }
                if task.changed {
                    flags |= FLAG_CHANGED;
                }
                block.u16(flags);
                block.string(&task.task_id);
                if let Some(error) = &action.error {
                    block.string(error);
                }
                blocks.push((ACTION_TASK_ENABLED, block.finish()));
            }
            _ => {
                if let Some(thing_write) = &action.thing_write {
                    if action.error.is_some() {
                        flags |= FLAG_ERROR;
                    }
                    block.u16(flags);
                    block.u32(u32::try_from(thing_write.writes.len()).unwrap_or(u32::MAX));
                    block.u32(u32::try_from(thing_write.batches.len()).unwrap_or(u32::MAX));
                    for batch in &thing_write.batches {
                        block.string(&batch.network);
                        block.u16(batch.protocol);
                        block.u8(batch.mode);
                        block.u32(batch.count);
                        block.uuid(batch.message_id);
                        block.time(batch.time);
                        block.u8(batch.state as u8);
                    }
                    for write in &thing_write.writes {
                        block.string(&write.thing);
                        block.string(&write.property);
                        block.string(
                            &serde_json::to_string(&write.value).unwrap_or_else(|_| "null".into()),
                        );
                        let mut wflags = 0u8;
                        if write.batch.is_some() {
                            wflags |= 1;
                        }
                        if write.error_code.is_some() || write.error.is_some() {
                            wflags |= 2;
                        }
                        block.u8(wflags);
                        if let Some(batch) = write.batch {
                            block.u8(batch as u8);
                        }
                        if wflags & 2 != 0 {
                            block.u16(write.error_code.unwrap_or(0));
                            block.string(write.error.as_deref().unwrap_or(""));
                        }
                    }
                    if let Some(error) = &action.error {
                        block.string(error);
                    }
                    blocks.push((ACTION_THING_WRITE, block.finish()));
                } else if let Some(thing_invoke) = &action.thing_invoke {
                    if action.error.is_some() {
                        flags |= FLAG_ERROR;
                    }
                    block.u16(flags);
                    block.string(&thing_invoke.thing);
                    block.string(&thing_invoke.action);
                    block.opt_string(
                        thing_invoke
                            .input
                            .as_ref()
                            .map(|value| {
                                serde_json::to_string(value).unwrap_or_else(|_| "null".into())
                            })
                            .as_deref(),
                    );
                    block.opt_uuid(thing_invoke.message_id);
                    if thing_invoke.error_code.is_some() || thing_invoke.error.is_some() {
                        block.u8(1);
                        block.u16(thing_invoke.error_code.unwrap_or(0));
                        block.string(thing_invoke.error.as_deref().unwrap_or(""));
                    } else {
                        block.u8(0);
                    }
                    if let Some(error) = &action.error {
                        block.string(error);
                    }
                    blocks.push((ACTION_THING_INVOKE, block.finish()));
                } else {
                    return Err(HistoryError::Corrupt(
                        "an action has no result kind".to_string(),
                    ));
                }
            }
        }
    }

    if let Some(selector) = &run.selector {
        let mut block = Writer::default();
        block.u16(if selector.exit_code.is_some() {
            FLAG_EXIT_CODE
        } else {
            0
        });
        block.string(&selector.command_id);
        block.string(&selector.executable);
        block.strings(&selector.args);
        if let Some(exit_code) = selector.exit_code {
            block.i32(exit_code);
        }
        block.u8(selector.outcome as u8);
        block.opt_string(selector.error.as_deref());
        blocks.push((SELECTOR_RESULT, block.finish()));
    }

    if !run.next_tasks.is_empty() {
        let mut block = Writer::default();
        block.u16(
            u16::try_from(run.next_tasks.len())
                .map_err(|_| HistoryError::Corrupt("too many next tasks".to_string()))?,
        );
        for next in &run.next_tasks {
            block.string(&next.task_id);
            block.uuid(next.run_id);
            block.u8(next.rule as u8);
            block.opt_u8(next.selector_exit_code);
        }
        blocks.push((NEXT_TASKS, block.finish()));
    }

    if !run.skipped_next.is_empty() {
        let mut block = Writer::default();
        block.u32(
            u32::try_from(run.skipped_next.len())
                .map_err(|_| HistoryError::Corrupt("too many skipped next tasks".to_string()))?,
        );
        for skipped in &run.skipped_next {
            block.string(&skipped.task_id);
            block.u8(skipped.rule as u8);
            block.opt_u8(skipped.selector_exit_code);
            block.u8(skipped.reason as u8);
        }
        blocks.push((NEXT_SKIPPED, block.finish()));
    }

    if let Some(error) = &run.error {
        let mut block = Writer::default();
        block.u8(error.stage as u8);
        block.string(&error.message);
        blocks.push((ERROR, block.finish()));
    }

    let mut body = Writer::default();
    body.u16(
        u16::try_from(blocks.len())
            .map_err(|_| HistoryError::Corrupt("too many blocks".to_string()))?,
    );
    for (kind, block) in blocks {
        body.u8(kind);
        body.u32(
            u32::try_from(block.len())
                .map_err(|_| HistoryError::Corrupt("block is too large".to_string()))?,
        );
        body.raw(&block);
    }
    Ok(body.finish())
}

/// Decodes only `RUN_CORE`, the trigger block kind, and block counts without
/// parsing action, selector, or trigger bodies.
pub(crate) fn decode_summary(task_id: &str, body: &[u8]) -> Result<RunSummary, HistoryError> {
    let mut reader = Reader::new(body);
    let block_count = reader.u16()? as usize;
    let mut core = None;
    let mut trigger_kind = None;
    let mut action_count = 0_u32;
    let mut next_count = 0_u32;
    for _ in 0..block_count {
        let kind = reader.u8()?;
        let length = reader.u32()? as usize;
        let block = reader.bytes(length)?;
        if kind == RUN_CORE {
            core.get_or_insert(block);
        } else if is_trigger_block(kind) {
            trigger_kind.get_or_insert(kind);
        } else if is_action_block(kind) {
            action_count = action_count.saturating_add(1);
        } else if kind == NEXT_TASKS && block.len() >= 2 {
            next_count = u32::from(u16::from_le_bytes(block[..2].try_into().unwrap()));
        }
    }
    let core = core.ok_or_else(|| HistoryError::Corrupt("missing RUN_CORE".to_string()))?;
    let trigger_kind =
        trigger_kind.ok_or_else(|| HistoryError::Corrupt("missing trigger block".to_string()))?;
    let mut summary = decode_summary_core(task_id, core, trigger_kind)?;
    summary.action_count = action_count;
    summary.next_count = next_count;
    Ok(summary)
}

pub(crate) fn decode_run(task_id: &str, body: &[u8]) -> Result<TaskRun, HistoryError> {
    let mut reader = Reader::new(body);
    let block_count = reader.u16()? as usize;
    let mut blocks: Vec<(u8, &[u8])> = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        let kind = reader.u8()?;
        let length = reader.u32()? as usize;
        blocks.push((kind, reader.bytes(length)?));
    }
    if !reader.finished() {
        return Err(HistoryError::Corrupt(
            "unexpected data after the block list".to_string(),
        ));
    }

    let trigger_kind = blocks
        .iter()
        .map(|(kind, _)| *kind)
        .find(|kind| is_trigger_block(*kind))
        .ok_or_else(|| HistoryError::Corrupt("missing trigger block".to_string()))?;

    let mut chain = None;
    let mut trigger = None;
    let mut actions = Vec::new();
    let mut selector = None;
    let mut next_tasks = Vec::new();
    let mut skipped_next = Vec::new();
    let mut error = None;
    let mut saw_core = false;
    let mut saw_selector = false;
    let mut saw_next = false;
    let mut saw_skipped = false;
    let mut saw_error = false;
    let mut core_block = None;

    for (kind, block) in blocks {
        match kind {
            RUN_CORE => {
                if saw_core {
                    return Err(HistoryError::Corrupt("duplicate RUN_CORE".to_string()));
                }
                saw_core = true;
                core_block = Some(block);
            }
            CHAIN => {
                if chain.is_some() {
                    return Err(HistoryError::Corrupt("duplicate CHAIN".to_string()));
                }
                chain = Some(decode_chain(block)?);
            }
            k if is_trigger_block(k) => {
                if trigger.is_some() {
                    return Err(HistoryError::Corrupt("duplicate trigger block".to_string()));
                }
                trigger = Some(decode_trigger(k, block)?);
            }
            k if is_action_block(k) => {
                actions.push(decode_action(k, block)?);
            }
            SELECTOR_RESULT => {
                if saw_selector {
                    return Err(HistoryError::Corrupt(
                        "duplicate SELECTOR_RESULT".to_string(),
                    ));
                }
                saw_selector = true;
                selector = Some(decode_selector(block)?);
            }
            NEXT_TASKS => {
                if saw_next {
                    return Err(HistoryError::Corrupt("duplicate NEXT_TASKS".to_string()));
                }
                saw_next = true;
                next_tasks = decode_next_tasks(block)?;
            }
            NEXT_SKIPPED => {
                if saw_skipped {
                    return Err(HistoryError::Corrupt("duplicate NEXT_SKIPPED".to_string()));
                }
                saw_skipped = true;
                skipped_next = decode_skipped_next(block)?;
            }
            ERROR => {
                if saw_error {
                    return Err(HistoryError::Corrupt("duplicate ERROR".to_string()));
                }
                saw_error = true;
                error = Some(decode_error(block)?);
            }
            _ => {}
        }
    }

    let mut summary = decode_core(
        task_id,
        core_block.ok_or_else(|| HistoryError::Corrupt("missing RUN_CORE".to_string()))?,
        trigger_kind,
    )?;
    summary.action_count = actions.len() as u32;
    summary.next_count = next_tasks.len() as u32;
    if let Some(trigger) = &mut trigger {
        set_trigger_id(trigger, &summary.trigger.id);
    }
    Ok(TaskRun {
        summary,
        trigger: trigger
            .ok_or_else(|| HistoryError::Corrupt("missing trigger block".to_string()))?,
        actions,
        selector,
        next_tasks,
        skipped_next,
        chain: chain.ok_or_else(|| HistoryError::Corrupt("missing CHAIN".to_string()))?,
        error,
    })
}

pub(crate) fn decode_summary_core(
    task_id: &str,
    core: &[u8],
    trigger_kind: u8,
) -> Result<RunSummary, HistoryError> {
    decode_core(task_id, core, trigger_kind)
}

fn decode_core(task_id: &str, body: &[u8], trigger_kind: u8) -> Result<RunSummary, HistoryError> {
    let mut reader = Reader::new(body);
    let id = reader.uuid()?;
    let trigger_id = reader.string()?;
    let time = reader.time()?;
    let started_at = reader.time()?;
    let flags = reader.u16()?;
    let delayed_until = if flags & FLAG_DELAYED != 0 {
        Some(reader.time()?)
    } else {
        None
    };
    let finished_at = reader.time()?;
    let outcome = outcome_from_code(reader.u8()?)?;
    let error = if flags & FLAG_ERROR != 0 {
        Some(reader.string()?)
    } else {
        None
    };
    Ok(RunSummary {
        id,
        task_id: task_id.to_string(),
        time,
        started_at,
        delayed_until,
        finished_at,
        trigger: TriggerRef {
            id: trigger_id,
            kind: trigger_type_from_kind(trigger_kind),
        },
        outcome,
        action_count: 0,
        next_count: 0,
        error,
    })
}

fn decode_chain(body: &[u8]) -> Result<RunChain, HistoryError> {
    let mut reader = Reader::new(body);
    Ok(RunChain {
        chain_id: reader.uuid()?,
        parent_run_id: reader.opt_uuid()?,
        depth: reader.u32()?,
    })
}

pub(crate) fn is_trigger_block(kind: u8) -> bool {
    matches!(
        kind,
        TRIGGER_MESSAGE
            | TRIGGER_SCHEDULE
            | TRIGGER_HTTP
            | TRIGGER_TASK
            | TRIGGER_MANUAL
            | TRIGGER_THING_PROPERTY
            | TRIGGER_THING_EVENT
    )
}

pub(crate) fn is_action_block(kind: u8) -> bool {
    matches!(
        kind,
        ACTION_COMMAND
            | ACTION_MESSAGE
            | ACTION_DELAY
            | ACTION_TASK_ENABLED
            | ACTION_THING_WRITE
            | ACTION_THING_INVOKE
    )
}

fn trigger_type_from_kind(kind: u8) -> TriggerType {
    match kind {
        TRIGGER_MESSAGE => TriggerType::Message,
        TRIGGER_SCHEDULE => TriggerType::Schedule,
        TRIGGER_HTTP => TriggerType::Http,
        TRIGGER_TASK => TriggerType::Task,
        TRIGGER_MANUAL => TriggerType::Manual,
        TRIGGER_THING_PROPERTY | TRIGGER_THING_EVENT => TriggerType::Thing,
        _ => TriggerType::Manual,
    }
}

fn set_trigger_id(trigger: &mut RunTrigger, id: &str) {
    match trigger {
        RunTrigger::Message(trigger) => trigger.id = id.to_string(),
        RunTrigger::Schedule(trigger) => trigger.id = id.to_string(),
        RunTrigger::Http(trigger) => trigger.id = id.to_string(),
        RunTrigger::Manual(trigger) => trigger.id = id.to_string(),
        RunTrigger::Task(trigger) => trigger.id = id.to_string(),
        RunTrigger::ThingProperty(trigger) => trigger.id = id.to_string(),
        RunTrigger::ThingEvent(trigger) => trigger.id = id.to_string(),
    }
}

fn decode_trigger(kind: u8, body: &[u8]) -> Result<RunTrigger, HistoryError> {
    let mut reader = Reader::new(body);
    match kind {
        TRIGGER_MESSAGE => {
            let message_id = reader.uuid()?;
            let time = reader.time()?;
            let service = reader.service_ref()?;
            let state = message_state_from_code(reader.u8()?)?;
            let payload = reader.opt_bytes()?.map(Base64Bytes::from);
            Ok(RunTrigger::Message(
                hodeco_contract::domain::MessageRunTrigger {
                    id: String::new(),
                    message_id,
                    time,
                    service,
                    state,
                    payload,
                },
            ))
        }
        TRIGGER_SCHEDULE => Ok(RunTrigger::Schedule(
            hodeco_contract::domain::ScheduleRunTrigger {
                id: String::new(),
                schedule_id: reader.string()?,
                occurrence_at: reader.time()?,
            },
        )),
        TRIGGER_HTTP => {
            let method = http_method_from_code(reader.u8()?)?;
            let path = reader.string()?;
            let flags = reader.u16()?;
            let query = if flags & 1 != 0 {
                Some(reader.string()?)
            } else {
                None
            };
            let remote = if flags & 2 != 0 {
                Some(reader.string()?)
            } else {
                None
            };
            let headers = serde_json::from_str(&reader.string()?).unwrap_or_default();
            let payload = if flags & 4 != 0 {
                let length = reader.u32()? as usize;
                Some(Base64Bytes::from(reader.bytes(length)?.to_vec()))
            } else {
                None
            };
            Ok(RunTrigger::Http(hodeco_contract::domain::HttpRunTrigger {
                id: String::new(),
                method,
                path,
                query,
                remote,
                headers,
                payload,
            }))
        }
        TRIGGER_MANUAL => {
            let metadata = serde_json::from_str(&reader.string()?).unwrap_or_default();
            let payload = reader.opt_bytes()?.map(Base64Bytes::from);
            Ok(RunTrigger::Manual(
                hodeco_contract::domain::ManualRunTrigger {
                    id: String::new(),
                    payload,
                    metadata,
                },
            ))
        }
        TRIGGER_TASK => Ok(RunTrigger::Task(hodeco_contract::domain::TaskRunTrigger {
            id: String::new(),
            rule: next_condition_from_code(reader.u8()?)?,
            payload: reader.opt_bytes()?.map(Base64Bytes::from),
        })),
        TRIGGER_THING_PROPERTY => {
            let thing = reader.string()?;
            let property = reader.string()?;
            let value: serde_json::Value =
                serde_json::from_str(&reader.string()?).unwrap_or(serde_json::Value::Null);
            let previous = reader
                .opt_string()?
                .and_then(|text| serde_json::from_str(&text).ok());
            let source_code = reader.u8()?;
            let source = hodeco_contract::domain::StateSource::from_code(source_code)
                .ok_or_else(|| HistoryError::Corrupt("invalid state source code".into()))?;
            let time = reader.time()?;
            let message_id = reader.opt_uuid()?;
            Ok(RunTrigger::ThingProperty(
                hodeco_contract::domain::ThingPropertyRunTrigger {
                    id: String::new(),
                    thing,
                    property,
                    value,
                    previous,
                    source,
                    time,
                    message_id,
                },
            ))
        }
        TRIGGER_THING_EVENT => {
            let thing = reader.string()?;
            let event = reader.string()?;
            let data: serde_json::Value =
                serde_json::from_str(&reader.string()?).unwrap_or(serde_json::Value::Null);
            let time = reader.time()?;
            let message_id = reader.uuid()?;
            Ok(RunTrigger::ThingEvent(
                hodeco_contract::domain::ThingEventRunTrigger {
                    id: String::new(),
                    thing,
                    event,
                    data,
                    time,
                    message_id,
                },
            ))
        }
        _ => Err(HistoryError::Corrupt(format!(
            "unknown trigger block {kind:#04x}"
        ))),
    }
}

fn decode_action(kind: u8, body: &[u8]) -> Result<RunAction, HistoryError> {
    let mut reader = Reader::new(body);
    let id = reader.string()?;
    let started_at = reader.time()?;
    let finished_at = reader.time()?;
    let status = action_status_from_code(reader.u8()?)?;
    let flags = reader.u16()?;
    match kind {
        ACTION_COMMAND => Ok(RunAction {
            id,
            started_at,
            finished_at,
            status,
            command: Some(RunCommandAction {
                command_id: reader.string()?,
                executable: reader.string()?,
                args: reader.strings()?,
                exit_code: if flags & FLAG_EXIT_CODE != 0 {
                    Some(reader.i32()?)
                } else {
                    None
                },
                stdout: if flags & FLAG_STDOUT != 0 {
                    let length = reader.u32()? as usize;
                    Some(Base64Bytes::from(reader.bytes(length)?.to_vec()))
                } else {
                    None
                },
                output_truncated: flags & FLAG_OUTPUT_TRUNCATED != 0,
            }),
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: if flags & FLAG_ERROR != 0 {
                Some(reader.string()?)
            } else {
                None
            },
        }),
        ACTION_MESSAGE => Ok(RunAction {
            id,
            started_at,
            finished_at,
            status,
            command: None,
            message: Some(RunMessageAction {
                service: reader.service_ref()?,
                payload: {
                    let length = reader.u32()? as usize;
                    Base64Bytes::from(reader.bytes(length)?.to_vec())
                },
                message_id: if flags & FLAG_MESSAGE_ID != 0 {
                    Some(reader.uuid()?)
                } else {
                    None
                },
                ttl: if flags & FLAG_TTL != 0 {
                    Some(hodeco_contract::utils::HumanDuration::from_std(
                        std::time::Duration::from_nanos(reader.u64()?),
                    ))
                } else {
                    None
                },
            }),
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: if flags & FLAG_ERROR != 0 {
                Some(reader.string()?)
            } else {
                None
            },
        }),
        ACTION_DELAY => Ok(RunAction {
            id,
            started_at,
            finished_at,
            status,
            command: None,
            message: None,
            delay: Some(RunDelayAction {
                duration: hodeco_contract::utils::HumanDuration::from_std(
                    std::time::Duration::from_nanos(reader.u64()?),
                ),
                jitter: if flags & FLAG_JITTER != 0 {
                    Some(hodeco_contract::utils::HumanDuration::from_std(
                        std::time::Duration::from_nanos(reader.u64()?),
                    ))
                } else {
                    None
                },
            }),
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: if flags & FLAG_ERROR != 0 {
                Some(reader.string()?)
            } else {
                None
            },
        }),
        ACTION_TASK_ENABLED => Ok(RunAction {
            id,
            started_at,
            finished_at,
            status,
            command: None,
            message: None,
            delay: None,
            task_enabled: Some(RunTaskEnabledAction {
                task_id: reader.string()?,
                enabled: flags & FLAG_ENABLED != 0,
                changed: flags & FLAG_CHANGED != 0,
            }),
            thing_write: None,
            thing_invoke: None,
            error: if flags & FLAG_ERROR != 0 {
                Some(reader.string()?)
            } else {
                None
            },
        }),
        ACTION_THING_WRITE => {
            let write_count = reader.u32()? as usize;
            let batch_count = reader.u32()? as usize;
            let mut batches = Vec::with_capacity(batch_count);
            for _ in 0..batch_count {
                let network = reader.string()?;
                let protocol = reader.u16()?;
                let mode = reader.u8()?;
                let count = reader.u32()?;
                let message_id = reader.uuid()?;
                let time = reader.time()?;
                let state_code = reader.u8()?;
                let state = message_state_from_code(state_code)?;
                batches.push(hodeco_contract::domain::RunThingWriteBatch {
                    network,
                    protocol,
                    mode,
                    count,
                    message_id,
                    time,
                    state,
                });
            }
            let mut writes = Vec::with_capacity(write_count);
            for _ in 0..write_count {
                let thing = reader.string()?;
                let property = reader.string()?;
                let value: serde_json::Value =
                    serde_json::from_str(&reader.string()?).unwrap_or(serde_json::Value::Null);
                let wflags = reader.u8()?;
                let batch = if wflags & 1 != 0 {
                    Some(reader.u8()? as usize)
                } else {
                    None
                };
                let (error_code, error) = if wflags & 2 != 0 {
                    let code = reader.u16()?;
                    let message = reader.string()?;
                    (Some(code), Some(message))
                } else {
                    (None, None)
                };
                let message_id = batch.and_then(|index| batches.get(index).map(|b| b.message_id));
                writes.push(hodeco_contract::domain::RunThingWrite {
                    thing,
                    property,
                    value,
                    batch,
                    message_id,
                    error_code,
                    error,
                });
            }
            Ok(RunAction {
                id,
                started_at,
                finished_at,
                status,
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: Some(hodeco_contract::domain::RunThingWriteAction { writes, batches }),
                thing_invoke: None,
                error: if flags & FLAG_ERROR != 0 {
                    Some(reader.string()?)
                } else {
                    None
                },
            })
        }
        ACTION_THING_INVOKE => {
            let thing = reader.string()?;
            let action = reader.string()?;
            let input = reader
                .opt_string()?
                .and_then(|text| serde_json::from_str(&text).ok());
            let message_id = reader.opt_uuid()?;
            let has_error = reader.u8()? != 0;
            let (error_code, invoke_error) = if has_error {
                (Some(reader.u16()?), Some(reader.string()?))
            } else {
                (None, None)
            };
            Ok(RunAction {
                id,
                started_at,
                finished_at,
                status,
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: None,
                thing_invoke: Some(hodeco_contract::domain::RunThingInvokeAction {
                    thing,
                    action,
                    input,
                    message_id,
                    error_code,
                    error: invoke_error,
                }),
                error: if flags & FLAG_ERROR != 0 {
                    Some(reader.string()?)
                } else {
                    None
                },
            })
        }
        _ => Err(HistoryError::Corrupt(
            "unknown action block kind".to_string(),
        )),
    }
}

fn decode_selector(body: &[u8]) -> Result<SelectorResult, HistoryError> {
    let mut reader = Reader::new(body);
    let flags = reader.u16()?;
    Ok(SelectorResult {
        command_id: reader.string()?,
        executable: reader.string()?,
        args: reader.strings()?,
        exit_code: if flags & FLAG_EXIT_CODE != 0 {
            Some(reader.i32()?)
        } else {
            None
        },
        outcome: selector_outcome_from_code(reader.u8()?)?,
        error: reader.opt_string()?,
    })
}

fn decode_next_tasks(body: &[u8]) -> Result<Vec<NextTaskRecord>, HistoryError> {
    let mut reader = Reader::new(body);
    let count = reader.u16()? as usize;
    let mut next = Vec::with_capacity(count);
    for _ in 0..count {
        next.push(NextTaskRecord {
            task_id: reader.string()?,
            run_id: reader.uuid()?,
            rule: next_condition_from_code(reader.u8()?)?,
            selector_exit_code: reader.opt_u8()?,
        });
    }
    Ok(next)
}

fn decode_skipped_next(body: &[u8]) -> Result<Vec<NextSkipRecord>, HistoryError> {
    let mut reader = Reader::new(body);
    let count = reader.u32()? as usize;
    let mut skipped = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        skipped.push(NextSkipRecord {
            task_id: reader.string()?,
            rule: next_condition_from_code(reader.u8()?)?,
            selector_exit_code: reader.opt_u8()?,
            reason: next_skip_reason_from_code(reader.u8()?)?,
        });
    }
    Ok(skipped)
}

fn decode_error(body: &[u8]) -> Result<RunError, HistoryError> {
    let mut reader = Reader::new(body);
    Ok(RunError {
        stage: run_stage_from_code(reader.u8()?)?,
        message: reader.string()?,
    })
}

#[derive(Default)]
struct Writer {
    data: Vec<u8>,
}

impl Writer {
    fn finish(self) -> Vec<u8> {
        self.data
    }

    fn raw(&mut self, value: &[u8]) {
        self.data.extend_from_slice(value);
    }

    fn u8(&mut self, value: u8) {
        self.data.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn string(&mut self, value: &str) {
        let bytes = value.as_bytes();
        let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX) as usize;
        self.u32(length as u32);
        self.raw(&bytes[..length]);
    }

    fn strings(&mut self, values: &[String]) {
        self.u16(u16::try_from(values.len()).unwrap_or(u16::MAX));
        for value in values {
            self.string(value);
        }
    }

    fn bytes(&mut self, value: &[u8]) {
        self.u32(u32::try_from(value.len()).unwrap_or(u32::MAX));
        self.raw(value);
    }

    fn opt_bytes(&mut self, value: Option<&[u8]>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.bytes(value);
            }
            None => self.u8(0),
        }
    }

    fn opt_string(&mut self, value: Option<&str>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.string(value);
            }
            None => self.u8(0),
        }
    }

    fn uuid(&mut self, value: Uuid) {
        self.raw(value.as_bytes());
    }

    fn opt_uuid(&mut self, value: Option<Uuid>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.uuid(value);
            }
            None => self.u8(0),
        }
    }

    fn opt_u8(&mut self, value: Option<u8>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.u8(value);
            }
            None => self.u8(0),
        }
    }

    fn time(&mut self, value: DateTime<Utc>) {
        let nanos = value.timestamp_nanos_opt().unwrap_or(0);
        self.data.extend_from_slice(&nanos.to_le_bytes());
    }

    fn service_key(
        &mut self,
        value: &hodeco_contract::domain::ServiceRef,
    ) -> Result<(), HistoryError> {
        match value {
            hodeco_contract::domain::ServiceRef::Key {
                protocol,
                transport,
                entry,
            } => {
                self.u16(*protocol);
                self.u16(*transport);
                self.string(entry);
                Ok(())
            }
            // API definitions may still contain an alias when the referenced
            // service disappeared between validation and execution. Writing a
            // numeric zero key would silently corrupt the record.
            hodeco_contract::domain::ServiceRef::Alias { alias } => Err(HistoryError::Corrupt(
                format!("task history cannot store alias service '{alias}'"),
            )),
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn finished(&self) -> bool {
        self.offset >= self.data.len()
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], HistoryError> {
        let end = self
            .offset
            .checked_add(length)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| HistoryError::Corrupt("block is truncated".to_string()))?;
        let value = &self.data[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8, HistoryError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, HistoryError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, HistoryError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, HistoryError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32, HistoryError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], HistoryError> {
        self.take(length)
    }

    fn string(&mut self) -> Result<String, HistoryError> {
        let length = self.u32()? as usize;
        String::from_utf8(self.take(length)?.to_vec())
            .map_err(|_| HistoryError::Corrupt("a string is not valid UTF-8".to_string()))
    }

    fn strings(&mut self) -> Result<Vec<String>, HistoryError> {
        let count = self.u16()? as usize;
        let mut values = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            values.push(self.string()?);
        }
        Ok(values)
    }

    fn opt_bytes(&mut self) -> Result<Option<Vec<u8>>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        let length = self.u32()? as usize;
        Ok(Some(self.take(length)?.to_vec()))
    }

    fn opt_string(&mut self) -> Result<Option<String>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.string()?))
    }

    fn uuid(&mut self) -> Result<Uuid, HistoryError> {
        Ok(Uuid::from_bytes(self.take(16)?.try_into().unwrap()))
    }

    fn opt_uuid(&mut self) -> Result<Option<Uuid>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.uuid()?))
    }

    fn opt_u8(&mut self) -> Result<Option<u8>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.u8()?))
    }

    fn time(&mut self) -> Result<DateTime<Utc>, HistoryError> {
        let nanos = i64::from_le_bytes(self.take(8)?.try_into().unwrap());
        crate::history::wire::timestamp(nanos)
            .ok_or_else(|| HistoryError::Corrupt("timestamp is out of range".to_string()))
    }

    fn service_key(&mut self) -> Result<hodeco_contract::domain::ServiceKey, HistoryError> {
        let protocol: ProtocolId = self.u16()?;
        let transport: TransportId = self.u16()?;
        let entry = self.string()?;
        Ok(hodeco_contract::domain::ServiceKey {
            protocol,
            transport,
            entry,
        })
    }

    /// Decodes a service reference. Records written before canonical run
    /// services used a zero protocol/transport marker for alias references, so
    /// they still resolve to the alias form instead of an invalid key.
    fn service_ref(&mut self) -> Result<hodeco_contract::domain::ServiceRef, HistoryError> {
        let key = self.service_key()?;
        if key.protocol == 0 && key.transport == 0 {
            Ok(hodeco_contract::domain::ServiceRef::Alias { alias: key.entry })
        } else {
            Ok(key.into())
        }
    }
}

fn outcome_from_code(value: u8) -> Result<RunOutcome, HistoryError> {
    RunOutcome::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown outcome {value}")))
}

fn action_status_from_code(value: u8) -> Result<ActionOutcome, HistoryError> {
    ActionOutcome::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown action status {value}")))
}

fn next_condition_from_code(value: u8) -> Result<NextConditionCode, HistoryError> {
    NextConditionCode::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown next condition {value}")))
}

fn next_skip_reason_from_code(value: u8) -> Result<NextSkipReason, HistoryError> {
    NextSkipReason::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown next skip reason {value}")))
}

fn selector_outcome_from_code(value: u8) -> Result<SelectorOutcome, HistoryError> {
    SelectorOutcome::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown selector outcome {value}")))
}

fn run_stage_from_code(value: u8) -> Result<RunStage, HistoryError> {
    RunStage::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown run stage {value}")))
}

fn message_state_from_code(value: u8) -> Result<MessageState, HistoryError> {
    MessageState::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown message state {value}")))
}

fn http_method_from_code(value: u8) -> Result<HttpMethodCode, HistoryError> {
    HttpMethodCode::try_from(value)
        .map_err(|_| HistoryError::Corrupt(format!("unknown HTTP method {value}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::domain::ServiceRef;

    #[test]
    fn service_refs_round_trip_numeric_keys() {
        let key = ServiceRef::Key {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "COM4".to_string(),
        };
        let mut writer = Writer::default();
        writer.service_key(&key).expect("key encodes");
        let encoded = writer.finish();
        let mut reader = Reader::new(&encoded);
        assert_eq!(reader.service_ref().unwrap(), key);
    }

    #[test]
    fn legacy_alias_markers_decode_as_aliases() {
        let mut writer = Writer::default();
        writer.u16(0);
        writer.u16(0);
        writer.string("ZW");
        let encoded = writer.finish();
        let mut reader = Reader::new(&encoded);
        assert_eq!(
            reader.service_ref().unwrap(),
            ServiceRef::Alias {
                alias: "ZW".to_string()
            }
        );
    }

    #[test]
    fn thing_triggers_and_actions_round_trip() {
        let id = Uuid::new_v4();
        let now = Utc::now();
        let trigger = RunTrigger::ThingEvent(hodeco_contract::domain::ThingEventRunTrigger {
            id: "scene".into(),
            thing: "dimmer".into(),
            event: "scene".into(),
            data: serde_json::json!({"scene": 1, "key": "pressed"}),
            time: now,
            message_id: Uuid::new_v4(),
        });
        let batch_id = Uuid::new_v4();
        let actions = vec![
            RunAction {
                id: "write".into(),
                started_at: now,
                finished_at: now,
                status: ActionOutcome::Succeeded,
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: Some(hodeco_contract::domain::RunThingWriteAction {
                    writes: vec![hodeco_contract::domain::RunThingWrite {
                        thing: "dimmer".into(),
                        property: "level".into(),
                        value: serde_json::json!(10),
                        batch: Some(0),
                        message_id: Some(batch_id),
                        error_code: None,
                        error: None,
                    }],
                    batches: vec![hodeco_contract::domain::RunThingWriteBatch {
                        network: "ZW".into(),
                        protocol: 1,
                        mode: 0,
                        count: 1,
                        message_id: batch_id,
                        time: now,
                        state: MessageState::OutgoingPending,
                    }],
                }),
                thing_invoke: None,
                error: None,
            },
            RunAction {
                id: "invoke".into(),
                started_at: now,
                finished_at: now,
                status: ActionOutcome::Failed,
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: None,
                thing_invoke: Some(hodeco_contract::domain::RunThingInvokeAction {
                    thing: "dimmer".into(),
                    action: "toggle".into(),
                    input: None,
                    message_id: None,
                    error_code: Some(39),
                    error: Some("thing unavailable".into()),
                }),
                error: Some("thing unavailable".into()),
            },
        ];
        let run = TaskRun {
            summary: RunSummary {
                id,
                task_id: "task".into(),
                time: now,
                started_at: now,
                delayed_until: None,
                finished_at: now,
                trigger: TriggerRef {
                    id: "scene".into(),
                    kind: TriggerType::Thing,
                },
                outcome: RunOutcome::Failed,
                action_count: 2,
                next_count: 0,
                error: Some("thing unavailable".into()),
            },
            trigger,
            actions,
            selector: None,
            next_tasks: Vec::new(),
            skipped_next: Vec::new(),
            chain: RunChain {
                chain_id: Uuid::new_v4(),
                parent_run_id: None,
                depth: 0,
            },
            error: None,
        };
        let encoded = encode_run(&run).expect("encode thing run");
        let decoded = decode_run("task", &encoded).expect("decode thing run");
        assert_eq!(decoded.trigger, run.trigger);
        assert_eq!(decoded.actions, run.actions);
        assert_eq!(decoded.summary.trigger.kind, TriggerType::Thing);
    }

    #[test]
    fn rejects_encoding_an_unresolved_alias() {
        let mut writer = Writer::default();
        assert!(
            writer
                .service_key(&ServiceRef::Alias {
                    alias: "ZW".to_string()
                })
                .is_err()
        );
    }
}
