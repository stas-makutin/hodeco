use super::ServiceError;
use super::catalog;
use super::serial::{
    PortDescriptor, PortEnumerator, PortOpener, SerialSettings, SystemPortEnumerator,
    SystemPortOpener,
};
use super::zigbee::{EzspVersion, probe_version as probe_zigbee};
use super::zwave::probe_version as probe_zwave;
use futures_util::StreamExt;
use hodeco_contract::domain::{DiscoveryEntry, DiscoveryInfo, DiscoveryState, ParamValues};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DISCOVERY_MAX_COUNT: usize = 10;
const DISCOVERY_MAX_ACTIVE: usize = 3;
const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
/// EZSP reset and version negotiation are slower than a Z-Wave version probe.
/// Keep this independent of the Z-Wave budget so discovery does not report a
/// working ZigBee coordinator as unavailable.
const ZIGBEE_DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const DISCOVERY_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const EVENT_CHANNEL_CAPACITY: usize = 128;
#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    Started(DiscoveryInfo),
    Finished(DiscoveryInfo),
}

pub trait DiscoveryBackend: Send + Sync {
    fn discover(
        &self,
        protocol: hodeco_contract::catalog::ProtocolId,
        transport: hodeco_contract::catalog::TransportId,
        params: ParamValues,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<DiscoveryEntry>, ServiceError>> + Send + 'static>>;
}

pub struct SerialDiscoveryBackend {
    opener: Arc<dyn PortOpener>,
    enumerator: Arc<dyn PortEnumerator>,
}

impl SerialDiscoveryBackend {
    pub fn new(opener: Arc<dyn PortOpener>, enumerator: Arc<dyn PortEnumerator>) -> Self {
        Self { opener, enumerator }
    }

    pub fn system() -> Self {
        Self::new(Arc::new(SystemPortOpener), Arc::new(SystemPortEnumerator))
    }
}

impl DiscoveryBackend for SerialDiscoveryBackend {
    fn discover(
        &self,
        protocol: hodeco_contract::catalog::ProtocolId,
        _transport: hodeco_contract::catalog::TransportId,
        params: ParamValues,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<DiscoveryEntry>, ServiceError>> + Send + 'static>>
    {
        let opener = self.opener.clone();
        let enumerator = self.enumerator.clone();
        Box::pin(async move {
            let ports = tokio::task::spawn_blocking(move || enumerator.ports())
                .await
                .map_err(|error| ServiceError::Transport(error.to_string()))?
                .map_err(|error| ServiceError::Transport(error.to_string()))?;

            // Reuse the configured serial line settings for probing; the probe
            // has its own deadline.
            let settings = SerialSettings::from_params(&params)?;

            let mut entries = Vec::with_capacity(ports.len());
            let mut probes = futures_util::stream::iter(ports.into_iter().map(|port| {
                probe_port(protocol, opener.as_ref(), port, &cancel, settings.clone())
            }))
            .buffered(4);

            while let Some(entry) = probes.next().await {
                entries.push(entry);
                if cancel.is_cancelled() {
                    break;
                }
            }
            Ok(entries)
        })
    }
}

async fn probe_port(
    protocol: hodeco_contract::catalog::ProtocolId,
    opener: &dyn PortOpener,
    port: PortDescriptor,
    cancel: &CancellationToken,
    settings: SerialSettings,
) -> DiscoveryEntry {
    let timeout = if protocol == catalog::PROTOCOL_ZIGBEE {
        ZIGBEE_DISCOVERY_PROBE_TIMEOUT
    } else {
        DISCOVERY_PROBE_TIMEOUT
    };
    let result = tokio::select! {
        _ = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "discovery cancelled")),
        result = tokio::time::timeout(
            timeout,
            probe_port_version(protocol, opener, &port.name, settings, timeout),
        ) => {
            match result {
                Ok(result) => result,
                Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "probe timed out")),
            }
        }
    };

    match (protocol, result) {
        (catalog::PROTOCOL_ZIGBEE, Ok(Some(ProbeVersion::ZigBee(version)))) => DiscoveryEntry {
            entry: port.name,
            available: true,
            description: describe_zigbee(port.product, Some(version)),
            error: None,
        },
        (catalog::PROTOCOL_ZIGBEE, Ok(None)) => DiscoveryEntry {
            entry: port.name,
            available: false,
            description: describe_zigbee(port.product, None),
            error: Some("no EZSP version response".to_string()),
        },
        (catalog::PROTOCOL_ZIGBEE, Err(error)) => DiscoveryEntry {
            entry: port.name,
            available: false,
            description: describe(port.product, ""),
            error: Some(error.to_string()),
        },
        (_, Ok(Some(ProbeVersion::ZWave(version)))) => DiscoveryEntry {
            entry: port.name,
            available: true,
            description: describe(port.product, &version),
            error: None,
        },
        (_, Ok(Some(ProbeVersion::ZigBee(_)))) => DiscoveryEntry {
            entry: port.name,
            available: false,
            description: describe(port.product, ""),
            error: Some("unexpected probe result".to_string()),
        },
        (_, Ok(None)) => DiscoveryEntry {
            entry: port.name,
            available: false,
            description: describe(port.product, ""),
            error: Some("no Z-Wave version response".to_string()),
        },
        (_, Err(error)) => DiscoveryEntry {
            entry: port.name,
            available: false,
            description: describe(port.product, ""),
            error: Some(error.to_string()),
        },
    }
}

