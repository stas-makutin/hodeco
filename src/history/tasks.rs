//! File-backed per-task run history.

use crate::history::compact::RunFilter;
use crate::history::format::SegmentKind;
use crate::history::partition::Partition;
use crate::history::{HistoryError, HistoryLoadReport};
use crate::paging::{page_limit, window_sorted_by_time};
use hodeco_contract::api::payloads::TasksHistoryParams;
use hodeco_contract::domain::{RunSummary, TaskHistoryConfig, TaskRun};
use hodeco_contract::utils::FileMode;
use parking_lot::RwLock;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct TaskHistoryPage {
    pub runs: Vec<RunSummary>,
    pub total: u64,
}

#[derive(Debug, Clone, Default)]
struct TaskMeta {
    last_run: Option<RunSummary>,
    latest_time: Option<chrono::DateTime<chrono::Utc>>,
}

pub struct TaskHistory {
    root: PathBuf,
    segment_size: u64,
    file_mode: Option<FileMode>,
    on_corrupt: hodeco_contract::config::CorruptPolicy,
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    meta: RwLock<BTreeMap<String, TaskMeta>>,
    retired: RwLock<BTreeSet<String>>,
    purging: RwLock<BTreeSet<String>>,
    closed: RwLock<bool>,
}

impl TaskHistory {
    pub fn open(
        root: PathBuf,
        segment_size: u64,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
        tasks: &BTreeMap<String, TaskHistoryConfig>,
    ) -> (Self, HistoryLoadReport) {
        let mut report = HistoryLoadReport::default();
        let store = Self {
            root: root.clone(),
            segment_size,
            file_mode,
            on_corrupt,
            partitions: RwLock::new(BTreeMap::new()),
            meta: RwLock::new(BTreeMap::new()),
            retired: RwLock::new(BTreeSet::new()),
            purging: RwLock::new(BTreeSet::new()),
            closed: RwLock::new(false),
        };
        if let Err(error) = std::fs::create_dir_all(&root) {
            report.corrupt.push((root, error.to_string()));
            return (store, report);
        }
        for (task_id, limits) in tasks {
            if limits.max_rows == 0 {
                continue;
            }
            if !root.join(task_id).is_dir() {
                continue;
            }
            match store.open_partition(task_id, limits) {
                Ok(partition) => {
                    let meta = load_meta(&partition, task_id);
                    store.partitions.write().insert(task_id.clone(), partition);
                    store.meta.write().insert(task_id.clone(), meta);
                    report.loaded += 1;
                }
                Err(error) => {
                    report.corrupt.push((root.join(task_id), error.to_string()));
                }
            }
        }
        (store, report)
    }

    /// Loads an existing partition after a task enables history. A task with no
    /// on-disk runs stays lazy and gets its partition on the first append.
    pub fn load_task(&self, task_id: &str, limits: &TaskHistoryConfig) -> Result<(), HistoryError> {
        if *self.closed.read() || self.purging.read().contains(task_id) {
            return Ok(());
        }
        self.retired.write().remove(task_id);
        if limits.max_rows == 0 || !self.root.join(task_id).is_dir() {
            return Ok(());
        }
        let partition = match self.partition(task_id, limits) {
            Ok(partition) => partition,
            Err(HistoryError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        };
        let loaded = load_meta(&partition, task_id);
        // Keep the map read guard across the metadata insert so a concurrent
        // purge cannot remove the partition and then be overwritten by stale
        // metadata.
        let partitions = self.partitions.read();
        if !partitions.contains_key(task_id) || self.purging.read().contains(task_id) {
            return Ok(());
        }
        let mut meta = self.meta.write();
        let entry = meta.entry(task_id.to_string()).or_default();
        // A run may have completed while the partition was being scanned.
        if entry
            .latest_time
            .is_none_or(|current| loaded.latest_time.is_some_and(|loaded| loaded > current))
        {
            *entry = loaded;
        }
        Ok(())
    }

    pub async fn load_task_async(
        self: &Arc<Self>,
        task_id: String,
        limits: TaskHistoryConfig,
    ) -> Result<(), HistoryError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.load_task(&task_id, &limits))
            .await
            .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    /// Removes task directories that no longer belong to a task.
    pub fn cleanup_orphans(&self, tasks: &BTreeMap<String, TaskHistoryConfig>) -> Vec<PathBuf> {
        crate::history::cleanup_orphan_directories(&self.root, tasks, "task")
    }

