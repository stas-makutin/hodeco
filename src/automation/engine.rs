//! Task trigger admission, action execution, next rules, and run recording.

use crate::app::AppState;
use crate::automation::command::{self, CaptureBudget};
use crate::automation::runtime::{AdmitError, RunCancelReason, RunControl};
use crate::logging::{debug, warn};
use crate::messages::StoreEvent;
use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::api::notifications::ThingEventNotification;
use hodeco_contract::api::payloads::{TaskRunFinishedNotification, TaskRunStartedNotification};
use hodeco_contract::domain::{
    ActionKind, ActionOutcome, DelayAction, MessageState, MessageTrigger, NextCondition,
    NextSkipReason, NextSkipRecord, NextTaskRecord, RunAction, RunChain, RunCommandAction,
    RunDelayAction, RunError, RunMessageAction, RunOutcome, RunStage, RunSummary,
    RunTaskEnabledAction, RunTrigger, SelectorOutcome, SelectorResult, ServiceRef, TaskAction,
    TaskDefinition, TaskInfo, TaskRun, TaskRunTrigger, ThingCondition, ThingConditionOp,
    ThingEventRunTrigger, ThingPropertyRunTrigger, ThingTrigger, ThingTriggerMode, TriggerRef,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration};
use hodeco_schedule::jitter;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const RUN_CANCEL_GRACE: Duration = Duration::from_secs(2);
use tokio_util::task::TaskTracker;
use uuid::Uuid;

/// In-memory debounce/enter timers for Thing property triggers.
#[derive(Default)]
pub struct ThingTriggerTimers {
    next: AtomicU64,
    timers: Mutex<HashMap<(String, String), (u64, CancellationToken)>>,
    tasks: TaskTracker,
}

impl ThingTriggerTimers {
    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.tasks.spawn(future);
    }

    pub async fn shutdown(&self) {
        self.clear();
        self.tasks.close();
        if tokio::time::timeout(Duration::from_secs(5), self.tasks.wait())
            .await
            .is_err()
        {
            warn!("thing trigger timers did not stop in time");
        }
    }

    fn replace(&self, key: &(String, String)) -> (u64, CancellationToken) {
        let mut timers = self.timers.lock();
        if let Some((_, old)) = timers.remove(key) {
            old.cancel();
        }
        let generation = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let token = CancellationToken::new();
        timers.insert(key.clone(), (generation, token.clone()));
        (generation, token)
    }

    fn cancel(&self, key: &(String, String)) {
        if let Some((_, token)) = self.timers.lock().remove(key) {
            token.cancel();
        }
    }

    fn is_current(&self, key: &(String, String), generation: u64) -> bool {
        self.timers
            .lock()
            .get(key)
            .is_some_and(|(current, _)| *current == generation)
    }

    fn remove(&self, key: &(String, String), generation: u64) {
        let mut timers = self.timers.lock();
        if timers
            .get(key)
            .is_some_and(|(current, _)| *current == generation)
        {
            timers.remove(key);
        }
    }

    /// Cancels all pending timers, for example after a catalog reload.
    pub fn clear(&self) {
        let timers = std::mem::take(&mut *self.timers.lock());
        for (_, token) in timers.into_values() {
            token.cancel();
        }
    }

    /// Cancels pending timers for one task after it is edited or removed.
    pub fn cancel_task(&self, task_id: &str) {
        let mut cancelled = Vec::new();
        self.timers.lock().retain(|(id, _), (_, token)| {
            if id == task_id {
                cancelled.push(token.clone());
                false
            } else {
                true
            }
        });
        for token in cancelled {
            token.cancel();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FireError {
    TaskNotFound,
    TaskDisabled,
    TaskBusy,
    TaskLimitExceeded,
    RateLimited,
    TriggerNotFound,
    PayloadTooLarge,
}

impl FireError {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::TaskNotFound => "taskNotFound",
            Self::TaskDisabled => "taskDisabled",
            Self::TaskBusy => "taskBusy",
            Self::TaskLimitExceeded => "taskLimitExceeded",
            Self::RateLimited => "rateLimited",
            Self::TriggerNotFound => "triggerNotFound",
            Self::PayloadTooLarge => "payloadTooLarge",
        }
    }
}

/// Fires a task from an external API call.
pub fn fire_manual(
    state: &AppState,
    task_id: &str,
    trigger_id: Option<String>,
    payload: Option<Base64Bytes>,
    metadata: BTreeMap<String, Value>,
) -> Result<Uuid, FireError> {
    let task = state
        .automation
        .task(task_id)
        .ok_or(FireError::TaskNotFound)?;
    let trigger_id = trigger_id.unwrap_or_else(|| "manual".to_string());
    if trigger_id != "manual" && task.trigger(&trigger_id).is_none() {
        return Err(FireError::TriggerNotFound);
    }
    let trigger = RunTrigger::Manual(hodeco_contract::domain::ManualRunTrigger {
        id: trigger_id,
        payload,
        metadata,
    });
    fire(state, &task, trigger, root_chain())
}

pub fn root_chain() -> RunChain {
    RunChain {
        chain_id: Uuid::new_v4(),
        parent_run_id: None,
        depth: 0,
    }
}

/// Computes the actual wait for a delay action. The symmetric jitter is
/// derived from the task ID, the action ID, and the fresh run ID so every
/// action and run gets a stable offset without an extra random dependency.
fn effective_delay(
    task_id: &str,
    action_id: &str,
    action: &DelayAction,
    run_id: Uuid,
) -> std::time::Duration {
    let mut total =
        TimeDelta::from_std(action.delay.as_std()).unwrap_or_else(|_| TimeDelta::zero());
    if let Some(jitter) = action.jitter {
        let mut seed = Vec::with_capacity(task_id.len() + action_id.len() + 16);
        seed.extend_from_slice(task_id.as_bytes());
        seed.push(0);
        seed.extend_from_slice(action_id.as_bytes());
        seed.extend_from_slice(run_id.as_bytes());
        total += jitter::offset(&seed, 0, 0, jitter.as_std());
    }
    total
        .max(TimeDelta::zero())
        .to_std()
        .unwrap_or(std::time::Duration::ZERO)
}

/// The first action being a delay still drives the `delayedUntil` status shown
/// by the UI. The action itself performs the wait.
fn initial_delay(task: &TaskDefinition, run_id: Uuid) -> Option<std::time::Duration> {
    let action = task.actions.first()?;
    let ActionKind::Delay(delay) = &action.kind else {
        return None;
    };
    let duration = effective_delay(&task.id, &action.id, delay, run_id);
    (!duration.is_zero()).then_some(duration)
}

