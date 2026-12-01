use biglinux_microphone::config::{AppSettings, EchoMode};
use biglinux_microphone::pipeline::mic_chain_wanted;

#[test]
fn pause_resume_keeps_selected_effects() {
    let mut settings = AppSettings::default();
    settings.compressor.enabled = true;
    settings.equalizer.enabled = true;
    settings.echo_cancel.mode = EchoMode::Automatic;
    let original = settings.clone();
    settings.set_microphone_enabled(false);
    assert!(!mic_chain_wanted(&settings));
    assert!(settings.compressor.enabled);
    assert_eq!(settings.echo_cancel.mode, EchoMode::Automatic);
    let runtime = settings.runtime_settings();
    assert_eq!(runtime.echo_cancel.mode, EchoMode::Never);
    settings.set_microphone_enabled(true);
    assert_eq!(settings, original);
}
