//! End-to-end exercise of [`pipeline::apply_to_dir`].
//!
//! The unit tests inside `pipeline::tests` already cover individual
//! invariants (file presence, atomic writes, idempotency). This file
//! drives realistic scenarios: enabling a section, flipping it back
//! off, swapping models, switching the master toggle, and verifying
//! the on-disk output stays consistent across runs.

use std::path::PathBuf;

use biglinux_microphone::config::{
    AppSettings, CompressorConfig, EqualizerConfig, GateConfig, HpfConfig, NoiseReductionConfig,
    OutputFilterSettings, StereoConfig,
};
use biglinux_microphone::pipeline::{OUTPUT_CONF_FILE, apply_to_dir, mic_chain_wanted};
use std::fs::read_to_string;
use tempfile::tempdir;

fn args_dir(t: &tempfile::TempDir) -> PathBuf {
    t.path().join("bigmic-args")
}

fn fully_off() -> AppSettings {
    AppSettings {
        noise_reduction: NoiseReductionConfig {
            enabled: false,
            ..NoiseReductionConfig::default()
        },
        gate: GateConfig {
            enabled: false,
            ..GateConfig::default()
        },
        hpf: HpfConfig {
            enabled: false,
            ..HpfConfig::default()
        },
        stereo: StereoConfig {
            enabled: false,
            ..StereoConfig::default()
        },
        equalizer: EqualizerConfig {
            enabled: false,
            ..EqualizerConfig::default()
        },
        compressor: CompressorConfig {
            enabled: false,
            ..CompressorConfig::default()
        },
        output_filter: OutputFilterSettings::default(),
        ..AppSettings::default()
    }
}

/// The microphone's filters run in its own converter: no loader arguments
/// are written for them, whatever the settings ask.
#[test]
fn noise_reduction_writes_no_loader_chain() {
    let dir = tempdir().unwrap();
    let args = args_dir(&dir);

    let mut s = fully_off();
    s.noise_reduction.enabled = true;
    s.echo_cancel.mode = biglinux_microphone::config::EchoMode::Never;
    assert!(mic_chain_wanted(&s));

    apply_to_dir(&s, &args).unwrap();

    let written: Vec<String> = std::fs::read_dir(&args)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !written.iter().any(|name| name.starts_with("mic")),
        "{written:?}"
    );
}

#[test]
fn round_trip_through_disk_produces_identical_conf() {
    let dir = tempdir().unwrap();
    let args = args_dir(&dir);

    let s = AppSettings::default();
    apply_to_dir(&s, &args).unwrap();
    let first = read_to_string(args.join(OUTPUT_CONF_FILE)).unwrap();

    apply_to_dir(&s, &args).unwrap();
    let second = read_to_string(args.join(OUTPUT_CONF_FILE)).unwrap();
    assert_eq!(first, second);
}