/// Fires a task with a typed trigger. Disabled, busy, rate-limited, and
/// payload errors are recorded as suppression counters. Admission and the
/// notification are synchronous; the run itself is spawned onto the runtime.
pub fn fire(
    state: &AppState,
    task: &TaskDefinition,
    trigger: RunTrigger,
    chain: RunChain,
) -> Result<Uuid, FireError> {
    if !task.enabled {
        return Err(FireError::TaskDisabled);
    }
    let payload_length = trigger
        .payload()
        .map_or(0, |payload| payload.as_slice().len());
    if payload_length > state.config.task_engine.max_trigger_payload_size.as_bytes() as usize {
        return Err(FireError::PayloadTooLarge);
    }

    let now = Utc::now();
    let run_id = Uuid::new_v4();
    let guard = match state
        .runtime
        .try_start(&task.id, run_id, task.max_runs_per_minute, now)
    {
        Ok(guard) => guard,
        Err(AdmitError::Busy) => {
            state.runtime.suppress(&task.id, "taskBusy");
            return Err(FireError::TaskBusy);
        }
        Err(AdmitError::RateLimited) => {
            state.runtime.suppress(&task.id, "rateLimited");
            return Err(FireError::RateLimited);
        }
        Err(AdmitError::Limit) => {
            state.runtime.suppress(&task.id, "taskLimitExceeded");
            return Err(FireError::TaskLimitExceeded);
        }
        Err(AdmitError::Retired) => return Err(FireError::TaskNotFound),
    };
    let control = guard.control();

    let started_at = Utc::now();
    let delayed_until = initial_delay(task, run_id)
        .map(|delay| started_at + TimeDelta::from_std(delay).unwrap_or_else(|_| TimeDelta::zero()));
    state.runtime.note_trigger_run(&task.id, trigger.id());
    let trigger_ref = TriggerRef {
        id: trigger.id().to_string(),
        kind: trigger.kind(),
    };
    let _ = state.events.send(crate::events::Event::TaskRunStarted(
        TaskRunStartedNotification {
            id: run_id,
            task_id: task.id.clone(),
            trigger: trigger_ref,
            started_at,
            delayed_until,
        },
    ));

    let state = state.clone();
    let task = task.clone();
    let task_id = task.id.clone();
    let handle = tokio::spawn(run_task(
        state.clone(),
        task,
        trigger,
        run_id,
        started_at,
        delayed_until,
        chain,
        guard,
        control,
    ));
    state.runtime.track_run(&task_id, run_id, handle);

    Ok(run_id)
}

#[allow(clippy::too_many_arguments)]
async fn run_task(
    state: AppState,
    task: TaskDefinition,
    trigger: RunTrigger,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    delayed_until: Option<DateTime<Utc>>,
    chain: RunChain,
    guard: crate::automation::runtime::RunGuard,
    control: RunControl,
) {
    let timeout = task.run_timeout.as_std();
    let execution = if control.is_cancelled() {
        cancelled_execution(&task, control.reason())
    } else if timeout.is_zero() {
        execute(
            &state, &task, &trigger, run_id, started_at, &chain, &control,
        )
        .await
    } else {
        let run = execute(
            &state, &task, &trigger, run_id, started_at, &chain, &control,
        );
        tokio::pin!(run);
        tokio::select! {
            execution = &mut run => execution,
            _ = tokio::time::sleep(timeout) => {
                control.cancel(RunCancelReason::Timeout);
                tokio::select! {
                    execution = &mut run => execution,
                    _ = tokio::time::sleep(RUN_CANCEL_GRACE) => {
                        cancelled_execution(&task, control.reason())
                    }
                }
            }
        }
    };

    let finished_at = Utc::now();
    let time = state.runtime.next_history_time(finished_at);
    let error = execution
        .error
        .as_ref()
        .map(|error| error.message.clone())
        .or_else(|| {
            execution
                .actions
                .iter()
                .find(|action| action.status == ActionOutcome::Failed)
                .and_then(|action| action.error.clone())
        });
    let summary = RunSummary {
        id: run_id,
        task_id: task.id.clone(),
        time,
        started_at,
        delayed_until,
        finished_at,
        trigger: TriggerRef {
            id: trigger.id().to_string(),
            kind: trigger.kind(),
        },
        outcome: execution.outcome,
        action_count: execution.actions.len() as u32,
        next_count: execution.next_tasks.len() as u32,
        error,
    };
    let run = TaskRun {
        summary: summary.clone(),
        trigger,
        actions: execution.actions,
        selector: execution.selector,
        next_tasks: execution.next_tasks,
        skipped_next: execution.skipped_next,
        chain,
        error: execution.error,
    };

    let run = Arc::new(run);
    // Encode the record once: the feed accounts its byte size and the history
    // store writes the same bytes to disk. Encoding can walk large command
    // output and payloads, so keep it on the blocking pool.
    let encoded_run = run.clone();
    let record =
        match tokio::task::spawn_blocking(move || crate::history::codec::encode_run(&encoded_run))
            .await
        {
            Ok(record) => record,
            Err(error) => Err(crate::history::HistoryError::Task(error.to_string())),
        };
    let encoded_size = record.as_ref().map_or(0, |record| record.len() as u64);
    let dropped = state.run_feed.push_run(run.clone(), encoded_size);
    if !dropped.is_empty() {
        let _ = state
            .events
            .send(crate::events::Event::TaskRunDropped { run_ids: dropped });
    }
    if task.history.max_rows > 0 {
        match record {
            Ok(record) => {
                if let Err(error) = state
                    .history
                    .append_async(run, record, task.history.clone())
                    .await
                {
                    warn!(error = %error, task = %task.id, "unable to append task history");
                }
            }
            Err(error) => {
                warn!(error = %error, task = %task.id, "unable to encode task history");
            }
        }
    }
    state.runtime.set_last_run(&task.id, summary.clone());
    let _ = state.events.send(crate::events::Event::TaskRunFinished(
        TaskRunFinishedNotification {
            id: summary.id,
            task_id: summary.task_id.clone(),
            time: summary.time,
            started_at: summary.started_at,
            finished_at: summary.finished_at,
            delayed_until: summary.delayed_until,
            trigger: summary.trigger.clone(),
            outcome: summary.outcome,
            action_count: summary.action_count,
            next_count: summary.next_count,
            error: summary.error.clone(),
        },
    ));
    drop(guard);
}

struct Execution {
    actions: Vec<RunAction>,
    selector: Option<SelectorResult>,
    next_tasks: Vec<NextTaskRecord>,
    skipped_next: Vec<NextSkipRecord>,
    outcome: RunOutcome,
    error: Option<RunError>,
}

