use biglinux_microphone::config::{AppSettings, GainSafety};
use biglinux_microphone::pipeline::capture::params;

#[test]
fn default_protection_limits_under_full_scale() {
    let mic = params(&AppSettings::default());
    assert_eq!(mic["bigloud:limiter"], 1.0);
    assert_eq!(mic["bigloud:ceiling_db"], -1.0);
}

#[test]
fn expert_opt_out_turns_limiter_off() {
    let settings = AppSettings {
        gain_safety: GainSafety::Unrestricted,
        ..AppSettings::default()
    };
    assert_eq!(params(&settings)["bigloud:limiter"], 0.0);
}
