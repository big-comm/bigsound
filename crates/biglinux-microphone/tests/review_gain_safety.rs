use biglinux_microphone::config::{AppSettings, GainSafety, OutputChannelMode};
use biglinux_microphone::pipeline::build_output_conf_for;
use biglinux_microphone::pipeline::capture::params;

#[test]
fn default_protection_is_last_on_each_processed_channel() {
    let mut settings = AppSettings::default();
    let mic = params(&settings);
    assert_eq!(mic["bigloud:limiter"], 1.0);
    assert_eq!(mic["bigloud:ceiling_db"], -1.0);
    settings.output_filter.channel_mode = OutputChannelMode::Stereo;
    let output = build_output_conf_for(&settings);
    assert!(output.contains("right_limiter"));
    assert!(output.contains(r#"outputs = [ "limiter:Audio Out" "right_limiter:Audio Out" ]"#));
}

#[test]
fn expert_opt_out_preserves_the_unrestricted_topology() {
    let settings = AppSettings {
        gain_safety: GainSafety::Unrestricted,
        ..AppSettings::default()
    };
    assert_eq!(params(&settings)["bigloud:limiter"], 0.0);
    assert!(!build_output_conf_for(&settings).contains("limiter"));
}

#[test]
fn mono_protection_is_applied_once_before_the_fanout() {
    let mut settings = AppSettings::default();
    settings.output_filter.channel_mode = OutputChannelMode::Mono;
    let output = build_output_conf_for(&settings);
    assert_eq!(output.matches(r#"name = "limiter""#).count(), 1);
    assert!(output.contains(r#"{ output = "limiter:Audio Out" input = "copy_r:In" }"#));
}
