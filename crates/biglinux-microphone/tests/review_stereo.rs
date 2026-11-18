use biglinux_microphone::config::{AppSettings, OutputChannelMode};
use biglinux_microphone::pipeline::build_output_conf_for;

#[test]
fn default_playback_is_mono() {
    let graph = build_output_conf_for(&AppSettings::default());
    assert!(graph.contains("mixer:In 1"));
    assert!(!graph.contains("right_hpf"));
}

#[test]
fn stereo_keeps_two_independent_channels() {
    let mut settings = AppSettings::default();
    settings.output_filter.channel_mode = OutputChannelMode::Stereo;
    let graph = build_output_conf_for(&settings);
    assert!(graph.contains("right_hpf"));
    assert!(graph.contains("right_eq"));
    assert!(!graph.contains("mixer:In"));
}

#[test]
fn equalizer_only_does_not_require_a_neural_runtime() {
    let mut settings = AppSettings::default();
    settings.output_filter.channel_mode = OutputChannelMode::Stereo;
    settings.output_filter.noise_reduction.enabled = false;
    settings.output_filter.equalizer.enabled = true;
    let graph = build_output_conf_for(&settings);
    assert!(!graph.contains("libgtcrn"));
    assert!(graph.contains("right_eq"));
}
