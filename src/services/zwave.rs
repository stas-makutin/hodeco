use super::serial::{PortOpener, SerialSettings};
use super::{
    Outgoing, READ_CHUNK, ReadStep, ServiceCore, ServiceError, ServiceTransportSettings,
    StatusEvent, open_serial_port, purge, read_step, wait_for_deadline, write_with_timeout,
};
use crate::logging::{info, warn};
use crate::messages::MessageStore;
use hodeco_contract::domain::{
    Message, MessageState, ParamValues, SendOptions, ServiceKey, ServiceState, ServiceStatus,
    param_duration,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// The backend keeps these small framing helpers local. `hodeco-codec` has an
// equivalent wire layer for the UI, but linking it here would also embed the
// large decoding catalogs in the gateway binary.
pub const FRAME_SOF: u8 = 0x01;
pub const FRAME_ACK: u8 = 0x06;
pub const FRAME_NAK: u8 = 0x15;
pub const FRAME_CAN: u8 = 0x18;

pub const FRAME_REQUEST: u8 = 0;
pub const FRAME_RESPONSE: u8 = 1;

pub const FRAME_MIN_LENGTH: usize = 3;
pub const FRAME_MAX_LENGTH: usize = 253;

pub const ZW_VERSION: u8 = 0x15;
pub const SERIAL_SEND_DATA_EX: u8 = 0x0E;
pub const SERIAL_SEND_DATA_MULTI_EX: u8 = 0x0F;
pub const SERIAL_SEND_DATA: u8 = 0x13;
pub const SERIAL_SEND_DATA_MULTI: u8 = 0x14;
pub const SERIAL_SEND_DATA_META: u8 = 0x18;
pub const SERIAL_SEND_DATA_BRIDGE: u8 = 0xA9;
pub const SERIAL_SEND_DATA_META_BRIDGE: u8 = 0xAA;
pub const SERIAL_SEND_DATA_MULTI_BRIDGE: u8 = 0xAB;
const SERIAL_SOFT_RESET: u8 = 0x08;
const SERIAL_SEND_DATA_ABORT: u8 = 0x16;

/// The controller may spend up to 1500 ms receiving a corrupted frame before
/// it can acknowledge the next one, so a shorter wait is not safe.
const REPLY_TIMEOUT: Duration = Duration::from_millis(1_600);
const LINK_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(1_100),
    Duration::from_millis(2_100),
];
const SEND_DATA_TIMEOUT: Duration = Duration::from_secs(15);
const SEND_DATA_ABORT_GRACE: Duration = Duration::from_secs(5);
const CONTROLLER_RECOVERY_PAUSE: Duration = Duration::from_secs(1);
const MAX_PENDING_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameValidation {
    Ok,
    Incomplete,
    NoSof,
    WrongLength,
    WrongChecksum,
}

pub fn checksum(source: &[u8]) -> u8 {
    source.iter().fold(0xff, |result, byte| result ^ byte)
}

pub fn data_frame(frame_type: u8, body: &[u8]) -> Vec<u8> {
    let length =
        u8::try_from(body.len() + 2).expect("z-wave frame body must fit into a single length byte");
    let mut frame = Vec::with_capacity(body.len() + 5);
    frame.push(FRAME_SOF);
    frame.push(length);
    frame.push(frame_type);
    frame.extend_from_slice(body);
    let checksum = checksum(&frame[1..]);
    frame.push(checksum);
    frame
}

pub fn data_request(body: &[u8]) -> Vec<u8> {
    data_frame(FRAME_REQUEST, body)
}

#[cfg(test)]
pub fn data_response(body: &[u8]) -> Vec<u8> {
    data_frame(FRAME_RESPONSE, body)
}

#[cfg(test)]
pub fn unpack_data_frame(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() <= 3 {
        return None;
    }
    Some(&frame[2..frame.len() - 1])
}

#[cfg(test)]
pub fn unpack_request(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() <= 4 || frame[2] != FRAME_REQUEST {
        return None;
    }
    Some(&frame[3..frame.len() - 1])
}

pub fn unpack_response(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() <= 4 || frame[2] != FRAME_RESPONSE {
        return None;
    }
    Some(&frame[3..frame.len() - 1])
}

pub fn validate_data_frame(frame: &[u8]) -> (FrameValidation, usize) {
    if frame.first().is_some_and(|byte| *byte != FRAME_SOF) {
        return (FrameValidation::NoSof, 0);
    }
    if frame.len() < 2 {
        return (FrameValidation::Incomplete, 0);
    }

    let frame_length = frame[1] as usize;
    if !(FRAME_MIN_LENGTH..=FRAME_MAX_LENGTH).contains(&frame_length) {
        return (FrameValidation::WrongLength, 0);
    }
    if frame.len() < frame_length + 2 {
        return (FrameValidation::Incomplete, 0);
    }
    if checksum(&frame[1..frame_length + 1]) != frame[frame_length + 1] {
        return (FrameValidation::WrongChecksum, frame_length + 2);
    }

    (FrameValidation::Ok, frame_length + 2)
}

pub fn version_request() -> Vec<u8> {
    data_request(&[ZW_VERSION])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZWaveSettings {
    pub open_attempts_interval: Duration,
    pub outgoing_max_ttl: Duration,
    pub reply_timeout: Duration,
    pub write_timeout: Option<Duration>,
    pub send_data_timeout: Duration,
    pub controller_recovery: bool,
}

impl ZWaveSettings {
    pub fn from_params(params: &ParamValues) -> Self {
        let service = ServiceTransportSettings::from_params(params);
        let open_attempts_interval = service.open_attempts_interval;
        let outgoing_max_ttl = service.outgoing_max_ttl;
        let outgoing_max_ttl = if outgoing_max_ttl.is_zero() {
            Duration::ZERO
        } else if outgoing_max_ttl < Duration::from_secs(1) {
            Duration::from_secs(1)
        } else {
            outgoing_max_ttl
        };

        let reply_timeout =
            param_duration(params, crate::services::catalog::SERIAL_PARAM_READ_TIMEOUT)
                .filter(|timeout| !timeout.is_zero())
                .unwrap_or(REPLY_TIMEOUT)
                .max(REPLY_TIMEOUT);
        let write_timeout = super::write_timeout(params);
        let send_data_timeout = param_duration(
            params,
            crate::services::catalog::ZWAVE_PARAM_SEND_DATA_TIMEOUT,
        )
        .filter(|timeout| !timeout.is_zero())
        .unwrap_or(SEND_DATA_TIMEOUT);
        let controller_recovery = params
            .get(crate::services::catalog::ZWAVE_PARAM_CONTROLLER_RECOVERY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);

        Self {
            open_attempts_interval,
            outgoing_max_ttl,
            reply_timeout,
            write_timeout,
            send_data_timeout,
            controller_recovery,
        }
    }
}

/// Result of one Serial API `SendData` transmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxOutcome {
    /// Status `TRANSMIT_COMPLETE_OK`.
    Complete,
    /// Status `TRANSMIT_COMPLETE_NO_ACK`.
    NoAck,
    /// Status `TRANSMIT_COMPLETE_FAIL`, or a failed SendData request response.
    Fail,
    /// Status `TRANSMIT_COMPLETE_NOT_IDLE`.
    NotIdle,
    /// Status `TRANSMIT_COMPLETE_NO_ROUTE`.
    NoRoute,
    /// A status this gateway does not know.
    Unknown(u8),
    /// The controller did not complete or abort the transaction.
    Timeout,
    /// The queued frame expired before the controller accepted it.
    Expired,
    /// The wait was cancelled because the service stopped.
    Cancelled,
}

fn tx_outcome(status: u8) -> TxOutcome {
    match status {
        0 => TxOutcome::Complete,
        1 => TxOutcome::NoAck,
        2 => TxOutcome::Fail,
        3 => TxOutcome::NotIdle,
        4 => TxOutcome::NoRoute,
        other => TxOutcome::Unknown(other),
    }
}

/// True for Serial API commands that transmit data and report completion by
/// callback ID, including the extended and bridge variants.
fn is_send_data_command(command: u8) -> bool {
    matches!(
        command,
        SERIAL_SEND_DATA
            | SERIAL_SEND_DATA_MULTI
            | SERIAL_SEND_DATA_EX
            | SERIAL_SEND_DATA_MULTI_EX
            | SERIAL_SEND_DATA_META
            | SERIAL_SEND_DATA_BRIDGE
            | SERIAL_SEND_DATA_META_BRIDGE
            | SERIAL_SEND_DATA_MULTI_BRIDGE
    )
}

