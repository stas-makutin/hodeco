pub mod catalog;
pub mod discovery;
pub mod registry;
pub mod serial;
#[cfg(test)]
pub(crate) mod test_support;
pub mod zigbee;
pub mod zwave;

use self::serial::{Port, PortOpener, SerialSettings};
use crate::logging::{error, warn};
use crate::messages::MessageStore;
use futures_util::FutureExt;
use hodeco_contract::domain::{
    Message, MessageState, ParamError, ParamValues, ServiceKey, ServiceState, ServiceStatus,
    param_duration,
};
use parking_lot::Mutex;
use std::future::Future;
use std::io;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Frames a service loop will accept before it starts rejecting sends.
pub(crate) const SEND_QUEUE_DEPTH: usize = 16;
/// Size of one serial read. Both protocol loops use the same buffer size.
pub(crate) const READ_CHUNK: usize = 4096;

/// Status event shared by all protocol service handles.
pub type StatusEvent = (ServiceKey, ServiceStatus);

/// One queued send, shared by the Z-Wave and ZigBee service loops.
pub(crate) struct Outgoing {
    pub(crate) id: Uuid,
    pub(crate) payload: Vec<u8>,
    pub(crate) ttl: Option<Duration>,
    pub(crate) created: Instant,
}

/// Transport settings shared by every serial protocol service.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ServiceTransportSettings {
    pub(crate) open_attempts_interval: Duration,
    pub(crate) outgoing_max_ttl: Duration,
}

/// Serial write timeout shared by both protocols. Zero means no write timeout.
pub(crate) fn write_timeout(params: &ParamValues) -> Option<Duration> {
    param_duration(params, catalog::SERIAL_PARAM_WRITE_TIMEOUT).filter(|timeout| !timeout.is_zero())
}

impl ServiceTransportSettings {
    pub(crate) fn from_params(params: &ParamValues) -> Self {
        let open_attempts_interval =
            param_duration(params, catalog::SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL)
                .unwrap_or(Duration::from_secs(3));
        let open_attempts_interval = if open_attempts_interval.is_zero() {
            Duration::from_millis(100)
        } else {
            open_attempts_interval
        };
        let outgoing_max_ttl = param_duration(params, catalog::SERVICE_PARAM_OUTGOING_MAX_TTL)
            .unwrap_or(Duration::from_secs(30));
        Self {
            open_attempts_interval,
            outgoing_max_ttl,
        }
    }
}

/// Shared lifecycle for one protocol service: the bounded send queue, the
/// status watch, cancellation, and the loop task. Protocol handles wrap this
/// with their own request validation and protocol-specific state.
pub(crate) struct ServiceCore {
    key: ServiceKey,
    recorder: Arc<MessageStore>,
    sender: mpsc::Sender<Outgoing>,
    status: watch::Receiver<ServiceStatus>,
    cancel: CancellationToken,
    joins: Mutex<Vec<JoinHandle<()>>>,
}

impl ServiceCore {
    pub(crate) fn start<F, Fut>(
        key: ServiceKey,
        recorder: Arc<MessageStore>,
        parent_cancel: &CancellationToken,
        status_events: Option<broadcast::Sender<StatusEvent>>,
        run: F,
    ) -> Self
    where
        F: FnOnce(mpsc::Receiver<Outgoing>, watch::Sender<ServiceStatus>, CancellationToken) -> Fut
            + Send
            + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (sender, receiver) = mpsc::channel(SEND_QUEUE_DEPTH);
        let (status_tx, status) = watch::channel(ServiceStatus {
            state: ServiceState::Starting,
            error: None,
            detail: None,
        });
        let cancel = parent_cancel.child_token();
        let status_for_run = status_tx.clone();
        let cancel_for_run = cancel.clone();
        let run = run(receiver, status_tx, cancel_for_run);
        let mut joins = vec![tokio::spawn(async move {
            let result = AssertUnwindSafe(run).catch_unwind().await;
            if result.is_err() {
                error!("service task panicked");
                update_status(
                    &status_for_run,
                    ServiceState::Error,
                    Some("service task panicked".to_string()),
                    None,
                );
            } else if status_for_run.borrow().state != ServiceState::Stopped {
                update_status(&status_for_run, ServiceState::Stopped, None, None);
            }
        })];

        if let Some(status_events) = status_events {
            joins.push(forward_status(
                key.clone(),
                status.clone(),
                status_events,
                cancel.clone(),
            ));
        }

        Self {
            key,
            recorder,
            sender,
            status,
            cancel,
            joins: Mutex::new(joins),
        }
    }

    pub(crate) fn status(&self) -> ServiceStatus {
        self.status.borrow().clone()
    }

    pub(crate) async fn send(
        &self,
        payload: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<Message, ServiceError> {
        send_outgoing(
            &self.recorder,
            &self.sender,
            &self.status,
            &self.key,
            payload,
            ttl,
        )
        .await
    }

    pub(crate) async fn stop(&self) {
        self.cancel.cancel();
        let joins = std::mem::take(&mut *self.joins.lock());
        stop_tasks(joins).await;
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }
}

