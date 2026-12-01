//! Persistent application settings.
//!
//! Model split by concern; `AppSettings` aggregates every section and
//! provides the JSON load/save entry points. The on-disk file lives at
//! `~/.config/biglinux-microphone/settings.json` and is replaced atomically,
//! owner-only, through [`big_os_kit::storage::atomic_write_private`], so a
//! crashed save cannot leave a truncated file. It is program state, not
//! flushed to disk: a crash may lose the last change.
//!
//! BigLinux-only target: always-latest PipeWire + WirePlumber 0.5+. Settings
//! use the current schema; malformed or unsupported files fall back to
//! defaults.

mod audio;
pub mod dynamics;
mod echo_cancel;
mod equalizer;
mod gain_safety;
pub use gain_safety::GainSafety;
mod microphone_chain;
pub use microphone_chain::{MicrophoneChain, shared_view};
pub mod noise_model;
mod output_filter;
mod paths;
mod processing;
mod profiles;
pub mod storage;
mod ui;

use big_os_kit::storage::atomic_write_private;
use std::io;
use std::path::Path;

use log::{debug, error};
use serde::{Deserialize, Serialize};
use std::fs::read_to_string;

pub use audio::{
    CALIBRATION_TARGET_DBFS, DeviceCalibration, GateConfig, HpfConfig, MicCalibrationConfig,
    NoiseModel, NoiseReductionConfig, SILENCE_ANCHOR_HZ, SILENCE_ANCHOR_PORTS,
    SILENCE_ANCHOR_SENTINEL, SILENCE_ANCHORS, SILENCE_DEPTH_DEFAULT, SILENCE_DEPTH_MAX,
    StereoConfig, StereoMode, VOICE_GATE_DEPTH_MAX, VOICE_LEVEL_MARGIN_DB, VOICE_SENSITIVITY_MAX,
    VOICE_TILT_MARGIN_DB, VoiceEvidence, VoiceProfile,
};
pub use echo_cancel::{EchoCancelConfig, EchoMode};
pub use equalizer::{
    EQ_BAND_COUNT, EQ_BAND_MAX, EQ_BAND_MIN, EqualizerConfig, eq_preset_bands, eq_preset_ids,
};
pub use output_filter::{OutputChannelMode, OutputFilterSettings};
pub use paths::{
    APP_ID, EQ_BANDS_HZ, GETTEXT_PACKAGE, app_id, app_version, config_dir, gettext_package,
    settings_file,
};
pub use processing::{CompressorConfig, DeEsserConfig};
pub use profiles::{Profile, ProfileAudio, ProfilesConfig};
pub use ui::UiConfig;

/// Full settings snapshot, serialized to `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub gain_safety: GainSafety,
    /// Temporary master bypass; individual effect preferences are retained.
    pub mic_bypass: bool,
    pub noise_reduction: NoiseReductionConfig,
    /// The graph's volume gate, which only the Voice filter's rendering sets
    /// (see [`crate::pipeline::voice_filter`]): never saved nor read, so the
    /// microphone's stays open.
    #[serde(skip)]
    pub gate: GateConfig,
    pub compressor: CompressorConfig,
    pub deesser: DeEsserConfig,
    /// The graph's high-pass, as [`Self::gate`]: the microphone's stays off.
    #[serde(skip)]
    pub hpf: HpfConfig,
    pub stereo: StereoConfig,
    pub equalizer: EqualizerConfig,
    pub ui: UiConfig,
    pub output_filter: OutputFilterSettings,
    pub echo_cancel: EchoCancelConfig,
    /// What each microphone's calibration pass settled on. Empty until somebody
    /// runs one; nothing here changes by itself.
    pub mic_calibration: MicCalibrationConfig,
    /// Saved scenarios: a whole set of preferences under a name.
    pub profiles: ProfilesConfig,
}

impl AppSettings {
    /// Every microphone filter's switch, which `status` reads back as
    /// [`crate::pipeline::mic_chain_wanted`]: on with none to run turns the
    /// noise filter on.
    pub fn set_microphone_enabled(&mut self, enabled: bool) {
        self.mic_bypass = !enabled;
        if enabled && !crate::pipeline::mic_chain_wanted(self) {
            self.noise_reduction.enabled = true;
        }
    }

    /// Materialize effective flags without destroying the saved choices.
    #[must_use]
    pub fn runtime_settings(&self) -> Self {
        let mut effective = self.clone();
        if self.mic_bypass {
            crate::pipeline::cascade_mic_off(&mut effective);
        }
        // The playback chain carries notifications and music as well as voices; a
        // gate that mutes everything but speech does not belong there.
        effective.output_filter.noise_reduction.voice_gate = false;
        effective.output_filter.noise_reduction.dpdfnet_voice_gate = false;
        effective
    }

