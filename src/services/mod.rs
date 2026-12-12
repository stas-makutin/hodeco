pub mod catalog;
pub mod discovery;
pub mod registry;
pub mod serial;
#[cfg(test)]
pub(crate) mod test_support;
pub mod zigbee;
pub mod zwave;

use crate::logging::warn;
use crate::messages::MessageStore;
use hodeco_contract::domain::{
    Message, MessageState, ParamError, ServiceKey, ServiceState, ServiceStatus,
};
use std::io;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Status event shared by all protocol service handles.
pub type StatusEvent = (ServiceKey, ServiceStatus);

/// One queued send, shared by the Z-Wave and ZigBee service loops.
pub(crate) struct Outgoing {
    pub(crate) id: Uuid,
    pub(crate) payload: Vec<u8>,
    pub(crate) ttl: Option<Duration>,
    pub(crate) created: Instant,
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
    while let Ok(outgoing) = receiver.try_recv() {
        recorder
            .record_state(outgoing.id, MessageState::OutgoingRejected)
            .await;
    }
}

/// Waits for a service loop to stop, aborting it if cancellation does not
/// finish within the shutdown budget.
pub(crate) async fn stop_task(join: Option<JoinHandle<()>>) {
    let Some(mut join) = join else {
        return;
    };
    if tokio::time::timeout(SERVICE_STOP_TIMEOUT, &mut join)
        .await
        .is_err()
    {
        warn!("service task did not stop in time; aborting it");
        join.abort();
        let _ = join.await;
    }
}

/// Writes bytes to a serial stream with cancellation and an optional timeout.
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
) {
    tokio::spawn(async move {
        let _ = events.send((key.clone(), status.borrow().clone()));
        while status.changed().await.is_ok() {
            let _ = events.send((key.clone(), status.borrow().clone()));
        }
    });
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
