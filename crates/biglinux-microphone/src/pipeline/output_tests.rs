use super::*;
use crate::config::AppSettings;

fn enabled_settings() -> AppSettings {
    AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    }
}

/// The chain reads the sink's monitor and nothing else: before the sink
/// exists, a fallback would capture the microphone into the speakers.
#[test]
fn chain_reads_only_the_sink_monitor() {
    let conf = build_output_conf(&enabled_settings());
    let capture = &conf[conf.find("capture.props").unwrap()..conf.find("playback.props").unwrap()];
    assert!(capture.contains(&format!("target.object = \"{OUTPUT_NODE_NAME}\"")));
    assert!(capture.contains("stream.capture.sink = true"));
    assert!(capture.contains("node.dont-fallback = true"));
    assert!(!conf.contains("media.class") && !conf.contains("filter.smart"));
}

#[test]
fn sink_is_a_named_null_sink() {
    let props: serde_json::Value = serde_json::from_str(&build_output_sink_props()).unwrap();
    assert_eq!(props["node.name"], OUTPUT_NODE_NAME);
    assert_eq!(props["factory.name"], "support.null-audio-sink");
    assert_eq!(props["media.class"], "Audio/Sink");
    assert_eq!(props["node.description"], "Voice cleanup (BigLinux)");
}

#[test]
fn conf_playback_is_passive_stereo() {
    let conf = build_output_conf(&enabled_settings());
    assert!(conf.contains("node.name = \"output-biglinux-out\""));
    assert!(conf.contains("node.passive = true"));
    assert!(conf.contains("audio.position = [ FL FR ]"));
}

#[test]
fn conf_ignores_legacy_target_and_follows_current_default() {
    let mut settings = enabled_settings();
    settings.output_filter.target_sink_name = Some("alsa_output.old".to_owned());
    let conf = build_output_conf(&settings);
    assert!(!conf.contains("alsa_output.old"));
    assert_eq!(conf.matches("target.object").count(), 1);
}

#[test]
fn conf_mono_downmix_mixes_both_inputs_equally() {
    let conf = build_output_conf(&enabled_settings());
    assert!(conf.contains("\"Gain 1\" = 0.5"));
    assert!(conf.contains("\"Gain 2\" = 0.5"));
}

#[test]
fn conf_full_chain_is_linked() {
    let conf = build_output_conf(&enabled_settings());
    for link in [
        r#"{ output = "mixer:Out" input = "hpf:In" }"#,
        r#"{ output = "hpf:Out" input = "ai:Audio In" }"#,
        r#"{ output = "ai:Audio Out" input = "gate:Input" }"#,
        r#"{ output = "gate:Output" input = "compressor:Input" }"#,
        r#"{ output = "compressor:Output" input = "eq:In 1" }"#,
        r#"{ output = "limiter:Audio Out" input = "copy_l:In" }"#,
        r#"{ output = "limiter:Audio Out" input = "copy_r:In" }"#,
    ] {
        assert!(conf.contains(link), "missing link: {link}");
    }
}

#[test]
fn output_conf_is_a_bare_module_args_body() {
    // The pwloader passes the file contents straight to
    // `pw_context_load_module(libpipewire-module-filter-chain, …)`
    // — bootstrap modules come from the daemon `client.conf`, never
    // from our args. Verifying the absence keeps a regression that
    // would re-introduce cross-process clock duplication visible.
    let s = AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            noise_reduction: crate::config::NoiseReductionConfig {
                enabled: true,
                ..crate::config::NoiseReductionConfig::default()
            },
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    };
    let conf = build_output_conf(&s);
    assert!(conf.starts_with('{'));
    assert!(conf.trim_end().ends_with('}'));
    assert!(!conf.contains("context.properties"));
    assert!(!conf.contains("context.modules"));
    assert!(!conf.contains("libpipewire-module-protocol-native"));
    assert!(!conf.contains("libpipewire-module-adapter"));
    assert!(!conf.contains("libpipewire-module-filter-chain"));
    // Filter graph itself is still rendered.
    assert!(conf.contains("deep_filter_net3_rs_mono"));
    assert!(conf.contains("filter.graph = {"));
}