fn cancelled_execution(task: &TaskDefinition, reason: Option<RunCancelReason>) -> Execution {
    let message = match reason {
        Some(RunCancelReason::User) => "run cancelled by user".to_string(),
        Some(RunCancelReason::Shutdown) => {
            "run cancelled because the service is shutting down".to_string()
        }
        Some(RunCancelReason::Timeout) | None => {
            format!("run timed out after {:?}", task.run_timeout.as_std())
        }
    };
    Execution {
        actions: Vec::new(),
        selector: None,
        next_tasks: Vec::new(),
        skipped_next: Vec::new(),
        outcome: RunOutcome::Cancelled,
        error: Some(RunError {
            stage: RunStage::Actions,
            message,
        }),
    }
}

/// Builds a cancelled execution while preserving whatever the run had already
/// produced so partial progress is still recorded.
fn cancelled_partial(
    task: &TaskDefinition,
    reason: Option<RunCancelReason>,
    actions: Vec<RunAction>,
    selector: Option<SelectorResult>,
    next_tasks: Vec<NextTaskRecord>,
    skipped_next: Vec<NextSkipRecord>,
) -> Execution {
    let mut execution = cancelled_execution(task, reason);
    execution.actions = actions;
    execution.selector = selector;
    execution.next_tasks = next_tasks;
    execution.skipped_next = skipped_next;
    execution
}

#[allow(clippy::too_many_arguments)]
async fn execute(
    state: &AppState,
    task: &TaskDefinition,
    trigger: &RunTrigger,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    chain: &RunChain,
    control: &RunControl,
) -> Execution {
    let snapshot = state.automation.snapshot();
    let mut budget = CaptureBudget::new();
    let mut actions = Vec::new();
    let mut first_error: Option<RunError> = None;

    for action in &task.actions {
        if control.is_cancelled() {
            break;
        }
        let result = execute_action(
            state,
            &snapshot.commands,
            task,
            action,
            trigger,
            run_id,
            started_at,
            chain,
            &mut budget,
            control.token(),
        )
        .await;
        let failed = result.status == ActionOutcome::Failed;
        if failed && first_error.is_none() {
            first_error = Some(RunError {
                stage: RunStage::Actions,
                message: result
                    .error
                    .clone()
                    .unwrap_or_else(|| format!("action '{}' failed", action.id)),
            });
        }
        actions.push(result);
        if failed && task.fail_fast {
            break;
        }
    }

    let mut selector = None;
    let mut selector_targets: Vec<(String, NextCondition, Option<u8>)> = Vec::new();
    let mut next_tasks = Vec::new();
    let mut skipped_next = Vec::new();

    if control.is_cancelled() {
        return cancelled_partial(
            task,
            control.reason(),
            actions,
            None,
            Vec::new(),
            Vec::new(),
        );
    }

    if let Some(rule) = task
        .next
        .iter()
        .find(|rule| rule.when == NextCondition::CommandResult)
    {
        let result = run_selector(
            &snapshot.commands,
            task,
            rule,
            trigger,
            run_id,
            started_at,
            chain,
            &actions,
            &mut budget,
            control.token(),
        )
        .await;
        if result.outcome == SelectorOutcome::Error {
            first_error.get_or_insert_with(|| RunError {
                stage: RunStage::Selector,
                message: result
                    .error
                    .clone()
                    .unwrap_or_else(|| "selector command failed".to_string()),
            });
        }
        if let Some(code) = result.exit_code
            && (0..=254).contains(&code)
            && result.outcome == SelectorOutcome::Matched
        {
            for target in rule.case_targets(code as u8) {
                selector_targets.push((
                    target.to_string(),
                    NextCondition::CommandResult,
                    Some(code as u8),
                ));
            }
        }
        selector = Some(result);
    }

    if control.is_cancelled() {
        return cancelled_partial(
            task,
            control.reason(),
            actions,
            selector,
            Vec::new(),
            Vec::new(),
        );
    }

    // Evaluate each non-command-result rule independently and deduplicate
    // targets across all matching rules.
    let mut seen = BTreeSet::new();
    let mut targets: Vec<(String, NextCondition, Option<u8>)> = Vec::new();
    for (target, rule, code) in selector_targets {
        if seen.insert(target.clone()) {
            targets.push((target, rule, code));
        }
    }
    for rule in &task.next {
        if rule.when == NextCondition::CommandResult {
            continue;
        }
        if !condition_matches(rule.when, &actions, first_error.is_some()) {
            continue;
        }
        for target in rule.tasks.iter() {
            if seen.insert(target.clone()) {
                targets.push((target.clone(), rule.when, None));
            }
        }
    }

    let max_fan_out = state.config.task_engine.max_fan_out as usize;
    let mut started_children = 0;
    for (target, rule, selector_exit_code) in targets {
        if control.is_cancelled() {
            return cancelled_partial(
                task,
                control.reason(),
                actions,
                selector,
                next_tasks,
                skipped_next,
            );
        }
        if started_children >= max_fan_out {
            debug!(task = %task.id, target = %target, "task fan-out limit reached");
            skipped_next.push(NextSkipRecord {
                task_id: target,
                rule: rule.code(),
                selector_exit_code,
                reason: NextSkipReason::FanOutLimit,
            });
            continue;
        }
        if chain.depth + 1 > state.config.task_engine.max_chain_depth {
            warn!(
                task = %task.id,
                target = %target,
                depth = chain.depth + 1,
                "chain depth limit reached"
            );
            skipped_next.push(NextSkipRecord {
                task_id: target,
                rule: rule.code(),
                selector_exit_code,
                reason: NextSkipReason::ChainDepth,
            });
            continue;
        }
        let Some(target_task) = state.automation.task(&target) else {
            warn!(task = %task.id, target = %target, "next task no longer exists");
            skipped_next.push(NextSkipRecord {
                task_id: target,
                rule: rule.code(),
                selector_exit_code,
                reason: NextSkipReason::TaskMissing,
            });
            continue;
        };
        if !target_task.enabled {
            debug!(task = %task.id, target = %target, "next task is disabled");
            skipped_next.push(NextSkipRecord {
                task_id: target,
                rule: rule.code(),
                selector_exit_code,
                reason: NextSkipReason::TaskDisabled,
            });
            continue;
        }
        let child_trigger = RunTrigger::Task(TaskRunTrigger {
            id: "task".to_string(),
            rule: rule.code(),
            payload: trigger.payload().cloned(),
        });
        let child_chain = RunChain {
            chain_id: chain.chain_id,
            parent_run_id: Some(run_id),
            depth: chain.depth + 1,
        };
        match fire(state, &target_task, child_trigger, child_chain) {
            Ok(child_run) => {
                started_children += 1;
                next_tasks.push(NextTaskRecord {
                    task_id: target,
                    run_id: child_run,
                    rule: rule.code(),
                    selector_exit_code,
                });
            }
            Err(error) => {
                debug!(task = %task.id, target = %target, reason = error.reason(), "next task suppressed");
                skipped_next.push(NextSkipRecord {
                    task_id: target,
                    rule: rule.code(),
                    selector_exit_code,
                    reason: next_skip_reason(error),
                });
            }
        }
    }

    let failed = first_error.is_some()
        || actions
            .iter()
            .any(|action| action.status == ActionOutcome::Failed);
    Execution {
        actions,
        selector,
        next_tasks,
        skipped_next,
        outcome: if failed {
            RunOutcome::Failed
        } else {
            RunOutcome::Succeeded
        },
        error: first_error,
    }
}

