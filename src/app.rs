use crate::automation::engine;
use crate::automation::feed::RunFeed;
use crate::automation::runtime::TaskRuntime;
use crate::automation::scheduler;
use crate::automation::store::{AutomationSnapshot, AutomationStore};
use crate::config::{ConfigBundle, ConfigStore, ServicesStore, catalog_path};
use crate::events::{self, Event};
use crate::history::{LatestStore, MessageHistory, StateHistory, TaskHistory};
use crate::http;
use crate::logging::{error, info, warn};
use crate::messages::MessageStore;
use crate::services::StatusEvent;
use crate::services::discovery::DiscoveryRegistry;
use crate::services::registry::ServiceRegistry;
use crate::states::{CompiledStates, StateRuntime};
use chrono::{DateTime, Utc};
use hodeco_contract::config::Config;
use hodeco_contract::domain::ServiceKey;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const RESTART_DELAY: Duration = Duration::from_millis(100);

pub type AppError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Why the application runtime stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownReason {
    Stopped,
    Restart,
}

/// Shared application services used by the HTTP/WebSocket API.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub config_store: Arc<ConfigStore>,
    pub services_store: Arc<ServicesStore>,
    pub automation: Arc<AutomationStore>,
    pub runtime: Arc<TaskRuntime>,
    pub history: Arc<TaskHistory>,
    pub message_history: Arc<MessageHistory>,
    pub state_history: Arc<StateHistory>,
    pub latest_store: Arc<LatestStore>,
    pub state_runtime: Arc<StateRuntime>,
    pub thing_runtime: Arc<crate::things::runtime::ThingRuntime>,
    pub thing_timers: Arc<engine::ThingTriggerTimers>,
    pub run_feed: Arc<RunFeed>,
    pub registry: Arc<ServiceRegistry>,
    pub discovery: Arc<DiscoveryRegistry>,
    pub store: Arc<MessageStore>,
    pub events: broadcast::Sender<Event>,
    pub resync: broadcast::Sender<()>,
    pub cancel: CancellationToken,
    pub shutting_down: Arc<AtomicBool>,
    pub restart_requested: Arc<AtomicBool>,
    pub started_at: DateTime<Utc>,
    /// System IANA time zone, resolved once at startup for `schedules.list`.
    pub system_timezone: Option<String>,
}

impl AppState {
    /// Requests an in-process restart. After a short delay the run
    /// cancellation token fires, `app::run` returns `ShutdownReason::Restart`,
    /// and `service_main` starts the next run in the same process.
    pub fn request_restart(&self) {
        if self.restart_requested.swap(true, Ordering::SeqCst) {
            return;
        }
        let cancel = self.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_DELAY).await;
            cancel.cancel();
        });
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }
}

struct Gateway {
    state: AppState,
    status_events: broadcast::Receiver<StatusEvent>,
}

fn emit_message_trim(state: &AppState) {
    if let Some(trim) = state.message_history.take_trim() {
        let _ = state.events.send(Event::MessageTrimmed {
            before: trim.before,
            store_total: trim.store_total,
        });
    }
}

/// Re-queues latest-snapshot IDs if the async caller is cancelled or dropped
/// while the blocking write is still in flight.
struct DirtyLatestGuard {
    runtime: Arc<StateRuntime>,
    state_ids: Vec<String>,
    armed: bool,
}

