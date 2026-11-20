//! Per listening device: whether the person chose its profile or it plays
//! what Automático picks, that profile, and the controls and head model the
//! person changed on it. Only the differences are kept, so a device follows updates of its
//! profile in every control the person left alone. Per output: whether the
//! person said it is a headphone or something they record or stream with,
//! or dismissed the question.

// allow-noisy-log: a correction the file holds out of range is said on stderr.

use crate::correction::Corrections;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Devices remembered, most recently adjusted first.
pub const LIMIT: usize = 16;

/// Outputs remembered, most recently answered first.
const OUTPUTS_LIMIT: usize = 32;

/// Version 1: the limiter release is a control; devices adjusted before
/// keep the release they played with.
/// Version 2: entries record whether the profile was chosen; outputs record
/// whether they are headphones.
/// Version 3: the speakers' angle is a control of its own; an entry that
/// changed the HRTF voicing holds the angle that voicing played at.
pub(crate) const VERSION: u32 = 3;

/// What one device plays and what the person changed on it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Adjustment {
    /// The device's key, its `node.name`, `::` and its active Route.
    pub device: String,
    /// The profile it plays: the one chosen, or Automático's pick.
    pub profile: String,
    /// The controls that differ from `profile`, by name.
    #[serde(default)]
    pub changes: BTreeMap<String, f64>,
    /// The head model the person chose, when it is not the profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_model: Option<crate::head_model::HeadModel>,
    /// The person chose `profile`; `false` when Automático picked it. `None`
    /// in entries written before version 2: chosen when `profile` is not
    /// what Automático picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<bool>,
    /// What corrects the device's headphones, whatever profile it plays.
    #[serde(default, skip_serializing_if = "Corrections::is_empty")]
    pub corrections: Corrections,
}

/// An output's `node.name` as what was said of it is kept: 1 to 256
/// bytes without control characters.
pub fn valid_output_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

/// What the person said about an output, by `node.name`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// The output's `node.name`.
    pub name: String,
    /// Automático takes it for a headphone.
    #[serde(default)]
    pub headphone: bool,
    /// The person records or streams with it: Automático plays Som original
    /// on it. Absent in files that predate the question: false.
    #[serde(default)]
    pub recording: bool,
    /// The question about its kind ("Does it look like headphones?" on a
    /// Bluetooth output, "Do you record or stream with it?" on a USB one)
    /// is not asked again.
    #[serde(default)]
    pub dismissed: bool,
}

/// Most outputs played on at once.
pub const TOGETHER_LIMIT: usize = 8;

/// The person's fine-tune of the outputs played on at once, in ms.
pub const SYNC_MS: std::ops::RangeInclusive<i32> = -200..=200;

/// The outputs the sound plays on at once (see [`crate::metadata::MULTI_OUTPUT`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MultiOutput {
    /// `node.name`s, 2 to [`TOGETHER_LIMIT`]; empty plays on the output in
    /// use alone.
    #[serde(default)]
    pub outputs: Vec<String>,
    /// How much later than the output in use the others play, within
    /// [`SYNC_MS`]; negative plays them earlier. Kept while empty.
    #[serde(default)]
    pub sync_ms: i32,
}

impl MultiOutput {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The contents of `device-controls.json`: the devices and outputs
/// remembered, most recent first, at most [`LIMIT`] devices, and the
/// outputs played on at once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Adjustments {
    /// Absent in files written before version 1.
    #[serde(default)]
    version: u32,
    #[serde(default)]
    devices: Vec<Adjustment>,
    #[serde(default)]
    outputs: Vec<Output>,
    /// Absent in files of builds without it, which drop it when they write.
    #[serde(default, skip_serializing_if = "MultiOutput::is_default")]
    pub multi_output: MultiOutput,
}

impl Default for Adjustments {
    fn default() -> Self {
        Self {
            version: VERSION,
            devices: Vec::new(),
            outputs: Vec::new(),
            multi_output: MultiOutput::default(),
        }
    }
}

impl Adjustments {
    /// What is remembered of device `device`, by its key.
    pub fn get(&self, device: &str) -> Option<&Adjustment> {
        self.devices.iter().find(|entry| entry.device == device)
    }

    /// Record `adjustment` as the newest, with the corrections the device
    /// holds (see [`Adjustments::correct`]). Returns whether anything
    /// changed.
    pub fn remember(&mut self, mut adjustment: Adjustment) -> bool {
        if let Some(entry) = self.get(&adjustment.device) {
            adjustment.corrections = entry.corrections.clone();
        }
        if self.devices.first() == Some(&adjustment) {
            return false;
        }
        self.devices
            .retain(|entry| entry.device != adjustment.device);
        self.devices.insert(0, adjustment);
        self.devices.truncate(LIMIT);
        true
    }

