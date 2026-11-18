//! End-to-end exercise of [`pipeline::apply_to_dir`].
//!
//! The unit tests inside `pipeline::tests` already cover individual
//! invariants (file presence, atomic writes, idempotency). This file
//! drives realistic scenarios: enabling a section, flipping it back
//! off, swapping models, switching the master toggle, and verifying
//! the on-disk output stays consistent across runs.

use std::path::PathBuf;

use biglinux_microphone::config::{
    AppSettings, CompressorConfig, EchoCancelConfig, EqualizerConfig, GateConfig, HpfConfig,
    NoiseReductionConfig, OutputFilterSettings, StereoConfig,
};
use biglinux_microphone::pipeline::{
    ECHO_CANCEL_CONF_FILE, MIC_CONF_FILE, MIC_NODE_NAME, apply_to_dir, mic_chain_wanted,
};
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

#[test]
fn enabling_only_noise_reduction_writes_mic_conf_with_smart_filter() {
    let dir = tempdir().unwrap();
    let args = args_dir(&dir);

    let mut s = fully_off();
    s.noise_reduction.enabled = true;
    // No-AEC path: WirePlumber's smart-filter policy inserts
    // mic-biglinux between every default-following recording app and
    // the user's hardware mic. The visible default stays the hw mic in
    // KDE / pavucontrol — only the captured audio gets filtered. AEC
    // defaults to on, so flip it off here to exercise the smart-filter
    // branch.
    s.echo_cancel.enabled = false;
    assert!(mic_chain_wanted(&s));

    apply_to_dir(&s, &args).unwrap();

    let conf = read_to_string(args.join(MIC_CONF_FILE)).unwrap();
    assert!(conf.contains(&format!("node.name = \"{MIC_NODE_NAME}\"")));
    assert!(conf.contains("filter.smart = true"));
    assert!(conf.contains("filter.smart.name = \"big.filter-microphone\""));
    assert!(
        !conf.contains("filter.smart.target ="),
        "no target pin: smart filter must follow whichever source the user picks as default",
    );
    assert!(
        !conf.contains("filter.smart.before"),
        "no EC cascade when AEC is off",
    );
    assert!(conf.contains("\"Attenuation Limit (dB)\" = 30.0"));
}

#[test]
fn echo_cancel_conf_is_written_into_args_dir_and_removed_when_disabled() {
    // The AEC chain now runs in its own `biglinux-microphone-pwloader`
    // process driven by `biglinux-microphone-aec.service`, with the
    // module args body living alongside the mic + output ones in the
    // pwloader args dir.
    let dir = tempdir().unwrap();
    let args = args_dir(&dir);

    let on = AppSettings {
        echo_cancel: EchoCancelConfig {
            enabled: true,
            ..Default::default()
        },
        ..AppSettings::default()
    };
    apply_to_dir(&on, &args).unwrap();

    let aec_path = args.join(ECHO_CANCEL_CONF_FILE);
    assert!(
        aec_path.exists(),
        "AEC args body must live in the pwloader args dir"
    );
    let body = read_to_string(&aec_path).unwrap();
    // Bare module-args body — pwloader hands it straight to
    // `pw_context_load_module(libpipewire-module-echo-cancel, …)`, so
    // the body itself must not redeclare the module name, bootstrap
    // modules, or context-wide properties.
    assert!(body.trim_start().starts_with('{'));
    assert!(body.trim_end().ends_with('}'));
    assert!(!body.contains("libpipewire-module-echo-cancel"));
    assert!(!body.contains("libpipewire-module-rt"));
    assert!(!body.contains("context.properties"));
    // Engine pinned to GTCRN above; default is Auto (CPU-resolved).
    assert!(body.contains("aec/libspa-aec-gtcrn"));

    let off = AppSettings {
        echo_cancel: EchoCancelConfig {
            enabled: false,
            ..Default::default()
        },
        ..AppSettings::default()
    };
    apply_to_dir(&off, &args).unwrap();
    assert!(
        !aec_path.exists(),
        "AEC args body must be removed when the toggle goes off"
    );
}

#[test]
fn round_trip_through_disk_produces_identical_conf() {
    let dir = tempdir().unwrap();
    let args = args_dir(&dir);

    let s = AppSettings::default();
    apply_to_dir(&s, &args).unwrap();
    let first = read_to_string(args.join(MIC_CONF_FILE)).unwrap();

    apply_to_dir(&s, &args).unwrap();
    let second = read_to_string(args.join(MIC_CONF_FILE)).unwrap();
    assert_eq!(first, second);
}
