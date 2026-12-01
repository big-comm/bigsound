//! What the microphones' graphs play, rendered from the settings into the
//! keys of BigSound's `bigsound-devices` mirror that `processing.lua` reads:
//! the `microphone` switch, the `capture` entry every microphone without
//! an entry of its own plays, the `echo-cancel` entry of what the echo
//! canceler `processing.lua` loads is asked, and the `voice-filter` entry
//! of the Voice filter (see [`super::voice_filter`]). The keys and the graph are described where
//! they are read: the head of `configs/wireplumber/scripts/bigsound/
//! processing.lua` and `bigsound.capture-graphs` in
//! `configs/wireplumber/80-bigsound.conf.in`, whose controls are what
//! [`every_microphone`] renders for the default settings.
//!
//! The microphone app is the only writer of these keys, `capture.<key>`
//! included: [`capture_writes`] renders one for each microphone with its
//! own chain in BigSound's files (see [`MicrophoneChain`]), the app's other
//! settings around it, and removes every other.
//!
//! Each setting maps onto a control of the graph:
//!
//! - the noise model and its strength, voice gate, quiet pauses and
//!   silence floor onto `voice:`, as the old chain's denoiser took them,
//!   except its startup mute, which the graph's text holds at 0;
//! - Only my voice onto VoxLock in `voxlock:`, after the noise filter or in
//!   its place while it is off, which runs the voice gate on its `Raw` input
//!   (see `voxlock_controls`);
//! - the high-pass onto `hpf_pre:` and `hpf:` (5 Hz while off) and the
//!   volume gate onto PipeWire's builtin `noisegate` in `gate:` (see
//!   `gate_controls`), which only the Voice filter sets: the microphone
//!   leaves both open;
//! - the equalizer onto the peaking bands `eq1:` to `eq10:`;
//! - the de-esser onto BigDeEsser in `deesser:` (see `deesser_controls`);
//! - the compressor and gain safety onto BigLoud in `bigloud:` (see
//!   `loudness_controls`).

use std::collections::BTreeMap;

use bigsound_core::metadata::{
    ECHO_CANCEL, EVERY_MICROPHONE, FALLBACK, MICROPHONE_PREFIX, MICROPHONE_SWITCH, ORIGINAL_GRAPH,
    VOICE_FILTER, microphone_key,
};
use serde_json::{Value, json};

use crate::config::{
    AppSettings, CompressorConfig, DeEsserConfig, EQ_BANDS_HZ, EchoMode, GainSafety, GateConfig,
    MicrophoneChain, NoiseModel, NoiseReductionConfig, VOICE_SENSITIVITY_MAX,
};

/// The graph of BigSound's filters, in an entry's `graph`.
pub const VOICE_GRAPH: &str = "voice";

/// The voice graph of Only my voice while the noise filter is off, in an
/// entry's `model`.
pub const VOXLOCK_GRAPH: &str = "voxlock";

/// The voice graph of `model` with Only my voice after it.
fn chained_graph(model: NoiseModel) -> &'static str {
    match model {
        NoiseModel::Dfn3 => "dfn3-voxlock",
        NoiseModel::Dpdfnet => "dpdfnet-voxlock",
    }
}

/// What the voice graph `graph`, an entry's `model`, runs: its noise model,
/// none for VoxLock alone, and whether VoxLock runs. `None` for a name no
/// voice graph has.
#[must_use]
pub fn graph_parts(graph: &str) -> Option<(Option<NoiseModel>, bool)> {
    if graph == VOXLOCK_GRAPH {
        return Some((None, true));
    }
    NoiseModel::ALL.into_iter().find_map(|model| {
        if graph == model.word() {
            Some((Some(model), false))
        } else if graph == chained_graph(model) {
            Some((Some(model), true))
        } else {
            None
        }
    })
}

/// What a microphone with Only my voice on lacks to play it (see
/// [`crate::services::voice_print::missing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    Plugin,
    Voice,
}

impl Missing {
    /// The word its capture entry, and `capturing` after it, tell it by.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Plugin => bigsound_core::metadata::FALLBACK_PLUGIN_MISSING,
            Self::Voice => bigsound_core::metadata::FALLBACK_VOICE_MISSING,
        }
    }
}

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
            || settings.noise_reduction.only_my_voice
            || settings.equalizer.shapes_anything()
            || settings.compressor.enabled
            || settings.deesser.enabled)
}

