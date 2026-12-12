use super::catalog::{SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL, SERVICE_PARAM_OUTGOING_MAX_TTL};
use super::serial::{Port, PortOpener, SerialSettings};
use super::{Outgoing, ServiceError, StatusEvent, purge, write_with_timeout};
use crate::logging::{debug, info, warn};
use crate::messages::MessageStore;
use hodeco_contract::domain::{
    Message, MessageState, ParamValues, ServiceKey, ServiceState, ServiceStatus, param_duration,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub const FRAME_SOF: u8 = 0x01;
pub const FRAME_ACK: u8 = 0x06;
pub const FRAME_NAK: u8 = 0x15;
pub const FRAME_CAN: u8 = 0x18;

pub const FRAME_REQUEST: u8 = 0;
pub const FRAME_RESPONSE: u8 = 1;

pub const FRAME_MIN_LENGTH: usize = 3;
pub const FRAME_MAX_LENGTH: usize = 253;

pub const ZW_VERSION: u8 = 0x15;
pub const SERIAL_SEND_DATA: u8 = 0x13;
pub const SERIAL_SEND_DATA_MULTI: u8 = 0x14;

const REPLY_TIMEOUT: Duration = Duration::from_millis(1_500);
const SEND_QUEUE_DEPTH: usize = 10;
const READ_CHUNK: usize = 4096;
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
}

impl ZWaveSettings {
    pub fn from_params(params: &ParamValues) -> Self {
        let open_attempts_interval = param_duration(params, SERVICE_PARAM_OPEN_ATTEMPTS_INTERVAL)
            .unwrap_or(Duration::from_secs(3));
        let open_attempts_interval = if open_attempts_interval.is_zero() {
            Duration::from_millis(100)
        } else {
            open_attempts_interval
        };

        let outgoing_max_ttl = param_duration(params, SERVICE_PARAM_OUTGOING_MAX_TTL)
            .unwrap_or(Duration::from_secs(10));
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
                .unwrap_or(REPLY_TIMEOUT);
        let write_timeout =
            param_duration(params, crate::services::catalog::SERIAL_PARAM_WRITE_TIMEOUT)
                .filter(|timeout| !timeout.is_zero());

        Self {
            open_attempts_interval,
            outgoing_max_ttl,
            reply_timeout,
            write_timeout,
        }
    }
}

/// Result of one Serial API `SendData` transmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxOutcome {
    /// Status `Complete OK`.
    Complete,
    /// Status `No route`.
    NoRoute,
    /// Status `Fail`.
    Fail,
    /// Status `Not idle`; the controller was still busy.
    NotIdle,
    /// A status this gateway does not know.
    Unknown(u8),
    /// The callback did not arrive within the supplied deadline.
    Timeout,
    /// The wait was cancelled because the service stopped or reopened.
    Cancelled,
}

fn tx_outcome(status: u8) -> TxOutcome {
    match status {
        0 => TxOutcome::Complete,
        1 => TxOutcome::NoRoute,
        2 => TxOutcome::Fail,
        3 => TxOutcome::NotIdle,
        other => TxOutcome::Unknown(other),
    }
}

fn validate_payload(payload: &[u8]) -> Result<(), ServiceError> {
    if payload.is_empty() || payload.len() > 255 {
        Err(ServiceError::InvalidPayload)
    } else {
        Ok(())
    }
}

#[derive(Debug, Default)]
struct CallbackState {
    next_manual: u8,
    next_poll: u8,
    pending: HashMap<u8, oneshot::Sender<TxOutcome>>,
}

const POLL_CALLBACK_MIN: u8 = 0xE0;
const POLL_CALLBACK_MAX: u8 = 0xEF;
const MANUAL_CALLBACK_COUNT: usize = 0xDF + (0xFF - 0xF0 + 1);
const POLL_CALLBACK_COUNT: usize = (POLL_CALLBACK_MAX - POLL_CALLBACK_MIN + 1) as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallbackKind {
    Manual,
    Poll,
}