    pub async fn append_async(
        self: &Arc<Self>,
        run: Arc<TaskRun>,
        encoded: Vec<u8>,
        limits: TaskHistoryConfig,
    ) -> Result<(), HistoryError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let task_id = run.summary.task_id.clone();
            store.append(&task_id, run, &encoded, &limits)
        })
        .await
        .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    fn append(
        &self,
        task_id: &str,
        run: Arc<TaskRun>,
        encoded: &[u8],
        limits: &TaskHistoryConfig,
    ) -> Result<(), HistoryError> {
        let closed = self.closed.read();
        if *closed
            || self.retired.read().contains(task_id)
            || self.purging.read().contains(task_id)
            || limits.max_rows == 0
        {
            return Ok(());
        }
        let partition = match self.partition(task_id, limits) {
            Ok(partition) => partition,
            Err(HistoryError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        };
        let time = run
            .summary
            .time
            .timestamp_nanos_opt()
            .ok_or_else(|| HistoryError::Corrupt("run time is out of range".to_string()))?;
        partition.append(encoded, time)?;
        if partition.needs_prune(
            Some(limits.max_size.as_bytes()),
            Some(u64::from(limits.max_rows)),
        ) {
            partition.prune_exact(
                Some(limits.max_size.as_bytes()),
                Some(u64::from(limits.max_rows)),
            )?;
        }
        let partitions = self.partitions.read();
        if !partitions.contains_key(task_id) || self.purging.read().contains(task_id) {
            return Ok(());
        }
        let mut meta_guard = self.meta.write();
        let meta = meta_guard.entry(task_id.to_string()).or_default();
        meta.last_run = Some(run.summary.clone());
        meta.latest_time = Some(
            meta.latest_time
                .map_or(run.summary.time, |current| current.max(run.summary.time)),
        );
        Ok(())
    }

    pub async fn get(
        self: &Arc<Self>,
        task_id: &str,
        run_id: Uuid,
    ) -> Result<Option<TaskRun>, HistoryError> {
        let store = self.clone();
        let task_id = task_id.to_string();
        tokio::task::spawn_blocking(move || store.get_sync(&task_id, run_id))
            .await
            .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    fn get_sync(&self, task_id: &str, run_id: Uuid) -> Result<Option<TaskRun>, HistoryError> {
        let Some(partition) = self.partition_if_exists(task_id) else {
            return Ok(None);
        };
        // Segments are append-ordered. Scan newest-first and decode only the
        // matching record; action bodies of other runs are never parsed.
        for meta in partition.segment_metas().iter().rev() {
            let mut found = None;
            partition.for_each_record_in(meta, None, None, |_, body| {
                match crate::history::codec::decode_summary(task_id, body) {
                    Ok(summary) if summary.id == run_id => {
                        found = Some(crate::history::codec::decode_run(task_id, body)?);
                        Ok(false)
                    }
                    Ok(_) | Err(_) => Ok(true),
                }
            })?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    pub async fn list_with_feed(
        self: &Arc<Self>,
        params: &TasksHistoryParams,
        feed_runs: Vec<RunSummary>,
    ) -> Result<TaskHistoryPage, HistoryError> {
        let store = self.clone();
        let params = params.clone();
        tokio::task::spawn_blocking(move || store.list_with_feed_sync(&params, feed_runs))
            .await
            .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    fn list_with_feed_sync(
        &self,
        params: &TasksHistoryParams,
        feed_runs: Vec<RunSummary>,
    ) -> Result<TaskHistoryPage, HistoryError> {
        let task_ids: Vec<String> = if params.task_ids.is_empty() {
            self.partitions.read().keys().cloned().collect()
        } else {
            params.task_ids.clone()
        };
        let from_nanos = params.from.and_then(|time| time.timestamp_nanos_opt());
        let until_nanos = params.until.and_then(|time| time.timestamp_nanos_opt());
        let filter = RunFilter::new(
            &params.task_ids,
            &params.trigger_ids,
            &params.types,
            &params.outcomes,
        );
        let mut history_ids = HashSet::new();
        let mut sorted_runs = Vec::new();
        for task_id in &task_ids {
            let Some(partition) = self.partition_if_exists(task_id) else {
                continue;
            };
            let summaries = partition
                .read_run_summaries(from_nanos, until_nanos)?
                .into_iter()
                .map(|(_, mut summary)| {
                    summary.task_id = task_id.clone();
                    summary
                })
                .filter(|summary| filter.matches(summary) && within_bounds(summary, params))
                .collect::<Vec<_>>();
            history_ids.extend(summaries.iter().map(|summary| summary.id));
            if !summaries.is_empty() {
                sorted_runs.push(summaries);
            }
        }
        let feed = feed_runs
            .into_iter()
            .filter(|run| {
                !history_ids.contains(&run.id) && filter.matches(run) && within_bounds(run, params)
            })
            .collect::<Vec<_>>();
        if !feed.is_empty() {
            sorted_runs.push(feed);
        }
        let runs = merge_run_summaries(sorted_runs);
        let window =
            window_sorted_by_time(runs, params.order, params.offset, page_limit(params.limit));
        Ok(TaskHistoryPage {
            runs: window.items,
            total: window.total,
        })
    }

    pub async fn purge(self: &Arc<Self>, task_id: &str) -> Result<(), HistoryError> {
        let store = self.clone();
        let task_id = task_id.to_string();
        tokio::task::spawn_blocking(move || store.purge_sync(&task_id))
            .await
            .map_err(|error| HistoryError::Task(error.to_string()))?
    }

    /// Marks a task as removed so a run admitted just before deletion cannot
    /// recreate its history directory.
    pub fn retire_task(&self, task_id: &str) {
        self.retired.write().insert(task_id.to_string());
    }

    fn purge_sync(&self, task_id: &str) -> Result<(), HistoryError> {
        // Mark the task as purging before removing its partition. New appends
        // return early while the directory is deleted, but unrelated tasks are
        // never blocked by that deletion.
        let partition = {
            let mut partitions = self.partitions.write();
            self.purging.write().insert(task_id.to_string());
            let partition = partitions.remove(task_id);
            drop(partitions);
            partition
        };
        self.meta.write().remove(task_id);

        let result = match partition {
            Some(partition) => partition.delete(),
            None => {
                let path = self.root.join(task_id);
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(HistoryError::Io(error)),
                }
            }
        };
        self.purging.write().remove(task_id);
        result
    }

    pub fn last_run(&self, task_id: &str) -> Option<RunSummary> {
        self.meta
            .read()
            .get(task_id)
            .and_then(|meta| meta.last_run.clone())
    }

    pub fn latest_time(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.meta
            .read()
            .values()
            .filter_map(|meta| meta.latest_time)
            .max()
    }

    #[cfg(test)]
    fn rows(&self, task_id: &str) -> u64 {
        self.partition_if_exists(task_id)
            .map_or(0, |partition| partition.rows())
    }

    /// Flushes every open partition so the most recent appends reach disk
    /// within `history.flushInterval` of a crash even without a rotation.
    pub fn flush(&self) {
        let partitions: Vec<(String, Arc<Partition>)> = self
            .partitions
            .read()
            .iter()
            .map(|(task_id, partition)| (task_id.clone(), partition.clone()))
            .collect();
        for (task_id, partition) in partitions {
            if let Err(error) = partition.flush() {
                crate::logging::warn!(
                    error = %error,
                    task = %task_id,
                    "unable to flush task history"
                );
            }
        }
    }

    /// Flushes every open partition so a soft restart can close the old store.
    /// Later appends from an abandoned run are ignored.
    pub fn shutdown(&self) {
        *self.closed.write() = true;
        self.flush();
    }

    fn partition(
        &self,
        task_id: &str,
        limits: &TaskHistoryConfig,
    ) -> Result<Arc<Partition>, HistoryError> {
        // Keep the write lock across the open so two concurrent callers cannot
        // create separate writers for the same active segment.
        let mut partitions = self.partitions.write();
        if let Some(partition) = partitions.get(task_id) {
            return Ok(partition.clone());
        }
        if self.purging.read().contains(task_id) {
            return Err(HistoryError::Closed);
        }
        let partition = self.open_partition(task_id, limits)?;
        partitions.insert(task_id.to_string(), partition.clone());
        Ok(partition)
    }

    fn partition_if_exists(&self, task_id: &str) -> Option<Arc<Partition>> {
        self.partitions.read().get(task_id).cloned()
    }

    fn open_partition(
        &self,
        task_id: &str,
        limits: &TaskHistoryConfig,
    ) -> Result<Arc<Partition>, HistoryError> {
        let effective_segment = self.segment_size.min(limits.max_size.as_bytes().max(1));
        Partition::open(
            &self.root.join(task_id),
            SegmentKind::Runs,
            effective_segment,
            self.file_mode,
            self.on_corrupt,
        )
        .map(Arc::new)
    }
}

fn load_meta(partition: &Partition, task_id: &str) -> TaskMeta {
    let last_run = partition
        .last_record()
        .ok()
        .flatten()
        .and_then(|body| crate::history::codec::decode_summary(task_id, &body).ok());
    TaskMeta {
        latest_time: last_run.as_ref().map(|run| run.time),
        last_run,
    }
}

/// Merges ascending run-summary streams, de-duplicating by run ID. A stream
/// that is not ascending is sorted on its own first, so a concurrent append
/// cannot make the whole result wrong.
fn merge_run_summaries(mut runs: Vec<Vec<RunSummary>>) -> Vec<RunSummary> {
    for run in &mut runs {
        if !run.windows(2).all(|pair| pair[0].time <= pair[1].time) {
            run.sort_by_key(|summary| summary.time);
        }
    }

    let mut heap = BinaryHeap::new();
    for (run_index, run) in runs.iter().enumerate() {
        if let Some(summary) = run.first() {
            heap.push(Reverse((summary.time, summary.id, run_index, 0)));
        }
    }

    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    while let Some(Reverse((_, _, run_index, item_index))) = heap.pop() {
        let summary = &runs[run_index][item_index];
        if seen.insert(summary.id) {
            merged.push(summary.clone());
        }
        let next = item_index + 1;
        if let Some(summary) = runs[run_index].get(next) {
            heap.push(Reverse((summary.time, summary.id, run_index, next)));
        }
    }
    merged
}

fn within_bounds(run: &RunSummary, params: &TasksHistoryParams) -> bool {
    !params.from.is_some_and(|from| run.time < from)
        && !params.until.is_some_and(|until| run.time >= until)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::codec::{decode_run, decode_summary, encode_run};
    use chrono::{TimeDelta, Utc};
    use hodeco_contract::domain::{
        ManualRunTrigger, RunChain, RunOutcome, RunTrigger, TriggerRef, TriggerType,
    };
    use hodeco_contract::utils::Size;

    fn config() -> TaskHistoryConfig {
        TaskHistoryConfig {
            max_size: Size::from_bytes(1024 * 1024),
            max_rows: 1000,
        }
    }

    fn run(task_id: &str, time: chrono::DateTime<Utc>) -> TaskRun {
        TaskRun {
            summary: RunSummary {
                id: Uuid::new_v4(),
                task_id: task_id.to_string(),
                time,
                started_at: time,
                delayed_until: None,
                finished_at: time,
                trigger: TriggerRef {
                    id: "manual".to_string(),
                    kind: TriggerType::Manual,
                },
                outcome: RunOutcome::Succeeded,
                action_count: 0,
                next_count: 0,
                error: None,
            },
            trigger: RunTrigger::Manual(ManualRunTrigger {
                id: "manual".to_string(),
                payload: None,
                metadata: Default::default(),
            }),
            actions: Vec::new(),
            selector: None,
            next_tasks: Vec::new(),
            skipped_next: Vec::new(),
            chain: RunChain {
                chain_id: Uuid::new_v4(),
                parent_run_id: None,
                depth: 0,
            },
            error: None,
        }
    }

    fn open(
        name: &str,
        limits: TaskHistoryConfig,
    ) -> (TaskHistory, BTreeMap<String, TaskHistoryConfig>, PathBuf) {
        let root = std::env::temp_dir().join(format!("hodeco-tasks-{name}-{}", Uuid::new_v4()));
        let tasks = BTreeMap::from([("task".to_string(), limits)]);
        let (history, report) = TaskHistory::open(
            root.clone(),
            64 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &tasks,
        );
        assert!(report.corrupt.is_empty(), "{report:?}");
        (history, tasks, root)
    }

    fn append(history: &TaskHistory, run: &TaskRun, encoded: &[u8], limits: &TaskHistoryConfig) {
        history
            .append(&run.summary.task_id, Arc::new(run.clone()), encoded, limits)
            .unwrap();
    }

    fn run_with_trigger(task_id: &str, time: chrono::DateTime<Utc>, trigger_id: &str) -> TaskRun {
        let mut run = run(task_id, time);
        run.summary.trigger.id = trigger_id.to_string();
        if let RunTrigger::Manual(trigger) = &mut run.trigger {
            trigger.id = trigger_id.to_string();
        }
        run
    }

    #[test]
    fn history_survives_reopen_and_exposes_last_run() {
        let (history, tasks, root) = open("reopen", config());
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        let mut last = None;
        for index in 0..3 {
            let run = run("task", base + TimeDelta::seconds(index));
            append(&history, &run, &encode_run(&run).unwrap(), limits);
            last = Some(run);
        }
        let last = last.unwrap();
        history.shutdown();
        drop(history);

        let (history, report) = TaskHistory::open(
            root.clone(),
            limits.max_size.as_bytes(),
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
            &tasks,
        );
        assert_eq!(report.loaded, 1);
        assert_eq!(history.rows("task"), 3);
        assert_eq!(history.last_run("task").unwrap().id, last.summary.id);
        assert_eq!(history.latest_time(), Some(last.summary.time));

        let params = TasksHistoryParams {
            task_ids: vec!["task".to_string()],
            ..Default::default()
        };
        let result = history.list_with_feed_sync(&params, Vec::new()).unwrap();
        assert_eq!(result.runs.len(), 3);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exact_limits_keep_newest_rows() {
        let mut limits = config();
        limits.max_rows = 3;
        let (history, tasks, root) = open("limits", limits);
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        let mut ids = Vec::new();
        for index in 0..5 {
            let run = run("task", base + TimeDelta::seconds(index));
            ids.push(run.summary.id);
            append(&history, &run, &encode_run(&run).unwrap(), limits);
        }
        assert_eq!(history.rows("task"), 3);
        let params = TasksHistoryParams {
            task_ids: vec!["task".to_string()],
            ..Default::default()
        };
        let result = history.list_with_feed_sync(&params, Vec::new()).unwrap();
        let mut expected = ids[2..].to_vec();
        expected.reverse();
        assert_eq!(
            result.runs.iter().map(|run| run.id).collect::<Vec<_>>(),
            expected
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merges_history_and_feed_with_trigger_filters() {
        let (history, tasks, root) = open("merge", config());
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        let first = run_with_trigger("task", base, "main");
        let second = run_with_trigger("task", base + TimeDelta::seconds(1), "other");
        append(&history, &first, &encode_run(&first).unwrap(), limits);
        append(&history, &second, &encode_run(&second).unwrap(), limits);

        let duplicate = first.summary.clone();
        let mut feed_run = run_with_trigger("task", base + TimeDelta::seconds(2), "feed");
        let feed_summary = feed_run.summary.clone();
        feed_run.summary.trigger.id = "feed".to_string();

        let params = TasksHistoryParams {
            task_ids: vec!["task".to_string()],
            trigger_ids: vec!["main".to_string(), "feed".to_string()],
            include_feed: true,
            ..Default::default()
        };
        let result = history
            .list_with_feed_sync(&params, vec![duplicate, feed_summary])
            .unwrap();
        assert_eq!(result.total, 2);
        assert_eq!(
            result.runs.iter().map(|run| run.id).collect::<Vec<_>>(),
            vec![feed_run.summary.id, first.summary.id]
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merge_sorts_unsorted_runs_and_drops_duplicate_ids() {
        let base = Utc::now();
        let older = run("task", base).summary;
        let newer = run("task", base + TimeDelta::seconds(1)).summary;
        let merged = merge_run_summaries(vec![
            vec![newer.clone(), older.clone()],
            vec![older.clone(), newer.clone()],
        ]);
        assert_eq!(
            merged.iter().map(|run| run.id).collect::<Vec<_>>(),
            vec![older.id, newer.id]
        );
    }

    #[test]
    fn summary_pages_ignore_corrupt_action_blocks() {
        let (history, tasks, root) = open("summary", config());
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        let run = run("task", base);
        let mut encoded = encode_run(&run).unwrap();
        let blocks = u16::from_le_bytes(encoded[0..2].try_into().unwrap()) as usize;
        let mut offset = 2_usize;
        let mut core_end = 0_usize;
        for index in 0..blocks {
            let length =
                u32::from_le_bytes(encoded[offset + 1..offset + 5].try_into().unwrap()) as usize;
            let end = offset + 5 + length;
            if index == 0 {
                core_end = end;
            }
            offset = end;
        }
        // Corrupt the byte immediately after RUN_CORE, which belongs to CHAIN.
        encoded[core_end] ^= 0xFF;
        assert!(decode_run("task", &encoded).is_err());
        assert_eq!(decode_summary("task", &encoded).unwrap().id, run.summary.id);
        append(&history, &run, &encoded, limits);
        let params = TasksHistoryParams {
            task_ids: vec!["task".to_string()],
            ..Default::default()
        };
        let result = history.list_with_feed_sync(&params, Vec::new()).unwrap();
        assert_eq!(result.runs.len(), 1);
        assert_eq!(result.runs[0].id, run.summary.id);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn summary_pages_keep_counts_and_skip_large_action_bodies() {
        let (history, tasks, root) = open("summary-large", config());
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        let mut run = run("task", base);
        run.actions.push(hodeco_contract::domain::RunAction {
            id: "capture".to_string(),
            started_at: base,
            finished_at: base,
            status: hodeco_contract::domain::ActionOutcome::Succeeded,
            command: Some(hodeco_contract::domain::RunCommandAction {
                command_id: "meter".to_string(),
                executable: "meter".to_string(),
                args: Vec::new(),
                exit_code: Some(0),
                stdout: Some(hodeco_contract::utils::Base64Bytes::from(vec![
                    0xAB;
                    32 * 1024
                ])),
                output_truncated: false,
            }),
            message: None,
            delay: None,
            task_enabled: None,
            thing_write: None,
            thing_invoke: None,
            error: None,
        });
        run.next_tasks
            .push(hodeco_contract::domain::NextTaskRecord {
                task_id: "child".to_string(),
                run_id: Uuid::new_v4(),
                rule: hodeco_contract::domain::NextConditionCode::Always,
                selector_exit_code: None,
            });
        append(&history, &run, &encode_run(&run).unwrap(), limits);

        let params = TasksHistoryParams {
            task_ids: vec!["task".to_string()],
            ..Default::default()
        };
        let result = history.list_with_feed_sync(&params, Vec::new()).unwrap();
        assert_eq!(result.runs.len(), 1);
        assert_eq!(result.runs[0].id, run.summary.id);
        assert_eq!(result.runs[0].action_count, 1);
        assert_eq!(result.runs[0].next_count, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn purge_and_orphan_cleanup_remove_directories() {
        let (history, tasks, root) = open("purge", config());
        let limits = tasks.get("task").unwrap();
        let base = Utc::now();
        for index in 0..3 {
            let run = run("task", base + TimeDelta::seconds(index));
            append(&history, &run, &encode_run(&run).unwrap(), limits);
        }
        history.shutdown();
        history.purge_sync("task").unwrap();
        assert_eq!(history.rows("task"), 0);
        assert!(!root.join("task").exists());

        std::fs::create_dir_all(root.join("orphan")).unwrap();
        std::fs::write(root.join("orphan").join("00000001.hseg"), b"orphan").unwrap();
        let removed = history.cleanup_orphans(&tasks);
        assert_eq!(removed, vec![root.join("orphan")]);
        assert!(!root.join("orphan").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn get_returns_full_run_for_matching_id() {
        let (history, tasks, root) = open("get", config());
        let limits = tasks.get("task").unwrap();
        let first = run("task", Utc::now());
        let second = run("task", Utc::now() + TimeDelta::seconds(1));
        append(&history, &first, &encode_run(&first).unwrap(), limits);
        append(&history, &second, &encode_run(&second).unwrap(), limits);
        let found = history
            .get_sync("task", second.summary.id)
            .unwrap()
            .unwrap();
        assert_eq!(found.summary.id, second.summary.id);
        assert_eq!(
            history
                .get_sync("task", first.summary.id)
                .unwrap()
                .unwrap()
                .summary
                .id,
            first.summary.id
        );
        assert!(history.get_sync("task", Uuid::new_v4()).unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
