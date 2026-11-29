//! Compact codec for task run records. File management lives in `history`.

use crate::history::HistoryError;
use chrono::{DateTime, TimeZone, Utc};
use hodeco_contract::domain::{
    ActionOutcome, HttpMethod, MessageState, NextCondition, NextSkipReason, NextSkipRecord,
    NextTaskRecord, RunAction, RunChain, RunCommandAction, RunDelayAction, RunError,
    RunMessageAction, RunOutcome, RunStage, RunSummary, RunTaskEnabledAction, RunTrigger,
    SelectorOutcome, SelectorResult, ServiceRef, TaskRun, TriggerRef, TriggerType,
};
use hodeco_contract::utils::Base64Bytes;
use uuid::Uuid;

pub(crate) const RUN_CORE: u16 = 0x0001;
const CHAIN: u16 = 0x0002;
const TRIGGER_MESSAGE: u16 = 0x0010;
const TRIGGER_SCHEDULE: u16 = 0x0011;
const TRIGGER_HTTP: u16 = 0x0012;
const TRIGGER_TASK: u16 = 0x0014;
const TRIGGER_MANUAL: u16 = 0x0015;
const ACTION_COMMAND: u16 = 0x0030;
const ACTION_MESSAGE: u16 = 0x0031;
const ACTION_DELAY: u16 = 0x0032;
const ACTION_TASK_ENABLED: u16 = 0x0033;
const SELECTOR_RESULT: u16 = 0x0040;
const NEXT_TASKS: u16 = 0x0041;
const NEXT_SKIPPED: u16 = 0x0042;
const ERROR: u16 = 0x0050;

