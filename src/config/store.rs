use super::{ConfigError, save, save_yaml};
use hodeco_contract::config::{Config, ServiceConfig, ServicesFile};
use parking_lot::{Mutex, MutexGuard};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Mutex as AsyncMutex;

/// Serializes atomic write-back and remembers the latest requested revision.
/// The gate is shared with blocking save tasks so a cancelled request cannot
/// let an older snapshot overwrite a newer one.
#[derive(Default)]
pub(crate) struct SaveGate {
    lock: Mutex<()>,
    revision: AtomicU64,
}

impl SaveGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    pub(crate) fn write(
        &self,
        revision: u64,
        write: impl FnOnce() -> Result<(), ConfigError>,
    ) -> Result<(), ConfigError> {
        let _guard = self.lock.lock();
        if self.revision.load(Ordering::Acquire) != revision {
            return Ok(());
        }
        write()
    }
}

/// Owns the core configuration and serializes write-back operations.
pub struct ConfigStore {
    path: Option<PathBuf>,
    config: Mutex<Config>,
    mutation: AsyncMutex<()>,
    save_gate: Arc<SaveGate>,
}

impl ConfigStore {
    /// Creates a store for `config`. `path` is `None` when changes are kept in
    /// memory only, which is useful for tests.
    pub fn new(path: Option<PathBuf>, config: Config) -> Self {
        Self {
            path,
            config: Mutex::new(config),
            mutation: AsyncMutex::new(()),
            save_gate: SaveGate::new(),
        }
    }

    pub fn snapshot(&self) -> Config {
        self.config().clone()
    }

    pub fn replace(&self, config: Config) {
        *self.config() = config;
    }

    #[cfg(test)]
    pub fn update(&self, update: impl FnOnce(&mut Config)) {
        let mut config = self.config();
        update(&mut config);
    }

    /// Holds the write-back lock across a mutation, snapshot update, and file
    /// save so concurrent API calls cannot overwrite one another.
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutation.lock().await
    }

    pub async fn save(&self) -> Result<(), ConfigError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let config = self.snapshot();
        let gate = self.save_gate.clone();
        let revision = gate.next_revision();

        tokio::task::spawn_blocking(move || gate.write(revision, || save(&path, &config)))
            .await
            .map_err(|error| ConfigError::Task(error.to_string()))?
    }

    fn config(&self) -> MutexGuard<'_, Config> {
        self.config.lock()
    }
}

/// Owns the service catalog (`services.yaml`) independently from the core
/// configuration. Service mutations also touch the runtime registry; the API
/// holds this store's lock across both operations.
pub struct ServicesStore {
    path: Option<PathBuf>,
    services: Mutex<Vec<ServiceConfig>>,
    mutation: AsyncMutex<()>,
    save_gate: Arc<SaveGate>,
}

impl ServicesStore {
    pub fn new(path: Option<PathBuf>, services: Vec<ServiceConfig>) -> Self {
        Self {
            path,
            services: Mutex::new(services),
            mutation: AsyncMutex::new(()),
            save_gate: SaveGate::new(),
        }
    }

    pub fn snapshot(&self) -> Vec<ServiceConfig> {
        self.services.lock().clone()
    }

    fn file(&self) -> ServicesFile {
        ServicesFile {
            services: self.snapshot(),
        }
    }

    pub fn replace(&self, services: Vec<ServiceConfig>) {
        *self.services.lock() = services;
    }

    pub fn update(&self, update: impl FnOnce(&mut Vec<ServiceConfig>)) {
        let mut services = self.services.lock();
        update(&mut services);
    }

    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutation.lock().await
    }

    pub async fn save(&self) -> Result<(), ConfigError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let file = self.file();
        let gate = self.save_gate.clone();
        let revision = gate.next_revision();
        tokio::task::spawn_blocking(move || gate.write(revision, || save_yaml(&path, &file)))
            .await
            .map_err(|error| ConfigError::Task(error.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_str;

    #[test]
    fn snapshots_updates_and_replaces_configuration() {
        let store = ConfigStore::new(None, parse_str("httpServer:\n  port: 9000\n").unwrap());

        assert_eq!(store.snapshot().http_server.port, 9000);

        store.update(|config| config.http_server.port = 9001);
        assert_eq!(store.snapshot().http_server.port, 9001);

        store.replace(parse_str("httpServer:\n  port: 9002\n").unwrap());
        assert_eq!(store.snapshot().http_server.port, 9002);
    }

    #[test]
    fn save_gate_skips_superseded_revisions() {
        let gate = SaveGate::new();
        let first = gate.next_revision();
        let second = gate.next_revision();
        let mut writes = 0;
        gate.write(first, || panic!("stale revision must not write"))
            .unwrap();
        gate.write(second, || {
            writes += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(writes, 1);
    }

    #[test]
    fn services_store_updates_snapshots() {
        let store = ServicesStore::new(None, Vec::new());
        assert!(store.snapshot().is_empty());
        store.update(|services| {
            services.push(ServiceConfig {
                alias: Some("ZW".to_string()),
                protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
                transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
                params: Default::default(),
            });
        });
        assert_eq!(store.file().services.len(), 1);
    }
}