/// Callback ID of a Serial API SendData-style request, including `0`.
fn send_data_callback_id(payload: &[u8]) -> Option<u8> {
    if validate_data_frame(payload).0 != FrameValidation::Ok
        || payload.get(2) != Some(&FRAME_REQUEST)
        || !payload
            .get(3)
            .is_some_and(|command| is_send_data_command(*command))
    {
        return None;
    }
    payload.get(payload.len().checked_sub(2)?).copied()
}

/// Replaces the callback-ID placeholder of a valid SendData request and
/// recalculates its checksum. Used by the service when the caller leaves
/// callback ID generation to the Z-Wave service.
fn rewrite_send_data_callback_id(payload: &[u8], callback_id: u8) -> Option<Vec<u8>> {
    if callback_id == 0 || send_data_callback_id(payload).is_none() {
        return None;
    }
    let mut frame = payload.to_vec();
    let callback_index = frame.len().checked_sub(2)?;
    let checksum_index = frame.len().checked_sub(1)?;
    frame[callback_index] = callback_id;
    frame[checksum_index] = checksum(&frame[1..checksum_index]);
    Some(frame)
}

fn send_data_abort_frame() -> Vec<u8> {
    data_request(&[SERIAL_SEND_DATA_ABORT])
}

fn serial_soft_reset_frame() -> Vec<u8> {
    data_request(&[SERIAL_SOFT_RESET])
}

fn validate_payload(payload: &[u8]) -> Result<(), ServiceError> {
    if payload.is_empty() || payload.len() > 255 {
        Err(ServiceError::InvalidPayload)
    } else {
        Ok(())
    }
}

/// One data frame written to the controller that still needs its single-byte
/// serial acknowledgement. The payload is retained so a NAK/CAN or a lost ACK
/// can be retransmitted unchanged.
struct PendingWrite {
    id: Uuid,
    payload: Vec<u8>,
    callback_id: Option<u8>,
    deadline: Instant,
    retry_at: Option<Instant>,
    retries_left: usize,
}

impl PendingWrite {
    fn next_deadline(&self) -> Instant {
        self.retry_at.unwrap_or(self.deadline)
    }
}

/// One SendData transaction that was accepted by the controller and is waiting
/// for its transmit-complete callback.
struct ActiveSend {
    message_id: Uuid,
    callback_id: u8,
    deadline: Instant,
    abort_sent: bool,
}

fn new_pending_write(id: Uuid, payload: Vec<u8>, reply_timeout: Duration) -> PendingWrite {
    let callback_id = send_data_callback_id(&payload).filter(|id| *id != 0);
    PendingWrite {
        id,
        payload,
        callback_id,
        deadline: Instant::now() + reply_timeout,
        retry_at: None,
        retries_left: LINK_RETRY_DELAYS.len(),
    }
}

fn schedule_link_retry(pending: &mut PendingWrite) -> bool {
    if pending.retries_left == 0 {
        return false;
    }
    let retry_index = LINK_RETRY_DELAYS.len().saturating_sub(pending.retries_left);
    let delay = LINK_RETRY_DELAYS
        .get(retry_index)
        .copied()
        .unwrap_or(LINK_RETRY_DELAYS[LINK_RETRY_DELAYS.len() - 1]);
    pending.retries_left -= 1;
    pending.retry_at = Some(Instant::now() + delay);
    true
}

async fn fail_pending_write(
    recorder: &MessageStore,
    pending: &mut Option<PendingWrite>,
    callbacks: &CallbackTracker,
    key: &ServiceKey,
    reason: &str,
    outcome: TxOutcome,
) {
    let Some(pending) = pending.take() else {
        return;
    };
    warn!(
        service = %key.entry,
        reason,
        "z-wave outgoing frame was not acknowledged"
    );
    recorder
        .record_state(pending.id, MessageState::OutgoingFailed)
        .await;
    if let Some(callback_id) = pending.callback_id {
        callbacks.complete(callback_id, pending.id, outcome);
    }
}

#[derive(Debug)]
struct PendingCallback {
    sender: oneshot::Sender<TxOutcome>,
    expected_message_id: Option<Uuid>,
    /// A callback may race the caller attaching the expected message ID. Keep
    /// it only when its message ID matches once the expectation is known.
    deferred: Option<(Uuid, TxOutcome)>,
}

#[derive(Debug, Default)]
struct CallbackState {
    next_poll: u8,
    next_auto: u8,
    pending: HashMap<u8, PendingCallback>,
}

const POLL_CALLBACK_MIN: u8 = 0xE0;
const POLL_CALLBACK_MAX: u8 = 0xEF;
const POLL_CALLBACK_COUNT: usize = (POLL_CALLBACK_MAX - POLL_CALLBACK_MIN + 1) as usize;

/// Service-assigned SendData callback IDs stay outside the state-poll range.
const AUTO_CALLBACK_MIN: u8 = 0x01;
const AUTO_CALLBACK_MAX: u8 = 0xDF;
#[cfg(test)]
const AUTO_CALLBACK_COUNT: usize = (AUTO_CALLBACK_MAX - AUTO_CALLBACK_MIN + 1) as usize;

struct CallbackTracker {
    state: Mutex<CallbackState>,
}

impl CallbackTracker {
    fn new() -> Self {
        Self {
            state: Mutex::new(CallbackState {
                next_poll: POLL_CALLBACK_MIN,
                next_auto: AUTO_CALLBACK_MIN,
                pending: HashMap::new(),
            }),
        }
    }

    fn advance(counter: &mut u8, min: u8, max: u8) -> u8 {
        let id = (*counter).clamp(min, max);
        *counter = if id == max { min } else { id + 1 };
        id
    }

    fn allocate_id(&self) -> u8 {
        let mut state = self.state.lock();
        Self::advance(&mut state.next_auto, AUTO_CALLBACK_MIN, AUTO_CALLBACK_MAX)
    }

    fn reserve(self: &Arc<Self>) -> Option<CallbackReservation> {
        let (sender, receiver) = oneshot::channel();
        let mut state = self.state.lock();
        for _ in 0..POLL_CALLBACK_COUNT {
            let id = Self::advance(&mut state.next_poll, POLL_CALLBACK_MIN, POLL_CALLBACK_MAX);
            if let std::collections::hash_map::Entry::Vacant(entry) = state.pending.entry(id) {
                entry.insert(PendingCallback {
                    sender,
                    expected_message_id: None,
                    deferred: None,
                });
                return Some(CallbackReservation {
                    tracker: self.clone(),
                    id,
                    receiver: Some(receiver),
                });
            }
        }
        None
    }

    fn expect_message_id(&self, id: u8, message_id: Uuid) {
        let mut state = self.state.lock();
        let Some(pending) = state.pending.get_mut(&id) else {
            return;
        };
        pending.expected_message_id = Some(message_id);
        let matched = pending
            .deferred
            .take()
            .filter(|(callback_message_id, _)| *callback_message_id == message_id);
        if let Some((_, outcome)) = matched
            && let Some(pending) = state.pending.remove(&id)
        {
            let _ = pending.sender.send(outcome);
        }
    }

    fn complete(&self, id: u8, message_id: Uuid, outcome: TxOutcome) {
        let mut state = self.state.lock();
        let Some(pending) = state.pending.get_mut(&id) else {
            return;
        };
        match pending.expected_message_id {
            Some(expected) if expected != message_id => {}
            Some(_) => {
                if let Some(pending) = state.pending.remove(&id) {
                    let _ = pending.sender.send(outcome);
                }
            }
            None => {
                pending.deferred = Some((message_id, outcome));
            }
        }
    }

    fn cancel(&self, id: u8) {
        let pending = self.state.lock().pending.remove(&id);
        if let Some(pending) = pending {
            let _ = pending.sender.send(TxOutcome::Cancelled);
        }
    }

    fn cancel_all_with(&self, outcome: TxOutcome) {
        let pending: Vec<_> = self
            .state
            .lock()
            .pending
            .drain()
            .map(|(_, pending)| pending.sender)
            .collect();
        for sender in pending {
            let _ = sender.send(outcome);
        }
    }

    fn cancel_all(&self) {
        self.cancel_all_with(TxOutcome::Cancelled);
    }

    fn fail_all(&self) {
        self.cancel_all_with(TxOutcome::Timeout);
    }
}

struct CallbackReservation {
    tracker: Arc<CallbackTracker>,
    id: u8,
    receiver: Option<oneshot::Receiver<TxOutcome>>,
}

impl CallbackReservation {
    fn id(&self) -> u8 {
        self.id
    }

    fn into_wait(mut self) -> CallbackWait {
        CallbackWait {
            tracker: self.tracker.clone(),
            id: self.id,
            receiver: self.receiver.take(),
        }
    }
}