fn next_skip_reason(error: FireError) -> NextSkipReason {
    match error {
        FireError::TaskNotFound => NextSkipReason::TaskMissing,
        FireError::TaskDisabled => NextSkipReason::TaskDisabled,
        FireError::TaskBusy => NextSkipReason::TaskBusy,
        FireError::TaskLimitExceeded => NextSkipReason::TaskLimitExceeded,
        FireError::RateLimited => NextSkipReason::RateLimited,
        FireError::TriggerNotFound => NextSkipReason::TriggerNotFound,
        FireError::PayloadTooLarge => NextSkipReason::PayloadTooLarge,
    }
}

fn condition_matches(
    condition: NextCondition,
    actions: &[RunAction],
    selector_error: bool,
) -> bool {
    let evaluated = || actions.iter().filter(|action| action.delay.is_none());
    match condition {
        NextCondition::Always => true,
        NextCondition::AllSucceeded => {
            !selector_error && evaluated().all(|action| action.succeeded())
        }
        NextCondition::AnyFailed => selector_error || evaluated().any(|action| !action.succeeded()),
        NextCondition::AllFailed => {
            let mut any = false;
            let all = evaluated().all(|action| {
                any = true;
                !action.succeeded()
            });
            any && all
        }
        NextCondition::CommandResult => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_action(
    state: &AppState,
    commands: &BTreeMap<String, hodeco_contract::domain::CommandDefinition>,
    task: &TaskDefinition,
    action: &TaskAction,
    trigger: &RunTrigger,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    chain: &RunChain,
    budget: &mut CaptureBudget,
    cancellation: CancellationToken,
) -> RunAction {
    let action_started = Utc::now();
    let base = ActionBase {
        task,
        trigger,
        run_id,
        started_at,
        chain,
    };
    match &action.kind {
        ActionKind::Command(command_action) => {
            let Some(definition) = commands.get(&command_action.command) else {
                return RunAction {
                    id: action.id.clone(),
                    started_at: action_started,
                    finished_at: Utc::now(),
                    status: ActionOutcome::Failed,
                    command: Some(RunCommandAction {
                        command_id: command_action.command.clone(),
                        executable: String::new(),
                        args: command_action.args.clone(),
                        exit_code: None,
                        stdout: None,
                        output_truncated: false,
                    }),
                    message: None,
                    delay: None,
                    task_enabled: None,
                    thing_write: None,
                    thing_invoke: None,
                    error: Some(format!(
                        "command '{}' does not exist",
                        command_action.command
                    )),
                };
            };
            let stdin = match action_stdin(&base, None) {
                Ok(stdin) => stdin,
                Err(error) => {
                    return failed_action(&action.id, action_started, Some(error), None);
                }
            };
            let capture = command_action.output == hodeco_contract::domain::OutputMode::Capture;
            let outcome = command::run(
                definition,
                &command_action.args,
                &stdin,
                capture,
                budget,
                cancellation,
            )
            .await;
            let status = if outcome.succeeded() {
                ActionOutcome::Succeeded
            } else {
                ActionOutcome::Failed
            };
            let error = if outcome.succeeded() {
                None
            } else if let Some(error) = outcome.error.clone() {
                Some(error)
            } else {
                Some(format!(
                    "command '{}' exited with {:?}",
                    definition.id, outcome.exit_code
                ))
            };
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status,
                command: Some(RunCommandAction {
                    command_id: definition.id.clone(),
                    executable: definition.executable.display().to_string(),
                    args: definition
                        .args
                        .iter()
                        .chain(command_action.args.iter())
                        .cloned()
                        .collect(),
                    exit_code: outcome.exit_code,
                    stdout: outcome.stdout,
                    output_truncated: outcome.output_truncated,
                }),
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: None,
                thing_invoke: None,
                error,
            }
        }
        ActionKind::Message(message_action) => {
            let payload = message_action.message.payload.as_slice().to_vec();
            let ttl = message_action.message.ttl.map(HumanDuration::as_std);
            // Resolve the alias form once so the run record stores a stable
            // numeric service key instead of the catalog's current alias.
            let (sent, service) = match state.registry.resolve(&message_action.message.service) {
                Ok(key) => {
                    let service = ServiceRef::from(&key);
                    let sent = tokio::select! {
                        _ = cancellation.cancelled() => None,
                        result = state.registry.send(&service, payload.clone(), ttl) => Some(result),
                    };
                    (sent, service)
                }
                Err(error) => (Some(Err(error)), message_action.message.service.clone()),
            };
            let (status, message_id, error) = match &sent {
                Some(Ok(message)) => (ActionOutcome::Succeeded, Some(message.id), None),
                Some(Err(error)) => (ActionOutcome::Failed, None, Some(error.to_string())),
                None => (
                    ActionOutcome::Failed,
                    None,
                    Some("run cancelled".to_string()),
                ),
            };
            let recorded_payload = sent
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .map(|message| message.payload.as_slice().to_vec())
                .unwrap_or(payload);
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status,
                command: None,
                message: Some(RunMessageAction {
                    service,
                    payload: Base64Bytes::from(recorded_payload),
                    message_id,
                    ttl: message_action.message.ttl,
                }),
                delay: None,
                task_enabled: None,
                thing_write: None,
                thing_invoke: None,
                error,
            }
        }
        ActionKind::Delay(delay_action) => {
            let duration = effective_delay(&task.id, &action.id, delay_action, run_id);
            let cancelled = tokio::select! {
                _ = tokio::time::sleep(duration) => false,
                _ = cancellation.cancelled() => true,
            };
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status: if cancelled {
                    ActionOutcome::Failed
                } else {
                    ActionOutcome::Succeeded
                },
                command: None,
                message: None,
                delay: Some(RunDelayAction {
                    duration: delay_action.delay,
                    jitter: delay_action.jitter,
                }),
                task_enabled: None,
                thing_write: None,
                thing_invoke: None,
                error: cancelled.then(|| "delay cancelled".to_string()),
            }
        }
        ActionKind::TaskEnabled(task_action) => {
            let result = set_task_enabled_for_action(
                state,
                &task_action.task,
                task_action.enabled,
                &cancellation,
            )
            .await;
            let (status, changed, error) = match result {
                Ok(changed) => (ActionOutcome::Succeeded, changed, None),
                Err(error) => (ActionOutcome::Failed, false, Some(error)),
            };
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status,
                command: None,
                message: None,
                delay: None,
                task_enabled: Some(RunTaskEnabledAction {
                    task_id: task_action.task.clone(),
                    enabled: task_action.enabled,
                    changed,
                }),
                thing_write: None,
                thing_invoke: None,
                error,
            }
        }
        ActionKind::ThingWrite(writes) => {
            let Some((record, succeeded)) = (tokio::select! {
                _ = cancellation.cancelled() => None,
                result = crate::things::service::execute_task_write(state, writes) => Some(result),
            }) else {
                return failed_action(
                    &action.id,
                    action_started,
                    Some("run cancelled".to_string()),
                    None,
                );
            };
            let error = if succeeded {
                None
            } else {
                record
                    .writes
                    .iter()
                    .find_map(|write| write.error.clone())
                    .or_else(|| Some("one or more thing writes failed".to_string()))
            };
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status: if succeeded {
                    ActionOutcome::Succeeded
                } else {
                    ActionOutcome::Failed
                },
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: Some(record),
                thing_invoke: None,
                error,
            }
        }
        ActionKind::ThingInvoke(thing_action) => {
            let Some(record) = (tokio::select! {
                _ = cancellation.cancelled() => None,
                result = crate::things::service::execute_task_invoke(
                    state,
                    &thing_action.thing,
                    &thing_action.action,
                    thing_action.input.clone(),
                ) => Some(result),
            }) else {
                return failed_action(
                    &action.id,
                    action_started,
                    Some("run cancelled".to_string()),
                    None,
                );
            };
            let succeeded = record.error_code.is_none();
            let error = record.error.clone();
            RunAction {
                id: action.id.clone(),
                started_at: action_started,
                finished_at: Utc::now(),
                status: if succeeded {
                    ActionOutcome::Succeeded
                } else {
                    ActionOutcome::Failed
                },
                command: None,
                message: None,
                delay: None,
                task_enabled: None,
                thing_write: None,
                thing_invoke: Some(record),
                error,
            }
        }
    }
}