/// Opens a serial port, retrying with the configured interval until it opens or
/// the service is cancelled. Status transitions are shared by both protocols.
pub(crate) async fn open_serial_port(
    key: &ServiceKey,
    settings: &SerialSettings,
    retry_interval: Duration,
    opener: &dyn PortOpener,
    cancel: &CancellationToken,
    status: &watch::Sender<ServiceStatus>,
) -> Option<Port> {
    loop {
        if cancel.is_cancelled() {
            update_status(status, ServiceState::Stopped, None, None);
            return None;
        }
        let opened = tokio::select! {
            _ = cancel.cancelled() => {
                update_status(status, ServiceState::Stopped, None, None);
                return None;
            }
            result = opener.open(key.entry.clone(), settings.clone()) => result,
        };
        match opened {
            Ok(port) => return Some(port),
            Err(error) => {
                warn!(
                    service = %key.entry,
                    error = %error,
                    "unable to open the serial port"
                );
                update_status(
                    status,
                    ServiceState::Error,
                    Some(format!("unable to open transport: {error}")),
                    None,
                );
                if !sleep_or_cancel(retry_interval, cancel).await {
                    update_status(status, ServiceState::Stopped, None, None);
                    return None;
                }
            }
        }
    }
}

pub(crate) async fn sleep_or_cancel(duration: Duration, cancel: &CancellationToken) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(duration) => true,
    }
}

/// Sleeps until `deadline`, or forever when no deadline is outstanding.
pub(crate) async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => {
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
        }
        None => std::future::pending().await,
    }
}

/// One serial read result after transport errors and EOF are classified.
pub(crate) enum ReadStep {
    Bytes(usize),
    Reopen,
    Stopped,
}

pub(crate) fn read_step(
    result: io::Result<usize>,
    key: &ServiceKey,
    status: &watch::Sender<ServiceStatus>,
    cancel: &CancellationToken,
) -> ReadStep {
    match result {
        Err(error) => {
            if cancel.is_cancelled() {
                return ReadStep::Stopped;
            }
            warn!(
                service = %key.entry,
                error = %error,
                "unable to read from the serial port"
            );
            update_status(
                status,
                ServiceState::Error,
                Some(format!("unable to read using transport: {error}")),
                None,
            );
            ReadStep::Reopen
        }
        Ok(0) => {
            if cancel.is_cancelled() {
                ReadStep::Stopped
            } else {
                warn!(service = %key.entry, "serial port reached EOF; reopening");
                ReadStep::Reopen
            }
        }
        Ok(count) => ReadStep::Bytes(count),
    }
}

/// Records and enqueues one outgoing frame. Both protocol services share the
/// same admission order: record a pending message first so it shows up in the
/// live store, then reject it in history if the service or queue cannot take it.
pub(crate) async fn send_outgoing(
    recorder: &MessageStore,
    sender: &mpsc::Sender<Outgoing>,
    status: &watch::Receiver<ServiceStatus>,
    key: &ServiceKey,
    payload: Vec<u8>,
    ttl: Option<Duration>,
) -> Result<Message, ServiceError> {
    let message = recorder
        .record(key, &payload, MessageState::OutgoingPending)
        .await;

    if status.borrow().state != ServiceState::Running {
        recorder
            .record_state(message.id, MessageState::OutgoingRejected)
            .await;
        return Err(ServiceError::NotReady);
    }

    match sender.try_send(Outgoing {
        id: message.id,
        payload,
        ttl,
        created: Instant::now(),
    }) {
        Ok(()) => Ok(message),
        Err(error) => {
            let error = match error {
                mpsc::error::TrySendError::Full(_) => ServiceError::SendFailed,
                mpsc::error::TrySendError::Closed(_) => ServiceError::NotReady,
            };
            recorder
                .record_state(message.id, MessageState::OutgoingRejected)
                .await;
            Err(error)
        }
    }
}

/// Rejects every queued send after the service loop stops or reopens its port.
pub(crate) async fn purge(receiver: &mut mpsc::Receiver<Outgoing>, recorder: &MessageStore) {
    // Close before awaiting: a concurrent send_outgoing racing the shutdown
    // must see a closed queue instead of enqueueing a message nobody drains.
    receiver.close();
    while let Ok(outgoing) = receiver.try_recv() {
        recorder
            .record_state(outgoing.id, MessageState::OutgoingRejected)
            .await;
    }
}