impl DirtyLatestGuard {
    fn new(runtime: Arc<StateRuntime>, state_ids: Vec<String>) -> Self {
        Self {
            runtime,
            state_ids,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DirtyLatestGuard {
    fn drop(&mut self) {
        if self.armed {
            self.runtime
                .mark_dirty_states(std::mem::take(&mut self.state_ids));
        }
    }
}

async fn persist_dirty_latest(state: &AppState, context: &'static str, final_pass: bool) {
    let dirty = state.state_runtime.drain_dirty_latest();
    if dirty.is_empty() {
        return;
    }
    let remaining_ids: Vec<String> = dirty.iter().map(|(state_id, _)| state_id.clone()).collect();
    let mut guard = DirtyLatestGuard::new(state.state_runtime.clone(), remaining_ids);
    let store = state.latest_store.clone();
    let failed = match tokio::task::spawn_blocking(move || {
        let mut failed = Vec::new();
        for (state_id, records) in dirty {
            let result = match (final_pass, records.is_empty()) {
                (true, true) => store.remove_final(&state_id),
                (true, false) => store.write_final(&state_id, &records),
                (false, true) => store.remove(&state_id),
                (false, false) => store.write(&state_id, &records),
            };
            if let Err(error) = result {
                warn!(state = %state_id, error = %error, context, "unable to persist latest snapshot");
                failed.push(state_id);
            }
        }
        failed
    })
    .await
    {
        Ok(failed) => failed,
        Err(error) => {
            warn!(error = %error, context, "latest snapshot persistence task failed");
            // Leave the guard armed so every drained ID is retried.
            return;
        }
    };
    if !failed.is_empty() {
        state.state_runtime.mark_dirty_states(failed);
    }
    guard.disarm();
}

async fn flush_histories(state: &AppState) {
    // Sync all three stores in one blocking-pool hop so a slow disk does not
    // occupy several Tokio tasks at once.
    let message_history = state.message_history.clone();
    let task_history = state.history.clone();
    let state_history = state.state_history.clone();
    let live_store = state.store.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || {
        match message_history.expire_pending(Utc::now(), |id| {
            live_store.get(id).map(|message| message.state)
        }) {
            Ok(()) => {}
            Err(error) => warn!(error = %error, "unable to expire pending messages"),
        }
        match message_history.flush() {
            Ok(()) => {}
            Err(error) => warn!(error = %error, "unable to flush message history"),
        }
        task_history.flush();
        match state_history.flush() {
            Ok(()) => {}
            Err(error) => warn!(error = %error, "unable to flush state history"),
        }
    })
    .await
    {
        warn!(error = %error, "history flush task failed");
    }
    emit_message_trim(state);
}

async fn latest_persistence_loop(state: AppState, cancel: CancellationToken) {
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tick.tick() => persist_dirty_latest(&state, "scheduled", false).await,
        }
    }
}

async fn history_flush_loop(state: AppState, cancel: CancellationToken) {
    let period = state
        .config
        .history
        .flush_interval
        .as_std()
        .max(Duration::from_millis(1));
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tick.tick() => flush_histories(&state).await,
        }
    }
}