async fn set_task_enabled_for_action(
    state: &AppState,
    task_id: &str,
    enabled: bool,
    cancellation: &CancellationToken,
) -> Result<bool, String> {
    if cancellation.is_cancelled() {
        return Err("run cancelled".to_string());
    }
    let _guard = tokio::select! {
        _ = cancellation.cancelled() => return Err("run cancelled".to_string()),
        guard = state.automation.lock() => guard,
    };
    if cancellation.is_cancelled() {
        return Err("run cancelled".to_string());
    }
    let snapshot = state.automation.snapshot();
    let Some(existing) = snapshot.tasks.get(task_id).cloned() else {
        return Err(format!("task '{task_id}' does not exist"));
    };
    let was_enabled = existing.enabled;
    if was_enabled == enabled {
        return Ok(false);
    }
    let mut updated = existing;
    updated.enabled = enabled;
    state.automation.update_tasks(|tasks| {
        tasks.insert(task_id.to_string(), updated);
    });
    if let Err(error) = state.automation.save_tasks().await {
        state.automation.replace_snapshot(snapshot);
        return Err(format!("failed to save the task catalog: {error}"));
    }
    state.thing_timers.cancel_task(task_id);
    if enabled && !was_enabled {
        state.runtime.reset_suppressed(task_id);
        state.runtime.reset_rate(task_id);
        state.runtime.reset_trigger_runs(task_id);
    }
    state.runtime.wake_scheduler();
    Ok(true)
}

fn failed_action(
    id: &str,
    started_at: DateTime<Utc>,
    error: Option<String>,
    command: Option<RunCommandAction>,
) -> RunAction {
    RunAction {
        id: id.to_string(),
        started_at,
        finished_at: Utc::now(),
        status: ActionOutcome::Failed,
        command,
        message: None,
        delay: None,
        task_enabled: None,
        thing_write: None,
        thing_invoke: None,
        error,
    }
}

struct ActionBase<'a> {
    task: &'a TaskDefinition,
    trigger: &'a RunTrigger,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    chain: &'a RunChain,
}

fn action_stdin(base: &ActionBase<'_>, actions: Option<Value>) -> Result<Vec<u8>, String> {
    let payload = base
        .trigger
        .payload()
        .map(|payload| {
            serde_json::to_value(payload)
                .unwrap_or_else(|_| serde_json::Value::String(String::new()))
        })
        .unwrap_or_else(|| serde_json::Value::String(String::new()));
    let run_trigger = match base.trigger {
        RunTrigger::ThingProperty(_) | RunTrigger::ThingEvent(_) => {
            serde_json::to_value(base.trigger).unwrap_or_else(|_| {
                json!({
                    "id": base.trigger.id(),
                    "type": base.trigger.kind(),
                })
            })
        }
        _ => json!({
            "id": base.trigger.id(),
            "type": base.trigger.kind(),
        }),
    };
    let value = json!({
        "run": {
            "id": base.run_id,
            "taskId": base.task.id,
            "trigger": run_trigger,
            "parentRunId": base.chain.parent_run_id,
            "chainId": base.chain.chain_id,
            "depth": base.chain.depth,
            "startedAt": base.started_at,
        },
        "payload": payload,
        "payloadLength": base.trigger.payload().map_or(0, |payload| payload.as_slice().len()),
        "metadata": trigger_metadata(base.trigger),
        "actions": actions,
    });
    serde_json::to_vec(&value).map_err(|error| error.to_string())
}