impl Drop for CallbackReservation {
    fn drop(&mut self) {
        if self.receiver.is_some() {
            self.tracker.cancel(self.id);
        }
    }
}

struct CallbackWait {
    tracker: Arc<CallbackTracker>,
    id: u8,
    receiver: Option<oneshot::Receiver<TxOutcome>>,
}

impl CallbackWait {
    #[cfg(test)]
    async fn wait(mut self, timeout: Duration) -> TxOutcome {
        let Some(receiver) = self.receiver.take() else {
            return TxOutcome::Cancelled;
        };
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => TxOutcome::Cancelled,
            Err(_) => TxOutcome::Timeout,
        }
    }

    async fn wait_forever(mut self) -> TxOutcome {
        let Some(receiver) = self.receiver.take() else {
            return TxOutcome::Cancelled;
        };
        receiver.await.unwrap_or(TxOutcome::Cancelled)
    }
}

impl Drop for CallbackWait {
    fn drop(&mut self) {
        self.tracker.cancel(self.id);
    }
}

/// One tracked outgoing frame whose Serial API callback has not completed yet.
pub struct TrackedSend {
    wait: Option<CallbackWait>,
}

impl TrackedSend {
    /// Waits for the matching SendData transaction to complete. The service
    /// owns the transaction timeout and always resolves this waiter.
    pub async fn wait(mut self) -> TxOutcome {
        let Some(wait) = self.wait.take() else {
            return TxOutcome::Cancelled;
        };
        wait.wait_forever().await
    }

    #[cfg(test)]
    pub async fn wait_timeout(mut self, timeout: Duration) -> TxOutcome {
        let Some(wait) = self.wait.take() else {
            return TxOutcome::Cancelled;
        };
        wait.wait(timeout).await
    }
}

/// Parses an incoming SendData-style callback frame.
fn parse_send_data_callback(frame: &[u8]) -> Option<(u8, TxOutcome)> {
    if frame.len() < 7 || frame[0] != FRAME_SOF || frame[2] != FRAME_REQUEST {
        return None;
    }
    if !is_send_data_command(frame[3]) || frame[4] == 0 {
        return None;
    }
    Some((frame[4], tx_outcome(frame[5])))
}

/// True when a frame is a SendData-style response reporting failure.
fn is_rejected_send_data_response(frame: &[u8]) -> bool {
    frame.len() >= 6
        && frame[0] == FRAME_SOF
        && frame[2] == FRAME_RESPONSE
        && is_send_data_command(frame[3])
        && frame[4] == 0
}

pub struct ZWaveHandle {
    core: ServiceCore,
    callbacks: Arc<CallbackTracker>,
}

impl ZWaveHandle {
    pub(crate) fn start_with_status_events(
        key: ServiceKey,
        params: ParamValues,
        recorder: Arc<MessageStore>,
        opener: Arc<dyn PortOpener>,
        parent_cancel: &CancellationToken,
        status_events: Option<broadcast::Sender<StatusEvent>>,
    ) -> Result<Self, ServiceError> {
        let settings = ZWaveSettings::from_params(&params);
        let serial_settings = SerialSettings::from_params(&params)?;
        let callbacks = Arc::new(CallbackTracker::new());
        let run_callbacks = callbacks.clone();

        let core = ServiceCore::start(
            key.clone(),
            recorder.clone(),
            parent_cancel,
            status_events,
            move |receiver, status, cancel| {
                run(
                    key,
                    settings,
                    serial_settings,
                    recorder,
                    opener,
                    receiver,
                    status,
                    cancel,
                    run_callbacks,
                )
            },
        );

        Ok(Self { core, callbacks })
    }

    pub fn status(&self) -> ServiceStatus {
        self.core.status()
    }

