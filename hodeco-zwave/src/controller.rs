//! Minimal Z-Wave controller capability profiles used by the gateway bulk
//! planner. These profiles are internal: they are never exposed through the
//! HTTP/WebSocket API and carry no user overrides in 0.8.0.

/// Cached controller capability used to size `SendDataMulti` node chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerProfile {
    /// Serial API receive frame budget in bytes.
    pub frame_budget: usize,
    /// Practical multicast node cap for the controller family.
    pub max_multicast_nodes: usize,
    /// Whether `SendDataMulti` is considered usable for this controller.
    pub multicast_supported: bool,
}

impl Default for ControllerProfile {
    fn default() -> Self {
        Self {
            frame_budget: 128,
            max_multicast_nodes: 32,
            multicast_supported: true,
        }
    }
}

impl ControllerProfile {
    /// Conservative built-in profiles keyed by controller family markers in
    /// the Serial API version string. Unknown strings use the 32-node legacy
    /// fallback.
    pub fn from_version(version: &str) -> Self {
        let lower = version.to_ascii_lowercase();
        if lower.contains("700") || lower.contains("800") || lower.contains("900") {
            Self {
                frame_budget: 180,
                max_multicast_nodes: 232,
                multicast_supported: true,
            }
        } else if lower.contains("500") {
            Self {
                frame_budget: 128,
                max_multicast_nodes: 232,
                multicast_supported: true,
            }
        } else {
            Self::default()
        }
    }

    /// Safe `SendDataMulti` node limit for one unencrypted payload:
    /// `floor(min(232, budget - 9 - data_len) * 0.8)`, capped by the profile.
    pub fn multicast_limit(self, data_len: usize) -> usize {
        if !self.multicast_supported {
            return 0;
        }
        let overhead = 9usize;
        if self.frame_budget <= overhead + data_len {
            return 0;
        }
        let raw = (self.frame_budget - overhead - data_len).min(232);
        let safe = raw * 8 / 10;
        safe.min(self.max_multicast_nodes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_safe_multicast_margins() {
        assert_eq!(ControllerProfile::default().multicast_limit(3), 32);
        assert_eq!(
            ControllerProfile::from_version("Z-Wave 500").multicast_limit(3),
            92
        );
        assert_eq!(
            ControllerProfile::from_version("Z-Wave 800").multicast_limit(3),
            134
        );
        assert_eq!(
            ControllerProfile::from_version("Z-Wave 800").multicast_limit(255),
            0
        );
        assert_eq!(
            ControllerProfile {
                multicast_supported: false,
                ..ControllerProfile::default()
            }
            .multicast_limit(3),
            0
        );
    }
}