/// Whether `settings` ask for any microphone processing: a filter of the
/// graph, or the echo canceler in any mode but off.
#[must_use]
pub fn mic_chain_wanted(settings: &AppSettings) -> bool {
    filter_wanted(settings)
        || (!settings.mic_bypass && settings.echo_cancel.mode != EchoMode::Never)
}

/// Tear down every microphone setting in one go, for the master switch.
pub fn cascade_mic_off(settings: &mut AppSettings) {
    settings.noise_reduction.enabled = false;
    settings.noise_reduction.only_my_voice = false;
    settings.echo_cancel.mode = EchoMode::Never;
    settings.stereo.enabled = false;
    settings.equalizer.enabled = false;
    settings.compressor.enabled = false;
    settings.deesser.enabled = false;
}

/// True when the denoiser attenuates. The node itself is in every graph.
#[must_use]
pub fn ai_node_in_mic_chain(settings: &AppSettings) -> bool {
    !settings.mic_bypass && settings.noise_reduction.enabled
}

/// Whether the graph [`every_microphone`] loads for `settings`, VoxLock
/// lacking `missing`, holds the denoiser: every graph but Only my voice
/// alone, and it attenuates by 0 dB while noise reduction is off.
#[must_use]
pub fn denoiser_in_graph(settings: &AppSettings, missing: Option<Missing>) -> bool {
    filter_wanted(settings)
        && (ai_node_in_mic_chain(settings)
            || !settings.noise_reduction.only_my_voice
            || missing.is_some())
}

/// Voice gate depth while noise reduction is off: the plugin builds its gate
/// only when the depth is above 0 as it starts, so a gate the person switched
/// on stays built at a depth nobody hears.
const VOICE_GATE_IDLE_DB: f64 = 0.01;

/// The denoiser's control that gates on its estimate of the voice over
/// the noise.
const MIN_SNR_GATE: &str = "voice:Min SNR gate (dB)";

/// The most [`MIN_SNR_GATE`] holds while the echo canceler runs upstream,
/// where a harder gate only over-suppresses double-talk (review AEC-01 /
/// VOICE-01).
const MIN_SNR_GATE_AFTER_CANCELER_DB: f64 = -20.0;

/// The denoiser's control of its voice gate's depth.
const DENOISER_GATE_DEPTH: &str = "voice:Voice gate depth (dB)";

/// The selected denoiser's controls; off, it attenuates by 0 dB with its
/// voice gate open, which passes the input through.
fn denoiser_controls(settings: &AppSettings) -> Vec<(&'static str, f64)> {
    let nr = &settings.noise_reduction;
    let on = ai_node_in_mic_chain(settings);
    let atten_db = if on {
        nr.model.attenuation_db(nr.strength)
    } else {
        0.0
    };
    nr.attenuation_controls(atten_db, nr.min_snr_gate_db())
        .into_iter()
        .chain(nr.voice_gate_controls())
        .map(|(control, value)| match control {
            "Voice gate depth (dB)" if !on && value > 0.0 => (control, VOICE_GATE_IDLE_DB),
            _ => (control, value),
        })
        .collect()
}