/// Waits for all service tasks to stop, aborting any that do not finish within
/// the shared shutdown budget.
pub(crate) async fn stop_tasks(mut joins: Vec<JoinHandle<()>>) {
    if joins.is_empty() {
        return;
    }
    if tokio::time::timeout(SERVICE_STOP_TIMEOUT, async {
        for join in &mut joins {
            if let Err(error) = join.await {
                warn!(error = %error, "service task failed");
            }
        }
    })
    .await
    .is_err()
    {
        warn!("service task did not stop in time; aborting it");
        for join in &joins {
            join.abort();
        }
        for join in &mut joins {
            if let Err(error) = join.await {
                warn!(error = %error, "service task failed");
            }
        }
    }
}

/// Writes bytes to a serial stream with cancellation and an optional timeout.
#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::catalog::{PROTOCOL_ZWAVE, TRANSPORT_SERIAL};

    fn test_key() -> ServiceKey {
        ServiceKey {
            protocol: PROTOCOL_ZWAVE,
            transport: TRANSPORT_SERIAL,
            entry: "TEST".to_string(),
        }
    }

    #[tokio::test]
    async fn purge_closes_queue_before_rejecting_queued_sends() {
        let recorder = Arc::new(MessageStore::new(1024));
        let message = recorder
            .record(&test_key(), &[1, 2], MessageState::OutgoingPending)
            .await;
        let (sender, mut receiver) = mpsc::channel(2);
        sender
            .try_send(Outgoing {
                id: message.id,
                payload: vec![1, 2],
                ttl: None,
                created: Instant::now(),
            })
            .unwrap();
        purge(&mut receiver, recorder.as_ref()).await;
        assert_eq!(
            recorder.get(message.id).map(|message| message.state),
            Some(MessageState::OutgoingRejected)
        );
        assert!(matches!(
            sender.try_send(Outgoing {
                id: Uuid::new_v4(),
                payload: vec![3],
                ttl: None,
                created: Instant::now(),
            }),
            Err(mpsc::error::TrySendError::Closed(_))
        ));
    }

    #[tokio::test]
    async fn service_core_reports_panics_as_error_status() {
        let cancel = CancellationToken::new();
        let recorder = Arc::new(MessageStore::new(1024));
        let core = ServiceCore::start(
            test_key(),
            recorder,
            &cancel,
            None,
            |_receiver, _status, _cancel| async move { panic!("service panic") },
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let status = core.status();
                if status.state == ServiceState::Error {
                    assert_eq!(status.error.as_deref(), Some("service task panicked"));
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("service should report its panic");
        core.stop().await;
    }
}

pub(crate) async fn write_with_timeout(
    writer: &mut (impl AsyncWrite + Unpin),
    payload: &[u8],
    cancel: &CancellationToken,
    timeout: Option<Duration>,
) -> io::Result<()> {
    let write = async {
        tokio::select! {
            _ = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "operation cancelled")),
            result = writer.write_all(payload) => result,
        }
    };
    match timeout {
        Some(timeout) => tokio::time::timeout(timeout, write)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "serial write timed out"))?,
        None => write.await,
    }
}

/// Publishes one service status snapshot. Shared by both protocol loops.
pub(crate) fn update_status(
    status: &watch::Sender<ServiceStatus>,
    state: ServiceState,
    error: Option<String>,
    detail: Option<String>,
) {
    let _ = status.send(ServiceStatus {
        state,
        error,
        detail,
    });
}

/// Forwards a service `watch` status stream onto the registry status broadcast,
/// seeding the subscriber with the current value first.
pub(crate) fn forward_status(
    key: ServiceKey,
    mut status: watch::Receiver<ServiceStatus>,
    events: broadcast::Sender<StatusEvent>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _ = events.send((key.clone(), status.borrow().clone()));
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                changed = status.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let _ = events.send((key.clone(), status.borrow().clone()));
                }
            }
        }
    })
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("service not found")]
    NotFound,
    #[error("service already exists")]
    AlreadyExists,
    #[error("service alias already exists")]
    AliasConflict,
    #[error("the service key is not valid")]
    InvalidKey,
    #[error("the service alias is not valid")]
    InvalidAlias,
    #[error("service is not ready")]
    NotReady,
    #[error("service send failed")]
    SendFailed,
    #[error("the payload is not valid")]
    InvalidPayload,
    #[error("unknown protocol '{0}'")]
    UnknownProtocol(hodeco_contract::catalog::ProtocolId),
    #[error("unknown transport '{0}'")]
    UnknownTransport(hodeco_contract::catalog::TransportId),
    #[error("transport '{transport}' is not supported for protocol '{protocol}'")]
    UnsupportedTransport {
        protocol: hodeco_contract::catalog::ProtocolId,
        transport: hodeco_contract::catalog::TransportId,
    },
    #[error("transport error: {0}")]
    Transport(String),
    #[error(transparent)]
    InvalidParams(#[from] ParamError),
    #[error("discovery not found")]
    DiscoveryNotFound,
    #[error("discovery service is busy")]
    DiscoveryBusy,
}