    /// Strict transaction read: migration, validation and normalization use
    /// one byte snapshot. Malformed files are never converted to defaults.
    pub fn load_strict() -> io::Result<Self> {
        Self::load_from_strict(&settings_file())
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "kept: the settings file only this program writes"
    )]
    pub fn load_from_strict(path: &Path) -> io::Result<Self> {
        let content = match read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{}: {error}", path.display()),
                ));
            }
        };
        // BigSound's window words a file refused this way as damaged.
        let damaged = |error: &dyn std::fmt::Display| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} cannot be read ({error}), so nothing was changed: fix the file or move it away",
                    path.display()
                ),
            )
        };
        let mut value: serde_json::Value =
            serde_json::from_str(&content).map_err(|error| damaged(&error))?;
        if !value.is_object() {
            return Err(damaged(&"settings must be a JSON object"));
        }
        // Older standalone settings only had the switch. An explicit off
        // remains off when the automatic mode is introduced.
        if let Some(echo) = value
            .get_mut("echo_cancel")
            .and_then(serde_json::Value::as_object_mut)
            && !echo.contains_key("mode")
            && echo.get("enabled") == Some(&serde_json::Value::Bool(false))
        {
            echo.insert("mode".into(), "off".into());
        }
        // `enabled` was the system-wide filter, which became a per-program
        // choice in BigSound. Somebody who had it on hears unfiltered sound
        // now, so the window tells them once where the choice went.
        let mut retired_global_filter = false;
        if let Some(output) = value
            .get_mut("output_filter")
            .and_then(serde_json::Value::as_object_mut)
        {
            output.remove("routed_apps");
            // BigSound's own switch of the sink, before WirePlumber decided it.
            output.remove("requested");
            retired_global_filter = output.remove("enabled") == Some(serde_json::Value::Bool(true));
        }
        let mut settings: Self = serde_json::from_value(value).map_err(|error| damaged(&error))?;
        settings.ui.output_filter_notice |= retired_global_filter;
        // Only my voice is a microphone's alone.
        settings.output_filter.noise_reduction.only_my_voice = false;
        settings.equalizer.normalize();
        settings.output_filter.equalizer.normalize();
        Ok(settings)
    }

    #[must_use]
    pub fn load() -> Self {
        Self::load_from(&settings_file())
    }

    /// Read-only compatibility entry point. Writers use load_strict instead.
    pub fn load_from(path: &Path) -> Self {
        Self::load_from_strict(path).unwrap_or_else(|error| {
            error!("settings: {error}");
            Self::default()
        })
    }

    /// Persist atomically through the shared storage boundary so a crash
    /// mid-write cannot produce a truncated file.
    pub fn save(&self) -> io::Result<()> {
        let path = settings_file();
        self.save_to(&path)
    }

    /// Writing identical content is skipped: the window and the applet watch
    /// this file, and an unchanged rewrite would wake them for nothing.
    #[expect(
        clippy::disallowed_methods,
        reason = "kept: the settings file only this program writes"
    )]
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = storage::serialized_preserving_unknown(self, path)?;
        if !path.is_symlink() && std::fs::read(path).is_ok_and(|existing| existing == json) {
            return Ok(());
        }
        atomic_write_private(path, &json)?;
        debug!("settings: saved to {}", path.display());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// The settings are the owner's alone, as they name the microphones.
    #[test]
    fn saved_settings_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        AppSettings::default().save_to(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// A save replaces a settings link with a file of its own even when the
    /// file it points at holds the same settings, and leaves that file alone.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test reads only files it made"
    )]
    fn save_replaces_a_settings_link() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let elsewhere = dir.path().join("elsewhere.json");
        AppSettings::default().save_to(&elsewhere).unwrap();
        let before = std::fs::read(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        AppSettings::default().save_to(&path).unwrap();
        assert!(!path.is_symlink());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(&elsewhere).unwrap(), before);
    }

    /// What a save killed before its rename left goes with the next save; a
    /// live writer's stays. 4194304 is past the largest pid Linux hands out,
    /// and the writer leaves a temporary untouched for a minute alone.
    #[test]
    fn save_removes_stale_temporaries() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let beside = |pid: u32| dir.path().join(format!(".settings.json.tmp.{pid}.0"));
        let (dead, live) = (beside(4_194_304), beside(std::process::id()));
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        for temporary in [&dead, &live] {
            let file = std::fs::File::create(temporary).unwrap();
            file.set_modified(long_ago).unwrap();
        }
        AppSettings::default().save_to(&path).unwrap();
        assert_eq!((dead.exists(), live.exists()), (false, true));
    }

    #[test]
    fn missing_file_returns_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nonexistent.json");
        let s = AppSettings::load_from(&path);
        assert_eq!(s, AppSettings::default());
    }

    #[test]
    fn removed_model_loads_default_keeps_rest() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        atomic_write_private(
            &path,
            br#"{"quality":"best","noise_reduction":{"model":4,"strength":0.5}}"#,
        )
        .unwrap();
        let settings = AppSettings::load_from_strict(&path).unwrap();
        assert_eq!(settings.noise_reduction.model, NoiseModel::default());
        assert!((settings.noise_reduction.strength - 0.5).abs() < f32::EPSILON);
    }

    /// Only my voice is kept for the microphone and one microphone's own
    /// chain, and a Voice filter that names it loads without it.
    #[test]
    fn only_my_voice_saved_for_microphones_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        atomic_write_private(
            &path,
            br#"{"noise_reduction":{"only_my_voice":true},
                "output_filter":{"noise_reduction":{"only_my_voice":true}}}"#,
        )
        .unwrap();
        let settings = AppSettings::load_from_strict(&path).unwrap();
        assert!(settings.noise_reduction.only_my_voice);
        assert!(!settings.output_filter.noise_reduction.only_my_voice);
        settings.save_to(&path).unwrap();
        assert_eq!(AppSettings::load_from_strict(&path).unwrap(), settings);

        let chain = MicrophoneChain::of(&settings);
        let kept = chain.to_chain();
        assert_eq!(kept["noise_reduction"]["only_my_voice"], true);
        assert_eq!(MicrophoneChain::parse(&kept).unwrap(), chain);
        assert!(chain.view(true).only_my_voice);
    }

    /// Each way a file fails to parse is refused naming it, in the words
    /// BigSound's window reads as a damaged file (core's state_files.rs).
    #[test]
    fn damaged_file_refused_by_name() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for damaged in [
            &b"{\"mic\":"[..],
            b"[]",
            br#"{"compressor":{"enabled":"yes"}}"#,
        ] {
            atomic_write_private(&path, damaged).unwrap();
            let error = AppSettings::load_from_strict(&path)
                .unwrap_err()
                .to_string();
            let named = format!("{} cannot be read (", path.display());
            assert!(error.starts_with(&named), "{error}");
            assert!(
                error.ends_with("so nothing was changed: fix the file or move it away"),
                "{error}"
            );
        }
    }

    #[test]
    fn malformed_json_returns_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("bad.json");
        atomic_write_private(&path, b"{ not json").unwrap();
        let s = AppSettings::load_from(&path);
        assert_eq!(s, AppSettings::default());
    }

    #[test]
    fn save_is_atomic_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let original = AppSettings {
            compressor: CompressorConfig {
                enabled: true,
                intensity: 0.25,
            },
            noise_reduction: NoiseReductionConfig {
                strength: 0.8,
                ..NoiseReductionConfig::default()
            },
            ..AppSettings::default()
        };
        original.save_to(&path).unwrap();

        let reloaded = AppSettings::load_from(&path);
        assert_eq!(reloaded, original);
    }

    /// A file saved while the microphone had a high-pass and a volume gate,
    /// in its settings and in a scenario, reads as the same file without
    /// them, and its graph leaves both open.
    #[test]
    fn retired_filters_load_and_drop() {
        let dir = tempdir().unwrap();
        let retired = r#""gate": {"enabled": true, "intensity": 40},
            "hpf": {"enabled": true, "frequency": 120.0},"#;
        let file = |sections: &str| {
            format!(
                r#"{{{sections} "compressor": {{"enabled": true, "intensity": 0.5}},
                "profiles": {{"active": "live", "profiles": {{"live": {{
                    "label": "Live", "audio": {{{sections} "mic_bypass": false}}}}}}}}}}"#
            )
        };
        let load = |name: &str, text: String| {
            let path = dir.path().join(name);
            atomic_write_private(&path, text.as_bytes()).unwrap();
            AppSettings::load_from_strict(&path).unwrap()
        };
        let saved = load("saved.json", file(retired));
        assert_eq!(saved, load("without.json", file("")));
        assert!(saved.compressor.enabled);
        assert!(saved.profiles.profiles.contains_key("live"));
        let params = crate::pipeline::capture::params(&saved);
        assert_eq!(params["hpf:Freq"], 5.0);
        assert_eq!(params["gate:Open Threshold"], 0.0);
    }

    #[test]
    fn partial_json_merges_with_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("partial.json");
        atomic_write_private(&path, br#"{"compressor":{"enabled":true}}"#).unwrap();

        let s = AppSettings::load_from(&path);
        assert!(s.compressor.enabled);
        assert_eq!(s.noise_reduction, NoiseReductionConfig::default());
        assert_eq!(s.stereo, StereoConfig::default());
    }

    #[test]
    fn load_sanitizes_persisted_values() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        atomic_write_private(
            &path,
            br#"{
                "equalizer": {"bands": [100, -100, 0, 0, 0, 0, 0, 0, 0, 0]},
                "output_filter": {"equalizer": {"bands": [1, 2, 3]}}
            }"#,
        )
        .unwrap();

        let s = AppSettings::load_from(&path);
        assert_eq!(s.equalizer.bands[0], EQ_BAND_MAX);
        assert_eq!(s.equalizer.bands[1], EQ_BAND_MIN);
        assert_eq!(
            s.output_filter.equalizer.bands,
            EqualizerConfig::default().bands
        );
    }
}
