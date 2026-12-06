use crate::automation::engine;
use crate::automation::feed::RunFeed;
use crate::automation::runtime::TaskRuntime;
use crate::automation::scheduler;
use crate::automation::store::{AutomationSnapshot, AutomationStore};
use crate::config::{ConfigBundle, ConfigStore, ServicesStore, catalog_path};
use crate::events::{self, Event};
use crate::history::{MessageHistory, StateHistory, StateRecordKey, TaskHistory};
use crate::http;
use crate::logging::{error, info, warn};
use crate::messages::MessageStore;
use crate::services::StatusEvent;
use crate::services::discovery::DiscoveryRegistry;
use crate::services::registry::ServiceRegistry;
use crate::states::{CompiledStates, PointKey, StateRuntime};
use chrono::{DateTime, Utc};
use hodeco_contract::config::Config;
use hodeco_contract::domain::{ServiceKey, ServiceRef};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast};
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
    pub state_runtime: Arc<StateRuntime>,
    pub run_feed: Arc<RunFeed>,
    pub registry: Arc<ServiceRegistry>,
    pub discovery: Arc<DiscoveryRegistry>,
    pub store: Arc<MessageStore>,
    pub events: broadcast::Sender<Event>,
    pub resync: broadcast::Sender<()>,
    pub cancel: CancellationToken,
    pub shutting_down: Arc<AtomicBool>,
    pub restart_requested: Arc<AtomicBool>,
    pub ws_limits: Arc<Semaphore>,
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