pub(crate) fn encode_run(run: &TaskRun) -> Result<Vec<u8>, HistoryError> {
    let mut blocks: Vec<(u16, Vec<u8>)> = Vec::new();

    let mut core = Writer::default();
    core.uuid(run.summary.id);
    core.string(&run.summary.task_id);
    core.time(run.summary.time);
    core.time(run.summary.started_at);
    core.time(run.summary.finished_at);
    core.string(&run.summary.trigger.id);
    core.u8(trigger_type_code(run.summary.trigger.kind));
    core.u8(outcome_code(run.summary.outcome));
    core.u16(
        u16::try_from(run.summary.action_count)
            .map_err(|_| HistoryError::Corrupt("too many actions".to_string()))?,
    );
    core.u16(
        u16::try_from(run.summary.next_count)
            .map_err(|_| HistoryError::Corrupt("too many next tasks".to_string()))?,
    );
    core.opt_string(run.summary.error.as_deref());
    core.opt_time(run.summary.delayed_until);
    blocks.push((RUN_CORE, core.finish()));

    let mut chain = Writer::default();
    chain.uuid(run.chain.chain_id);
    chain.opt_uuid(run.chain.parent_run_id);
    chain.u32(run.chain.depth);
    blocks.push((CHAIN, chain.finish()));

    match &run.trigger {
        RunTrigger::Message(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.id);
            block.uuid(trigger.message_id);
            block.time(trigger.time);
            block.service_ref(&trigger.service);
            block.string(&trigger.protocol);
            block.string(&trigger.transport);
            block.string(&trigger.entry);
            block.u8(message_state_code(trigger.state));
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_MESSAGE, block.finish()));
        }
        RunTrigger::Schedule(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.id);
            block.string(&trigger.schedule_id);
            block.time(trigger.occurrence_at);
            blocks.push((TRIGGER_SCHEDULE, block.finish()));
        }
        RunTrigger::Http(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.id);
            block.u8(http_method_code(trigger.method));
            block.string(&trigger.path);
            block.opt_string(trigger.query.as_deref());
            block.opt_string(trigger.remote.as_deref());
            block.string(&serde_json::to_string(&trigger.headers).unwrap_or_else(|_| "{}".into()));
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_HTTP, block.finish()));
        }
        RunTrigger::Manual(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.id);
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            block.string(&serde_json::to_string(&trigger.metadata).unwrap_or_else(|_| "{}".into()));
            blocks.push((TRIGGER_MANUAL, block.finish()));
        }
        RunTrigger::Task(trigger) => {
            let mut block = Writer::default();
            block.string(&trigger.id);
            block.uuid(trigger.parent_run_id);
            block.uuid(trigger.chain_id);
            block.u32(trigger.depth);
            block.u8(next_condition_code(trigger.rule));
            block.opt_bytes(trigger.payload.as_ref().map(Base64Bytes::as_slice));
            blocks.push((TRIGGER_TASK, block.finish()));
        }
    }

    for action in &run.actions {
        let mut block = Writer::default();
        block.string(&action.id);
        block.time(action.started_at);
        block.time(action.finished_at);
        block.u8(action_status_code(action.status));
        match (
            &action.command,
            &action.message,
            &action.delay,
            &action.task_enabled,
        ) {
            (Some(command), None, None, None) => {
                block.u8(0);
                block.string(&command.command_id);
                block.string(&command.executable);
                block.strings(&command.args);
                block.opt_i32(command.exit_code);
                block.opt_bytes(command.stdout.as_ref().map(Base64Bytes::as_slice));
                // Retained as an empty legacy field so existing records
                // keep the same block layout. New runs never capture stderr.
                block.opt_bytes(None);
                block.u8(u8::from(command.output_truncated));
                block.opt_string(action.error.as_deref());
                blocks.push((ACTION_COMMAND, block.finish()));
            }
            (None, Some(message), None, None) => {
                block.u8(1);
                block.service_ref(&message.service);
                block.bytes(message.payload.as_slice());
                block.opt_uuid(message.message_id);
                block.opt_u64(message.ttl.map(|ttl| ttl.as_std().as_secs()));
                block.opt_string(action.error.as_deref());
                blocks.push((ACTION_MESSAGE, block.finish()));
            }
            (None, None, Some(delay), None) => {
                block.u8(2);
                block.u64(
                    u64::try_from(delay.duration.as_std().as_nanos())
                        .map_err(|_| HistoryError::Corrupt("delay is too large".to_string()))?,
                );
                block.opt_u64(delay.jitter.map(|jitter| jitter.as_std().as_nanos() as u64));
                block.opt_string(action.error.as_deref());
                blocks.push((ACTION_DELAY, block.finish()));
            }
            (None, None, None, Some(task)) => {
                block.u8(3);
                block.string(&task.task_id);
                block.u8(u8::from(task.enabled));
                block.u8(u8::from(task.changed));
                block.opt_string(action.error.as_deref());
                blocks.push((ACTION_TASK_ENABLED, block.finish()));
            }
            _ => {
                return Err(HistoryError::Corrupt(
                    "an action has no result kind".to_string(),
                ));
            }
        }
    }

    if let Some(selector) = &run.selector {
        let mut block = Writer::default();
        block.string(&selector.command_id);
        block.string(&selector.executable);
        block.strings(&selector.args);
        block.opt_i32(selector.exit_code);
        block.u8(selector_outcome_code(selector.outcome));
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
            block.u8(next_condition_code(next.rule));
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
            block.u8(next_condition_code(skipped.rule));
            block.opt_u8(skipped.selector_exit_code);
            block.u8(next_skip_reason_code(skipped.reason));
        }
        blocks.push((NEXT_SKIPPED, block.finish()));
    }

    if let Some(error) = &run.error {
        let mut block = Writer::default();
        block.u8(run_stage_code(error.stage));
        block.string(&error.message);
        blocks.push((ERROR, block.finish()));
    }

    let mut body = Writer::default();
    body.u16(
        u16::try_from(blocks.len())
            .map_err(|_| HistoryError::Corrupt("too many blocks".to_string()))?,
    );
    for (kind, block) in blocks {
        body.u16(kind);
        body.u32(
            u32::try_from(block.len())
                .map_err(|_| HistoryError::Corrupt("block is too large".to_string()))?,
        );
        body.raw(&block);
    }
    Ok(body.finish())
}