fn trigger_metadata(trigger: &RunTrigger) -> Value {
    match trigger {
        RunTrigger::Message(trigger) => json!({
            "messageId": trigger.message_id,
            "time": trigger.time,
            "service": trigger.service,
            "state": trigger.state.name(),
        }),
        RunTrigger::Schedule(trigger) => json!({
            "scheduleId": trigger.schedule_id,
            "occurrenceAt": trigger.occurrence_at,
        }),
        RunTrigger::Http(trigger) => json!({
            "method": crate::automation::engine::http_method_name(trigger.method),
            "path": trigger.path,
            "query": trigger.query,
            "remote": trigger.remote,
            "headers": trigger.headers,
        }),
        RunTrigger::Manual(trigger) => Value::Object(
            trigger
                .metadata
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        RunTrigger::Task(trigger) => json!({
            "rule": trigger.rule,
        }),
        RunTrigger::ThingProperty(trigger) => json!({
            "thing": trigger.thing,
            "property": trigger.property,
            "value": trigger.value,
            "previous": trigger.previous,
            "source": trigger.source,
            "time": trigger.time,
            "messageId": trigger.message_id,
        }),
        RunTrigger::ThingEvent(trigger) => json!({
            "thing": trigger.thing,
            "event": trigger.event,
            "data": trigger.data,
            "time": trigger.time,
            "messageId": trigger.message_id,
        }),
    }
}

fn http_method_name(method: hodeco_contract::domain::HttpMethodCode) -> &'static str {
    match method {
        hodeco_contract::domain::HttpMethodCode::Get => "GET",
        hodeco_contract::domain::HttpMethodCode::Post => "POST",
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_selector(
    commands: &BTreeMap<String, hodeco_contract::domain::CommandDefinition>,
    task: &TaskDefinition,
    rule: &hodeco_contract::domain::NextRule,
    trigger: &RunTrigger,
    run_id: Uuid,
    started_at: DateTime<Utc>,
    chain: &RunChain,
    actions: &[RunAction],
    budget: &mut CaptureBudget,
    cancellation: CancellationToken,
) -> SelectorResult {
    let Some(command_id) = &rule.command else {
        return SelectorResult {
            command_id: String::new(),
            executable: String::new(),
            args: Vec::new(),
            exit_code: None,
            outcome: SelectorOutcome::Error,
            error: Some("command-result rule has no command".to_string()),
        };
    };
    let Some(definition) = commands.get(command_id) else {
        return SelectorResult {
            command_id: command_id.clone(),
            executable: String::new(),
            args: rule.args.clone(),
            exit_code: None,
            outcome: SelectorOutcome::Error,
            error: Some(format!("command '{command_id}' does not exist")),
        };
    };
    let action_summary: Vec<Value> = actions.iter().map(selector_action).collect();
    let base = ActionBase {
        task,
        trigger,
        run_id,
        started_at,
        chain,
    };
    let stdin = match action_stdin(&base, Some(Value::Array(action_summary))) {
        Ok(stdin) => stdin,
        Err(error) => {
            return SelectorResult {
                command_id: command_id.clone(),
                executable: definition.executable.display().to_string(),
                args: rule.args.clone(),
                exit_code: None,
                outcome: SelectorOutcome::Error,
                error: Some(error),
            };
        }
    };
    let outcome = command::run(definition, &rule.args, &stdin, false, budget, cancellation).await;
    if let Some(error) = outcome.error {
        return SelectorResult {
            command_id: command_id.clone(),
            executable: definition.executable.display().to_string(),
            args: rule.args.clone(),
            exit_code: outcome.exit_code,
            outcome: SelectorOutcome::Error,
            error: Some(error),
        };
    }
    let code = outcome.exit_code;
    let selector_outcome = match code {
        Some(255) => SelectorOutcome::Error,
        Some(code) if (0..=254).contains(&code) => {
            if rule.cases.contains_key(&(code as u8)) {
                SelectorOutcome::Matched
            } else {
                SelectorOutcome::NoMatch
            }
        }
        Some(_) => SelectorOutcome::Error,
        None => SelectorOutcome::Error,
    };
    SelectorResult {
        command_id: command_id.clone(),
        executable: definition.executable.display().to_string(),
        args: definition
            .args
            .iter()
            .chain(rule.args.iter())
            .cloned()
            .collect(),
        exit_code: code,
        outcome: selector_outcome,
        error: if selector_outcome == SelectorOutcome::Error {
            Some(match code {
                Some(255) => "selector exited with 255".to_string(),
                Some(code) => format!("selector exited with {code}"),
                None => "selector terminated without an exit code".to_string(),
            })
        } else {
            None
        },
    }
}

// ---------------------------------------------------------------------------
// Message triggers
// ---------------------------------------------------------------------------

pub fn handle_store_event(state: &AppState, event: &StoreEvent) {
    handle_store_events(state, std::slice::from_ref(event));
}

pub fn handle_store_events(state: &AppState, events: &[StoreEvent]) {
    let snapshot = state.automation.snapshot();
    for event in events {
        handle_store_event_with_snapshot(state, &snapshot, event);
    }
}

fn handle_store_event_with_snapshot(
    state: &AppState,
    snapshot: &crate::automation::AutomationSnapshot,
    event: &StoreEvent,
) {
    let (message, key, transition) = match event {
        StoreEvent::New { key, message } => (message, key, MessageTransition::New),
        StoreEvent::StateChanged { key, message } => {
            (message, key, MessageTransition::StateChanged)
        }
    };
    // ASH link frames are diagnostics, not application messages. Never let a
    // ZigBee ACK/NAK/RST trigger a task.
    if key.protocol == crate::services::catalog::PROTOCOL_ZIGBEE
        && crate::services::zigbee::is_link_frame(message.payload.as_slice())
    {
        return;
    }
    for task in snapshot.tasks.values() {
        if !task.enabled {
            continue;
        }
        for trigger in task.message_triggers() {
            if !message_trigger_matches(state, trigger, transition, message, key) {
                continue;
            }
            let trigger_record = RunTrigger::Message(hodeco_contract::domain::MessageRunTrigger {
                id: trigger.id.clone(),
                message_id: message.id,
                time: message.time,
                service: message.service.clone(),
                state: message.state,
                payload: Some(message.payload.clone()),
            });
            let _ = fire(state, task, trigger_record, root_chain());
            // One message run per task: a second matching trigger would only
            // be suppressed as busy.
            break;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageTransition {
    New,
    StateChanged,
}

fn message_trigger_matches(
    state: &AppState,
    trigger: &MessageTrigger,
    transition: MessageTransition,
    message: &hodeco_contract::domain::Message,
    key: &hodeco_contract::domain::ServiceKey,
) -> bool {
    let settled_incoming =
        transition == MessageTransition::New && message.state == MessageState::Incoming;
    let settled_outgoing = matches!(
        message.state,
        MessageState::Outgoing
            | MessageState::OutgoingFailed
            | MessageState::OutgoingRejected
            | MessageState::OutgoingTimedOut
    );
    let transition_matches = match trigger.when {
        hodeco_contract::domain::MessageTriggerWhen::New => transition == MessageTransition::New,
        hodeco_contract::domain::MessageTriggerWhen::StateChanged => {
            transition == MessageTransition::StateChanged
        }
        hodeco_contract::domain::MessageTriggerWhen::Settled => {
            settled_incoming || settled_outgoing
        }
    };
    if !transition_matches {
        return false;
    }
    if !trigger.states.is_empty() && !trigger.states.contains(&message.state) {
        return false;
    }
    if !trigger.directions.is_empty() && !trigger.directions.contains(&message.state.direction()) {
        return false;
    }
    if !trigger.protocols.is_empty()
        && !trigger
            .protocols
            .iter()
            .any(|protocol| hodeco_contract::catalog::protocol_id(protocol) == Some(key.protocol))
    {
        return false;
    }
    if !trigger.transports.is_empty()
        && !trigger.transports.iter().any(|transport| {
            hodeco_contract::catalog::transport_id(transport) == Some(key.transport)
        })
    {
        return false;
    }
    if !trigger.services.is_empty() {
        let matches = trigger.services.iter().any(|service| {
            state
                .registry
                .resolve(service)
                .is_ok_and(|resolved| &resolved == key)
        });
        if !matches {
            return false;
        }
    }
    if let Some(payload) = &trigger.payload
        && !payload.matches(message.payload.as_slice())
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Thing triggers
// ---------------------------------------------------------------------------

fn value_eq(a: &Value, b: &Value) -> bool {
    if let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) {
        return a == b;
    }
    a == b
}

fn compare_condition(actual: Option<&Value>, condition: &ThingCondition) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    match condition.op {
        ThingConditionOp::Eq => value_eq(actual, &condition.value),
        ThingConditionOp::Ne => !value_eq(actual, &condition.value),
        ThingConditionOp::Gt => match (actual.as_f64(), condition.value.as_f64()) {
            (Some(a), Some(b)) => a > b,
            _ => false,
        },
        ThingConditionOp::Gte => match (actual.as_f64(), condition.value.as_f64()) {
            (Some(a), Some(b)) => a >= b,
            _ => false,
        },
        ThingConditionOp::Lt => match (actual.as_f64(), condition.value.as_f64()) {
            (Some(a), Some(b)) => a < b,
            _ => false,
        },
        ThingConditionOp::Lte => match (actual.as_f64(), condition.value.as_f64()) {
            (Some(a), Some(b)) => a <= b,
            _ => false,
        },
    }
}

fn property_conditions_match(conditions: &[ThingCondition], value: &Value) -> bool {
    conditions
        .iter()
        .all(|condition| compare_condition(Some(value), condition))
}

fn event_conditions_match(conditions: &[ThingCondition], data: &Value) -> bool {
    if conditions.is_empty() {
        return true;
    }
    if let Some(map) = data.as_object() {
        conditions.iter().all(|condition| {
            let actual = condition.field.as_deref().and_then(|field| map.get(field));
            compare_condition(actual, condition)
        })
    } else {
        conditions
            .iter()
            .all(|condition| condition.field.is_none() && compare_condition(Some(data), condition))
    }
}

fn fire_thing_property_trigger(
    state: &AppState,
    task: &TaskDefinition,
    trigger: &ThingTrigger,
    change: &crate::things::runtime::ThingPropertyChange,
) {
    let Some(property) = &trigger.property else {
        return;
    };
    let run_trigger = RunTrigger::ThingProperty(ThingPropertyRunTrigger {
        id: trigger.id.clone(),
        thing: change.thing.clone(),
        property: property.clone(),
        value: change.value.clone(),
        previous: change.previous.clone(),
        source: change.source,
        time: change.time,
        message_id: change.message_id,
    });
    let _ = fire(state, task, run_trigger, root_chain());
}

fn schedule_thing_property_trigger(
    state: &AppState,
    task: &TaskDefinition,
    trigger: &ThingTrigger,
    change: &crate::things::runtime::ThingPropertyChange,
    duration: std::time::Duration,
    require_condition: bool,
) {
    let key = (task.id.clone(), trigger.id.clone());
    let (generation, token) = state.thing_timers.replace(&key);
    let timers = state.thing_timers.clone();
    let state = state.clone();
    let task_id = task.id.clone();
    let trigger = trigger.clone();
    let change = change.clone();
    timers.spawn(async move {
        tokio::select! {
            biased;
            _ = token.cancelled() => return,
            _ = state.cancel.cancelled() => return,
            _ = tokio::time::sleep(duration) => {}
        }
        if state.cancel.is_cancelled() || state.is_shutting_down() {
            return;
        }
        if !state.thing_timers.is_current(&key, generation) {
            return;
        }
        state.thing_timers.remove(&key, generation);
        let Some(task) = state.automation.task(&task_id) else {
            return;
        };
        if !task.enabled {
            return;
        }
        // Drop the timer if the task was edited to remove or change this
        // trigger while the settle window was pending.
        let trigger_still_current = task.triggers.iter().any(|candidate| {
            matches!(
                candidate,
                hodeco_contract::domain::TaskTrigger::Thing(current) if current == &trigger
            )
        });
        if !trigger_still_current {
            return;
        }
        let property = trigger.property.as_deref().unwrap_or("");
        let Some(latest) = state.thing_runtime.latest_value(&trigger.thing, property) else {
            return;
        };
        if require_condition && !property_conditions_match(&trigger.conditions, &latest.value) {
            return;
        }
        let current = crate::things::runtime::ThingPropertyChange {
            thing: trigger.thing.clone(),
            property: property.to_string(),
            value: latest.value,
            previous: change.previous,
            source: latest.source,
            time: latest.time,
            message_id: change.message_id,
        };
        fire_thing_property_trigger(&state, &task, &trigger, &current);
    });
}

pub fn handle_thing_property_changes(
    state: &AppState,
    changes: &[crate::things::runtime::ThingPropertyChange],
    thing_events: &[ThingEventNotification],
) {
    if !thing_events.is_empty() {
        handle_thing_events(state, thing_events);
    }
    let snapshot = state.automation.snapshot();
    for change in changes {
        for task in snapshot.tasks.values() {
            if !task.enabled {
                continue;
            }
            let mut fired = false;
            for trigger in task.triggers.iter().filter_map(|trigger| match trigger {
                hodeco_contract::domain::TaskTrigger::Thing(trigger) => Some(trigger),
                _ => None,
            }) {
                if trigger.thing != change.thing
                    || trigger.property.as_deref() != Some(change.property.as_str())
                {
                    continue;
                }
                let has_conditions = !trigger.conditions.is_empty();
                let mode = trigger.mode.unwrap_or(ThingTriggerMode::Enter);
                let matches_new = !has_conditions
                    || property_conditions_match(&trigger.conditions, &change.value);
                let matches_prev = has_conditions
                    && change.previous.as_ref().is_some_and(|previous| {
                        property_conditions_match(&trigger.conditions, previous)
                    });
                let key = (task.id.clone(), trigger.id.clone());
                match (has_conditions, mode) {
                    (false, _) => {
                        if let Some(for_duration) = trigger.for_duration {
                            schedule_thing_property_trigger(
                                state,
                                task,
                                trigger,
                                change,
                                for_duration.as_std(),
                                false,
                            );
                        } else {
                            fire_thing_property_trigger(state, task, trigger, change);
                        }
                        fired = true;
                    }
                    (true, ThingTriggerMode::Match) => {
                        if matches_new {
                            fire_thing_property_trigger(state, task, trigger, change);
                            fired = true;
                        }
                    }
                    (true, ThingTriggerMode::Enter) => {
                        if matches_new && !matches_prev {
                            if let Some(for_duration) = trigger.for_duration {
                                schedule_thing_property_trigger(
                                    state,
                                    task,
                                    trigger,
                                    change,
                                    for_duration.as_std(),
                                    true,
                                );
                            } else {
                                fire_thing_property_trigger(state, task, trigger, change);
                            }
                            fired = true;
                        } else if !matches_new && matches_prev {
                            state.thing_timers.cancel(&key);
                        }
                    }
                }
                if fired {
                    break;
                }
            }
        }
    }
}

pub fn handle_thing_events(state: &AppState, notifications: &[ThingEventNotification]) {
    let snapshot = state.automation.snapshot();
    for notification in notifications {
        for task in snapshot.tasks.values() {
            if !task.enabled {
                continue;
            }
            for trigger in task.triggers.iter().filter_map(|trigger| match trigger {
                hodeco_contract::domain::TaskTrigger::Thing(trigger) => Some(trigger),
                _ => None,
            }) {
                if trigger.thing != notification.thing
                    || trigger.event.as_deref() != Some(notification.event.as_str())
                {
                    continue;
                }
                if !event_conditions_match(&trigger.conditions, &notification.data) {
                    continue;
                }
                let run_trigger = RunTrigger::ThingEvent(ThingEventRunTrigger {
                    id: trigger.id.clone(),
                    thing: notification.thing.clone(),
                    event: notification.event.clone(),
                    data: notification.data.clone(),
                    time: notification.time,
                    message_id: notification.message_id,
                });
                let _ = fire(state, task, run_trigger, root_chain());
                break;
            }
        }
    }
}

pub fn task_info(state: &AppState, task: &TaskDefinition) -> TaskInfo {
    let (suppressed_runs, last_suppressed_reason) = state.runtime.suppressed(&task.id);
    TaskInfo {
        task: task.clone(),
        running: state.runtime.running(&task.id),
        running_run_id: state.runtime.running_run_id(&task.id),
        last_run: state
            .runtime
            .last_run(&task.id)
            .or_else(|| state.history.last_run(&task.id)),
        next: state.runtime.next(&task.id),
        suppressed_runs,
        last_suppressed_reason,
    }
}

/// One action as presented to a selector command.
fn selector_action(action: &RunAction) -> Value {
    json!({
        "id": action.id,
        "status": action.status,
        "command": action.command.as_ref().map(|command| &command.command_id),
        "exitCode": action.command.as_ref().and_then(|command| command.exit_code),
        "output": action.command.as_ref().and_then(|command| command.stdout.as_ref()),
        "outputTruncated": action
            .command
            .as_ref()
            .is_some_and(|command| command.output_truncated),
        "delay": action.delay.as_ref(),
        "taskEnabled": action.task_enabled.as_ref(),
        "error": action.error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_action_jitter_is_deterministic_and_bounded() {
        let action = DelayAction {
            delay: HumanDuration::from_std(std::time::Duration::from_secs(10)),
            jitter: Some(HumanDuration::from_std(std::time::Duration::from_secs(2))),
        };
        let run_id = Uuid::nil();
        let first = effective_delay("delayed", "wait", &action, run_id);
        let second = effective_delay("delayed", "wait", &action, run_id);
        assert_eq!(first, second);
        assert!(first >= std::time::Duration::from_secs(8));
        assert!(first <= std::time::Duration::from_secs(12));

        let no_jitter = DelayAction {
            jitter: None,
            ..action
        };
        assert_eq!(
            effective_delay("delayed", "wait", &no_jitter, run_id),
            std::time::Duration::from_secs(10)
        );
    }

    #[test]
    fn cancels_pending_thing_timers_for_one_task() {
        let timers = ThingTriggerTimers::default();
        let key_a = ("task-a".to_string(), "trigger".to_string());
        let key_b = ("task-b".to_string(), "trigger".to_string());
        let (generation_a, token_a) = timers.replace(&key_a);
        let (generation_b, token_b) = timers.replace(&key_b);

        timers.cancel_task("task-a");

        assert!(token_a.is_cancelled());
        assert!(!token_b.is_cancelled());
        assert!(!timers.is_current(&key_a, generation_a));
        assert!(timers.is_current(&key_b, generation_b));
    }

    #[test]
    fn selector_summary_includes_command_output() {
        let action = RunAction {
            id: "meter".to_string(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
            status: ActionOutcome::Succeeded,
            command: Some(RunCommandAction {
                command_id: "meter".to_string(),
                executable: "meter".to_string(),
                args: Vec::new(),
                exit_code: Some(0),
                stdout: Some(Base64Bytes::from(vec![0x01, 0x02])),
                output_truncated: false,
            }),
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: None,
        };
        let value = selector_action(&action);
        assert_eq!(value["output"], "AQI=");
        assert_eq!(value["outputTruncated"], false);
    }

    #[test]
    fn maps_fire_errors_to_skip_reasons() {
        assert_eq!(
            next_skip_reason(FireError::TaskNotFound),
            NextSkipReason::TaskMissing
        );
        assert_eq!(
            next_skip_reason(FireError::TaskDisabled),
            NextSkipReason::TaskDisabled
        );
        assert_eq!(
            next_skip_reason(FireError::TaskBusy),
            NextSkipReason::TaskBusy
        );
        assert_eq!(
            next_skip_reason(FireError::TaskLimitExceeded),
            NextSkipReason::TaskLimitExceeded
        );
        assert_eq!(
            next_skip_reason(FireError::RateLimited),
            NextSkipReason::RateLimited
        );
        assert_eq!(
            next_skip_reason(FireError::TriggerNotFound),
            NextSkipReason::TriggerNotFound
        );
        assert_eq!(
            next_skip_reason(FireError::PayloadTooLarge),
            NextSkipReason::PayloadTooLarge
        );
    }

    #[test]
    fn evaluates_next_conditions() {
        let success = RunAction {
            id: "a".to_string(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
            status: ActionOutcome::Succeeded,
            command: None,
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: None,
        };
        let failure = RunAction {
            status: ActionOutcome::Failed,
            error: Some("failed".to_string()),
            ..success.clone()
        };
        let delay = RunAction {
            delay: Some(RunDelayAction {
                duration: HumanDuration::from_std(std::time::Duration::from_secs(1)),
                jitter: None,
            }),
            ..success.clone()
        };
        assert!(condition_matches(NextCondition::Always, &[], false));
        assert!(condition_matches(
            NextCondition::AllSucceeded,
            std::slice::from_ref(&success),
            false
        ));
        assert!(condition_matches(
            NextCondition::AnyFailed,
            &[success.clone(), failure.clone()],
            false
        ));
        assert!(condition_matches(
            NextCondition::AllFailed,
            &[failure],
            false
        ));
        assert!(!condition_matches(NextCondition::AllFailed, &[], false));
        assert!(condition_matches(
            NextCondition::AllSucceeded,
            std::slice::from_ref(&delay),
            false
        ));
        assert!(!condition_matches(
            NextCondition::AllFailed,
            &[delay],
            false
        ));
    }
}