impl Gateway {
    async fn run(self, cancel: CancellationToken) -> Result<(), AppError> {
        let Gateway {
            state,
            mut status_events,
        } = self;

        let mut discovery_events = state.discovery.subscribe();

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                event = state.store.next_event() => {
                    let mut batch = Vec::with_capacity(256);
                    batch.push(event);
                    while batch.len() < 256 {
                        let Some(event) = state.store.try_next_event() else {
                            break;
                        };
                        batch.push(event);
                    }

                    // Persist a burst of store events in one blocking-pool hop.
                    // The gateway loop can then let the UI, task engine, and
                    // state engine see the same order without waiting for one
                    // disk round-trip per frame.
                    let history = state.message_history.clone();
                    let batch = match tokio::task::spawn_blocking(move || {
                        for event in &batch {
                            if let Err(error) = history.append(event) {
                                warn!(error = %error, "unable to append message history");
                            }
                        }
                        batch
                    })
                    .await
                    {
                        Ok(batch) => batch,
                        Err(error) => {
                            warn!(error = %error, "message history task failed");
                            continue;
                        }
                    };
                    emit_message_trim(&state);
                    engine::handle_store_events(&state, &batch);
                    crate::states::engine::handle_store_events(&state, &batch).await;
                    for event in batch {
                        let _ = state.events.send(Event::from(event));
                    }
                }
                event = discovery_events.recv() => {
                    match event {
                        Ok(event) => {
                            let _ = state.events.send(Event::from(event));
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "discovery event stream lagged; requesting client resync");
                            let _ = state.resync.send(());
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            warn!("discovery event stream closed");
                            break;
                        }
                    }
                }
                event = status_events.recv() => {
                    match event {
                        Ok((service, status)) => {
                            // A controller that just became Running should start
                            // its state polls without waiting for the idle tick.
                            state.state_runtime.wake();
                            let _ = state.events.send(Event::ServiceStateChanged {
                                service,
                                status,
                            });
                            // Status refresh only walks in-memory caches and
                            // short locks, so run it inline instead of paying
                            // for a blocking-pool hop on every status event.
                            for notification in state
                                .thing_runtime
                                .refresh_statuses(&state, true)
                            {
                                let _ = state
                                    .events
                                    .send(Event::ThingStatusChanged(notification));
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "service status event stream lagged; requesting client resync");
                            let _ = state.resync.send(());
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            warn!("service status event stream closed");
                            break;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

pub async fn run(
    bundle: ConfigBundle,
    config_path: PathBuf,
    cancel_token: CancellationToken,
) -> Result<ShutdownReason, AppError> {
    let ConfigBundle {
        config,
        services,
        tasks,
        schedules,
        commands,
        states,
        things: things_catalog,
    } = bundle;
    let paths = catalog_path(&config_path, &config);
    let config_store = Arc::new(ConfigStore::new(Some(config_path.clone()), config.clone()));
    let services_store = Arc::new(ServicesStore::new(
        Some(paths.services.clone()),
        services.services,
    ));
    let automation_snapshot = AutomationSnapshot {
        tasks: tasks
            .tasks
            .into_iter()
            .map(|task| (task.id.clone(), task))
            .collect::<BTreeMap<_, _>>(),
        schedules: schedules
            .schedules
            .into_iter()
            .map(|schedule| (schedule.id.clone(), schedule))
            .collect::<BTreeMap<_, _>>(),
        commands: commands
            .commands
            .into_iter()
            .map(|command| (command.id.clone(), command))
            .collect::<BTreeMap<_, _>>(),
        states: states
            .states
            .into_iter()
            .map(|state| (state.id.clone(), state))
            .collect::<BTreeMap<_, _>>(),
        things: things_catalog
            .valid
            .into_iter()
            .map(|thing| (thing.id.clone(), thing))
            .collect::<BTreeMap<_, _>>(),
        invalid_things: things_catalog.invalid,
        location: schedules.location,
        timezone: schedules.timezone,
    };
    let automation = Arc::new(AutomationStore::new(automation_snapshot, paths));
    let config = Arc::new(config);
    let max_backoff = config.state_engine.max_backoff.as_std();
    let effective_max_backoff = config.state_engine.effective_max_backoff();
    if max_backoff < effective_max_backoff {
        warn!(
            configured = ?max_backoff,
            effective = ?effective_max_backoff,
            "stateEngine.maxBackoff is below 2 × stateEngine.responseTimeout; using the minimum"
        );
    }
    let store = Arc::new(MessageStore::new(
        config.history.messages.memory_size.as_bytes(),
    ));
    let message_config = config.history.messages.clone();
    let file_mode = Some(config.history.file_mode);
    let on_corrupt = config.history.on_corrupt;
    let message_history = tokio::task::spawn_blocking(move || {
        MessageHistory::open(&message_config, file_mode, on_corrupt)
    })
    .await
    .map_err(|error| -> AppError { Box::new(error) })?
    .map_err(|error| -> AppError { Box::new(error) })?;
    let message_history = Arc::new(message_history);
    store.seed_latest_time(message_history.latest_time());

    let task_history_configs: BTreeMap<String, hodeco_contract::domain::TaskHistoryConfig> =
        automation
            .snapshot()
            .tasks
            .values()
            .map(|task| (task.id.clone(), task.history.clone()))
            .collect();
    let task_root = config.history.tasks.dir.clone();
    let task_segment_size = config.history.tasks.segment_size.as_bytes();
    let task_on_corrupt = config.history.on_corrupt;
    let (task_history, report, orphans, latest_time) = tokio::task::spawn_blocking(move || {
        let (history, report) = TaskHistory::open(
            task_root,
            task_segment_size,
            file_mode,
            task_on_corrupt,
            &task_history_configs,
        );
        let orphans = if report.corrupt.is_empty()
            || task_on_corrupt == hodeco_contract::config::CorruptPolicy::Ignore
        {
            history.cleanup_orphans(&task_history_configs)
        } else {
            Vec::new()
        };
        let latest_time = history.latest_time();
        (history, report, orphans, latest_time)
    })
    .await
    .map_err(|error| -> AppError { Box::new(error) })?;
    if report.loaded > 0 {
        info!(tasks = report.loaded, "task history loaded");
    }
    for path in orphans {
        warn!(path = %path.display(), "removed orphan task history directory");
    }
    for (path, error) in &report.corrupt {
        warn!(path = %path.display(), error = %error, "ignored corrupt task history segment");
    }
    if !report.corrupt.is_empty()
        && config.history.on_corrupt == hodeco_contract::config::CorruptPolicy::Fail
    {
        return Err("task history is corrupt and history.onCorrupt is fail".into());
    }
    let history = Arc::new(task_history);

    let automation_for_history = automation.snapshot();
    let state_history_configs = automation_for_history.state_history_limits();
    let mut thing_ids: BTreeSet<String> = automation_for_history.things.keys().cloned().collect();
    for invalid in &automation_for_history.invalid_things {
        if let Some(id) = &invalid.id {
            thing_ids.insert(id.clone());
        }
    }
    let mut known_latest_collectors: BTreeSet<String> =
        automation_for_history.states.keys().cloned().collect();
    for id in &thing_ids {
        known_latest_collectors.insert(crate::things::collector_id(id));
    }
    let state_root = config.history.states.dir.clone();
    let things_history_root = config.history.things.dir.clone();
    let state_segment_size = config.history.states.segment_size.as_bytes();
    let things_segment_size = config.history.things.segment_size.as_bytes();
    let state_on_corrupt = config.history.on_corrupt;
    let (state_history, state_report, state_orphans, thing_orphans) =
        tokio::task::spawn_blocking(move || {
            let (history, report) = StateHistory::open_with_things(
                state_root,
                things_history_root,
                state_segment_size,
                things_segment_size,
                file_mode,
                state_on_corrupt,
                &state_history_configs,
            );
            let orphans = if report.corrupt.is_empty()
                || state_on_corrupt == hodeco_contract::config::CorruptPolicy::Ignore
            {
                history.cleanup_orphans(&state_history_configs)
            } else {
                Vec::new()
            };
            let thing_orphans = if report.corrupt.is_empty()
                || state_on_corrupt == hodeco_contract::config::CorruptPolicy::Ignore
            {
                history.cleanup_thing_orphans(&thing_ids)
            } else {
                Vec::new()
            };
            (history, report, orphans, thing_orphans)
        })
        .await
        .map_err(|error| -> AppError { Box::new(error) })?;
    if state_report.loaded > 0 {
        info!(states = state_report.loaded, "state history loaded");
    }
    for path in state_orphans {
        warn!(path = %path.display(), "removed orphan state history directory");
    }
    for path in thing_orphans {
        warn!(path = %path.display(), "removed orphan thing history directory");
    }
    for (path, error) in &state_report.corrupt {
        warn!(path = %path.display(), error = %error, "ignored corrupt state history segment");
    }
    if !state_report.corrupt.is_empty()
        && config.history.on_corrupt == hodeco_contract::config::CorruptPolicy::Fail
    {
        return Err("state history is corrupt and history.onCorrupt is fail".into());
    }
    let state_history = Arc::new(state_history);

    let events = events::channel();
    let resync = broadcast::channel(1).0;
    let registry = Arc::new(ServiceRegistry::with_defaults(store.clone(), &cancel_token));
    let status_events = registry.subscribe_status();
    let discovery = Arc::new(DiscoveryRegistry::with_defaults(&cancel_token));
    let run_feed = Arc::new(RunFeed::new(&config.task_engine.run_feed));
    let runtime = Arc::new(TaskRuntime::with_shutdown(
        config.task_engine.max_concurrent_runs,
        &cancel_token,
    ));
    runtime.seed_history_time(latest_time);
    let system_timezone = tokio::task::spawn_blocking(hodeco_schedule::system_timezone)
        .await
        .ok()
        .and_then(Result::ok)
        .map(|timezone| timezone.name().to_string());
    if system_timezone.is_none() {
        warn!("unable to determine the system timezone; set schedules.timezone");
    }
    for service in &services_store.snapshot() {
        let key = ServiceKey {
            protocol: service.protocol,
            transport: service.transport,
            entry: service.entry.clone(),
        };
        match registry.add(key, &service.params, service.alias.clone()) {
            Ok(info) => info!(
                protocol = %info.protocol,
                transport = %info.transport,
                entry = %info.entry,
                alias = ?info.alias,
                "service registered"
            ),
            Err(error) => warn!(
                protocol = %service.protocol,
                transport = %service.transport,
                entry = %service.entry,
                error = %error,
                "unable to register service"
            ),
        }
    }

    let compile_snapshot = automation.snapshot();
    let compile_registry = registry.clone();
    let compiled_states = Arc::new(
        tokio::task::spawn_blocking(move || {
            CompiledStates::compile(&compile_snapshot, &compile_registry)
        })
        .await
        .map_err(|error| -> AppError { Box::new(error) })?,
    );
    let compiled_collectors: BTreeSet<&str> = compiled_states
        .points
        .keys()
        .map(|key| key.state_id.as_str())
        .collect();
    let expected_state_keys: BTreeSet<(&str, &str, &str, &str)> = compiled_states
        .points
        .keys()
        .map(|key| {
            (
                key.state_id.as_str(),
                key.target_id.as_str(),
                key.probe_id.as_str(),
                key.device.as_str(),
            )
        })
        .collect();
    let latest_store = Arc::new(LatestStore::new(
        config.history.states.dir.clone(),
        config.history.things.dir.clone(),
        Some(config.history.file_mode),
    ));
    let load_store = latest_store.clone();
    let on_corrupt = config.history.on_corrupt;
    let (loaded_latest, latest_corrupt) = tokio::task::spawn_blocking(move || {
        load_store.cleanup_stale_temps();
        load_store.load_all()
    })
    .await
    .map_err(|error| -> AppError { Box::new(error) })?;
    for (path, error) in &latest_corrupt {
        warn!(path = %path.display(), error = %error, "ignored corrupt latest snapshot");
    }
    if !latest_corrupt.is_empty() && on_corrupt == hodeco_contract::config::CorruptPolicy::Fail {
        return Err("state latest snapshot is corrupt and history.onCorrupt is fail".into());
    }
    let state_latest: Vec<_> = loaded_latest
        .into_iter()
        .filter(|record| {
            if !known_latest_collectors.contains(&record.state_id) {
                return false;
            }
            // Keep only compiled points for collectors that compiled, but keep
            // whole snapshots for configured collectors that have no compiled
            // points yet (for example an unresolved service) so they revive
            // when the service returns.
            !compiled_collectors.contains(record.state_id.as_str())
                || expected_state_keys.contains(&(
                    record.state_id.as_str(),
                    record.target_id.as_str(),
                    record.probe_id.as_str(),
                    record.device.as_str(),
                ))
        })
        .collect();
    let state_runtime = Arc::new(StateRuntime::new(
        config.state_engine.clone(),
        compiled_states,
        state_latest,
    ));
    let state = AppState {
        config: config.clone(),
        config_store,
        services_store: services_store.clone(),
        automation,
        runtime,
        history,
        message_history,
        state_history,
        latest_store,
        state_runtime,
        thing_runtime: Arc::new(crate::things::runtime::ThingRuntime::new()),
        thing_timers: Arc::new(engine::ThingTriggerTimers::default()),
        run_feed,
        registry: registry.clone(),
        discovery: discovery.clone(),
        store: store.clone(),
        events,
        resync,
        cancel: cancel_token.clone(),
        shutting_down: Arc::new(AtomicBool::new(false)),
        restart_requested: Arc::new(AtomicBool::new(false)),
        started_at: Utc::now(),
        system_timezone,
    };
    let seed_state = state.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || {
        seed_state.thing_runtime.seed_values(&seed_state);
        seed_state.thing_runtime.seed_statuses(&seed_state);
    })
    .await
    {
        warn!(error = %error, "thing seeding task failed");
    }

    let gateway_cancel = cancel_token.child_token();
    let mut gateway = tokio::spawn(
        Gateway {
            state: state.clone(),
            status_events,
        }
        .run(gateway_cancel.clone()),
    );

    let scheduler_cancel = cancel_token.child_token();
    let mut scheduler = tokio::spawn(scheduler::run(state.clone(), scheduler_cancel.clone()));

    let state_scheduler_cancel = cancel_token.child_token();
    let mut state_scheduler = tokio::spawn(crate::states::scheduler::run(
        state.clone(),
        state_scheduler_cancel.clone(),
    ));

    let http_cancel = cancel_token.child_token();
    let mut http = tokio::spawn(http::serve(state.clone(), http_cancel.clone()));

    let persistence_cancel = cancel_token.child_token();
    let mut persistence = tokio::spawn(latest_persistence_loop(
        state.clone(),
        persistence_cancel.clone(),
    ));

    let flush_cancel = cancel_token.child_token();
    let mut flush = tokio::spawn(history_flush_loop(state.clone(), flush_cancel.clone()));

    let mut gateway_done = false;
    let mut http_done = false;
    let mut scheduler_done = false;
    let mut state_scheduler_done = false;
    let mut persistence_done = false;
    let mut flush_done = false;
    let mut early_error = None;

    tokio::select! {
        _ = cancel_token.cancelled() => {}
        result = &mut gateway => {
            gateway_done = true;
            early_error = Some(task_error("gateway", result));
        }
        result = &mut http => {
            http_done = true;
            early_error = Some(task_error("http server", result));
        }
        result = &mut scheduler => {
            scheduler_done = true;
            early_error = Some(background_error("scheduler", result));
        }
        result = &mut state_scheduler => {
            state_scheduler_done = true;
            early_error = Some(background_error("state scheduler", result));
        }
        result = &mut persistence => {
            persistence_done = true;
            early_error = Some(background_error("latest persistence", result));
        }
        result = &mut flush => {
            flush_done = true;
            early_error = Some(background_error("history flush", result));
        }
    }

    let requested_stop = cancel_token.is_cancelled();
    state.shutting_down.store(true, Ordering::SeqCst);
    // Cancel descendants on every shutdown path, including early task errors,
    // so WebSockets, timers, and serial services stop before stores close.
    cancel_token.cancel();
    // Let serial services finish their final records without waiting for a
    // gateway consumer that is already stopping. The drain below persists them.
    state.store.stop_events();
    state.runtime.cancel_runs();
    http_cancel.cancel();
    gateway_cancel.cancel();
    scheduler_cancel.cancel();
    state_scheduler_cancel.cancel();
    persistence_cancel.cancel();
    flush_cancel.cancel();

    if !http_done {
        shutdown_task("http server", &mut http).await;
    }
    if !gateway_done {
        shutdown_task("gateway", &mut gateway).await;
    }
    if !scheduler_done {
        stop_background("scheduler", &mut scheduler).await;
    }
    if !state_scheduler_done {
        stop_background("state scheduler", &mut state_scheduler).await;
    }
    if !persistence_done {
        stop_background("latest persistence", &mut persistence).await;
    }
    if !flush_done {
        stop_background("history flush", &mut flush).await;
    }

    state.registry.shutdown().await;
    state.discovery.shutdown().await;
    state.runtime.wait_for_runs(SHUTDOWN_TIMEOUT).await;
    state.thing_timers.shutdown().await;
    let store = state.store.clone();
    let history = state.message_history.clone();
    match tokio::task::spawn_blocking(move || {
        while let Some(event) = store.try_next_event() {
            if let Err(error) = history.append(&event) {
                warn!(error = %error, "unable to append final message history event");
            }
        }
    })
    .await
    {
        Ok(()) => {}
        Err(error) => warn!(error = %error, "final message history task failed during shutdown"),
    }
    // Flush dirty latest snapshots before closing state history. Close the
    // store first so an aborted persistence writer cannot commit afterward.
    let latest_store = state.latest_store.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || latest_store.close()).await {
        warn!(error = %error, "latest snapshot close task failed");
    }
    persist_dirty_latest(&state, "shutdown", true).await;
    let message_history = state.message_history.clone();
    let task_history = state.history.clone();
    let state_history = state.state_history.clone();
    let message_task = tokio::task::spawn_blocking(move || message_history.shutdown());
    let task_task = tokio::task::spawn_blocking(move || task_history.shutdown());
    let state_task = tokio::task::spawn_blocking(move || state_history.shutdown());
    let (message_result, task_result, state_result) = tokio::join!(
        tokio::time::timeout(SHUTDOWN_TIMEOUT, message_task),
        tokio::time::timeout(SHUTDOWN_TIMEOUT, task_task),
        tokio::time::timeout(SHUTDOWN_TIMEOUT, state_task),
    );
    match message_result {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => {
            warn!(error = %error, "unable to flush message history during shutdown")
        }
        Ok(Err(error)) => {
            warn!(error = %error, "message history task failed during shutdown")
        }
        Err(_) => warn!("message history shutdown timed out"),
    }
    match task_result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(error = %error, "task history shutdown task failed"),
        Err(_) => warn!("task history shutdown timed out"),
    }
    match state_result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(error = %error, "state history task failed during shutdown"),
        Err(_) => warn!("state history shutdown timed out"),
    }