enum ProbeVersion {
    ZWave(String),
    ZigBee(EzspVersion),
}

async fn probe_port_version(
    protocol: hodeco_contract::catalog::ProtocolId,
    opener: &dyn PortOpener,
    entry: &str,
    settings: SerialSettings,
    timeout: Duration,
) -> io::Result<Option<ProbeVersion>> {
    let mut port = opener.open(entry.to_string(), settings).await?;
    match protocol {
        catalog::PROTOCOL_ZIGBEE => Ok(probe_zigbee(&mut port, timeout)
            .await?
            .map(ProbeVersion::ZigBee)),
        _ => Ok(probe_zwave(&mut port, timeout)
            .await?
            .map(ProbeVersion::ZWave)),
    }
}

fn describe_zigbee(product: Option<String>, version: Option<EzspVersion>) -> Option<String> {
    describe(
        product,
        &version.map_or_else(String::new, EzspVersion::detail),
    )
}

fn describe(product: Option<String>, version: &str) -> Option<String> {
    let version = version.trim();
    match (
        product.filter(|product| !product.is_empty()),
        version.is_empty(),
    ) {
        (Some(product), false) => Some(format!("{product} [{version}]")),
        (Some(product), true) => Some(product),
        (None, false) => Some(format!("[{version}]")),
        (None, true) => None,
    }
}

struct DiscoveryRecord {
    info: DiscoveryInfo,
    cancel: CancellationToken,
    join: Option<JoinHandle<()>>,
}

/// Releases a discovery slot if its task panics or is aborted before recording
/// a result. Without this, one panic could leave the record `Running` and keep
/// the active count elevated until restart.
struct DiscoveryGuard {
    inner: Arc<Mutex<DiscoveryInner>>,
    events: broadcast::Sender<DiscoveryEvent>,
    id: Uuid,
    finished: bool,
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let info = {
            let mut inner = self.inner.lock();
            let info = {
                let Some(record) = inner.entries.get_mut(&self.id) else {
                    return;
                };
                record.info.state = DiscoveryState::Failed;
                record.info.error = Some("discovery task stopped unexpectedly".to_string());
                record.info.clone()
            };
            inner.active = inner.active.saturating_sub(1);
            inner.completed.push_back(self.id);
            info
        };
        let _ = self.events.send(DiscoveryEvent::Finished(info));
    }
}

#[derive(Default)]
struct DiscoveryInner {
    entries: HashMap<Uuid, DiscoveryRecord>,
    order: VecDeque<Uuid>,
    completed: VecDeque<Uuid>,
    active: usize,
}