/// Decodes only the `RUN_CORE` block, skipping action and trigger bodies.
pub(crate) fn decode_summary(body: &[u8]) -> Result<RunSummary, HistoryError> {
    let blocks = u16::from_le_bytes(
        body.get(0..2)
            .ok_or_else(|| HistoryError::Corrupt("run block list is truncated".to_string()))?
            .try_into()
            .unwrap(),
    ) as usize;
    let mut offset = 2_usize;
    for _ in 0..blocks {
        let kind = u16::from_le_bytes(
            body.get(offset..offset + 2)
                .ok_or_else(|| HistoryError::Corrupt("run block header is truncated".to_string()))?
                .try_into()
                .unwrap(),
        );
        let length = u32::from_le_bytes(
            body.get(offset + 2..offset + 6)
                .ok_or_else(|| HistoryError::Corrupt("run block header is truncated".to_string()))?
                .try_into()
                .unwrap(),
        ) as usize;
        let start = offset + 6;
        let end = start
            .checked_add(length)
            .ok_or_else(|| HistoryError::Corrupt("run block length overflows".to_string()))?;
        let block = body
            .get(start..end)
            .ok_or_else(|| HistoryError::Corrupt("run block is truncated".to_string()))?;
        if kind == RUN_CORE {
            return decode_core(block);
        }
        offset = end;
    }
    Err(HistoryError::Corrupt("missing RUN_CORE".to_string()))
}