    pub async fn send(
        &self,
        payload: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<Message, ServiceError> {
        self.send_with_options(payload, ttl, SendOptions::default())
            .await
    }

    /// Enqueues a frame after applying send options. This is the single place
    /// where Z-Wave SendData-style frames and `options.autoCallbackId` are
    /// handled: supported frames get a service-assigned callback ID and
    /// checksum when requested; other frames ignore the option and are sent
    /// unchanged.
    pub async fn send_with_options(
        &self,
        payload: Vec<u8>,
        ttl: Option<Duration>,
        options: SendOptions,
    ) -> Result<Message, ServiceError> {
        let payload = self.prepare_outgoing_payload(payload, &options, None)?;
        self.core.send(payload, ttl).await
    }

    /// Enqueues a state-poll frame from the reserved poll callback range and
    /// returns a waiter for the matching Serial API callback.
    pub async fn send_tracked_poll(
        &self,
        payload: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<TrackedSend, ServiceError> {
        let reservation = self.callbacks.reserve().ok_or(ServiceError::SendFailed)?;
        let payload = self.prepare_outgoing_payload(
            payload,
            &SendOptions::default(),
            Some(reservation.id()),
        )?;
        let message = self.core.send(payload, ttl).await?;
        self.callbacks
            .expect_message_id(reservation.id(), message.id);
        Ok(TrackedSend {
            wait: Some(reservation.into_wait()),
        })
    }

    /// Validates and prepares an outgoing frame. A tracked poll passes its
    /// reserved callback ID explicitly; regular sends use `options`.
    fn prepare_outgoing_payload(
        &self,
        payload: Vec<u8>,
        options: &SendOptions,
        assigned_callback_id: Option<u8>,
    ) -> Result<Vec<u8>, ServiceError> {
        validate_payload(&payload)?;
        if send_data_callback_id(&payload).is_none() {
            return if assigned_callback_id.is_some() {
                Err(ServiceError::InvalidPayload)
            } else {
                Ok(payload)
            };
        }
        if let Some(callback_id) = assigned_callback_id {
            return rewrite_send_data_callback_id(&payload, callback_id)
                .ok_or(ServiceError::InvalidPayload);
        }
        if options.auto_callback_id {
            let callback_id = self.callbacks.allocate_id();
            rewrite_send_data_callback_id(&payload, callback_id).ok_or(ServiceError::InvalidPayload)
        } else {
            Ok(payload)
        }
    }

    pub async fn stop(&self) {
        self.callbacks.cancel_all();
        self.core.stop().await;
    }
}

impl Drop for ZWaveHandle {
    fn drop(&mut self) {
        self.callbacks.cancel_all();
        self.core.cancel();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    key: ServiceKey,
    settings: ZWaveSettings,
    serial_settings: SerialSettings,
    recorder: Arc<MessageStore>,
    opener: Arc<dyn PortOpener>,
    mut receiver: mpsc::Receiver<Outgoing>,
    status: watch::Sender<ServiceStatus>,
    cancel: CancellationToken,
    callbacks: Arc<CallbackTracker>,
) {
    let mut buffer = Vec::new();

    loop {
        update_status(&status, ServiceState::Starting, None);

        let Some(port) = open_serial_port(
            &key,
            &serial_settings,
            settings.open_attempts_interval,
            opener.as_ref(),
            &cancel,
            &status,
        )
        .await
        else {
            purge(&mut receiver, recorder.as_ref()).await;
            update_status(&status, ServiceState::Stopped, None);
            return;
        };

        buffer.clear();
        update_status(&status, ServiceState::Running, None);
        info!(service = %key.entry, "serial port opened");

        let (mut reader, mut writer) = tokio::io::split(port);
        let mut read_buffer = [0_u8; READ_CHUNK];
        let mut pending_write: Option<PendingWrite> = None;
        let mut active_send: Option<ActiveSend> = None;
        let mut reopen = false;

        while !reopen {
            let pending_deadline = pending_write.as_ref().map(PendingWrite::next_deadline);
            let active_deadline = active_send.as_ref().map(|active| active.deadline);
            let next_deadline = match (pending_deadline, active_deadline) {
                (Some(left), Some(right)) => Some(left.min(right)),
                (left, right) => left.or(right),
            };

            tokio::select! {
                _ = cancel.cancelled() => {
                    callbacks.cancel_all();
                    fail_pending_write(
                        recorder.as_ref(),
                        &mut pending_write,
                        callbacks.as_ref(),
                        &key,
                        "service stopped",
                        TxOutcome::Cancelled,
                    ).await;
                    purge(&mut receiver, recorder.as_ref()).await;
                    update_status(&status, ServiceState::Stopped, None);
                    return;
                }
                _ = wait_for_deadline(next_deadline) => {
                    let now = Instant::now();
                    let pending_expired = pending_write
                        .as_ref()
                        .is_some_and(|pending| pending.next_deadline() <= now);
                    if pending_expired {
                        let mut retry_payload = None;
                        if let Some(pending) = pending_write.as_mut() {
                            if pending.retry_at.is_some_and(|deadline| deadline <= now) {
                                retry_payload = Some(pending.payload.clone());
                                pending.retry_at = None;
                            } else if schedule_link_retry(pending) {
                                warn!(
                                    service = %key.entry,
                                    "serial acknowledgement timeout; retrying the frame"
                                );
                            } else {
                                fail_pending_write(
                                    recorder.as_ref(),
                                    &mut pending_write,
                                    callbacks.as_ref(),
                                    &key,
                                    "serial acknowledgement timeout",
                                    TxOutcome::Timeout,
                                )
                                .await;
                                update_status(
                                    &status,
                                    ServiceState::Error,
                                    Some("z-wave controller did not acknowledge the frame".to_string()),
                                );
                                if settings.controller_recovery {
                                    attempt_controller_recovery(&mut writer, &cancel, settings).await;
                                }
                                reopen = true;
                            }
                        }
                        if let Some(payload) = retry_payload {
                            match write_with_timeout(
                                &mut writer,
                                &payload,
                                &cancel,
                                settings.write_timeout,
                            )
                            .await
                            {
                                Ok(()) => {
                                    if let Some(pending) = pending_write.as_mut() {
                                        pending.deadline = Instant::now() + settings.reply_timeout;
                                    }
                                }
                                Err(error) => {
                                    warn!(
                                        service = %key.entry,
                                        error = %error,
                                        "unable to retry a z-wave frame"
                                    );
                                    update_status(
                                        &status,
                                        ServiceState::Error,
                                        Some(format!("unable to write using transport: {error}")),
                                    );
                                    if settings.controller_recovery {
                                        attempt_controller_recovery(&mut writer, &cancel, settings)
                                            .await;
                                    }
                                    reopen = true;
                                }
                            }
                        }
                    } else if active_send
                        .as_ref()
                        .is_some_and(|active| active.deadline <= now)
                    {
                        let abort_sent = active_send
                            .as_ref()
                            .is_some_and(|active| active.abort_sent);
                        if !abort_sent {
                            let Some(active) = active_send.as_ref() else {
                                continue;
                            };
                            let callback_id = active.callback_id;
                            info!(
                                service = %key.entry,
                                callback_id = %callback_id,
                                "send data callback timeout; aborting the transaction"
                            );
                            let abort = send_data_abort_frame();
                            let message = recorder
                                .record(&key, &abort, MessageState::OutgoingPending)
                                .await;
                            match write_with_timeout(
                                &mut writer,
                                &abort,
                                &cancel,
                                settings.write_timeout,
                            )
                            .await
                            {
                                Ok(()) => {
                                    recorder
                                        .record_state(message.id, MessageState::Outgoing)
                                        .await;
                                    pending_write = Some(new_pending_write(
                                        message.id,
                                        abort,
                                        settings.reply_timeout,
                                    ));
                                    if let Some(active) = active_send.as_mut() {
                                        active.abort_sent = true;
                                        active.deadline = Instant::now() + SEND_DATA_ABORT_GRACE;
                                    }
                                }
                                Err(error) => {
                                    recorder
                                        .record_state(message.id, MessageState::OutgoingFailed)
                                        .await;
                                    warn!(
                                        service = %key.entry,
                                        error = %error,
                                        "unable to send the SendData abort"
                                    );
                                    update_status(
                                        &status,
                                        ServiceState::Error,
                                        Some(format!("unable to send SendData abort: {error}")),
                                    );
                                    fail_pending_write(
                                        recorder.as_ref(),
                                        &mut pending_write,
                                        callbacks.as_ref(),
                                        &key,
                                        "unable to send SendData abort",
                                        TxOutcome::Timeout,
                                    )
                                    .await;
                                    if let Some(active) = active_send.take() {
                                        callbacks.complete(
                                            active.callback_id,
                                            active.message_id,
                                            TxOutcome::Timeout,
                                        );
                                    }
                                    if settings.controller_recovery {
                                        attempt_controller_recovery(&mut writer, &cancel, settings)
                                            .await;
                                    }
                                    reopen = true;
                                }
                            }
                        } else {
                            warn!(
                                service = %key.entry,
                                "controller did not return a SendData abort callback"
                            );
                            if let Some(active) = active_send.take() {
                                callbacks.complete(
                                    active.callback_id,
                                    active.message_id,
                                    TxOutcome::Timeout,
                                );
                            }
                            update_status(
                                &status,
                                ServiceState::Error,
                                Some("z-wave controller did not finish the aborted transaction".to_string()),
                            );
                            if settings.controller_recovery {
                                attempt_controller_recovery(&mut writer, &cancel, settings).await;
                            }
                            reopen = true;
                        }
                    }
                }
                outgoing = receiver.recv(), if pending_write.is_none() && active_send.is_none() => {
                    let Some(outgoing) = outgoing else {
                        purge(&mut receiver, recorder.as_ref()).await;
                        update_status(&status, ServiceState::Stopped, None);
                        return;
                    };
                    let callback_id =
                        send_data_callback_id(&outgoing.payload).filter(|id| *id != 0);
                    let ttl = outgoing.ttl.unwrap_or(settings.outgoing_max_ttl);
                    if !ttl.is_zero() && outgoing.created.elapsed() > ttl {
                        recorder.record_state(outgoing.id, MessageState::OutgoingTimedOut).await;
                        if let Some(callback_id) = callback_id {
                            callbacks.complete(callback_id, outgoing.id, TxOutcome::Expired);
                        }
                    } else {
                        match write_with_timeout(
                            &mut writer,
                            &outgoing.payload,
                            &cancel,
                            settings.write_timeout,
                        )
                        .await
                        {
                            Ok(()) => {
                                if outgoing.payload.first() == Some(&FRAME_SOF) {
                                    pending_write = Some(new_pending_write(
                                        outgoing.id,
                                        outgoing.payload,
                                        settings.reply_timeout,
                                    ));
                                } else {
                                    recorder.record_state(outgoing.id, MessageState::Outgoing).await;
                                }
                            }
                            Err(_) if cancel.is_cancelled() => {
                                recorder
                                    .record_state(outgoing.id, MessageState::OutgoingFailed)
                                    .await;
                                if let Some(callback_id) = callback_id {
                                    callbacks.complete(callback_id, outgoing.id, TxOutcome::Cancelled);
                                }
                                purge(&mut receiver, recorder.as_ref()).await;
                                update_status(&status, ServiceState::Stopped, None);
                                return;
                            }
                            Err(error) => {
                                recorder
                                    .record_state(outgoing.id, MessageState::OutgoingFailed)
                                    .await;
                                if let Some(callback_id) = callback_id {
                                    callbacks.complete(callback_id, outgoing.id, TxOutcome::Timeout);
                                }
                                warn!(
                                    service = %key.entry,
                                    error = %error,
                                    "unable to write to the serial port"
                                );
                                update_status(
                                    &status,
                                    ServiceState::Error,
                                    Some(format!("unable to write using transport: {error}")),
                                );
                                reopen = true;
                            }
                        }
                    }
                }
                result = reader.read(&mut read_buffer) => {
                    match read_result(
                        result,
                        &read_buffer,
                        &mut buffer,
                        &mut writer,
                        settings.write_timeout,
                        settings.send_data_timeout,
                        &key,
                        recorder.as_ref(),
                        &status,
                        &cancel,
                        callbacks.as_ref(),
                        &mut pending_write,
                        &mut active_send,
                    ).await {
                        ReadOutcome::Continue => {}
                        ReadOutcome::Ack => {
                            // The sender already opened the SendData gate for a
                            // newly acknowledged frame when needed.
                        }
                        ReadOutcome::ControllerFailed => {
                            if let Some(active) = active_send.take() {
                                callbacks.complete(
                                    active.callback_id,
                                    active.message_id,
                                    TxOutcome::Timeout,
                                );
                            }
                            update_status(
                                &status,
                                ServiceState::Error,
                                Some("z-wave controller is unresponsive".to_string()),
                            );
                            if settings.controller_recovery {
                                attempt_controller_recovery(&mut writer, &cancel, settings).await;
                            }
                            reopen = true;
                        }
                        ReadOutcome::Reopen => reopen = true,
                        ReadOutcome::Stopped => {
                            callbacks.cancel_all();
                            fail_pending_write(
                                recorder.as_ref(),
                                &mut pending_write,
                                callbacks.as_ref(),
                                &key,
                                "service stopped",
                                TxOutcome::Cancelled,
                            ).await;
                            purge(&mut receiver, recorder.as_ref()).await;
                            update_status(&status, ServiceState::Stopped, None);
                            return;
                        }
                    }
                }
            }
        }

        callbacks.fail_all();
        fail_pending_write(
            recorder.as_ref(),
            &mut pending_write,
            callbacks.as_ref(),
            &key,
            "serial port reopened",
            TxOutcome::Timeout,
        )
        .await;
        drop(reader);
        drop(writer);
        warn!(service = %key.entry, "reopening the serial port");
    }
}

async fn attempt_controller_recovery(
    writer: &mut (impl AsyncWrite + Unpin),
    cancel: &CancellationToken,
    settings: ZWaveSettings,
) {
    // Best effort: some USB sticks disconnect and re-enumerate after a soft
    // reset, so a write failure here is expected and the port is reopened
    // below regardless.
    let _ = write_with_timeout(
        writer,
        &serial_soft_reset_frame(),
        cancel,
        Some(settings.reply_timeout),
    )
    .await;
    tokio::select! {
        _ = cancel.cancelled() => {}
        _ = tokio::time::sleep(CONTROLLER_RECOVERY_PAUSE) => {}
    }
}

enum ReadOutcome {
    Continue,
    /// The serial ACK for an outgoing frame completed.
    Ack,
    ControllerFailed,
    Reopen,
    Stopped,
}

#[allow(clippy::too_many_arguments)]
async fn read_result(
    result: io::Result<usize>,
    chunk: &[u8],
    buffer: &mut Vec<u8>,
    writer: &mut (impl AsyncWrite + Unpin),
    write_timeout: Option<Duration>,
    send_data_timeout: Duration,
    key: &ServiceKey,
    recorder: &MessageStore,
    status: &watch::Sender<ServiceStatus>,
    cancel: &CancellationToken,
    callbacks: &CallbackTracker,
    pending_write: &mut Option<PendingWrite>,
    active_send: &mut Option<ActiveSend>,
) -> ReadOutcome {
    let count = match read_step(result, key, status, cancel) {
        ReadStep::Bytes(count) => count,
        ReadStep::Reopen => return ReadOutcome::Reopen,
        ReadStep::Stopped => return ReadOutcome::Stopped,
    };
    buffer.extend_from_slice(&chunk[..count]);
    if buffer.len() > MAX_PENDING_BYTES {
        warn!(
            service = %key.entry,
            "discarding an oversized z-wave receive buffer"
        );
        buffer.clear();
        return ReadOutcome::Continue;
    }

    match process_incoming(
        buffer,
        writer,
        key,
        recorder,
        cancel,
        write_timeout,
        send_data_timeout,
        callbacks,
        pending_write,
        active_send,
    )
    .await
    {
        Ok(ProcessOutcome::Continue) => ReadOutcome::Continue,
        Ok(ProcessOutcome::Ack) => ReadOutcome::Ack,
        Ok(ProcessOutcome::ControllerFailed) => ReadOutcome::ControllerFailed,
        Err(error) => {
            if cancel.is_cancelled() {
                return ReadOutcome::Stopped;
            }
            warn!(
                service = %key.entry,
                error = %error,
                "unable to write a z-wave reply"
            );
            update_status(
                status,
                ServiceState::Error,
                Some(format!("unable to write using transport: {error}")),
            );
            ReadOutcome::Reopen
        }
    }
}

enum ProcessOutcome {
    Continue,
    Ack,
    ControllerFailed,
}

#[allow(clippy::too_many_arguments)]
async fn process_incoming(
    buffer: &mut Vec<u8>,
    writer: &mut (impl AsyncWrite + Unpin),
    key: &ServiceKey,
    recorder: &MessageStore,
    cancel: &CancellationToken,
    write_timeout: Option<Duration>,
    send_data_timeout: Duration,
    callbacks: &CallbackTracker,
    pending_write: &mut Option<PendingWrite>,
    active_send: &mut Option<ActiveSend>,
) -> io::Result<ProcessOutcome> {
    let mut index = 0;
    let mut acked = false;
    let mut controller_failed = false;

    while index < buffer.len() {
        match buffer[index] {
            control @ (FRAME_ACK | FRAME_NAK | FRAME_CAN) => {
                match control {
                    FRAME_ACK => {
                        if let Some(pending) = pending_write.take() {
                            recorder
                                .record_state(pending.id, MessageState::Outgoing)
                                .await;
                            if let Some(callback_id) = pending.callback_id
                                && active_send.is_none()
                            {
                                *active_send = Some(ActiveSend {
                                    message_id: pending.id,
                                    callback_id,
                                    deadline: Instant::now() + send_data_timeout,
                                    abort_sent: false,
                                });
                            }
                            acked = true;
                        }
                    }
                    FRAME_NAK => {
                        if let Some(pending) = pending_write.as_mut() {
                            if schedule_link_retry(pending) {
                                warn!(
                                    service = %key.entry,
                                    "z-wave controller rejected the outgoing frame with NAK; retrying"
                                );
                            } else {
                                warn!(
                                    service = %key.entry,
                                    "z-wave controller rejected the outgoing frame with NAK"
                                );
                                fail_pending_write(
                                    recorder,
                                    pending_write,
                                    callbacks,
                                    key,
                                    "serial NAK after retries",
                                    TxOutcome::Timeout,
                                )
                                .await;
                                controller_failed = true;
                            }
                        } else {
                            warn!(service = %key.entry, "unexpected z-wave NAK received");
                        }
                    }
                    FRAME_CAN => {
                        if let Some(pending) = pending_write.as_mut() {
                            if schedule_link_retry(pending) {
                                warn!(
                                    service = %key.entry,
                                    "z-wave controller discarded the outgoing frame with CAN; retrying"
                                );
                            } else {
                                warn!(
                                    service = %key.entry,
                                    "z-wave controller discarded the outgoing frame with CAN"
                                );
                                fail_pending_write(
                                    recorder,
                                    pending_write,
                                    callbacks,
                                    key,
                                    "serial CAN after retries",
                                    TxOutcome::Timeout,
                                )
                                .await;
                                controller_failed = true;
                            }
                        } else {
                            warn!(service = %key.entry, "unexpected z-wave CAN received");
                        }
                    }
                    _ => unreachable!("only control bytes are matched"),
                }
                recorder
                    .record(key, &buffer[index..index + 1], MessageState::Incoming)
                    .await;
                index += 1;
            }
            FRAME_SOF => match validate_data_frame(&buffer[index..]) {
                (FrameValidation::Ok, consumed) => {
                    let frame = &buffer[index..index + consumed];
                    let mut rejected_message = None;
                    if let Some((callback_id, outcome)) = parse_send_data_callback(frame)
                        && let Some(active) = active_send.as_ref()
                        && active.callback_id == callback_id
                    {
                        callbacks.complete(callback_id, active.message_id, outcome);
                        *active_send = None;
                    } else if is_rejected_send_data_response(frame)
                        && let Some(active) = active_send.take()
                    {
                        callbacks.complete(active.callback_id, active.message_id, TxOutcome::Fail);
                        rejected_message = Some(active.message_id);
                    }
                    // Acknowledge before any message-store work so a slow disk
                    // or UI subscriber cannot make the controller retransmit.
                    write_reply(writer, FRAME_ACK, cancel, write_timeout).await?;
                    recorder.record(key, frame, MessageState::Incoming).await;
                    recorder
                        .record(key, &[FRAME_ACK], MessageState::Outgoing)
                        .await;
                    if let Some(message_id) = rejected_message {
                        recorder
                            .record_state(message_id, MessageState::OutgoingFailed)
                            .await;
                    }
                    index += consumed;
                }
                (FrameValidation::Incomplete, _) => break,
                (FrameValidation::WrongLength, _) => {
                    warn!("discarding a z-wave data frame with an invalid length");
                    write_reply(writer, FRAME_NAK, cancel, write_timeout).await?;
                    recorder
                        .record(key, &[FRAME_NAK], MessageState::Outgoing)
                        .await;
                    buffer.clear();
                    index = 0;
                    break;
                }
                (FrameValidation::WrongChecksum, consumed) => {
                    warn!(
                        frame = %to_hex(&buffer[index..index + consumed]),
                        "discarding a z-wave data frame with an invalid checksum"
                    );
                    write_reply(writer, FRAME_NAK, cancel, write_timeout).await?;
                    recorder
                        .record(key, &[FRAME_NAK], MessageState::Outgoing)
                        .await;
                    index += consumed;
                }
                (FrameValidation::NoSof, _) => unreachable!("the frame starts with a SOF byte"),
            },
            _ => {
                let end = (index + 20).min(buffer.len());
                warn!(
                    data = %to_hex(&buffer[index..end]),
                    "discarding unknown z-wave frame data"
                );
                buffer.clear();
                index = 0;
                break;
            }
        }
    }

    if index >= buffer.len() {
        buffer.clear();
    } else {
        buffer.drain(..index);
    }

    Ok(if controller_failed {
        ProcessOutcome::ControllerFailed
    } else if acked {
        ProcessOutcome::Ack
    } else {
        ProcessOutcome::Continue
    })
}

async fn write_reply(
    writer: &mut (impl AsyncWrite + Unpin),
    reply: u8,
    cancel: &CancellationToken,
    write_timeout: Option<Duration>,
) -> io::Result<()> {
    write_with_timeout(writer, &[reply], cancel, write_timeout).await
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 0x0f) as usize] as char);
    }
    result
}