impl Gateway {
    async fn run(self, cancel: CancellationToken) -> Result<(), AppError> {
        let Gateway {
            state,
            mut status_events,
        } = self;

        let mut store_events = state.store.subscribe();
        let mut discovery_events = state.discovery.subscribe();
        let mut flush = tokio::time::interval(state.config.history.flush_interval.as_std());
        flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        flush.tick().await;

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = flush.tick() => {
                    let history = state.message_history.clone();
                    match tokio::task::spawn_blocking(move || history.expire_pending(Utc::now())).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => warn!(error = %error, "unable to expire pending messages"),
                        Err(error) => warn!(error = %error, "message history task failed"),
                    }
                    let history = state.message_history.clone();
                    match tokio::task::spawn_blocking(move || history.flush()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => warn!(error = %error, "unable to flush message history"),
                        Err(error) => warn!(error = %error, "message history task failed"),
                    }
                    let history = state.history.clone();
                    match tokio::task::spawn_blocking(move || history.flush()).await {
                        Ok(()) => {}
                        Err(error) => warn!(error = %error, "task history flush task failed"),
                    }
                    let history = state.state_history.clone();
                    match tokio::task::spawn_blocking(move || history.flush()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => warn!(error = %error, "unable to flush state history"),
                        Err(error) => warn!(error = %error, "state history flush task failed"),
                    }
                    emit_message_trim(&state);
                }
                event = store_events.recv() => {
                    let mut batch = Vec::with_capacity(256);
                    match event {
                        Ok(event) => batch.push(event),
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "message event stream lagged; requesting client resync");
                            let _ = state.resync.send(());
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            warn!("message event stream closed");
                            break;
                        }
                    }
                    while batch.len() < 256 {
                        match store_events.try_recv() {
                            Ok(event) => batch.push(event),
                            Err(broadcast::error::TryRecvError::Empty) => break,
                            Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                                warn!(skipped, "message event stream lagged; requesting client resync");
                                let _ = state.resync.send(());
                                break;
                            }
                            Err(broadcast::error::TryRecvError::Closed) => break,
                        }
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
                    for event in &batch {
                        engine::handle_store_event(&state, event);
                    }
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
                            let _ = state.events.send(Event::ServiceStateChanged {
                                service: ServiceRef::from(service),
                                status,
                            });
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

        state.registry.shutdown().await;
        state.discovery.shutdown().await;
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
        location: schedules.location,
        timezone: schedules.timezone,
    };
    let automation = Arc::new(AutomationStore::new(automation_snapshot, paths));
    let config = Arc::new(config);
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

    let state_history_configs: BTreeMap<String, hodeco_contract::domain::StateHistoryConfig> =
        automation
            .snapshot()
            .states
            .values()
            .map(|state| (state.id.clone(), state.history.clone()))
            .collect();
    let state_root = config.history.states.dir.clone();
    let state_segment_size = config.history.states.segment_size.as_bytes();
    let state_on_corrupt = config.history.on_corrupt;
    let (state_history, state_report, state_orphans) = tokio::task::spawn_blocking(move || {
        let (history, report) = StateHistory::open(
            state_root,
            state_segment_size,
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
        (history, report, orphans)
    })
    .await
    .map_err(|error| -> AppError { Box::new(error) })?;
    if state_report.loaded > 0 {
        info!(states = state_report.loaded, "state history loaded");
    }
    for path in state_orphans {
        warn!(path = %path.display(), "removed orphan state history directory");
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

    let (events, _) = events::channel();
    let (resync, _) = broadcast::channel(1);
    let registry = Arc::new(ServiceRegistry::with_defaults(store.clone(), &cancel_token));
    let status_events = registry.subscribe_status();
    let discovery = Arc::new(DiscoveryRegistry::with_defaults(&cancel_token));
    let run_feed = Arc::new(RunFeed::new(&config.task_engine.run_feed));
    let runtime = Arc::new(TaskRuntime::with_shutdown(
        config.task_engine.max_concurrent_runs,
        &cancel_token,
    ));
    runtime.seed_history_time(latest_time);
    let ws_limit = if config.http_server.max_connections == 0 {
        Semaphore::MAX_PERMITS
    } else {
        config.http_server.max_connections as usize
    };
    let ws_limits = Arc::new(Semaphore::new(ws_limit));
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
            protocol: service.protocol.clone(),
            transport: service.transport.clone(),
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

    let compiled_states = Arc::new(CompiledStates::compile(&automation.snapshot(), &registry));
    let expected_state_keys: BTreeSet<StateRecordKey> = compiled_states
        .points
        .keys()
        .map(PointKey::record_key)
        .collect();
    let latest_history = state_history.clone();
    let state_latest = tokio::task::spawn_blocking(move || {
        latest_history.latest_records_for(&expected_state_keys)
    })
    .await
    .map_err(|error| -> AppError { Box::new(error) })?
    .unwrap_or_else(|error| {
        warn!(error = %error, "unable to load state latest values");
        Vec::new()
    });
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
        state_runtime,
        run_feed,
        registry: registry.clone(),
        discovery: discovery.clone(),
        store: store.clone(),
        events,
        resync,
        cancel: cancel_token.clone(),
        shutting_down: Arc::new(AtomicBool::new(false)),
        restart_requested: Arc::new(AtomicBool::new(false)),
        ws_limits,
        started_at: Utc::now(),
        system_timezone,
    };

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

    let mut gateway_done = false;
    let mut http_done = false;
    let mut scheduler_done = false;
    let mut state_scheduler_done = false;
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
            early_error = Some(match result {
                Ok(()) => "scheduler stopped unexpectedly".to_string().into(),
                Err(error) => Box::new(error),
            });
        }
        result = &mut state_scheduler => {
            state_scheduler_done = true;
            early_error = Some(match result {
                Ok(()) => "state scheduler stopped unexpectedly".to_string().into(),
                Err(error) => Box::new(error),
            });
        }
    }

    state.shutting_down.store(true, Ordering::SeqCst);
    state.runtime.cancel_runs();
    http_cancel.cancel();
    gateway_cancel.cancel();
    scheduler_cancel.cancel();
    state_scheduler_cancel.cancel();

    if !http_done {
        shutdown_task("http server", &mut http).await;
    }
    if !gateway_done {
        shutdown_task("gateway", &mut gateway).await;
    }
    if !scheduler_done {
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut scheduler).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(error = %error, "scheduler task failed during shutdown"),
            Err(_) => {
                warn!("scheduler shutdown timed out");
                scheduler.abort();
                let _ = scheduler.await;
            }
        }
    }
    if !state_scheduler_done {
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut state_scheduler).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(error = %error, "state scheduler task failed during shutdown"),
            Err(_) => {
                warn!("state scheduler shutdown timed out");
                state_scheduler.abort();
                let _ = state_scheduler.await;
            }
        }
    }

    state.runtime.wait_for_runs(SHUTDOWN_TIMEOUT).await;
    let history = state.message_history.clone();
    match tokio::task::spawn_blocking(move || history.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(error = %error, "unable to flush message history during shutdown"),
        Err(error) => warn!(error = %error, "message history task failed during shutdown"),
    }
    let history = state.history.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || history.shutdown()).await {
        warn!(error = %error, "task history shutdown task failed");
    }
    let history = state.state_history.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || history.shutdown()).await {
        warn!(error = %error, "state history shutdown task failed");
    }

    if cancel_token.is_cancelled() {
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