pub(crate) fn decode_run(body: &[u8]) -> Result<TaskRun, HistoryError> {
    let mut reader = Reader::new(body);
    let block_count = reader.u16()? as usize;
    let mut blocks = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        let kind = reader.u16()?;
        let length = reader.u32()? as usize;
        blocks.push((kind, reader.bytes(length)?.to_vec()));
    }
    if !reader.finished() {
        return Err(HistoryError::Corrupt(
            "unexpected data after the block list".to_string(),
        ));
    }

    let mut summary = None;
    let mut chain = None;
    let mut trigger = None;
    let mut actions = Vec::new();
    let mut selector = None;
    let mut next_tasks = Vec::new();
    let mut skipped_next = Vec::new();
    let mut error = None;
    let mut saw_selector = false;
    let mut saw_next = false;
    let mut saw_skipped = false;
    let mut saw_error = false;

    for (kind, block) in blocks {
        match kind {
            RUN_CORE => {
                if summary.is_some() {
                    return Err(HistoryError::Corrupt("duplicate RUN_CORE".to_string()));
                }
                summary = Some(decode_core(&block)?);
            }
            CHAIN => {
                if chain.is_some() {
                    return Err(HistoryError::Corrupt("duplicate CHAIN".to_string()));
                }
                chain = Some(decode_chain(&block)?);
            }
            TRIGGER_MESSAGE | TRIGGER_SCHEDULE | TRIGGER_HTTP | TRIGGER_TASK | TRIGGER_MANUAL => {
                if trigger.is_some() {
                    return Err(HistoryError::Corrupt("duplicate trigger block".to_string()));
                }
                trigger = Some(decode_trigger(kind, &block)?);
            }
            ACTION_COMMAND | ACTION_MESSAGE | ACTION_DELAY | ACTION_TASK_ENABLED => {
                actions.push(decode_action(kind, &block)?);
            }
            SELECTOR_RESULT => {
                if saw_selector {
                    return Err(HistoryError::Corrupt(
                        "duplicate SELECTOR_RESULT".to_string(),
                    ));
                }
                saw_selector = true;
                selector = Some(decode_selector(&block)?);
            }
            NEXT_TASKS => {
                if saw_next {
                    return Err(HistoryError::Corrupt("duplicate NEXT_TASKS".to_string()));
                }
                saw_next = true;
                next_tasks = decode_next_tasks(&block)?;
            }
            NEXT_SKIPPED => {
                if saw_skipped {
                    return Err(HistoryError::Corrupt("duplicate NEXT_SKIPPED".to_string()));
                }
                saw_skipped = true;
                skipped_next = decode_skipped_next(&block)?;
            }
            ERROR => {
                if saw_error {
                    return Err(HistoryError::Corrupt("duplicate ERROR".to_string()));
                }
                saw_error = true;
                error = Some(decode_error(&block)?);
            }
            _ => {}
        }
    }

    Ok(TaskRun {
        summary: summary.ok_or_else(|| HistoryError::Corrupt("missing RUN_CORE".to_string()))?,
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

pub(crate) fn decode_core(body: &[u8]) -> Result<RunSummary, HistoryError> {
    let mut reader = Reader::new(body);
    Ok(RunSummary {
        id: reader.uuid()?,
        task_id: reader.string()?,
        time: reader.time()?,
        started_at: reader.time()?,
        finished_at: reader.time()?,
        trigger: TriggerRef {
            id: reader.string()?,
            kind: trigger_type_from_code(reader.u8()?)?,
        },
        outcome: outcome_from_code(reader.u8()?)?,
        action_count: reader.u16()? as u32,
        next_count: reader.u16()? as u32,
        error: reader.opt_string()?,
        delayed_until: reader.opt_time_tail()?,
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

fn decode_trigger(kind: u16, body: &[u8]) -> Result<RunTrigger, HistoryError> {
    let mut reader = Reader::new(body);
    match kind {
        TRIGGER_MESSAGE => {
            let id = reader.string()?;
            let message_id = reader.uuid()?;
            let time = reader.time()?;
            let service = reader.service_ref()?;
            let protocol = reader.string()?;
            let transport = reader.string()?;
            let entry = reader.string()?;
            let state = message_state_from_code(reader.u8()?)?;
            let payload = reader.opt_bytes()?.map(Base64Bytes::from);
            Ok(RunTrigger::Message(
                hodeco_contract::domain::MessageRunTrigger {
                    id,
                    message_id,
                    time,
                    service,
                    protocol,
                    transport,
                    entry,
                    state,
                    payload,
                },
            ))
        }
        TRIGGER_SCHEDULE => Ok(RunTrigger::Schedule(
            hodeco_contract::domain::ScheduleRunTrigger {
                id: reader.string()?,
                schedule_id: reader.string()?,
                occurrence_at: reader.time()?,
            },
        )),
        TRIGGER_HTTP => Ok(RunTrigger::Http(hodeco_contract::domain::HttpRunTrigger {
            id: reader.string()?,
            method: http_method_from_code(reader.u8()?)?,
            path: reader.string()?,
            query: reader.opt_string()?,
            remote: reader.opt_string()?,
            headers: serde_json::from_str(&reader.string()?).unwrap_or_default(),
            payload: reader.opt_bytes()?.map(Base64Bytes::from),
        })),
        TRIGGER_MANUAL => Ok(RunTrigger::Manual(
            hodeco_contract::domain::ManualRunTrigger {
                id: reader.string()?,
                payload: reader.opt_bytes()?.map(Base64Bytes::from),
                metadata: serde_json::from_str(&reader.string()?).unwrap_or_default(),
            },
        )),
        TRIGGER_TASK => Ok(RunTrigger::Task(hodeco_contract::domain::TaskRunTrigger {
            id: reader.string()?,
            parent_run_id: reader.uuid()?,
            chain_id: reader.uuid()?,
            depth: reader.u32()?,
            rule: next_condition_from_code(reader.u8()?)?,
            payload: reader.opt_bytes()?.map(Base64Bytes::from),
        })),
        _ => Err(HistoryError::Corrupt(format!(
            "unknown trigger block {kind:#06x}"
        ))),
    }
}

fn decode_action(kind: u16, body: &[u8]) -> Result<RunAction, HistoryError> {
    let mut reader = Reader::new(body);
    let id = reader.string()?;
    let started_at = reader.time()?;
    let finished_at = reader.time()?;
    let status = action_status_from_code(reader.u8()?)?;
    let action_kind = reader.u8()?;
    match (kind, action_kind) {
        (ACTION_COMMAND, 0) => {
            let command_id = reader.string()?;
            let executable = reader.string()?;
            let args = reader.strings()?;
            let exit_code = reader.opt_i32()?;
            let stdout = reader.opt_bytes()?.map(Base64Bytes::from);
            let _legacy_stderr = reader.opt_bytes()?;
            let output_truncated = reader.u8()? != 0;
            Ok(RunAction {
                id,
                started_at,
                finished_at,
                status,
                command: Some(RunCommandAction {
                    command_id,
                    executable,
                    args,
                    exit_code,
                    stdout,
                    output_truncated,
                }),
                message: None,
                delay: None,
                task_enabled: None,
                error: reader.opt_string()?,
            })
        }
        (ACTION_MESSAGE, 1) => Ok(RunAction {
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
                message_id: reader.opt_uuid()?,
                ttl: reader.opt_u64()?.map(|seconds| {
                    hodeco_contract::utils::HumanDuration::from_std(std::time::Duration::from_secs(
                        seconds,
                    ))
                }),
            }),
            delay: None,
            task_enabled: None,
            error: reader.opt_string()?,
        }),
        (ACTION_DELAY, 2) => {
            let nanos = reader.u64()?;
            let jitter = reader.opt_u64()?.map(|nanos| {
                hodeco_contract::utils::HumanDuration::from_std(std::time::Duration::from_nanos(
                    nanos,
                ))
            });
            Ok(RunAction {
                id,
                started_at,
                finished_at,
                status,
                command: None,
                message: None,
                delay: Some(RunDelayAction {
                    duration: hodeco_contract::utils::HumanDuration::from_std(
                        std::time::Duration::from_nanos(nanos),
                    ),
                    jitter,
                }),
                task_enabled: None,
                error: reader.opt_string()?,
            })
        }
        (ACTION_TASK_ENABLED, 3) => Ok(RunAction {
            id,
            started_at,
            finished_at,
            status,
            command: None,
            message: None,
            delay: None,
            task_enabled: Some(RunTaskEnabledAction {
                task_id: reader.string()?,
                enabled: reader.u8()? != 0,
                changed: reader.u8()? != 0,
            }),
            error: reader.opt_string()?,
        }),
        _ => Err(HistoryError::Corrupt(
            "action block kind mismatch".to_string(),
        )),
    }
}

fn decode_selector(body: &[u8]) -> Result<SelectorResult, HistoryError> {
    let mut reader = Reader::new(body);
    Ok(SelectorResult {
        command_id: reader.string()?,
        executable: reader.string()?,
        args: reader.strings()?,
        exit_code: reader.opt_i32()?,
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

    fn opt_u64(&mut self, value: Option<u64>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.u64(value);
            }
            None => self.u8(0),
        }
    }

    fn opt_i32(&mut self, value: Option<i32>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.i32(value);
            }
            None => self.u8(0),
        }
    }

    fn time(&mut self, value: DateTime<Utc>) {
        let nanos = value.timestamp_nanos_opt().unwrap_or(0);
        self.data.extend_from_slice(&nanos.to_le_bytes());
    }

    fn opt_time(&mut self, value: Option<DateTime<Utc>>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.time(value);
            }
            None => self.u8(0),
        }
    }

    fn service_ref(&mut self, value: &ServiceRef) {
        match value {
            ServiceRef::Alias { alias } => {
                self.u8(0);
                self.string(alias);
            }
            ServiceRef::Key {
                protocol,
                transport,
                entry,
            } => {
                self.u8(1);
                self.string(protocol);
                self.string(transport);
                self.string(entry);
            }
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
        if self.offset + length > self.data.len() {
            return Err(HistoryError::Corrupt("block is truncated".to_string()));
        }
        let value = &self.data[self.offset..self.offset + length];
        self.offset += length;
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

    fn opt_u64(&mut self) -> Result<Option<u64>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.u64()?))
    }

    fn opt_i32(&mut self) -> Result<Option<i32>, HistoryError> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.i32()?))
    }

    fn time(&mut self) -> Result<DateTime<Utc>, HistoryError> {
        let nanos = i64::from_le_bytes(self.take(8)?.try_into().unwrap());
        let seconds = nanos.div_euclid(1_000_000_000);
        let sub = nanos.rem_euclid(1_000_000_000) as u32;
        Utc.timestamp_opt(seconds, sub)
            .single()
            .ok_or_else(|| HistoryError::Corrupt("timestamp is out of range".to_string()))
    }

    /// Reads the optional delay timestamp appended to new RUN_CORE blocks.
    /// Earlier records end before it.
    fn opt_time_tail(&mut self) -> Result<Option<DateTime<Utc>>, HistoryError> {
        if self.finished() || self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.time()?))
    }

    fn service_ref(&mut self) -> Result<ServiceRef, HistoryError> {
        match self.u8()? {
            0 => Ok(ServiceRef::Alias {
                alias: self.string()?,
            }),
            1 => Ok(ServiceRef::Key {
                protocol: self.string()?,
                transport: self.string()?,
                entry: self.string()?,
            }),
            other => Err(HistoryError::Corrupt(format!(
                "unknown service reference tag {other}"
            ))),
        }
    }
}