pub async fn probe_version(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    timeout: Duration,
) -> io::Result<Option<String>> {
    stream.write_all(&version_request()).await?;

    let deadline = Instant::now() + timeout;
    let mut buffer = Vec::new();
    let mut saw_ack = false;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }

        let mut chunk = [0_u8; 128];
        let count = match tokio::time::timeout(remaining, stream.read(&mut chunk)).await {
            Err(_) => return Ok(None),
            Ok(Err(error)) => return Err(error),
            Ok(Ok(0)) => return Ok(None),
            Ok(Ok(count)) => count,
        };
        buffer.extend_from_slice(&chunk[..count]);

        let mut index = 0;
        while index < buffer.len() {
            if !saw_ack {
                if buffer[index] != FRAME_ACK {
                    return Ok(None);
                }
                saw_ack = true;
                index += 1;
                continue;
            }

            match validate_data_frame(&buffer[index..]) {
                (FrameValidation::Ok, consumed) => {
                    let version =
                        unpack_response(&buffer[index..index + consumed]).and_then(|payload| {
                            if payload.len() == 14 && payload[0] == ZW_VERSION {
                                Some(
                                    String::from_utf8_lossy(&payload[1..13])
                                        .trim_end_matches('\0')
                                        .to_string(),
                                )
                            } else {
                                None
                            }
                        });
                    return Ok(version);
                }
                (FrameValidation::Incomplete, _) => break,
                _ => return Ok(None),
            }
        }

        buffer.drain(..index);
    }
}