    if requested_stop {
        Ok(if state.restart_requested.load(Ordering::SeqCst) {
            ShutdownReason::Restart
        } else {
            ShutdownReason::Stopped
        })
    } else {
        Err(early_error.unwrap_or_else(|| "application stopped unexpectedly".to_string().into()))
    }
}

fn task_error(
    name: &str,
    result: Result<Result<(), AppError>, tokio::task::JoinError>,
) -> AppError {
    match result {
        Ok(Ok(())) => format!("{name} stopped unexpectedly").into(),
        Ok(Err(error)) => error,
        Err(error) => Box::new(error),
    }
}

fn background_error(name: &str, result: Result<(), tokio::task::JoinError>) -> AppError {
    match result {
        Ok(()) => format!("{name} stopped unexpectedly").into(),
        Err(error) => Box::new(error),
    }
}

async fn stop_background(name: &str, task: &mut JoinHandle<()>) {
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut *task).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(error = %error, "{name} task failed during shutdown"),
        Err(_) => {
            warn!("{name} shutdown timed out");
            task.abort();
            let _ = task.await;
        }
    }
}

async fn shutdown_task(name: &str, task: &mut JoinHandle<Result<(), AppError>>) {
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut *task).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => error!(error = %error, "{name} failed during shutdown"),
        Ok(Err(error)) => error!(error = %error, "{name} task failed during shutdown"),
        Err(_) => {
            warn!("{name} shutdown timed out");
            task.abort();
            let _ = task.await;
        }
    }
}