fn trigger_type_code(value: TriggerType) -> u8 {
    match value {
        TriggerType::Message => 0,
        TriggerType::Schedule => 1,
        TriggerType::Http => 2,
        TriggerType::Manual => 3,
        TriggerType::Task => 4,
    }
}

fn trigger_type_from_code(value: u8) -> Result<TriggerType, HistoryError> {
    match value {
        0 => Ok(TriggerType::Message),
        1 => Ok(TriggerType::Schedule),
        2 => Ok(TriggerType::Http),
        3 => Ok(TriggerType::Manual),
        4 => Ok(TriggerType::Task),
        other => Err(HistoryError::Corrupt(format!(
            "unknown trigger type {other}"
        ))),
    }
}

fn outcome_code(value: RunOutcome) -> u8 {
    match value {
        RunOutcome::Succeeded => 0,
        RunOutcome::Failed => 1,
        RunOutcome::Cancelled => 2,
    }
}

fn outcome_from_code(value: u8) -> Result<RunOutcome, HistoryError> {
    match value {
        0 => Ok(RunOutcome::Succeeded),
        1 => Ok(RunOutcome::Failed),
        2 => Ok(RunOutcome::Cancelled),
        other => Err(HistoryError::Corrupt(format!("unknown outcome {other}"))),
    }
}