pub struct DiscoveryRegistry {
    backend: Arc<dyn DiscoveryBackend>,
    events: broadcast::Sender<DiscoveryEvent>,
    cancel: CancellationToken,
    inner: Arc<Mutex<DiscoveryInner>>,
}

impl DiscoveryRegistry {
    pub fn new(backend: Arc<dyn DiscoveryBackend>, parent_cancel: &CancellationToken) -> Self {
        let events = broadcast::channel(EVENT_CHANNEL_CAPACITY).0;
        Self {
            backend,
            events,
            cancel: parent_cancel.child_token(),
            inner: Arc::new(Mutex::new(DiscoveryInner::default())),
        }
    }

    pub fn with_defaults(parent_cancel: &CancellationToken) -> Self {
        Self::new(Arc::new(SerialDiscoveryBackend::system()), parent_cancel)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DiscoveryEvent> {
        self.events.subscribe()
    }

    pub fn start(
        &self,
        protocol: hodeco_contract::catalog::ProtocolId,
        transport: hodeco_contract::catalog::TransportId,
        params: &ParamValues,
    ) -> Result<DiscoveryInfo, ServiceError> {
        let parsed = catalog::validate_service(protocol, transport, params)?;
        let id = Uuid::new_v4();
        let cancel = self.cancel.child_token();
        let info = DiscoveryInfo {
            id,
            protocol,
            transport,
            state: DiscoveryState::Running,
            error: None,
            entries: Vec::new(),
        };

        {
            let mut inner = self.inner.lock();
            if inner.active >= DISCOVERY_MAX_ACTIVE {
                return Err(ServiceError::DiscoveryBusy);
            }
            while inner.entries.len() >= DISCOVERY_MAX_COUNT {
                let Some(evicted) = inner.completed.pop_front() else {
                    return Err(ServiceError::DiscoveryBusy);
                };
                if inner.entries.remove(&evicted).is_some() {
                    inner.order.retain(|candidate| *candidate != evicted);
                }
            }
            inner.entries.insert(
                id,
                DiscoveryRecord {
                    info: info.clone(),
                    cancel: cancel.clone(),
                    join: None,
                },
            );
            inner.order.push_back(id);
            inner.active += 1;
        }

        let _ = self.events.send(DiscoveryEvent::Started(info.clone()));

        let backend = self.backend.clone();
        let inner = self.inner.clone();
        let events = self.events.clone();
        let task_cancel = cancel.clone();

        let join = tokio::spawn(async move {
            let mut guard = DiscoveryGuard {
                inner: inner.clone(),
                events: events.clone(),
                id,
                finished: false,
            };
            let result = tokio::select! {
                _ = task_cancel.cancelled() => None,
                result = backend.discover(protocol, transport, parsed, task_cancel.clone()) => {
                    Some(result)
                }
            };
            let (state, entries, error) = match result {
                None => (DiscoveryState::Cancelled, Vec::new(), None),
                Some(Ok(entries)) if !task_cancel.is_cancelled() => {
                    (DiscoveryState::Finished, entries, None)
                }
                Some(Err(error)) if !task_cancel.is_cancelled() => {
                    crate::logging::warn!(error = %error, "service discovery failed");
                    (DiscoveryState::Failed, Vec::new(), Some(error.to_string()))
                }
                Some(_) => (DiscoveryState::Cancelled, Vec::new(), None),
            };

            let info = {
                let mut inner = inner.lock();
                let info = {
                    let Some(record) = inner.entries.get_mut(&id) else {
                        return;
                    };
                    record.info.state = state;
                    record.info.entries = entries;
                    record.info.error = error;
                    record.info.clone()
                };
                inner.active = inner.active.saturating_sub(1);
                inner.completed.push_back(id);
                info
            };
            guard.finished = true;

            let _ = events.send(DiscoveryEvent::Finished(info));
        });

        if let Some(record) = self.inner.lock().entries.get_mut(&id) {
            record.join = Some(join);
        }

        Ok(info)
    }

    pub fn get(&self, id: Option<Uuid>) -> Result<DiscoveryInfo, ServiceError> {
        let inner = self.inner.lock();
        let id = match id {
            Some(id) => id,
            None => *inner.order.back().ok_or(ServiceError::DiscoveryNotFound)?,
        };
        inner
            .entries
            .get(&id)
            .map(|record| record.info.clone())
            .ok_or(ServiceError::DiscoveryNotFound)
    }

    pub fn cancel(&self, id: Uuid) -> Result<(), ServiceError> {
        let mut inner = self.inner.lock();
        let record = inner
            .entries
            .get_mut(&id)
            .ok_or(ServiceError::DiscoveryNotFound)?;
        if record.info.state == DiscoveryState::Running {
            record.info.state = DiscoveryState::Cancelled;
            record.cancel.cancel();
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let mut joins: Vec<_> = {
            let mut inner = self.inner.lock();
            inner
                .entries
                .values_mut()
                .filter_map(|record| record.join.take())
                .collect()
        };
        // Cancellation was sent above, so give all discoveries one shared
        // shutdown budget instead of waiting for each task in turn.
        if tokio::time::timeout(
            DISCOVERY_STOP_TIMEOUT,
            futures_util::future::join_all(joins.iter_mut()),
        )
        .await
        .is_err()
        {
            crate::logging::warn!("discovery tasks did not stop in time; aborting them");
            for join in &joins {
                join.abort();
            }
            for join in &mut joins {
                let _ = join.await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::serial::Port;
    use crate::services::test_support::MockPortOpener;
    use crate::services::zwave::{FRAME_ACK, ZW_VERSION, data_response, version_request};
    use serde_json::json;
    use std::io;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    struct MockBackend {
        delay: Duration,
        entries: Vec<DiscoveryEntry>,
    }

    impl MockBackend {
        fn new(delay: Duration, entries: Vec<DiscoveryEntry>) -> Arc<Self> {
            Arc::new(Self { delay, entries })
        }
    }

    impl DiscoveryBackend for MockBackend {
        fn discover(
            &self,
            _protocol: hodeco_contract::catalog::ProtocolId,
            _transport: hodeco_contract::catalog::TransportId,
            _params: ParamValues,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<DiscoveryEntry>, ServiceError>> + Send>>
        {
            let delay = self.delay;
            let entries = self.entries.clone();
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::select! {
                        _ = cancel.cancelled() => {}
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                if cancel.is_cancelled() {
                    Ok(Vec::new())
                } else {
                    Ok(entries)
                }
            })
        }
    }

    struct PanicBackend;

    impl DiscoveryBackend for PanicBackend {
        fn discover(
            &self,
            _protocol: hodeco_contract::catalog::ProtocolId,
            _transport: hodeco_contract::catalog::TransportId,
            _params: ParamValues,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<DiscoveryEntry>, ServiceError>> + Send>>
        {
            Box::pin(async { panic!("discovery backend panic") })
        }
    }

    fn entry(name: &str, available: bool) -> DiscoveryEntry {
        DiscoveryEntry {
            entry: name.to_string(),
            available,
            description: None,
            error: None,
        }
    }

    async fn wait_state(
        registry: &DiscoveryRegistry,
        id: Uuid,
        state: DiscoveryState,
    ) -> DiscoveryInfo {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let info = registry.get(Some(id)).unwrap();
                if info.state == state {
                    break info;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("discovery did not reach the expected state")
    }

    fn registry(backend: Arc<dyn DiscoveryBackend>) -> (DiscoveryRegistry, CancellationToken) {
        let cancel = CancellationToken::new();
        (DiscoveryRegistry::new(backend, &cancel), cancel)
    }

    #[tokio::test]
    async fn starts_and_completes_discoveries() {
        let backend = MockBackend::new(
            Duration::from_millis(5),
            vec![entry("COM3", true), entry("COM4", false)],
        );
        let (registry, cancel) = registry(backend);
        let mut events = registry.subscribe();

        let info = registry
            .start(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                &ParamValues::new(),
            )
            .unwrap();
        assert_eq!(info.state, DiscoveryState::Running);
        assert!(matches!(
            events.try_recv().unwrap(),
            DiscoveryEvent::Started(_)
        ));

        let done = wait_state(&registry, info.id, DiscoveryState::Finished).await;
        assert_eq!(
            done.entries,
            vec![entry("COM3", true), entry("COM4", false)]
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            DiscoveryEvent::Finished(_)
        ));

        assert_eq!(registry.get(None).unwrap().id, info.id);
        registry.shutdown().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn limits_active_discoveries() {
        let backend = MockBackend::new(Duration::from_secs(60), Vec::new());
        let (registry, cancel) = registry(backend);

        let mut ids = Vec::new();
        for _ in 0..DISCOVERY_MAX_ACTIVE {
            ids.push(
                registry
                    .start(
                        catalog::PROTOCOL_ZWAVE,
                        catalog::TRANSPORT_SERIAL,
                        &ParamValues::new(),
                    )
                    .unwrap()
                    .id,
            );
        }
        assert!(matches!(
            registry.start(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                &ParamValues::new()
            ),
            Err(ServiceError::DiscoveryBusy)
        ));

        for id in ids {
            registry.cancel(id).unwrap();
            wait_state(&registry, id, DiscoveryState::Cancelled).await;
        }

        registry.shutdown().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn releases_a_slot_after_a_backend_panic() {
        let (registry, cancel) = registry(Arc::new(PanicBackend));
        let info = registry
            .start(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                &ParamValues::new(),
            )
            .unwrap();

        let done = wait_state(&registry, info.id, DiscoveryState::Failed).await;
        assert!(done.error.is_some());

        // The failed task must not keep the active count elevated.
        for _ in 0..DISCOVERY_MAX_ACTIVE {
            registry
                .start(
                    catalog::PROTOCOL_ZWAVE,
                    catalog::TRANSPORT_SERIAL,
                    &ParamValues::new(),
                )
                .expect("a failed discovery must release its slot");
        }

        registry.shutdown().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn keeps_at_most_the_configured_number_of_results() {
        let backend = MockBackend::new(Duration::ZERO, Vec::new());
        let (registry, cancel) = registry(backend);

        let mut ids = Vec::new();
        for _ in 0..=DISCOVERY_MAX_COUNT {
            let id = registry
                .start(
                    catalog::PROTOCOL_ZWAVE,
                    catalog::TRANSPORT_SERIAL,
                    &ParamValues::new(),
                )
                .unwrap()
                .id;
            wait_state(&registry, id, DiscoveryState::Finished).await;
            ids.push(id);
        }

        assert!(matches!(
            registry.get(Some(ids[0])),
            Err(ServiceError::DiscoveryNotFound)
        ));
        for id in &ids[1..] {
            assert_eq!(
                registry.get(Some(*id)).unwrap().state,
                DiscoveryState::Finished
            );
        }

        registry.shutdown().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn cancels_running_discoveries() {
        let backend = MockBackend::new(Duration::from_secs(60), Vec::new());
        let (registry, cancel) = registry(backend);
        let info = registry
            .start(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                &ParamValues::new(),
            )
            .unwrap();

        registry.cancel(info.id).unwrap();
        let cancelled = wait_state(&registry, info.id, DiscoveryState::Cancelled).await;
        assert!(cancelled.entries.is_empty());

        registry.cancel(info.id).unwrap();
        assert!(matches!(
            registry.cancel(Uuid::new_v4()),
            Err(ServiceError::DiscoveryNotFound)
        ));
        assert!(matches!(
            registry.get(Some(Uuid::new_v4())),
            Err(ServiceError::DiscoveryNotFound)
        ));

        registry.shutdown().await;
        cancel.cancel();
    }

    #[tokio::test]
    async fn rejects_unknown_protocols_and_transports() {
        let (registry, cancel) = registry(MockBackend::new(Duration::ZERO, Vec::new()));
        assert!(matches!(
            registry.start(999, catalog::TRANSPORT_SERIAL, &ParamValues::new()),
            Err(ServiceError::UnknownProtocol(_))
        ));
        assert!(matches!(
            registry.start(catalog::PROTOCOL_ZWAVE, 999, &ParamValues::new()),
            Err(ServiceError::UnknownTransport(_))
        ));
        registry.shutdown().await;
        cancel.cancel();
    }

    struct MockEnumerator(Vec<PortDescriptor>);

    impl PortEnumerator for MockEnumerator {
        fn ports(&self) -> io::Result<Vec<PortDescriptor>> {
            Ok(self.0.clone())
        }
    }

    fn port(name: &str, product: Option<&str>) -> PortDescriptor {
        PortDescriptor {
            name: name.to_string(),
            product: product.map(str::to_string),
        }
    }

    async fn read_raw_frame(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Vec<u8> {
        use tokio::io::AsyncReadExt;
        let mut out = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).await.unwrap();
            out.push(byte[0]);
            if byte[0] == super::super::zigbee::ASH_FLAG {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn probes_zigbee_serial_ports() {
        use super::super::zigbee::{encode_ash_control, encode_ash_data};

        let (device, mut host) = tokio::io::duplex(1024);
        let responder = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _reset = read_raw_frame(&mut host).await;
            host.write_all(&encode_ash_control(0xc1, &[0x02, 0x0b]))
                .await
                .unwrap();
            let _request = read_raw_frame(&mut host).await;
            host.write_all(&encode_ash_data(
                0x01,
                &[0x00, 0x80, 0x00, 0x04, 0x02, 0x10, 0x54],
            ))
            .await
            .unwrap();
            let _ack = read_raw_frame(&mut host).await;
        });

        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let backend = SerialDiscoveryBackend::new(
            opener,
            Arc::new(MockEnumerator(vec![port("COM5", Some("USB Stick"))])),
        );
        let entries = backend
            .discover(
                catalog::PROTOCOL_ZIGBEE,
                catalog::TRANSPORT_SERIAL,
                ParamValues::from([("baudRate".to_string(), json!(57_600))]),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(entries.len(), 1);
        assert!(entries[0].available);
        assert_eq!(entries[0].entry, "COM5");
        assert_eq!(
            entries[0].description.as_deref(),
            Some("USB Stick [EZSP v4 · stack 0x5410]")
        );
        assert!(entries[0].error.is_none());
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn probes_zigbee_after_a_slow_reset() {
        use super::super::zigbee::{encode_ash_control, encode_ash_data};

        let (device, mut host) = tokio::io::duplex(1024);
        let responder = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _reset = read_raw_frame(&mut host).await;
            // A real EZSP coordinator can take about a second to reset and
            // negotiate the link; the probe must not use the Z-Wave budget.
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            host.write_all(&encode_ash_control(0xc1, &[0x02, 0x0b]))
                .await
                .unwrap();
            let _request = read_raw_frame(&mut host).await;
            host.write_all(&encode_ash_data(
                0x01,
                &[0x00, 0x80, 0x00, 0x04, 0x02, 0x10, 0x54],
            ))
            .await
            .unwrap();
            let _ack = read_raw_frame(&mut host).await;
        });

        let opener = MockPortOpener::new(vec![Ok(Box::new(device) as Port)]);
        let backend = SerialDiscoveryBackend::new(
            opener,
            Arc::new(MockEnumerator(vec![port("COM5", Some("USB Stick"))])),
        );
        let entries = backend
            .discover(
                catalog::PROTOCOL_ZIGBEE,
                catalog::TRANSPORT_SERIAL,
                ParamValues::from([("baudRate".to_string(), json!(57_600))]),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(entries.len(), 1);
        assert!(entries[0].available, "{entries:#?}");
        assert!(entries[0].error.is_none());
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn probes_serial_ports() {
        let (device, mut host) = tokio::io::duplex(512);
        let responder = tokio::spawn(async move {
            let mut request = [0_u8; 32];
            let count = host.read(&mut request).await.unwrap();
            assert_eq!(&request[..count], version_request().as_slice());
            let payload = [&[ZW_VERSION][..], b"Z-Wave v4.39\0"].concat();
            let mut reply = vec![FRAME_ACK];
            reply.extend_from_slice(&data_response(&payload));
            host.write_all(&reply).await.unwrap();
        });

        let opener = MockPortOpener::new(vec![
            Ok(Box::new(device) as Port),
            Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
        ]);
        let backend = SerialDiscoveryBackend::new(
            opener,
            Arc::new(MockEnumerator(vec![
                port("COM3", Some("USB Stick")),
                port("COM4", None),
            ])),
        );

        let entries = backend
            .discover(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                ParamValues::new(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(entries.len(), 2);
        assert!(entries[0].available);
        assert_eq!(entries[0].entry, "COM3");
        assert_eq!(
            entries[0].description.as_deref(),
            Some("USB Stick [Z-Wave v4.39]")
        );
        assert!(entries[0].error.is_none());
        assert!(!entries[1].available);
        assert!(entries[1].error.is_some());
        responder.await.unwrap();
    }

    struct RecordingOpener(Arc<std::sync::Mutex<Option<SerialSettings>>>);

    impl PortOpener for RecordingOpener {
        fn open(
            &self,
            _entry: String,
            settings: SerialSettings,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<Port>> + Send + 'static>>
        {
            *self.0.lock().unwrap() = Some(settings);
            Box::pin(async { Err(io::Error::new(io::ErrorKind::NotFound, "no mock port")) })
        }
    }

    #[tokio::test]
    async fn probes_with_the_requested_serial_settings() {
        let settings = Arc::new(std::sync::Mutex::new(None));
        let backend = SerialDiscoveryBackend::new(
            Arc::new(RecordingOpener(settings.clone())),
            Arc::new(MockEnumerator(vec![port("COM3", None)])),
        );
        let params = ParamValues::from([
            ("baudRate".to_string(), json!(57_600)),
            ("dataBits".to_string(), json!("7")),
            ("parity".to_string(), json!("even")),
            ("stopBits".to_string(), json!("2")),
        ]);

        let entries = backend
            .discover(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                params,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(entries.len(), 1);
        assert!(!entries[0].available);
        let settings = settings.lock().unwrap().clone().expect("port was opened");
        assert_eq!(settings.baud_rate, 57_600);
        assert_eq!(settings.data_bits, tokio_serial::DataBits::Seven);
        assert_eq!(settings.parity, tokio_serial::Parity::Even);
        assert_eq!(settings.stop_bits, tokio_serial::StopBits::Two);
    }

    #[tokio::test]
    async fn reports_enumeration_failures() {
        struct FailingEnumerator;
        impl PortEnumerator for FailingEnumerator {
            fn ports(&self) -> io::Result<Vec<PortDescriptor>> {
                Err(io::Error::other("enumeration failed"))
            }
        }

        let backend = SerialDiscoveryBackend::new(
            MockPortOpener::new(Vec::new()),
            Arc::new(FailingEnumerator),
        );
        let error = backend
            .discover(
                catalog::PROTOCOL_ZWAVE,
                catalog::TRANSPORT_SERIAL,
                ParamValues::new(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ServiceError::Transport(_)));
    }

    #[test]
    fn builds_descriptions() {
        assert_eq!(
            describe(Some("Stick".to_string()), "Z-Wave 4.39"),
            Some("Stick [Z-Wave 4.39]".to_string())
        );
        assert_eq!(
            describe(Some("Stick".to_string()), ""),
            Some("Stick".to_string())
        );
        assert_eq!(
            describe(None, "Z-Wave 4.39"),
            Some("[Z-Wave 4.39]".to_string())
        );
        assert_eq!(describe(None, ""), None);
        assert_eq!(describe(Some(String::new()), ""), None);
    }
}
