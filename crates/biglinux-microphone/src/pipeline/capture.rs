//! What the microphones' graphs play, rendered from the settings into the
//! keys of BigSound's `bigsound-devices` mirror that `processing.lua` reads:
//! the `microphone` switch and the `capture` entry every microphone without
//! an entry of its own plays. The keys and the graph are described where
//! they are read: the head of `configs/wireplumber/scripts/bigsound/
//! processing.lua` and `bigsound.capture-graphs` in
//! `configs/wireplumber/80-bigsound.conf.in`, whose controls are what
//! [`every_microphone`] renders for the default settings.
//!
//! The microphone app is the only writer of these keys, `capture.<key>`
//! included: [`capture_writes`] removes every one it did not render.
//!
//! Each setting maps onto a control of the graph:
//!
//! - the noise model and its strength, voice gate, quiet pauses and
//!   silence floor onto `voice:`, as the old chain's denoiser took them,
//!   except its startup mute, which the graph's text holds at 0;
//! - the high-pass onto `hpf_pre:` and `hpf:` (5 Hz while off);
//! - the gate onto PipeWire's builtin `noisegate` in `gate:` (see
//!   [`gate_controls`]);
//! - the equalizer onto the peaking bands `eq1:` to `eq10:`;
//! - the compressor and gain safety onto BigLoud in `bigloud:` (see
//!   [`loudness_controls`]).

use std::collections::BTreeMap;

use bigsound_core::metadata::{
    EVERY_MICROPHONE, MICROPHONE_PREFIX, MICROPHONE_SWITCH, ORIGINAL_GRAPH,
};
use serde_json::{Value, json};

use crate::config::{AppSettings, CompressorConfig, EQ_BANDS_HZ, GainSafety, GateConfig};

/// The graph of BigSound's filters, in an entry's `graph`.
pub const VOICE_GRAPH: &str = "voice";

/// One octave between equalizer bands, as the old chain had them.
const EQ_Q: f64 = 1.41;
/// A Butterworth biquad; two in a row make the 24 dB/oct high-pass.
const HPF_Q: f64 = 0.707;
/// High-pass cutoff while the high-pass is off: below anything a
/// microphone records.
const HPF_OFF_HZ: f64 = 5.0;

/// Whether `settings` ask the microphone's graph for anything at all.
#[must_use]
pub fn filter_wanted(settings: &AppSettings) -> bool {
    !settings.mic_bypass
        && (settings.noise_reduction.enabled
            || settings.gate.enabled
            || settings.hpf.enabled
            || settings.equalizer.shapes_anything()
            || settings.compressor.enabled)
}

/// The entry every microphone without one of its own plays: `original`
/// while the settings ask for nothing, else the voice graph of the chosen
/// model with every control of [`params`].
#[must_use]
pub fn every_microphone(settings: &AppSettings) -> Value {
    if !filter_wanted(settings) {
        return json!({ "graph": ORIGINAL_GRAPH });
    }
    json!({
        "graph": VOICE_GRAPH,
        "model": settings.noise_reduction.model.word(),
        "params": params(settings),
    })
}

/// The writes that bring the microphones' keys of `written`, the mirror's
/// entries now, in line with `settings`, each `(key, value)`, a `None`
/// value removing the key: the switch on, [`every_microphone`], and no
/// microphone's own entry.
#[must_use]
pub fn capture_writes(
    written: &BTreeMap<String, String>,
    settings: &AppSettings,
) -> Vec<(String, Option<String>)> {
    let mut writes = Vec::new();
    for (key, value) in [
        (MICROPHONE_SWITCH, json!(1)),
        (EVERY_MICROPHONE, every_microphone(settings)),
    ] {
        let current = written
            .get(key)
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        if current.as_ref() != Some(&value) {
            writes.push((key.to_owned(), Some(value.to_string())));
        }
    }
    for key in written.keys() {
        if key.starts_with(MICROPHONE_PREFIX) {
            writes.push((key.clone(), None));
        }
    }
    writes
}

/// Every control of the voice graph for `settings`, keyed
/// `<node>:<control>` as the graph names them.
#[must_use]
pub fn params(settings: &AppSettings) -> BTreeMap<String, f64> {
    let mut params = BTreeMap::new();
    let mut put = |node: &str, controls: &[(&str, f64)]| {
        for (control, value) in controls {
            params.insert(format!("{node}:{control}"), *value);
        }
    };
    let hpf = if settings.hpf.enabled {
        f64::from(settings.hpf.frequency)
    } else {
        HPF_OFF_HZ
    };
    for node in ["hpf_pre", "hpf"] {
        put(node, &[("Freq", hpf), ("Q", HPF_Q)]);
    }
    put("voice", &super::mic::denoiser_controls(settings));
    put("gate", &gate_controls(settings.gate));
    let gains = if settings.equalizer.enabled {
        settings.equalizer.effective_bands()
    } else {
        vec![0.0; EQ_BANDS_HZ.len()]
    };
    for (index, (freq, gain)) in EQ_BANDS_HZ.iter().zip(gains).enumerate() {
        put(
            &format!("eq{}", index + 1),
            &[
                ("Freq", f64::from(*freq)),
                ("Q", EQ_Q),
                ("Gain", f64::from(gain)),
            ],
        );
    }
    put(
        "bigloud",
        &loudness_controls(settings.compressor, settings.gain_safety),
    );
    params
}

/// The gate's slider as PipeWire's builtin `noisegate`: its threshold in dB
/// as both linear thresholds and its timings in seconds; off, both
/// thresholds are 0, which no level is under.
fn gate_controls(gate: GateConfig) -> [(&'static str, f64); 5] {
    let derived = gate.ladspa_controls();
    let threshold = if gate.enabled {
        10_f64.powf(derived.threshold_db / 20.0)
    } else {
        0.0
    };
    [
        ("Open Threshold", threshold),
        ("Close Threshold", threshold),
        ("Attack (s)", derived.attack_ms / 1000.0),
        ("Hold (s)", derived.hold_ms / 1000.0),
        ("Release (s)", derived.release_ms / 1000.0),
    ]
}

/// The compressor and gain safety as BigLoud: the slider's 0 to 1 as amount
/// 0.2 to 1 (ratio 1 + 5 × amount), amount 0 (unity) while off, and gain
/// safety as its limiter.
fn loudness_controls(compressor: CompressorConfig, safety: GainSafety) -> [(&'static str, f64); 5] {
    let intensity = if compressor.intensity.is_nan() {
        0.0
    } else {
        f64::from(compressor.intensity.clamp(0.0, 1.0))
    };
    let amount = if compressor.enabled {
        0.2 + 0.8 * intensity
    } else {
        0.0
    };
    let limiter = match safety {
        GainSafety::Automatic => 1.0,
        GainSafety::Unrestricted => 0.0,
    };
    [
        ("amount", amount),
        ("ceiling_db", super::gain_safety::CEILING_DB),
        ("mix", 1.0),
        ("release_ms", super::gain_safety::RELEASE_S * 1000.0),
        ("limiter", limiter),
    ]
}

#[cfg(test)]
mod tests;