fn action_status_code(value: ActionOutcome) -> u8 {
    match value {
        ActionOutcome::Succeeded => 0,
        ActionOutcome::Failed => 1,
    }
}

fn action_status_from_code(value: u8) -> Result<ActionOutcome, HistoryError> {
    match value {
        0 => Ok(ActionOutcome::Succeeded),
        1 => Ok(ActionOutcome::Failed),
        other => Err(HistoryError::Corrupt(format!(
            "unknown action status {other}"
        ))),
    }
}

fn next_condition_code(value: NextCondition) -> u8 {
    match value {
        NextCondition::Always => 0,
        NextCondition::AllSucceeded => 1,
        NextCondition::AnyFailed => 2,
        NextCondition::AllFailed => 3,
        NextCondition::CommandResult => 4,
    }
}

fn next_condition_from_code(value: u8) -> Result<NextCondition, HistoryError> {
    match value {
        0 => Ok(NextCondition::Always),
        1 => Ok(NextCondition::AllSucceeded),
        2 => Ok(NextCondition::AnyFailed),
        3 => Ok(NextCondition::AllFailed),
        4 => Ok(NextCondition::CommandResult),
        other => Err(HistoryError::Corrupt(format!(
            "unknown next condition {other}"
        ))),
    }
}

fn next_skip_reason_code(value: NextSkipReason) -> u8 {
    match value {
        NextSkipReason::TaskMissing => 0,
        NextSkipReason::TaskDisabled => 1,
        NextSkipReason::FanOutLimit => 2,
        NextSkipReason::ChainDepth => 3,
        NextSkipReason::TaskBusy => 4,
        NextSkipReason::RateLimited => 5,
        NextSkipReason::TaskLimitExceeded => 6,
        NextSkipReason::PayloadTooLarge => 7,
        NextSkipReason::TriggerNotFound => 8,
    }
}