    /// Set the corrections of device `device`, which is remembered. Returns
    /// whether anything changed; `false` for a device not remembered.
    pub fn correct(&mut self, device: &str, corrections: Corrections) -> bool {
        let Some(entry) = self.devices.iter_mut().find(|entry| entry.device == device) else {
            return false;
        };
        if entry.corrections == corrections {
            return false;
        }
        entry.corrections = corrections;
        true
    }

    /// Replace each head model with what `stored` makes of it.
    pub(crate) fn map_head_models(
        &mut self,
        stored: impl Fn(crate::head_model::HeadModel) -> crate::head_model::HeadModel,
    ) {
        for entry in &mut self.devices {
            entry.head_model = entry.head_model.take().map(&stored);
        }
    }

    /// Point the devices that play profile `old` to `new`. Returns whether
    /// any did.
    pub fn rename_profile(&mut self, old: &str, new: &str) -> bool {
        let mut renamed = false;
        for entry in &mut self.devices {
            if entry.profile == old {
                entry.profile = new.to_string();
                renamed = true;
            }
        }
        renamed
    }

    /// What the person said about output `name`; nothing, until they answer.
    pub fn output(&self, name: &str) -> Output {
        self.outputs
            .iter()
            .find(|output| output.name == name)
            .cloned()
            .unwrap_or_else(|| Output {
                name: name.to_string(),
                ..Output::default()
            })
    }

    /// The devices remembered, most recently adjusted first.
    pub fn devices(&self) -> &[Adjustment] {
        &self.devices
    }

    /// The outputs the person said something of, most recently first.
    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    /// Record `output` as the newest answer. Returns whether anything changed.
    pub fn set_output(&mut self, output: Output) -> bool {
        if self.output(&output.name) == output {
            return false;
        }
        self.outputs.retain(|entry| entry.name != output.name);
        if output.headphone || output.recording || output.dismissed {
            self.outputs.insert(0, output);
            self.outputs.truncate(OUTPUTS_LIMIT);
        }
        true
    }