#[test]
fn nr_off_uses_a_copy_without_neural_processing() {
    // A disabled neural stage is a cheap copy in both channel modes.
    // Changing NR therefore changes topology and requires one chain reload.
    let s = AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            noise_reduction: crate::config::NoiseReductionConfig {
                enabled: false,
                ..crate::config::NoiseReductionConfig::default()
            },
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    };
    let conf = build_output_conf(&s);
    assert!(conf.contains("name = \"ai\""));
    assert!(!conf.contains("\"Enable\""));
    assert!(conf.contains(r#"{ output = "hpf:Out" input = "ai:In" }"#));
    assert!(conf.contains(r#"{ output = "ai:Out" input = "gate:Input" }"#));
}

#[test]
fn eq_off_renders_flat_regardless_of_preset() {
    // The EQ sub-toggle is off but the user previously selected a
    // non-flat preset. The `param_eq` node must render flat — the
    // preset shaping must not leak through while EQ is disabled.
    let s = AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            equalizer: crate::config::EqualizerConfig {
                enabled: false,
                preset: "vocal-boost".to_owned(),
                bands: vec![6.0; EQ_BAND_COUNT],
            },
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    };
    let conf = build_output_conf(&s);
    assert!(
        conf.matches("gain = 0.00").count() >= EQ_BAND_COUNT,
        "every EQ band should be flat at 0 dB while EQ sub-toggle is off"
    );
}

#[test]
fn the_output_chain_never_runs_the_voice_gate() {
    // Playback carries notifications and music, not only voices.
    let s = enabled_settings().runtime_settings();
    assert!(!s.output_filter.noise_reduction.voice_gate);
    let conf = build_output_conf(&s);
    assert!(conf.contains(r#""Voice gate depth (dB)" = 0.0"#), "{conf}");
}

#[test]
fn conf_disabled_gate_bypasses_via_output_select() {
    let mut s = enabled_settings();
    s.output_filter.gate.enabled = false;
    let conf = build_output_conf(&s);
    assert!(conf.contains("\"Output select (-1 = key listen, 0 = gate, 1 = bypass)\" = 1.0"));
}

#[test]
fn conf_eq_emits_ten_bands() {
    let conf = build_output_conf(&enabled_settings());
    assert_eq!(conf.matches("type = bq_peaking").count(), EQ_BAND_COUNT);
}

#[test]
fn conf_graph_inputs_map_to_mixer() {
    let conf = build_output_conf(&enabled_settings());
    assert!(conf.contains(r#"inputs = [ "mixer:In 1" "mixer:In 2" ]"#));
    assert!(conf.contains(r#"outputs = [ "copy_l:Out" "copy_r:Out" ]"#));
}

#[test]
fn ai_processing_on_renders_full_attenuation() {
    // NR on: the attenuation-only default runs at its full cap
    // (strength 1.0 → the DFN3 cap, 30 dB). Pins output_ai_processing's true path.
    let s = AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            noise_reduction: crate::config::NoiseReductionConfig {
                enabled: true,
                ..crate::config::NoiseReductionConfig::default()
            },
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    };
    let conf = build_output_conf(&s);
    assert!(
        conf.contains("\"Attenuation Limit (dB)\" = 30.0"),
        "denoiser must process at full attenuation when NR is on: {conf}"
    );
}

#[test]
fn the_swh_gate_threshold_parks_at_floor_when_disabled() {
    // The attenuation-only default has no integrated gate; only the separate
    // SWH `gate_1410` node carries a threshold, and with the sub-toggle off it
    // parks at the plugin's -70 dB floor (bypass) so a sign flip on it is caught.
    let mut s = enabled_settings();
    s.output_filter.gate.enabled = false;
    let conf = build_output_conf(&s);
    assert_eq!(
        conf.matches(r#""Threshold (dB)" = -70.0"#).count(),
        1,
        "disabled SWH gate must park at -70 dB: {conf}",
    );
}

#[test]
fn output_eq_prefers_explicit_bands_over_preset() {
    // EQ on with a full explicit band set: the bands win over the
    // named preset (the `==` length check), reaching the conf verbatim.
    let mut bands = vec![0.0_f32; EQ_BAND_COUNT];
    bands[2] = 7.0;
    let s = AppSettings {
        output_filter: crate::config::OutputFilterSettings {
            requested: true,
            equalizer: crate::config::EqualizerConfig {
                enabled: true,
                preset: "voice_boost".to_owned(),
                bands,
            },
            channel_mode: crate::config::OutputChannelMode::Mono,
            ..crate::config::OutputFilterSettings::default()
        },
        ..mono_settings()
    };
    let conf = build_output_conf(&s);
    assert!(
        conf.contains("gain = 7.00"),
        "explicit bands must render verbatim, not the preset: {conf}"
    );
    assert!(
        !conf.contains("gain = 20.00"),
        "voice_boost preset must be ignored"
    );
}

fn mono_settings() -> AppSettings {
    let mut settings = AppSettings::default();
    settings.output_filter.channel_mode = crate::config::OutputChannelMode::Mono;
    settings
}

#[test]
fn native_dpdfnet_output_uses_its_own_ports_and_only_the_attenuation_control() {
    // The native DPDFNet plugin keeps the LADSPA default "Input"/"Output" and
    // has no DFN3 gate/expander ports: the DFN3 names would leave the chain
    // unlinked and PipeWire would refuse to load it.
    let mut settings = enabled_settings();
    settings.output_filter.noise_reduction.enabled = true;
    settings.output_filter.noise_reduction.model = crate::config::NoiseModel::Dpdfnet;
    let conf = build_output_conf(&settings);
    assert!(
        conf.contains(r#"{ output = "hpf:Out" input = "ai:Input" }"#),
        "{conf}"
    );
    assert!(
        conf.contains(r#"{ output = "ai:Output" input = "gate:Input" }"#),
        "{conf}"
    );
    assert!(conf.contains("\"Attenuation Limit (dB)\""));
    assert!(
        !conf.contains("ai:Audio In") && !conf.contains("Min SNR gate"),
        "{conf}"
    );

    let live = crate::services::pipewire::output_params(&settings);
    assert!(live.iter().any(|(k, _)| k == "ai:Attenuation Limit (dB)"));
    assert!(
        !live
            .iter()
            .any(|(k, _)| k.starts_with("ai:Min SNR") || k.starts_with("ai:Silence"))
    );
}