fn next_skip_reason_from_code(value: u8) -> Result<NextSkipReason, HistoryError> {
    match value {
        0 => Ok(NextSkipReason::TaskMissing),
        1 => Ok(NextSkipReason::TaskDisabled),
        2 => Ok(NextSkipReason::FanOutLimit),
        3 => Ok(NextSkipReason::ChainDepth),
        4 => Ok(NextSkipReason::TaskBusy),
        5 => Ok(NextSkipReason::RateLimited),
        6 => Ok(NextSkipReason::TaskLimitExceeded),
        7 => Ok(NextSkipReason::PayloadTooLarge),
        8 => Ok(NextSkipReason::TriggerNotFound),
        other => Err(HistoryError::Corrupt(format!(
            "unknown next skip reason {other}"
        ))),
    }
}

fn selector_outcome_code(value: SelectorOutcome) -> u8 {
    match value {
        SelectorOutcome::Matched => 0,
        SelectorOutcome::NoMatch => 1,
        SelectorOutcome::Error => 2,
    }
}

fn selector_outcome_from_code(value: u8) -> Result<SelectorOutcome, HistoryError> {
    match value {
        0 => Ok(SelectorOutcome::Matched),
        1 => Ok(SelectorOutcome::NoMatch),
        2 => Ok(SelectorOutcome::Error),
        other => Err(HistoryError::Corrupt(format!(
            "unknown selector outcome {other}"
        ))),
    }
}

fn run_stage_code(value: RunStage) -> u8 {
    match value {
        RunStage::Trigger => 0,
        RunStage::Actions => 1,
        RunStage::Selector => 2,
        RunStage::Internal => 3,
    }
}

fn run_stage_from_code(value: u8) -> Result<RunStage, HistoryError> {
    match value {
        0 => Ok(RunStage::Trigger),
        1 => Ok(RunStage::Actions),
        2 => Ok(RunStage::Selector),
        3 => Ok(RunStage::Internal),
        other => Err(HistoryError::Corrupt(format!("unknown run stage {other}"))),
    }
}

fn http_method_code(value: HttpMethod) -> u8 {
    match value {
        HttpMethod::Get => 0,
        HttpMethod::Post => 1,
    }
}

fn http_method_from_code(value: u8) -> Result<HttpMethod, HistoryError> {
    match value {
        0 => Ok(HttpMethod::Get),
        1 => Ok(HttpMethod::Post),
        other => Err(HistoryError::Corrupt(format!(
            "unknown HTTP method {other}"
        ))),
    }
}

fn message_state_code(value: MessageState) -> u8 {
    value as u8
}

fn message_state_from_code(value: u8) -> Result<MessageState, HistoryError> {
    MessageState::try_from(value).map_err(HistoryError::Corrupt)
}