    /// Parse the saved file, keeping at most [`LIMIT`] devices and
    /// 32 outputs, and bring it to the current version.
    ///
    /// # Errors
    ///
    /// When the bytes are not the file's JSON.
    pub fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut adjustments: Self = serde_json::from_slice(bytes)?;
        adjustments.devices.truncate(LIMIT);
        adjustments.outputs.truncate(OUTPUTS_LIMIT);
        let together = &mut adjustments.multi_output;
        let mut kept = Vec::new();
        for name in std::mem::take(&mut together.outputs) {
            if valid_output_name(&name) && !kept.contains(&name) && kept.len() < TOGETHER_LIMIT {
                kept.push(name);
            }
        }
        together.outputs = if kept.len() >= 2 { kept } else { Vec::new() };
        together.sync_ms = together.sync_ms.clamp(*SYNC_MS.start(), *SYNC_MS.end());
        for entry in &mut adjustments.devices {
            let read = std::mem::take(&mut entry.corrections);
            entry.corrections = read.clone().valid_only();
            if entry.corrections != read {
                eprintln!(
                    "bigsound: device-controls.json: a correction of '{}' is out of range; \
                     it is not played",
                    crate::state::printable(&entry.device)
                );
            }
        }
        if adjustments.version < 1 {
            let (name, release) = crate::controls::FIXED_RELEASE;
            for entry in &mut adjustments.devices {
                entry.changes.entry(name.to_string()).or_insert(release);
            }
        }
        if adjustments.version < 3 {
            use crate::controls::{AZIMUTH, HRTF_MODE};
            for entry in &mut adjustments.devices {
                let azimuth = entry
                    .changes
                    .get(HRTF_MODE)
                    .and_then(|&mode| crate::profiles::legacy_azimuth(mode));
                if let Some(azimuth) = azimuth {
                    entry.changes.entry(AZIMUTH.to_string()).or_insert(azimuth);
                }
            }
        }
        adjustments.version = VERSION;
        Ok(adjustments)
    }

    /// The text of the file, which [`Adjustments::parse`] reads.
    ///
    /// # Panics
    ///
    /// Never: it holds plain strings and finite numbers.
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
            head_model: None,
            chosen: Some(false),
            corrections: Corrections::default(),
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
            adjustments.outputs.push(Output {
                name: format!("sink{i}"),
                headphone: true,
                ..Output::default()
            });
        }
        let parsed = Adjustments::parse(adjustments.to_json().as_bytes()).unwrap();
        assert_eq!(parsed.devices.len(), LIMIT);
        assert_eq!(parsed.outputs.len(), OUTPUTS_LIMIT);
        assert!(Adjustments::parse(b"[1, 2]").is_err());
    }

    #[test]
    fn old_file_keeps_limiter_release() {
        let old = br#"{"devices": [{"device": "sink0", "profile": "Headphones",
            "changes": {"bigbass:mix": 0.1}}]}"#;
        let parsed = Adjustments::parse(old).unwrap();
        let entry = parsed.get("sink0").unwrap();
        assert_eq!(entry.changes["bigloud:release_ms"], 50.0);
        assert_eq!(entry.changes["bigbass:mix"], 0.1);
        // Written back, it reads as current: no release is added again.
        let mut current = Adjustments::default();
        current.remember(adjustment("sink0", 0.1));
        let parsed = Adjustments::parse(current.to_json().as_bytes()).unwrap();
        assert_eq!(parsed, current);
        assert_eq!(Adjustments::parse(b"{}").unwrap(), Adjustments::default());
    }

    #[test]
    fn version_one_records_no_choice() {
        let old = br#"{"version": 1, "devices": [{"device": "sink0",
            "profile": "Gaming", "changes": {}}]}"#;
        let parsed = Adjustments::parse(old).unwrap();
        assert_eq!(parsed.get("sink0").unwrap().chosen, None);
        assert!(parsed.get("sink0").unwrap().changes.is_empty());
        let written = parsed.to_json();
        assert!(written.contains("\"version\": 3") && !written.contains("chosen"));
    }

    /// A device whose voicing the person changed before the angle was a
    /// control keeps the angle that voicing played at: Natural 30°,
    /// Intensa 47°.
    #[test]
    fn version_two_voicing_keeps_its_angle() {
        let old = br#"{"version": 2, "devices": [
            {"device": "a", "profile": "Headphones", "changes": {"bighrtf:mode": 1.0}},
            {"device": "b", "profile": "Mine", "changes": {"bighrtf:mode": 2.0}},
            {"device": "c", "profile": "Headphones", "changes": {"bighrtf:mode": 0.0}},
            {"device": "d", "profile": "Headphones", "changes": {"bigbass:mix": 0.1}}]}"#;
        let parsed = Adjustments::parse(old).unwrap();
        let azimuth = |device| {
            let entry = parsed.get(device).unwrap();
            entry.changes.get("bighrtf:azimuth").copied()
        };
        assert_eq!(
            ["a", "b", "c", "d"].map(azimuth),
            [Some(30.0), Some(47.0), None, None]
        );
        let again = Adjustments::parse(parsed.to_json().as_bytes()).unwrap();
        assert_eq!(again, parsed);
    }

    #[test]
    fn output_answer_persists_until_cleared() {
        let mut adjustments = Adjustments::default();
        let headphone = Output {
            name: "bluez_output.AA.1".into(),
            headphone: true,
            ..Output::default()
        };
        let recording = Output {
            name: "alsa_output.usb-Interface-00.analog-stereo".into(),
            recording: true,
            ..Output::default()
        };
        for answer in [&headphone, &recording] {
            assert!(adjustments.set_output(answer.clone()));
            assert!(!adjustments.set_output(answer.clone()));
        }
        let parsed = Adjustments::parse(adjustments.to_json().as_bytes()).unwrap();
        assert_eq!(parsed.output(&headphone.name), headphone);
        assert_eq!(parsed.output(&recording.name), recording);
        assert!(!parsed.output("bluez_output.BB.1").headphone);
        assert!(adjustments.set_output(Output {
            headphone: false,
            ..headphone
        }));
        assert!(adjustments.set_output(Output {
            recording: false,
            ..recording
        }));
        assert!(adjustments.outputs.is_empty());
    }

    /// A file written before the recording question reads every output as
    /// not recording, keeping what else it said.
    #[test]
    fn output_without_recording_reads_false() {
        let old = br#"{"version": 3, "outputs": [
            {"name": "bluez_output.AA.1", "headphone": true, "dismissed": false},
            {"name": "alsa_output.usb-Mic-00.analog-stereo", "headphone": false, "dismissed": true}]}"#;
        let parsed = Adjustments::parse(old).unwrap();
        let said = |name| {
            let output = parsed.output(name);
            (output.headphone, output.recording, output.dismissed)
        };
        assert_eq!(said("bluez_output.AA.1"), (true, false, false));
        assert_eq!(
            said("alsa_output.usb-Mic-00.analog-stereo"),
            (false, false, true)
        );
    }

    fn corrected() -> crate::correction::Corrections {
        use crate::correction::{Filter, FilterKind, Headphone};
        crate::correction::Corrections {
            headphone: Some(Headphone {
                name: "HD 600".into(),
                preamp_db: -6.2,
                filters: vec![Filter {
                    kind: FilterKind::LowShelf,
                    freq_hz: 105.0,
                    q: 0.7,
                    gain_db: 5.5,
                }],
                off: false,
            }),
            hearing: None,
        }
    }

    /// A correction stays with its device when the person changes what the
    /// device plays, and reads back from the file.
    #[test]
    fn correction_survives_other_changes() {
        let mut adjustments = Adjustments::default();
        assert!(!adjustments.correct("sink0", corrected()));
        adjustments.remember(adjustment("sink0", 0.1));
        assert!(adjustments.correct("sink0", corrected()));
        assert!(!adjustments.correct("sink0", corrected()));
        adjustments.remember(adjustment("sink0", 0.2));
        assert_eq!(adjustments.get("sink0").unwrap().corrections, corrected());
        let parsed = Adjustments::parse(adjustments.to_json().as_bytes()).unwrap();
        assert_eq!(parsed, adjustments);
        assert!(adjustments.correct("sink0", Default::default()));
        assert!(!adjustments.to_json().contains("corrections"));
    }

    /// A correction the file holds out of the label's range is not played;
    /// the rest of the device's entry is.
    #[test]
    fn out_of_range_correction_is_dropped() {
        let mut adjustments = Adjustments::default();
        adjustments.remember(adjustment("sink0", 0.1));
        adjustments.correct("sink0", corrected());
        let json = adjustments.to_json().replace("5.5", "55.0");
        let parsed = Adjustments::parse(json.as_bytes()).unwrap();
        let entry = parsed.get("sink0").unwrap();
        assert!(entry.corrections.is_empty());
        assert_eq!(entry.changes["bigbass:mix"], 0.1);
    }

    /// What a file holds of the outputs played on at once, as read.
    #[test]
    fn multi_output_read_within_bounds() {
        let sinks = |count: usize| (0..count).map(|i| format!("sink{i}")).collect::<Vec<_>>();
        let named = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        let cases = [
            ("{}".to_owned(), vec![], 0),
            (
                r#"{"multi_output": {"outputs": ["a", "b"], "sync_ms": 30}}"#.to_owned(),
                named(&["a", "b"]),
                30,
            ),
            (
                r#"{"multi_output": {"outputs": ["a", "a"], "sync_ms": -30}}"#.to_owned(),
                vec![],
                -30,
            ),
            (
                r#"{"multi_output": {"outputs": ["a", "", "b\u0001"]}}"#.to_owned(),
                vec![],
                0,
            ),
            (
                r#"{"multi_output": {"outputs": ["a", "b"], "sync_ms": 900}}"#.to_owned(),
                named(&["a", "b"]),
                200,
            ),
            (
                r#"{"multi_output": {"outputs": ["a", "b"], "sync_ms": -900}}"#.to_owned(),
                named(&["a", "b"]),
                -200,
            ),
            (
                serde_json::json!({"multi_output": {"outputs": sinks(10)}}).to_string(),
                sinks(TOGETHER_LIMIT),
                0,
            ),
        ];
        for (json, outputs, sync_ms) in cases {
            let parsed = Adjustments::parse(json.as_bytes()).unwrap();
            assert_eq!(parsed.multi_output.outputs, outputs, "{json}");
            assert_eq!(parsed.multi_output.sync_ms, sync_ms, "{json}");
            let again = Adjustments::parse(parsed.to_json().as_bytes()).unwrap();
            assert_eq!(again, parsed, "{json}");
        }
        assert!(!Adjustments::default().to_json().contains("multi_output"));
    }

    #[test]
    fn renamed_profile_keeps_its_devices() {
        let mut adjustments = Adjustments::default();
        adjustments.remember(adjustment("sink0", 0.1));
        assert!(adjustments.rename_profile("Headphones", "Mine"));
        assert!(!adjustments.rename_profile("Headphones", "Mine"));
        assert_eq!(adjustments.get("sink0").unwrap().profile, "Mine");
    }
}