/// VoxLock's controls: its voice gate listens on `Raw`, the microphone as
/// it arrives, which leads its input by `lead` samples, the delay of a
/// denoiser before it. In a chain it runs the gate in the denoiser's place,
/// whose look-ahead would add to the delay.
fn voxlock_controls(nr: &NoiseReductionConfig, gate: bool, lead: u32) -> [(&'static str, f64); 3] {
    [
        ("Raw lead (samples)", f64::from(lead)),
        ("Voice gate depth (dB)", nr.gate_depth(gate)),
        (
            "Voice sensitivity (1 sensitive, 3 normal, 5 strict)",
            f64::from(nr.voice_sensitivity.clamp(1, VOICE_SENSITIVITY_MAX)),
        ),
    ]
}

/// The entry every microphone without one of its own plays: `original`
/// while the settings ask for nothing, else the voice graph of the chosen
/// model, with VoxLock after it for Only my voice or alone while the noise
/// filter is off, with every control of [`params`] the graph has and
/// VoxLock's, and in `canceller` the controls that take other values while
/// the graph runs after the echo canceler. Only my voice while VoxLock lacks
/// `missing` plays without it, and the entry's [`FALLBACK`] tells which (see
/// [`Missing::word`]).
#[must_use]
pub fn every_microphone(settings: &AppSettings, missing: Option<Missing>) -> Value {
    if !filter_wanted(settings) {
        return json!({ "graph": ORIGINAL_GRAPH });
    }
    let nr = &settings.noise_reduction;
    let voice = !settings.mic_bypass && nr.only_my_voice;
    let fallback = missing.filter(|_| voice);
    let mut params = params(settings);
    let mut voxlock = |gate, lead| {
        for (control, value) in voxlock_controls(nr, gate, lead) {
            params.insert(format!("voxlock:{control}"), value);
        }
    };
    let model = if !voice || fallback.is_some() {
        nr.model.word()
    } else if ai_node_in_mic_chain(settings) {
        voxlock(nr.voice_gate_for(nr.model), nr.model.delay_samples());
        params.insert(DENOISER_GATE_DEPTH.to_owned(), 0.0);
        chained_graph(nr.model)
    } else {
        voxlock(nr.voice_gate_for(nr.model), 0);
        params.retain(|key, _| !key.starts_with("voice:"));
        VOXLOCK_GRAPH
    };
    let canceler: BTreeMap<&str, f64> = params
        .get(MIN_SNR_GATE)
        .map(|gate| (MIN_SNR_GATE, gate.min(MIN_SNR_GATE_AFTER_CANCELER_DB)))
        .into_iter()
        .collect();
    let mut entry = json!({
        "graph": VOICE_GRAPH,
        "model": model,
        "params": params,
        "canceller": canceler,
    });
    if let Some(missing) = fallback {
        entry[FALLBACK] = missing.word().into();
    }
    entry
}

/// What the echo canceler is asked: its mode, `off` while the
/// microphone's master switch is off, and the experimental GTCRN switches.
#[must_use]
pub fn echo_request(settings: &AppSettings) -> Value {
    let echo = &settings.echo_cancel;
    let mode = if settings.mic_bypass {
        EchoMode::Never
    } else {
        echo.mode
    };
    json!({
        "mode": mode,
        "async_delay": echo.gtcrn_async_delay,
        "track_delay": echo.gtcrn_track_delay,
        "hb_guard": echo.gtcrn_hb_guard,
        "reference_bypass": echo.gtcrn_reference_bypass,
    })
}

/// The writes that bring the microphones' keys of `written`, the mirror's
/// entries now, in line with `settings` and `chains`, each microphone's own
/// by its key, each `(key, value)`, a `None` value removing the key: the
/// switch on, [`every_microphone`], [`echo_request`], the Voice filter's
/// [`super::voice_filter::request`], and the entry of each microphone of
/// `chains` and of no other; `missing` is what Only my voice lacks here.
#[must_use]
pub fn capture_writes(
    written: &BTreeMap<String, String>,
    settings: &AppSettings,
    chains: &BTreeMap<String, MicrophoneChain>,
    missing: Option<Missing>,
) -> Vec<(String, Option<String>)> {
    let mut wanted: Vec<(String, Value)> = vec![
        (MICROPHONE_SWITCH.to_owned(), json!(1)),
        (
            EVERY_MICROPHONE.to_owned(),
            every_microphone(settings, missing),
        ),
        (ECHO_CANCEL.to_owned(), echo_request(settings)),
        (
            VOICE_FILTER.to_owned(),
            super::voice_filter::request(settings),
        ),
    ];
    for (key, chain) in chains {
        wanted.push((
            microphone_key(key),
            every_microphone(&chain.over(settings), missing),
        ));
    }
    let mut writes = Vec::new();
    for (key, value) in &wanted {
        let current = written
            .get(key)
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        if current.as_ref() != Some(value) {
            writes.push((key.clone(), Some(value.to_string())));
        }
    }
    for key in written.keys() {
        if key.starts_with(MICROPHONE_PREFIX) && !wanted.iter().any(|(own, _)| own == key) {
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
    put("voice", &denoiser_controls(settings));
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
    put("deesser", &deesser_controls(settings.deesser));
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

/// The de-esser's slider as BigDeEsser: 0 to 1 as threshold -20 to
/// -40 dBFS and ratio 3 to 8 over the band; off, ratio 1 passes it
/// through.
fn deesser_controls(deesser: DeEsserConfig) -> [(&'static str, f64); 2] {
    let intensity = if deesser.intensity.is_nan() {
        0.0
    } else {
        f64::from(deesser.intensity.clamp(0.0, 1.0))
    };
    let ratio = if deesser.enabled {
        3.0 + 5.0 * intensity
    } else {
        1.0
    };
    [("threshold_db", -20.0 - 20.0 * intensity), ("ratio", ratio)]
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