struct CallbackTracker {
    state: Mutex<CallbackState>,
}

impl CallbackTracker {
    fn new() -> Self {
        Self {
            state: Mutex::new(CallbackState {
                next_manual: 1,
                next_poll: POLL_CALLBACK_MIN,
                pending: HashMap::new(),
            }),
        }
    }

    #[cfg(test)]
    fn reserve_manual(self: &Arc<Self>) -> Option<CallbackReservation> {
        self.reserve(CallbackKind::Manual)
    }

    #[cfg(test)]
    fn reserve_poll(self: &Arc<Self>) -> Option<CallbackReservation> {
        self.reserve(CallbackKind::Poll)
    }

    fn reserve(self: &Arc<Self>, kind: CallbackKind) -> Option<CallbackReservation> {
        let (sender, receiver) = oneshot::channel();
        let mut state = self.state.lock();
        let attempts = match kind {
            CallbackKind::Manual => MANUAL_CALLBACK_COUNT,
            CallbackKind::Poll => POLL_CALLBACK_COUNT,
        };
        for _ in 0..attempts {
            let id = match kind {
                CallbackKind::Manual => {
                    let id = state.next_manual.max(1);
                    state.next_manual = next_manual_callback(id);
                    id
                }
                CallbackKind::Poll => {
                    let id = state.next_poll.clamp(POLL_CALLBACK_MIN, POLL_CALLBACK_MAX);
                    state.next_poll = if id == POLL_CALLBACK_MAX {
                        POLL_CALLBACK_MIN
                    } else {
                        id + 1
                    };
                    id
                }
            };
            if let std::collections::hash_map::Entry::Vacant(entry) = state.pending.entry(id) {
                entry.insert(sender);
                return Some(CallbackReservation {
                    tracker: self.clone(),
                    id,
                    receiver: Some(receiver),
                });
            }
        }
        None
    }

    fn complete(&self, id: u8, outcome: TxOutcome) {
        let sender = self.state.lock().pending.remove(&id);
        if let Some(sender) = sender {
            let _ = sender.send(outcome);
        }
    }

    fn cancel(&self, id: u8) {
        self.complete(id, TxOutcome::Cancelled);
    }

    fn cancel_all(&self) {
        let pending: Vec<_> = self
            .state
            .lock()
            .pending
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for sender in pending {
            let _ = sender.send(TxOutcome::Cancelled);
        }
    }
}

