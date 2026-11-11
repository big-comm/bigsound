//! Controls the user adjusted for each listening device, restored when the
//! device is listened on again: the profile chosen and the controls that
//! differ from it. Only the differences are kept, so a device follows
//! updates of its profile in every control the user left alone.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Devices remembered, most recently adjusted first.
pub const LIMIT: usize = 16;

/// Version 1: the limiter release is a control; devices adjusted before
/// keep the release they played with.
const VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Adjustment {
    pub device: String,
    pub profile: String,
    #[serde(default)]
    pub changes: BTreeMap<String, f64>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Adjustments {
    /// Absent in files written before version 1.
    #[serde(default)]
    version: u32,
    #[serde(default)]
    devices: Vec<Adjustment>,
}

impl Default for Adjustments {
    fn default() -> Self {
        Self {
            version: VERSION,
            devices: Vec::new(),
        }
    }
}

impl Adjustments {
    pub fn get(&self, device: &str) -> Option<&Adjustment> {
        self.devices.iter().find(|entry| entry.device == device)
    }

    /// Record `adjustment` as the newest. Returns whether anything changed.
    pub fn remember(&mut self, adjustment: Adjustment) -> bool {
        if self.devices.first() == Some(&adjustment) {
            return false;
        }
        self.devices
            .retain(|entry| entry.device != adjustment.device);
        self.devices.insert(0, adjustment);
        self.devices.truncate(LIMIT);
        true
    }

    /// Parse the saved file, keeping at most [`LIMIT`] entries.
    pub fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut adjustments: Self = serde_json::from_slice(bytes)?;
        adjustments.devices.truncate(LIMIT);
        if adjustments.version < 1 {
            let (name, release) = super::FIXED_RELEASE;
            for entry in &mut adjustments.devices {
                entry.changes.entry(name.to_string()).or_insert(release);
            }
        }
        adjustments.version = VERSION;
        Ok(adjustments)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("plain strings and finite numbers")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adjustment(device: &str, mix: f64) -> Adjustment {
        Adjustment {
            device: device.into(),
            profile: "Headphones".into(),
            changes: [("bigbass:mix".to_string(), mix)].into(),
        }
    }

    #[test]
    fn newest_device_first_and_bounded() {
        let mut adjustments = Adjustments::default();
        for i in 0..20 {
            assert!(adjustments.remember(adjustment(&format!("sink{i}"), 0.1)));
        }
        assert!(adjustments.remember(adjustment("sink5", 0.2)));
        assert!(!adjustments.remember(adjustment("sink5", 0.2)));
        assert_eq!(adjustments.devices.len(), LIMIT);
        assert_eq!(adjustments.devices[0], adjustment("sink5", 0.2));
        assert_eq!(adjustments.devices[1].device, "sink19");
        assert!(adjustments.get("sink0").is_none());
    }

    #[test]
    fn saved_file_keeps_the_bound() {
        let mut adjustments = Adjustments::default();
        for i in 0..40 {
            adjustments
                .devices
                .push(adjustment(&format!("sink{i}"), 0.1));
        }
        let parsed = Adjustments::parse(adjustments.to_json().as_bytes()).unwrap();
        assert_eq!(parsed.devices.len(), LIMIT);
        assert!(Adjustments::parse(b"[1, 2]").is_err());
    }

    #[test]
    fn old_file_keeps_limiter_release() {
        let old = br#"{"devices": [{"device": "sink0", "profile": "Headphones",
            "changes": {"bigbass:mix": 0.1}}]}"#;
        let parsed = Adjustments::parse(old).unwrap();
        let changes = &parsed.get("sink0").unwrap().changes;
        assert_eq!(changes["bigloud:release_ms"], 50.0);
        assert_eq!(changes["bigbass:mix"], 0.1);
        // Written back, it reads as current: no release is added again.
        let mut current = Adjustments::default();
        current.remember(adjustment("sink0", 0.1));
        let parsed = Adjustments::parse(current.to_json().as_bytes()).unwrap();
        assert_eq!(parsed, current);
        assert_eq!(Adjustments::parse(b"{}").unwrap(), Adjustments::default());
    }
}
