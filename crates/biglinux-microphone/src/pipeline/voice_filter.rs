//! What the Voz filter plays, rendered from the settings into the
//! `voice-filter` entry of BigSound's `bigsound-devices` mirror. BigSound's
//! WirePlumber script loads the filter while Voz sends a program through
//! it: a sink BigSound moves chosen programs and browser tabs into, and a
//! chain behind it that runs the microphones' voice graph of the entry's
//! model (`bigsound.voice-filter` and `bigsound.capture-graphs` in
//! `configs/wireplumber/80-bigsound.conf.in`) and plays into the device in
//! use. The entry is read at the head of
//! `configs/wireplumber/scripts/bigsound/processing.lua`.
//!
//! The output filter's settings map onto the graph's controls as the
//! microphone's do (see [`capture::params`]), with the voice gate off: the
//! playback carries music and notices as well as voices.

use serde_json::{Value, json};

use super::capture;
use crate::config::AppSettings;

/// `node.name` of the sink Voz plays programs into, as `bigsound.voice-filter`
/// names it.
pub const OUTPUT_NODE_NAME: &str = "output-biglinux";

/// The entry for `settings`: `enabled` while the microphone app's master
/// switch is on, the model, channel mode and intensity in the words its
/// command line takes, the sink's name in the person's language, and every
/// control of the graph.
#[must_use]
pub fn request(settings: &AppSettings) -> Value {
    let effective = settings.runtime_settings();
    let output = effective.output_filter;
    let intensity = (output.noise_reduction.strength.clamp(0.0, 1.0) * 100.0).round() as u8;
    let graph = AppSettings {
        gain_safety: settings.gain_safety,
        noise_reduction: output.noise_reduction.clone(),
        hpf: output.hpf,
        gate: output.gate,
        compressor: output.compressor,
        equalizer: output.equalizer.clone(),
        ..AppSettings::default()
    };
    // What sound menus show, in the language of whoever renders it.
    let description = gio::glib::dgettext(
        Some(crate::config::GETTEXT_PACKAGE),
        "Voice cleanup (BigLinux)",
    );
    json!({
        "enabled": !settings.mic_bypass,
        "model": output.noise_reduction.model.word(),
        "channels": output.channel_mode,
        "intensity": intensity,
        "description": description.as_str(),
        "params": capture::params(&graph),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(settings: Value) -> Value {
        request(&serde_json::from_value(settings).unwrap())
    }

    /// The defaults (DFN3 at full strength, 30 dB, mono) and the output's
    /// own sections, never the microphone's. 40 % of DPDFNet's 48 dB is
    /// -10 log2(1 - 0.4 (1 - 2^-4.8)) = 7.0 dB, 10 dB halving the noise's
    /// loudness.
    #[test]
    fn request_renders_the_output_settings() {
        let defaults = rendered(json!({ "gate": { "enabled": true }, "hpf": { "enabled": true } }));
        assert_eq!(defaults["enabled"], true);
        assert_eq!(defaults["model"], "dfn3");
        assert_eq!(defaults["channels"], "mono");
        assert_eq!(defaults["intensity"], 100);
        let params = &defaults["params"];
        assert_eq!(params["voice:Attenuation Limit (dB)"], 30.0);
        assert_eq!(params["gate:Open Threshold"], 0.0);
        assert_eq!(params["hpf:Freq"], 5.0);
        assert_eq!(params["bigloud:amount"], 0.0);

        let chosen = rendered(json!({ "output_filter": {
            "channel_mode": "stereo",
            "noise_reduction": { "enabled": true, "model": 13, "strength": 0.4 },
            "hpf": { "enabled": true, "frequency": 120 },
            "equalizer": { "enabled": true, "bands": [0, 0, 0, 0, 0, 4, 0, 0, 0, 0] },
        }}));
        assert_eq!(chosen["model"], "dpdfnet");
        assert_eq!(chosen["channels"], "stereo");
        assert_eq!(chosen["intensity"], 40);
        assert_eq!(chosen["params"]["voice:Attenuation Limit (dB)"], 7.0);
        assert_eq!(chosen["params"]["hpf:Freq"], 120.0);
        assert_eq!(chosen["params"]["eq6:Gain"], 4.0);
        assert_eq!(chosen["params"]["voice:Voice gate depth (dB)"], 0.0);
    }

    /// The microphone's master switch turns the Voz filter off, and its
    /// denoiser off leaves the model attenuating nothing.
    #[test]
    fn request_follows_the_switches() {
        assert_eq!(rendered(json!({ "mic_bypass": true }))["enabled"], false);
        let off = rendered(json!({ "output_filter": { "noise_reduction": { "enabled": false } } }));
        assert_eq!(off["params"]["voice:Attenuation Limit (dB)"], 0.0);
    }
}