fn next_manual_callback(id: u8) -> u8 {
    match id {
        0 => 1,
        0xDF => 0xF0,
        0xFF => 1,
        id if (POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX).contains(&id) => 0xF0,
        id => id + 1,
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
    /// Waits for the matching SendData callback within `timeout`.
    pub async fn wait(mut self, timeout: Duration) -> TxOutcome {
        let Some(wait) = self.wait.take() else {
            return TxOutcome::Cancelled;
        };
        wait.wait(timeout).await
    }
}

/// Parses an incoming `SendData`/`SendDataMulti` callback frame.
fn parse_send_data_callback(frame: &[u8]) -> Option<(u8, TxOutcome)> {
    if frame.len() < 7
        || frame[0] != FRAME_SOF
        || frame[2] != FRAME_REQUEST
        || (frame[3] != SERIAL_SEND_DATA && frame[3] != SERIAL_SEND_DATA_MULTI)
    {
        return None;
    }
    if frame[4] == 0 {
        return None;
    }
    Some((frame[4], tx_outcome(frame[5])))
}

pub struct ZWaveHandle {
    key: ServiceKey,
    recorder: Arc<MessageStore>,
    sender: mpsc::Sender<Outgoing>,
    status: watch::Receiver<ServiceStatus>,
    callbacks: Arc<CallbackTracker>,
    cancel: CancellationToken,
    join: Mutex<Option<JoinHandle<()>>>,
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
        let (sender, receiver) = mpsc::channel(SEND_QUEUE_DEPTH);
        let (status_tx, status) = watch::channel(ServiceStatus {
            state: ServiceState::Starting,
            error: None,
            detail: None,
        });
        let cancel = parent_cancel.child_token();
        let callbacks = Arc::new(CallbackTracker::new());

        let join = tokio::spawn(run(
            key.clone(),
            settings,
            serial_settings,
            recorder.clone(),
            opener,
            receiver,
            status_tx,
            cancel.clone(),
            callbacks.clone(),
        ));

        if let Some(status_events) = status_events {
            super::forward_status(key.clone(), status.clone(), status_events);
        }

        Ok(Self {
            key,
            recorder,
            sender,
            status,
            callbacks,
            cancel,
            join: Mutex::new(Some(join)),
        })
    }

    pub fn status(&self) -> ServiceStatus {
        self.status.borrow().clone()
    }

    pub async fn send(
        &self,
        payload: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<Message, ServiceError> {
        validate_payload(&payload)?;
        super::send_outgoing(
            &self.recorder,
            &self.sender,
            &self.status,
            &self.key,
            payload,
            ttl,
        )
        .await
    }

    /// Enqueues one frame whose callback ID is injected by `build`, and returns
    /// a waiter for the matching Serial API callback.
    pub async fn send_tracked<F>(
        &self,
        ttl: Option<Duration>,
        build: F,
    ) -> Result<TrackedSend, ServiceError>
    where
        F: FnOnce(u8) -> Option<Vec<u8>>,
    {
        self.send_tracked_with(CallbackKind::Manual, ttl, build)
            .await
    }

    /// Enqueues a state-poll frame from the reserved poll callback range.
    pub async fn send_tracked_poll<F>(
        &self,
        ttl: Option<Duration>,
        build: F,
    ) -> Result<TrackedSend, ServiceError>
    where
        F: FnOnce(u8) -> Option<Vec<u8>>,
    {
        self.send_tracked_with(CallbackKind::Poll, ttl, build).await
    }

    async fn send_tracked_with<F>(
        &self,
        kind: CallbackKind,
        ttl: Option<Duration>,
        build: F,
    ) -> Result<TrackedSend, ServiceError>
    where
        F: FnOnce(u8) -> Option<Vec<u8>>,
    {
        let reservation = self
            .callbacks
            .reserve(kind)
            .ok_or(ServiceError::SendFailed)?;
        let Some(payload) = build(reservation.id()) else {
            return Err(ServiceError::InvalidPayload);
        };
        validate_payload(&payload)?;
        let _ = super::send_outgoing(
            &self.recorder,
            &self.sender,
            &self.status,
            &self.key,
            payload,
            ttl,
        )
        .await?;
        Ok(TrackedSend {
            wait: Some(reservation.into_wait()),
        })
    }

    pub async fn stop(&self) {
        self.cancel.cancel();
        self.callbacks.cancel_all();
        let join = self.join.lock().take();
        super::stop_task(join).await;
    }
}

impl Drop for ZWaveHandle {
    fn drop(&mut self) {
        self.callbacks.cancel_all();
        self.cancel.cancel();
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

        let mut port: Option<Port> = None;
        while port.is_none() {
            if cancel.is_cancelled() {
                purge(&mut receiver, recorder.as_ref()).await;
                update_status(&status, ServiceState::Stopped, None);
                return;
            }
            let opened = tokio::select! {
                _ = cancel.cancelled() => {
                    purge(&mut receiver, recorder.as_ref()).await;
                    update_status(&status, ServiceState::Stopped, None);
                    return;
                }
                result = opener.open(key.entry.clone(), serial_settings.clone()) => result,
            };
            match opened {
                Ok(opened) => port = Some(opened),
                Err(error) => {
                    warn!(
                        service = %key.entry,
                        error = %error,
                        "unable to open the serial port"
                    );
                    update_status(
                        &status,
                        ServiceState::Error,
                        Some(format!("unable to open transport: {error}")),
                    );
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            purge(&mut receiver, recorder.as_ref()).await;
                            update_status(&status, ServiceState::Stopped, None);
                            return;
                        }
                        _ = tokio::time::sleep(settings.open_attempts_interval) => {}
                    }
                }
            }
        }

        let port = port.expect("port must be opened");
        buffer.clear();
        update_status(&status, ServiceState::Running, None);
        info!(service = %key.entry, "serial port opened");

        let (mut reader, mut writer) = tokio::io::split(port);
        let mut read_buffer = [0_u8; READ_CHUNK];
        let mut expect_reply = false;
        let mut reopen = false;

        while !reopen {
            if expect_reply {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        purge(&mut receiver, recorder.as_ref()).await;
                        update_status(&status, ServiceState::Stopped, None);
                        return;
                    }
                    _ = tokio::time::sleep(settings.reply_timeout) => {
                        debug!(service = %key.entry, "z-wave reply timeout");
                        expect_reply = false;
                    }
                    result = reader.read(&mut read_buffer) => {
                        match read_result(
                            result,
                            &read_buffer,
                            &mut buffer,
                            &mut writer,
                            settings.write_timeout,
                            &key,
                            recorder.as_ref(),
                            &status,
                            &cancel,
                            callbacks.as_ref(),
                        ).await {
                            ReadOutcome::Continue => expect_reply = false,
                            ReadOutcome::Reopen => {
                                expect_reply = false;
                                reopen = true;
                            }
                            ReadOutcome::Stopped => return,
                        }
                    }
                }
            } else {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        purge(&mut receiver, recorder.as_ref()).await;
                        update_status(&status, ServiceState::Stopped, None);
                        return;
                    }
                    outgoing = receiver.recv() => {
                        let Some(outgoing) = outgoing else {
                            purge(&mut receiver, recorder.as_ref()).await;
                            update_status(&status, ServiceState::Stopped, None);
                            return;
                        };
                        let ttl = outgoing.ttl.unwrap_or(settings.outgoing_max_ttl);
                        if !ttl.is_zero() && outgoing.created.elapsed() > ttl {
                            recorder.record_state(outgoing.id, MessageState::OutgoingTimedOut).await;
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
                                    recorder.record_state(outgoing.id, MessageState::Outgoing).await;
                                    if matches!(
                                        validate_data_frame(&outgoing.payload).0,
                                        FrameValidation::Ok | FrameValidation::WrongChecksum
                                    ) {
                                        expect_reply = true;
                                    }
                                }
                                Err(_) if cancel.is_cancelled() => {
                                    recorder
                                        .record_state(outgoing.id, MessageState::OutgoingFailed)
                                        .await;
                                    purge(&mut receiver, recorder.as_ref()).await;
                                    update_status(&status, ServiceState::Stopped, None);
                                    return;
                                }
                                Err(error) => {
                                    recorder
                                        .record_state(outgoing.id, MessageState::OutgoingFailed)
                                        .await;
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
                            &key,
                            recorder.as_ref(),
                            &status,
                            &cancel,
                            callbacks.as_ref(),
                        ).await {
                            ReadOutcome::Continue => {}
                            ReadOutcome::Reopen => reopen = true,
                            ReadOutcome::Stopped => return,
                        }
                    }
                }
            }
        }

        callbacks.cancel_all();
        drop(reader);
        drop(writer);
        warn!(service = %key.entry, "reopening the serial port");
    }
}

