//! Settings persistence — load → mutate → save → load cycles and strict
//! rejection of fields outside the current schema.

use big_os_kit::storage::atomic_write;
use biglinux_microphone::config::{
    AppSettings, CompressorConfig, GateConfig, NoiseModel, OutputChannelMode, OutputFilterSettings,
};
use std::fs::read_to_string;
use tempfile::tempdir;

#[test]
fn save_then_load_restores_every_field() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");

    let mut s = AppSettings::default();
    s.noise_reduction.enabled = true;
    s.noise_reduction.strength = 0.42;
    s.noise_reduction.model = biglinux_microphone::config::NoiseModel::Dpdfnet;
    s.noise_reduction.voice_gate = false;
    s.gate = GateConfig {
        enabled: true,
        intensity: 17,
    };
    s.compressor = CompressorConfig {
        enabled: true,
        intensity: 0.55,
    };
    s.output_filter = OutputFilterSettings {
        channel_mode: OutputChannelMode::Stereo,
        ..OutputFilterSettings::default()
    };
    s.window.width = 950;
    s.window.height = 720;
    s.ui.show_advanced = true;

    s.save_to(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["noise_reduction"]["model"], 13);
    assert_eq!(saved["noise_reduction"]["voice_gate"], false);
    assert_eq!(AppSettings::load_from(&path), s);
}

/// Model 12, DFN3-LL, which this build does not know, loads as DFN3, and the
/// rest of the file as it is.
#[test]
fn legacy_dfn3_ll_loads_as_dfn3() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let raw = br#"{
        "noise_reduction": {"enabled": true, "strength": 0.42, "model": 12, "voice_gate": false},
        "gate": {"enabled": true, "intensity": 17},
        "output_filter": {"requested": true, "noise_reduction": {"model": 12}},
        "window": {"width": 950, "height": 720}
    }"#;
    std::fs::write(&path, raw).unwrap();
    let s = AppSettings::load_from_strict(&path).unwrap();
    assert_eq!(s.noise_reduction.model, NoiseModel::Dfn3);
    assert_eq!(s.output_filter.noise_reduction.model, NoiseModel::Dfn3);
    assert!(s.noise_reduction.enabled && !s.noise_reduction.voice_gate);
    assert_eq!(s.noise_reduction.strength, 0.42);
    assert_eq!(
        s.gate,
        GateConfig {
            enabled: true,
            intensity: 17
        }
    );
    assert_eq!((s.window.width, s.window.height), (950, 720));
    assert_eq!(std::fs::read(&path).unwrap(), raw);
}

#[test]
fn unknown_output_filter_field_rejects_the_document_without_rewriting_it() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let raw = r#"{
        "output_filter": {
            "enabled": true,
            "unrecognized_setting": ["Firefox", "Zoom"]
        }
    }"#;
    atomic_write(&path, raw.as_bytes()).unwrap();

    let s = AppSettings::load_from(&path);
    assert_eq!(s, AppSettings::default());
    assert_eq!(read_to_string(&path).unwrap(), raw);
}

#[test]
fn malformed_file_falls_back_to_defaults() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    atomic_write(&path, b"{ this is not json").unwrap();

    let s = AppSettings::load_from(&path);
    assert_eq!(s, AppSettings::default());
}

#[test]
fn missing_file_falls_back_to_defaults() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("absent.json");
    let s = AppSettings::load_from(&path);
    assert_eq!(s, AppSettings::default());
}

#[test]
fn save_does_not_leave_temp_artefact() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");

    AppSettings::default().save_to(&path).unwrap();
    assert!(path.exists());
    assert!(!path.with_extension("tmp").exists());
}

#[test]
fn saved_settings_are_private_and_replace_a_symlink_without_touching_its_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let victim = dir.path().join("unrelated");
    std::fs::write(&victim, b"unchanged").unwrap();
    let path = dir.path().join("settings.json");
    symlink(&victim, &path).unwrap();
    AppSettings::default().save_to(&path).unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"unchanged");
    assert!(!std::fs::symlink_metadata(&path).unwrap().is_symlink());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn legacy_disabled_echo_remains_explicitly_off_without_rewriting_the_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = br#"{"echo_cancel":{"enabled":false}}"#;
    std::fs::write(&path, original).unwrap();
    let settings = AppSettings::load_from(&path);
    assert_eq!(
        settings.echo_cancel.mode,
        biglinux_microphone::config::EchoMode::Never
    );
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

/// Fields older releases wrote, the per-program list and the switch
/// BigSound turned the sink on with, load without the rest of the section.
#[test]
fn legacy_output_fields_keep_valid_output_settings() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let bytes = br#"{"output_filter":{"requested":true,"routed_apps":["Fixture"],"channel_mode":"stereo"}}"#;
    std::fs::write(&path, bytes).unwrap();
    let settings = AppSettings::load_from_strict(&path).unwrap();
    assert_eq!(
        settings.output_filter.channel_mode,
        OutputChannelMode::Stereo
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// The system-wide filter became a per-program choice: somebody who had it on
/// finds it off, with a note the window shows until they dismiss it, and the
/// retired switch leaves the file at the next save.
#[test]
fn retired_global_output_filter_leaves_a_note() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        br#"{"output_filter":{"enabled":true,"channel_mode":"mono"}}"#,
    )
    .unwrap();
    let mut settings = AppSettings::load_from_strict(&path).unwrap();
    assert!(settings.ui.output_filter_notice);
    assert_eq!(settings.output_filter.channel_mode, OutputChannelMode::Mono);

    settings.ui.output_filter_notice = false;
    settings.save_to(&path).unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(written["output_filter"].get("enabled").is_none());
    assert!(
        !AppSettings::load_from_strict(&path)
            .unwrap()
            .ui
            .output_filter_notice
    );

    std::fs::write(&path, br#"{"output_filter":{"enabled":false}}"#).unwrap();
    assert!(
        !AppSettings::load_from_strict(&path)
            .unwrap()
            .ui
            .output_filter_notice
    );
}