fn update_status(
    status: &watch::Sender<ServiceStatus>,
    state: ServiceState,
    error: Option<String>,
) {
    super::update_status(status, state, error, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::MessageStore;
    use crate::services::serial::Port;
    use crate::services::test_support::MockPortOpener;
    use proptest::prelude::*;

    fn service_key() -> ServiceKey {
        ServiceKey {
            protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            entry: "TEST".to_string(),
        }
    }

    fn start_handle(
        params: ParamValues,
        store: Arc<MessageStore>,
        opener: Arc<dyn PortOpener>,
        cancel: &CancellationToken,
    ) -> ZWaveHandle {
        ZWaveHandle::start_with_status_events(service_key(), params, store, opener, cancel, None)
            .expect("test service handle")
    }

    async fn wait_running(handle: &ZWaveHandle) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if handle.status().state == ServiceState::Running {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("service did not start");
    }

    async fn wait_state(store: &MessageStore, id: uuid::Uuid, state: MessageState) {
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if store.get(id).is_some_and(|message| message.state == state) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("message did not reach {state:?}"));
    }

    async fn read_until(
        host: &mut (impl AsyncReadExt + Unpin),
        needle: &[u8],
        timeout: Duration,
    ) -> Vec<u8> {
        tokio::time::timeout(timeout, async {
            let mut buffer = Vec::new();
            loop {
                if buffer.windows(needle.len()).any(|window| window == needle) {
                    return buffer;
                }
                let mut chunk = [0_u8; 256];
                let count = host.read(&mut chunk).await.expect("read");
                assert!(count > 0, "serial host closed");
                buffer.extend_from_slice(&chunk[..count]);
            }
        })
        .await
        .expect("frame did not arrive")
    }

    #[test]
    fn builds_and_validates_request_frames() {
        let frame = data_request(&[1, 2, 3]);
        assert_eq!(frame[0], FRAME_SOF);
        assert_eq!(frame[1], 5);
        assert_eq!(frame[2], FRAME_REQUEST);
        assert_eq!(
            validate_data_frame(&frame),
            (FrameValidation::Ok, frame.len())
        );
        assert_eq!(unpack_request(&frame), Some([1, 2, 3].as_slice()));
        assert_eq!(unpack_response(&frame), None);
    }

    #[test]
    fn builds_and_validates_response_frames() {
        let frame = data_response(&[4, 5, 6]);
        assert_eq!(unpack_response(&frame), Some([4, 5, 6].as_slice()));
        assert_eq!(unpack_request(&frame), None);
    }

    #[test]
    fn reports_incomplete_frames() {
        let frame = data_request(&[1, 2, 3]);
        assert_eq!(
            validate_data_frame(&frame[..frame.len() - 1]).0,
            FrameValidation::Incomplete
        );
        assert_eq!(validate_data_frame(&[]).0, FrameValidation::Incomplete);
        assert_eq!(
            validate_data_frame(&[FRAME_SOF]).0,
            FrameValidation::Incomplete
        );
    }

    #[test]
    fn reports_invalid_checksums() {
        let mut frame = data_request(&[1, 2, 3]);
        let last = frame.len() - 1;
        frame[last] ^= 0xff;
        assert_eq!(
            validate_data_frame(&frame).0,
            FrameValidation::WrongChecksum
        );
    }

    #[test]
    fn reports_invalid_lengths() {
        for length in [0, 1, 2, 254, 255] {
            let frame = [FRAME_SOF, length, FRAME_REQUEST, 0];
            assert_eq!(validate_data_frame(&frame).0, FrameValidation::WrongLength);
        }
    }

    #[test]
    fn rejects_missing_sof() {
        assert_eq!(
            validate_data_frame(&[0x02, 3, 0, 0, 0]).0,
            FrameValidation::NoSof
        );
    }

    #[test]
    fn checksum_is_xor_of_all_bytes() {
        assert_eq!(checksum(&[]), 0xff);
        assert_eq!(checksum(&[0xff]), 0x00);
        assert_eq!(checksum(&[0x01, 0x02, 0x03]), 0xff);
    }

    proptest! {
        #[test]
        fn validation_never_panics(data in proptest::collection::vec(any::<u8>(), 0..600)) {
            let _ = validate_data_frame(&data);
            let _ = unpack_data_frame(&data);
            let _ = unpack_request(&data);
            let _ = unpack_response(&data);
        }

        #[test]
        fn requests_round_trip(body in proptest::collection::vec(any::<u8>(), 1..251)) {
            let frame = data_request(&body);
            prop_assert_eq!(validate_data_frame(&frame), (FrameValidation::Ok, frame.len()));
            prop_assert_eq!(unpack_request(&frame), Some(body.as_slice()));
        }

        #[test]
        fn responses_round_trip(body in proptest::collection::vec(any::<u8>(), 1..251)) {
            let frame = data_response(&body);
            prop_assert_eq!(validate_data_frame(&frame), (FrameValidation::Ok, frame.len()));
            prop_assert_eq!(unpack_response(&frame), Some(body.as_slice()));
        }
    }

    #[tokio::test]
    async fn sends_frames_and_records_states() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);

        wait_running(&handle).await;

        let frame = data_request(&[1, 2, 3]);
        let message = handle.send(frame.clone(), None).await.unwrap();
        assert_eq!(message.state, MessageState::OutgoingPending);

        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], frame.as_slice());
        assert_eq!(
            store.get(message.id).unwrap().state,
            MessageState::OutgoingPending
        );

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn retries_outgoing_frame_after_nak() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let message = handle.send(data_request(&[1, 2, 3]), None).await.unwrap();
        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1, 2, 3]).as_slice());

        host.write_all(&[FRAME_NAK]).await.unwrap();
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1, 2, 3]).as_slice());

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn retries_outgoing_frame_after_can() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let message = handle.send(data_request(&[1, 2, 3]), None).await.unwrap();
        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1, 2, 3]).as_slice());

        host.write_all(&[FRAME_CAN]).await.unwrap();
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1, 2, 3]).as_slice());

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn waits_for_serial_ack_before_next_frame() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let first = handle.send(data_request(&[1]), None).await.unwrap();
        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1]).as_slice());

        let second = handle.send(data_request(&[2]), None).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), host.read(&mut buffer))
                .await
                .is_err(),
            "a second frame must wait for the first serial acknowledgement"
        );

        host.write_all(&[FRAME_ACK]).await.unwrap();
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[2]).as_slice());

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, first.id, MessageState::Outgoing).await;
        wait_state(&store, second.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn retries_outgoing_frame_after_ack_timeout() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let message = handle.send(data_request(&[1, 2, 3]), None).await.unwrap();
        let mut buffer = [0_u8; 64];
        tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();

        let count = tokio::time::timeout(Duration::from_secs(3), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], data_request(&[1, 2, 3]).as_slice());

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn cancels_a_blocked_serial_write() {
        let (device, _host) = tokio::io::duplex(1);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);

        wait_running(&handle).await;
        handle.send(vec![0x55; 255], None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;

        tokio::time::timeout(Duration::from_secs(1), handle.stop())
            .await
            .expect("service stop was blocked by the serial write");
        cancel.cancel();
    }

    #[tokio::test]
    async fn acknowledges_incoming_frames() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let frame = data_response(&[0x15]);
        host.write_all(&frame).await.unwrap();

        let mut buffer = [0_u8; 4];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], &[FRAME_ACK]);

        let incoming = store
            .list(
                None,
                None,
                hodeco_contract::domain::MessageOrder::OldestFirst,
                10,
                &crate::messages::MessageFilter {
                    states: vec![MessageState::Incoming],
                    ..Default::default()
                },
            )
            .messages;
        assert!(
            incoming
                .iter()
                .any(|message| message.payload.as_slice() == frame)
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn rejects_invalid_incoming_frames_with_nak() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let mut frame = data_response(&[0x15]);
        let last = frame.len() - 1;
        frame[last] ^= 0xff;
        host.write_all(&frame).await.unwrap();

        let mut buffer = [0_u8; 4];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], &[FRAME_NAK]);

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn records_incoming_control_frames() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        host.write_all(&[FRAME_ACK, FRAME_NAK, FRAME_CAN])
            .await
            .unwrap();
        let incoming = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let incoming = store
                    .list(
                        None,
                        None,
                        hodeco_contract::domain::MessageOrder::OldestFirst,
                        10,
                        &crate::messages::MessageFilter {
                            states: vec![MessageState::Incoming],
                            ..Default::default()
                        },
                    )
                    .messages;
                if incoming.len() == 3 {
                    break incoming;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("control frames were not recorded");
        assert_eq!(
            incoming
                .iter()
                .map(|message| message.payload.as_slice().to_vec())
                .collect::<Vec<_>>(),
            vec![vec![FRAME_ACK], vec![FRAME_NAK], vec![FRAME_CAN]]
        );

        // Control frames are complete single-byte frames; the gateway must not
        // reply with another ACK or NAK.
        let mut buffer = [0_u8; 4];
        assert!(
            tokio::time::timeout(Duration::from_millis(50), host.read(&mut buffer))
                .await
                .is_err()
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn control_bytes_inside_a_data_frame_are_not_control_frames() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let frame = data_response(&[FRAME_ACK, FRAME_NAK, FRAME_CAN]);
        host.write_all(&frame).await.unwrap();
        let mut buffer = [0_u8; 4];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], &[FRAME_ACK]);

        let incoming = store
            .list(
                None,
                None,
                hodeco_contract::domain::MessageOrder::OldestFirst,
                10,
                &crate::messages::MessageFilter {
                    states: vec![MessageState::Incoming],
                    ..Default::default()
                },
            )
            .messages;
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].payload.as_slice(), frame.as_slice());

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn retries_opening_the_port() {
        let (device, _host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![
            Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
            Ok(Box::new(device) as Port),
        ]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let params = ParamValues::from([(
            "openAttemptsInterval".to_string(),
            serde_json::json!("10 ms"),
        )]);
        let handle = start_handle(params, store, opener, &cancel);

        wait_running(&handle).await;
        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn rejects_sends_when_not_running() {
        let opener = MockPortOpener::new(Vec::new());
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);

        let result = handle.send(vec![1], None).await;
        assert!(matches!(result, Err(ServiceError::NotReady)));

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn records_timed_out_messages() {
        let (device, mut host) = tokio::io::duplex(1);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        handle.send(vec![0x99; 255], None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let message = handle
            .send(vec![0x88], Some(Duration::from_millis(1)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        let mut drained = 0;
        while drained < 255 {
            let mut buffer = [0_u8; 255];
            let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            drained += count;
        }
        host.write_all(&[FRAME_ACK]).await.unwrap();

        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if store
                    .get(message.id)
                    .is_some_and(|message| message.state == MessageState::OutgoingTimedOut)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("message was not timed out");

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn emits_store_events() {
        let (device, _host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        handle.send(data_request(&[1]), None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), store.next_event())
            .await
            .expect("store event was not emitted");

        handle.stop().await;
        cancel.cancel();
    }

    #[test]
    fn parses_send_data_callbacks() {
        let frame = data_request(&[SERIAL_SEND_DATA, 7, 0]);
        assert_eq!(
            parse_send_data_callback(&frame),
            Some((7, TxOutcome::Complete))
        );
        let frame = data_request(&[SERIAL_SEND_DATA_MULTI, 9, 3]);
        assert_eq!(
            parse_send_data_callback(&frame),
            Some((9, TxOutcome::NotIdle))
        );
        assert_eq!(
            parse_send_data_callback(&data_request(&[SERIAL_SEND_DATA, 10, 1])),
            Some((10, TxOutcome::NoAck))
        );
        assert_eq!(
            parse_send_data_callback(&data_request(&[SERIAL_SEND_DATA, 11, 4])),
            Some((11, TxOutcome::NoRoute))
        );
        assert_eq!(
            parse_send_data_callback(&data_request(&[SERIAL_SEND_DATA, 0, 0])),
            None
        );
        assert_eq!(
            parse_send_data_callback(&data_response(&[SERIAL_SEND_DATA, 1])),
            None
        );
        assert!(is_rejected_send_data_response(&data_response(&[
            SERIAL_SEND_DATA,
            0
        ])));
        assert!(!is_rejected_send_data_response(&data_response(&[
            SERIAL_SEND_DATA,
            1
        ])));
        assert!(is_rejected_send_data_response(&data_response(&[
            SERIAL_SEND_DATA_MULTI,
            0
        ])));
        assert!(!is_rejected_send_data_response(&data_response(&[
            SERIAL_SEND_DATA_MULTI,
            1
        ])));
    }

    #[test]
    fn poll_callback_ids_stay_in_the_reserved_range() {
        let tracker = Arc::new(CallbackTracker::new());
        for expected in POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX {
            let reservation = tracker.reserve().unwrap();
            assert_eq!(reservation.id(), expected);
        }
        // The range wraps after 0xEF and reuses ids as reservations are dropped.
        let reservations: Vec<_> = (0..POLL_CALLBACK_COUNT)
            .map(|_| tracker.reserve().unwrap())
            .collect();
        assert!(tracker.reserve().is_none());
        drop(reservations);
        assert_eq!(tracker.reserve().unwrap().id(), POLL_CALLBACK_MIN);
    }

    #[test]
    fn recognizes_all_send_data_variants() {
        let frames = [
            vec![SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0],
            vec![SERIAL_SEND_DATA_MULTI, 1, 5, 2, 0x20, 0x02, 0x05, 0],
            vec![
                SERIAL_SEND_DATA_EX,
                5,
                2,
                0x20,
                0x02,
                0x05,
                0x00,
                0x00,
                0x00,
                0,
            ],
            vec![
                SERIAL_SEND_DATA_MULTI_EX,
                2,
                0x20,
                0x02,
                0x05,
                0x00,
                0x01,
                0,
            ],
            vec![SERIAL_SEND_DATA_META, 5, 2, 0x20, 0x02, 0x05, 0],
            vec![
                SERIAL_SEND_DATA_BRIDGE,
                1,
                5,
                2,
                0x20,
                0x02,
                0x05,
                0,
                0,
                0,
                0,
            ],
            vec![SERIAL_SEND_DATA_META_BRIDGE, 0],
            vec![
                SERIAL_SEND_DATA_MULTI_BRIDGE,
                1,
                1,
                5,
                2,
                0x20,
                0x02,
                0x05,
                0,
            ],
        ];
        for body in frames {
            let frame = data_request(&body);
            assert_eq!(send_data_callback_id(&frame), Some(0), "{body:02x?}");
            let rewritten = rewrite_send_data_callback_id(&frame, 0x2a).unwrap();
            assert_eq!(send_data_callback_id(&rewritten), Some(0x2a));
            assert_eq!(
                validate_data_frame(&rewritten),
                (FrameValidation::Ok, rewritten.len())
            );
            assert_eq!(
                parse_send_data_callback(&data_request(&[body[0], 0x2a, 0])),
                Some((0x2a, TxOutcome::Complete))
            );
            assert!(is_rejected_send_data_response(&data_response(&[
                body[0], 0
            ])));
        }
        assert_eq!(send_data_callback_id(&data_request(&[ZW_VERSION, 0])), None);
    }

    #[test]
    fn auto_callback_ids_stay_outside_the_poll_range_and_rotate() {
        let tracker = Arc::new(CallbackTracker::new());
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..AUTO_CALLBACK_COUNT {
            let id = tracker.allocate_id();
            assert!(!(POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX).contains(&id));
            assert!(
                seen.insert(id),
                "auto callback IDs must not repeat before wrapping"
            );
        }
        assert!(seen.contains(&AUTO_CALLBACK_MIN));
        assert!(seen.contains(&AUTO_CALLBACK_MAX));
        assert_eq!(tracker.allocate_id(), AUTO_CALLBACK_MIN);
    }

    #[tokio::test]
    async fn auto_callback_rewrites_send_data_and_checksum() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let placeholder = data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0]);
        let message = handle
            .send_with_options(
                placeholder,
                None,
                SendOptions {
                    auto_callback_id: true,
                },
            )
            .await
            .unwrap();
        let expected = data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, AUTO_CALLBACK_MIN]);
        assert_eq!(send_data_callback_id(&expected), Some(AUTO_CALLBACK_MIN));
        assert_eq!(
            validate_data_frame(expected.as_slice()),
            (FrameValidation::Ok, expected.len())
        );
        assert_eq!(message.payload.as_slice(), expected.as_slice());
        assert_eq!(
            store.get(message.id).unwrap().payload.as_slice(),
            expected.as_slice()
        );

        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], expected.as_slice());

        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;
        host.write_all(&data_request(&[SERIAL_SEND_DATA, AUTO_CALLBACK_MIN, 0]))
            .await
            .unwrap();

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn auto_callback_flag_ignores_non_send_data_frames() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let frame = data_request(&[ZW_VERSION]);
        let message = handle
            .send_with_options(
                frame.clone(),
                None,
                SendOptions {
                    auto_callback_id: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(message.payload.as_slice(), frame.as_slice());

        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], frame.as_slice());
        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn callback_tracker_ignores_an_unexpected_message_id() {
        let tracker = Arc::new(CallbackTracker::new());
        let reservation = tracker.reserve().unwrap();
        let id = reservation.id();
        let expected = Uuid::new_v4();
        tracker.expect_message_id(id, expected);
        tracker.complete(id, Uuid::new_v4(), TxOutcome::Complete);
        tracker.complete(id, expected, TxOutcome::NoAck);
        assert_eq!(
            reservation.into_wait().wait(Duration::from_secs(1)).await,
            TxOutcome::NoAck
        );
    }

    #[tokio::test]
    async fn callback_tracker_keeps_a_callback_that_raced_the_message_id() {
        let tracker = Arc::new(CallbackTracker::new());
        let reservation = tracker.reserve().unwrap();
        let id = reservation.id();
        let expected = Uuid::new_v4();
        tracker.complete(id, expected, TxOutcome::Complete);
        tracker.expect_message_id(id, expected);
        assert_eq!(
            reservation.into_wait().wait(Duration::from_secs(1)).await,
            TxOutcome::Complete
        );
    }

    #[tokio::test]
    async fn tracked_poll_rejects_a_non_send_data_payload() {
        let (device, _host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let result = handle
            .send_tracked_poll(data_request(&[ZW_VERSION]), None)
            .await;
        assert!(matches!(result, Err(ServiceError::InvalidPayload)));

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn tracked_send_completes_on_matching_callback() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x25, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let id = POLL_CALLBACK_MIN;
        let mut frame = [0_u8; 32];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame[count - 2], id);

        host.write_all(&[FRAME_ACK]).await.unwrap();
        host.write_all(&data_request(&[SERIAL_SEND_DATA, id, 0]))
            .await
            .unwrap();
        let outcome = tracked.wait_timeout(Duration::from_secs(1)).await;
        assert_eq!(outcome, TxOutcome::Complete);

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn tracked_send_returns_not_idle_status() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x25, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let mut frame = [0_u8; 32];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        let id = frame[count - 2];
        host.write_all(&[FRAME_ACK]).await.unwrap();
        host.write_all(&data_request(&[SERIAL_SEND_DATA, id, 3]))
            .await
            .unwrap();
        assert_eq!(
            tracked.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::NotIdle
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn queues_task_send_data_until_the_poll_callback_arrives() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let poll_id = POLL_CALLBACK_MIN;
        let poll_frame = data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, poll_id]);
        read_until(&mut host, &poll_frame, Duration::from_secs(1)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();

        let task_frame = data_request(&[SERIAL_SEND_DATA, 67, 3, 0x20, 0x01, 0xFF, 0x05, 0x01]);
        handle.send(task_frame.clone(), None).await.unwrap();
        let mut unexpected = [0_u8; 32];
        assert!(
            tokio::time::timeout(Duration::from_millis(150), host.read(&mut unexpected))
                .await
                .is_err(),
            "task SendData must wait for the active poll callback"
        );

        host.write_all(&data_request(&[SERIAL_SEND_DATA, poll_id, 0]))
            .await
            .unwrap();
        read_until(&mut host, &task_frame, Duration::from_secs(1)).await;
        assert_eq!(
            tracked.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::Complete
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn allows_manual_send_data_with_callback_id_zero() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let frame = data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0]);
        let message = handle.send(frame.clone(), None).await.unwrap();
        let mut buffer = [0_u8; 64];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..count], frame.as_slice());
        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, message.id, MessageState::Outgoing).await;

        // A callback ID of 0 disables completion reporting, so the next frame
        // is released without waiting for a SendData callback.
        let next = data_request(&[SERIAL_SEND_DATA, 6, 2, 0x20, 0x02, 0x05, 0]);
        let next_message = handle.send(next.clone(), None).await.unwrap();
        read_until(&mut host, &next, Duration::from_secs(1)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, next_message.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn aborts_a_send_when_the_callback_times_out() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let params = ParamValues::from([("sendDataTimeout".to_string(), serde_json::json!("1 s"))]);
        let handle = start_handle(params, store, opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 17, 2, 0x20, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let poll_id = POLL_CALLBACK_MIN;
        let poll_frame = data_request(&[SERIAL_SEND_DATA, 17, 2, 0x20, 0x02, 0x05, poll_id]);
        read_until(&mut host, &poll_frame, Duration::from_secs(1)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();

        let abort = send_data_abort_frame();
        read_until(&mut host, &abort, Duration::from_secs(3)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();
        host.write_all(&data_request(&[SERIAL_SEND_DATA, poll_id, 1]))
            .await
            .unwrap();
        assert_eq!(
            tracked.wait_timeout(Duration::from_secs(2)).await,
            TxOutcome::NoAck
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn fails_a_send_immediately_when_the_controller_rejects_it() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store.clone(), opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let mut frame = [0_u8; 32];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        let poll_id = frame[count - 2];
        host.write_all(&[FRAME_ACK]).await.unwrap();
        host.write_all(&data_response(&[SERIAL_SEND_DATA, 0]))
            .await
            .unwrap();
        assert_eq!(
            tracked.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::Fail
        );

        // The transaction slot is released, so the next frame is written.
        let next_frame = data_request(&[SERIAL_SEND_DATA, 6, 2, 0x20, 0x02, 0x05, poll_id + 1]);
        let next = handle.send(next_frame.clone(), None).await.unwrap();
        read_until(&mut host, &next_frame, Duration::from_secs(1)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();
        wait_state(&store, next.id, MessageState::Outgoing).await;

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn expires_queued_tracked_send_and_releases_its_waiter() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let first = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let poll_id = POLL_CALLBACK_MIN;
        let poll_frame = data_request(&[SERIAL_SEND_DATA, 5, 2, 0x20, 0x02, 0x05, poll_id]);
        read_until(&mut host, &poll_frame, Duration::from_secs(1)).await;
        host.write_all(&[FRAME_ACK]).await.unwrap();

        let second = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 6, 2, 0x20, 0x02, 0x05, 0]),
                Some(Duration::from_millis(1)),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        host.write_all(&data_request(&[SERIAL_SEND_DATA, poll_id, 0]))
            .await
            .unwrap();

        assert_eq!(
            first.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::Complete
        );
        assert_eq!(
            second.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::Expired
        );

        handle.stop().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn tracked_send_is_cancelled_when_service_stops() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let tracked = handle
            .send_tracked_poll(
                data_request(&[SERIAL_SEND_DATA, 5, 2, 0x25, 0x02, 0x05, 0]),
                None,
            )
            .await
            .unwrap();
        let mut frame = [0_u8; 32];
        tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        handle.stop().await;
        assert_eq!(
            tracked.wait_timeout(Duration::from_secs(1)).await,
            TxOutcome::Cancelled
        );
        cancel.cancel();
    }
}