enum ReadOutcome {
    Continue,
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
    key: &ServiceKey,
    recorder: &MessageStore,
    status: &watch::Sender<ServiceStatus>,
    cancel: &CancellationToken,
    callbacks: &CallbackTracker,
) -> ReadOutcome {
    match result {
        Err(error) => {
            if cancel.is_cancelled() {
                return ReadOutcome::Stopped;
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
            );
            ReadOutcome::Reopen
        }
        Ok(0) => {
            if cancel.is_cancelled() {
                ReadOutcome::Stopped
            } else {
                warn!(
                    service = %key.entry,
                    "serial port reached EOF; reopening"
                );
                ReadOutcome::Reopen
            }
        }
        Ok(count) => {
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
                callbacks,
            )
            .await
            {
                Ok(()) => ReadOutcome::Continue,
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
    }
}

async fn process_incoming(
    buffer: &mut Vec<u8>,
    writer: &mut (impl AsyncWrite + Unpin),
    key: &ServiceKey,
    recorder: &MessageStore,
    cancel: &CancellationToken,
    write_timeout: Option<Duration>,
    callbacks: &CallbackTracker,
) -> io::Result<()> {
    let mut index = 0;

    while index < buffer.len() {
        match buffer[index] {
            FRAME_ACK | FRAME_NAK | FRAME_CAN => {
                recorder
                    .record(key, &buffer[index..index + 1], MessageState::Incoming)
                    .await;
                index += 1;
            }
            FRAME_SOF => match validate_data_frame(&buffer[index..]) {
                (FrameValidation::Ok, consumed) => {
                    let frame = buffer[index..index + consumed].to_vec();
                    if let Some((callback_id, outcome)) = parse_send_data_callback(&frame) {
                        callbacks.complete(callback_id, outcome);
                    }
                    recorder.record(key, &frame, MessageState::Incoming).await;
                    write_reply(writer, recorder, key, FRAME_ACK, cancel, write_timeout).await?;
                    index += consumed;
                }
                (FrameValidation::Incomplete, _) => break,
                (FrameValidation::WrongLength, _) => {
                    warn!("discarding a z-wave data frame with an invalid length");
                    write_reply(writer, recorder, key, FRAME_NAK, cancel, write_timeout).await?;
                    buffer.clear();
                    index = 0;
                    break;
                }
                (FrameValidation::WrongChecksum, consumed) => {
                    warn!(
                        frame = %to_hex(&buffer[index..index + consumed]),
                        "discarding a z-wave data frame with an invalid checksum"
                    );
                    write_reply(writer, recorder, key, FRAME_NAK, cancel, write_timeout).await?;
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

    Ok(())
}

async fn write_reply(
    writer: &mut (impl AsyncWrite + Unpin),
    recorder: &MessageStore,
    key: &ServiceKey,
    reply: u8,
    cancel: &CancellationToken,
    write_timeout: Option<Duration>,
) -> io::Result<()> {
    let message = recorder
        .record(key, &[reply], MessageState::OutgoingPending)
        .await;
    match write_with_timeout(writer, &[reply], cancel, write_timeout).await {
        Ok(()) => {
            recorder
                .record_state(message.id, MessageState::Outgoing)
                .await;
            Ok(())
        }
        Err(error) => {
            recorder
                .record_state(message.id, MessageState::OutgoingFailed)
                .await;
            Err(error)
        }
    }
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
        assert_eq!(store.get(message.id).unwrap().state, MessageState::Outgoing);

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
            parse_send_data_callback(&data_request(&[SERIAL_SEND_DATA, 0, 0])),
            None
        );
        assert_eq!(
            parse_send_data_callback(&data_response(&[SERIAL_SEND_DATA, 1])),
            None
        );
    }

    #[test]
    fn rotates_manual_callback_ids_around_the_poll_range() {
        let tracker = Arc::new(CallbackTracker::new());
        let first = tracker.reserve_manual().unwrap();
        assert_eq!(first.id(), 1);
        let second = tracker.reserve_manual().unwrap();
        assert_eq!(second.id(), 2);
        drop(first);
        let third = tracker.reserve_manual().unwrap();
        assert_eq!(third.id(), 3);
        drop(second);
        tracker.state.lock().next_manual = 2;
        let reused = tracker.reserve_manual().unwrap();
        assert_eq!(reused.id(), 2);

        tracker.state.lock().next_manual = 0xDF;
        let last_low = tracker.reserve_manual().unwrap();
        assert_eq!(last_low.id(), 0xDF);
        let high = tracker.reserve_manual().unwrap();
        assert_eq!(high.id(), 0xF0);
        tracker.state.lock().next_manual = 0xFF;
        let last = tracker.reserve_manual().unwrap();
        assert_eq!(last.id(), 0xFF);
        let wrapped = tracker.reserve_manual().unwrap();
        assert_eq!(wrapped.id(), 1);
    }

    #[test]
    fn poll_callback_ids_stay_in_the_reserved_range() {
        let tracker = Arc::new(CallbackTracker::new());
        for expected in POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX {
            let reservation = tracker.reserve_poll().unwrap();
            assert_eq!(reservation.id(), expected);
        }
        // The range wraps after 0xEF and reuses ids as reservations are dropped.
        let reservations: Vec<_> = (0..POLL_CALLBACK_COUNT)
            .map(|_| tracker.reserve_poll().unwrap())
            .collect();
        assert!(tracker.reserve_poll().is_none());
        drop(reservations);
        assert_eq!(tracker.reserve_poll().unwrap().id(), POLL_CALLBACK_MIN);
    }

    #[test]
    fn manual_and_poll_ranges_do_not_overlap() {
        let tracker = Arc::new(CallbackTracker::new());
        let manual: Vec<_> = (0..MANUAL_CALLBACK_COUNT)
            .map(|_| tracker.reserve_manual().unwrap())
            .collect();
        assert!(tracker.reserve_manual().is_none());
        for reservation in &manual {
            assert!(
                !(POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX).contains(&reservation.id()),
                "manual reservation {} entered the poll range",
                reservation.id()
            );
        }
        let poll: Vec<_> = (0..POLL_CALLBACK_COUNT)
            .map(|_| tracker.reserve_poll().unwrap())
            .collect();
        assert!(tracker.reserve_poll().is_none());
        for reservation in &poll {
            assert!((POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX).contains(&reservation.id()));
        }
    }

    #[tokio::test]
    async fn tracked_send_completes_on_matching_callback() {
        let (device, mut host) = tokio::io::duplex(1024);
        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let store = Arc::new(MessageStore::new(1024 * 1024));
        let cancel = CancellationToken::new();
        let handle = start_handle(ParamValues::new(), store, opener, &cancel);
        wait_running(&handle).await;

        let mut callback_id = None;
        let tracked = handle
            .send_tracked(None, |id| {
                callback_id = Some(id);
                Some(data_request(&[
                    SERIAL_SEND_DATA,
                    5,
                    2,
                    0x25,
                    0x02,
                    0x05,
                    id,
                ]))
            })
            .await
            .unwrap();
        let id = callback_id.unwrap();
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
        let outcome = tracked.wait(Duration::from_secs(1)).await;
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
            .send_tracked(None, |id| {
                Some(data_request(&[
                    SERIAL_SEND_DATA,
                    5,
                    2,
                    0x25,
                    0x02,
                    0x05,
                    id,
                ]))
            })
            .await
            .unwrap();
        let mut frame = [0_u8; 32];
        let count = tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        let id = frame[count - 2];
        host.write_all(&data_request(&[SERIAL_SEND_DATA, id, 3]))
            .await
            .unwrap();
        assert_eq!(
            tracked.wait(Duration::from_secs(1)).await,
            TxOutcome::NotIdle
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
            .send_tracked(None, |id| {
                Some(data_request(&[
                    SERIAL_SEND_DATA,
                    5,
                    2,
                    0x25,
                    0x02,
                    0x05,
                    id,
                ]))
            })
            .await
            .unwrap();
        let mut frame = [0_u8; 32];
        tokio::time::timeout(Duration::from_secs(1), host.read(&mut frame))
            .await
            .unwrap()
            .unwrap();
        handle.stop().await;
        assert_eq!(
            tracked.wait(Duration::from_secs(1)).await,
            TxOutcome::Cancelled
        );
        cancel.cancel();
    }
}
