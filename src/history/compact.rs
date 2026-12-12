//! Compact task-history rows and run filters shared by history and the run feed.

use hodeco_contract::api::rows::{RunRow, TaskRow, TriggerRow};
use hodeco_contract::domain::{RunOutcome, RunSummary, TriggerType};
use std::collections::{BTreeSet, HashMap};

/// Shared task/trigger/type/outcome filters for task history and the run feed.
pub(crate) struct RunFilter<'a> {
    task_ids: BTreeSet<&'a str>,
    trigger_ids: BTreeSet<&'a str>,
    types: BTreeSet<TriggerType>,
    outcomes: BTreeSet<RunOutcome>,
}

impl<'a> RunFilter<'a> {
    pub(crate) fn new(
        task_ids: &'a [String],
        trigger_ids: &'a [String],
        types: &'a [TriggerType],
        outcomes: &'a [RunOutcome],
    ) -> Self {
        Self {
            task_ids: task_ids.iter().map(String::as_str).collect(),
            trigger_ids: trigger_ids.iter().map(String::as_str).collect(),
            types: types.iter().copied().collect(),
            outcomes: outcomes.iter().copied().collect(),
        }
    }

    pub(crate) fn matches(&self, run: &RunSummary) -> bool {
        (self.task_ids.is_empty() || self.task_ids.contains(run.task_id.as_str()))
            && (self.trigger_ids.is_empty() || self.trigger_ids.contains(run.trigger.id.as_str()))
            && (self.types.is_empty() || self.types.contains(&run.trigger.kind))
            && (self.outcomes.is_empty() || self.outcomes.contains(&run.outcome))
    }
}

pub(crate) fn build_run_rows(
    runs: &[RunSummary],
    requested_tasks: &[String],
    known_tasks: &[String],
) -> (Vec<TaskRow>, Vec<TriggerRow>, Vec<RunRow>) {
    let mut task_index: HashMap<String, usize> = HashMap::new();
    let mut tasks = Vec::new();
    for task_id in requested_tasks {
        if task_index.contains_key(task_id) {
            continue;
        }
        let valid = known_tasks.iter().any(|known| known == task_id)
            || runs.iter().any(|run| &run.task_id == task_id);
        let index = tasks.len();
        task_index.insert(task_id.clone(), index);
        tasks.push(TaskRow {
            id: task_id.clone(),
            valid: (!valid).then_some(false),
        });
    }
    for run in runs {
        if task_index.contains_key(&run.task_id) {
            continue;
        }
        let index = tasks.len();
        task_index.insert(run.task_id.clone(), index);
        tasks.push(TaskRow {
            id: run.task_id.clone(),
            valid: None,
        });
    }

    let mut trigger_index: HashMap<(String, TriggerType), usize> = HashMap::new();
    let mut triggers = Vec::new();
    for run in runs {
        let key = (run.trigger.id.clone(), run.trigger.kind);
        if trigger_index.contains_key(&key) {
            continue;
        }
        let index = triggers.len();
        trigger_index.insert(key, index);
        triggers.push(TriggerRow {
            trigger: index,
            id: run.trigger.id.clone(),
            kind: run.trigger.kind,
        });
    }

    let runs = runs
        .iter()
        .map(|run| RunRow {
            id: run.id,
            time: run.time,
            started_at: run.started_at,
            finished_at: run.finished_at,
            delayed_until: run.delayed_until,
            task: *task_index
                .get(&run.task_id)
                .expect("every run task has a row"),
            trigger: *trigger_index
                .get(&(run.trigger.id.clone(), run.trigger.kind))
                .expect("every run trigger has a row"),
            outcome: run.outcome,
            action_count: run.action_count,
            next_count: run.next_count,
            error: run.error.clone(),
        })
        .collect();

    (tasks, triggers, runs)
}
