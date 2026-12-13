//! One runtime-installed value with a lazily parsed bundled fallback.

use std::sync::{Arc, OnceLock, RwLock};

/// Holds an externally loaded value and one shared bundled fallback.
pub(crate) struct Installed<T> {
    installed: OnceLock<RwLock<Option<Arc<T>>>>,
    bundled: OnceLock<Arc<T>>,
}

impl<T> Installed<T> {
    pub(crate) const fn new() -> Self {
        Self {
            installed: OnceLock::new(),
            bundled: OnceLock::new(),
        }
    }

    /// Replaces the installed value. The UI calls this once at startup after
    /// reading the external catalog file.
    pub(crate) fn install(&self, value: T) {
        let slot = self.installed.get_or_init(|| RwLock::new(None));
        *slot
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(value));
    }

    /// Returns the installed value, or parses and caches the bundled fallback.
    pub(crate) fn current(&self, bundled: impl FnOnce() -> T) -> Arc<T> {
        let slot = self.installed.get_or_init(|| RwLock::new(None));
        if let Some(value) = slot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return value;
        }
        Arc::clone(self.bundled.get_or_init(|| Arc::new(bundled())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_installed_value_then_the_cached_fallback() {
        let slot = Installed::new();
        assert_eq!(*slot.current(|| "bundled".to_string()), "bundled");
        slot.install("installed".to_string());
        assert_eq!(*slot.current(|| "unused".to_string()), "installed");
    }
}
