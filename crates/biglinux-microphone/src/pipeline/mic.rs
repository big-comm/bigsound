//! Microphone filter chain generator.
//!
//! Produces the `.args` body that `biglinux-microphone-pwloader` (started by
//! `biglinux-microphone-mic.service`) hands to
//! `libpipewire-module-filter-chain`. The loader is a client of the main
//! PipeWire daemon, so its nodes are scheduled with the rest of the graph.
//! WirePlumber's smart-filter policy attaches `mic-biglinux` to the default
//! source: applications recording from the default microphone read the
//! processed signal, and the hardware node stays reachable.
//!
//! Pipeline order, mono:
//!
//! ```text
//! hpf_pre → hpf → ai → gate → compressor → eq1 … eq10
//!     [→ pitch → pitch_gain]   ← only while the voice changer is on
//!     [→ limiter]              ← unless gain safety is unrestricted
//!     → copy_L, copy_R (fan-out for stereo consumers)
//! ```
//!
//! Replacing the loader destroys `mic-biglinux` and ends every recording
//! stream on it, so the shape stays fixed while the chain is wanted. An effect
//! that is switched off stays in place with neutral controls: the high-pass at
//! 5 Hz, the denoiser at 0 dB attenuation with its voice gate open, the gate on
//! `Output select = 1`, the compressor at ratio 1 with no makeup and the
//! equalizer bands at 0 dB. Each setting then reaches the running graph as a
//! live control ([`mic_controls`]). Only these change the shape and restart
//! the loader ([`MicShape`]):
//!
//! - the denoiser model, which is a different plugin;
//! - the voice changer, whose phase vocoder smears transients even at unity;
//! - the voice gate switch, since the plugin builds its gate when it starts;
//! - gain safety, which adds or removes the limiter.
//!
//! The echo canceller's output reaches the chain through the WirePlumber
//! policy (`echo-cancel-routing.lua`), which moves the capture side between
//! `echo-cancel-source` and the microphone as the canceller comes and goes.

use crate::config::{AppSettings, EQ_BANDS_HZ, EchoMode, StereoMode};

use super::graph::{Graph, Link};
use super::nodes::{
    LABEL_AMP, LABEL_BQ_HIGHPASS, LABEL_COPY, LABEL_PITCH_SCALE, LABEL_SC4_MONO, LABEL_SWH_GATE,
    LADSPA_AMP, LADSPA_PITCH_SCALE, LADSPA_SC4_MONO, LADSPA_SWH_GATE, Node,
};

/// Stem used for the smart filter name — the outward-facing
/// `Audio/Source` node that recording apps see.
pub const MIC_NODE_NAME: &str = "mic-biglinux";
/// The internal capture-side node name. This is where PipeWire
/// exposes the LADSPA/builtin **filter-chain controls** (`ai:*`,
/// `hpf:*`, `compressor:*`). The playback-side node only carries the
/// generic audio-adapter properties, so any live parameter update has
/// to target *this* name instead.
pub const MIC_CAPTURE_NODE_NAME: &str = "mic-biglinux-capture";
pub const MIC_DESCRIPTION: &str = "Filter noise";
/// File name of the mic args body inside the bigmic state dir.
pub const MIC_CONF_FILE: &str = "mic.args";

/// High-pass cutoff of a switched-off filter: below anything a microphone
/// records, so the biquads stay in place without shaping the voice.
const HPF_OFF_HZ: f64 = 5.0;

/// Render the complete mic filter-chain config file text.
#[must_use]
pub fn build_mic_conf(settings: &AppSettings) -> String {
    let nodes = mic_nodes(settings);
    let links = mic_links(&nodes);
    let head = &nodes[0];
    let inputs = vec![format!("{}:{}", head.name, head.input_port)];

    let graph = Graph {
        description: MIC_DESCRIPTION.into(),
        media_name: MIC_DESCRIPTION.into(),
        nodes,
        links,
        inputs,
        outputs: vec!["copy_l:Out".into(), "copy_r:Out".into()],
        capture_props: capture_props(),
        playback_props: playback_props(settings),
    };

    graph.render()
}

/// Every control of the rendered graph, keyed `<node>:<control>` the way
/// PipeWire exposes them on [`MIC_CAPTURE_NODE_NAME`]. The live update sends
/// exactly what a fresh load would start with, so the two cannot disagree.
#[must_use]
pub fn mic_controls(settings: &AppSettings) -> Vec<(String, f64)> {
    mic_nodes(settings)
        .into_iter()
        .flat_map(|node| {
            node.controls
                .into_iter()
                .map(move |(control, value)| (format!("{}:{control}", node.name), value))
        })
        .collect()
}

/// What a live control cannot change in a running chain. Two settings with the
/// same shape differ only in control values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicShape {
    model: crate::config::NoiseModel,
    voice_gate: bool,
    voice_changer: bool,
    limiter: bool,
}

impl MicShape {
    /// `None` when the chain is not wanted at all.
    #[must_use]
    pub fn of(settings: &AppSettings) -> Option<Self> {
        let nr = &settings.noise_reduction;
        mic_chain_wanted(settings).then(|| Self {
            model: nr.model,
            voice_gate: nr.voice_gate_for(nr.model),
            voice_changer: voice_changer_on(settings),
            limiter: settings.gain_safety != crate::config::GainSafety::Unrestricted,
        })
    }
}

/// Tear down every mic-side flag in one go. Called by the simple-view
/// master switch and the Plasma applet `toggle-mic` action so a single
/// "off" click reaches all reasons the mic loader would stay alive —
/// default-on flags (`echo_cancel`, `stereo`) would otherwise keep it
/// running silently. Advanced view leaves the flags independent and
/// does not call this.
pub fn cascade_mic_off(settings: &mut AppSettings) {
    settings.noise_reduction.enabled = false;
    // `echo_cancel.enabled` is derived from the mode and the current output
    // route, and `services::echo::settle` re-derives it before the graph is
    // written, so the mode is what has to change. `mic_chain_wanted` counts the
    // flag; without this, one "off" click left the virtual source and the AEC
    // loader up on every machine with speakers.
    settings.echo_cancel.mode = EchoMode::Never;
    settings.echo_cancel.enabled = false;
    settings.gate.enabled = false;
    settings.hpf.enabled = false;
    settings.stereo.enabled = false;
    settings.equalizer.enabled = false;
    settings.compressor.enabled = false;
}

/// Does the current settings snapshot ask for *any* microphone
/// processing? When this returns `false` we skip writing the mic chain
/// config entirely so the user doesn't see a "Filter noise"
/// virtual source while every filter is off.
#[must_use]
pub fn mic_chain_wanted(settings: &AppSettings) -> bool {
    // EC alone is enough to keep the chain materialised: without the
    // smart filter we'd produce an `echo-cancel-source` that no app
    // would pick up, since recording apps target the default source.
    !settings.mic_bypass
        && (settings.noise_reduction.enabled
            || settings.gate.enabled
            || settings.hpf.enabled
            || voice_changer_on(settings)
            || settings.equalizer.shapes_anything()
            || settings.compressor.enabled
            || settings.echo_cancel.enabled)
}

/// True when the denoiser attenuates. The node itself is in every chain.
#[must_use]
pub fn ai_node_in_mic_chain(settings: &AppSettings) -> bool {
    !settings.mic_bypass && settings.noise_reduction.enabled
}

fn voice_changer_on(settings: &AppSettings) -> bool {
    settings.stereo.enabled && settings.stereo.mode == StereoMode::VoiceChanger
}

/// Voice gate depth while noise reduction is off. The plugin builds its gate
/// only when the depth is above 0 at start, so a gate the person switched on
/// is kept built at a depth nobody hears, and noise reduction comes back on
/// without a restart.
const VOICE_GATE_IDLE_DB: f64 = 0.01;

fn mic_nodes(settings: &AppSettings) -> Vec<Node> {
    // Two identical Butterworth biquads make a 24 dB/oct Linkwitz-Riley
    // rolloff, steep enough to matter on laptop microphones.
    let hpf = if settings.hpf.enabled {
        f64::from(settings.hpf.frequency)
    } else {
        HPF_OFF_HZ
    };
    let mut nodes = vec![
        Node::builtin("hpf_pre", LABEL_BQ_HIGHPASS).with_controls([("Freq", hpf), ("Q", 0.707)]),
        Node::builtin("hpf", LABEL_BQ_HIGHPASS).with_controls([("Freq", hpf), ("Q", 0.707)]),
        denoiser_node(settings),
        gate_node(settings),
        compressor_node(settings.compressor, settings.compressor.enabled),
    ];
    let gains = if settings.equalizer.enabled {
        settings.equalizer.effective_bands()
    } else {
        vec![0.0; EQ_BANDS_HZ.len()]
    };
    for (index, (freq, gain)) in EQ_BANDS_HZ.iter().zip(gains).enumerate() {
        nodes.push(
            Node::builtin(format!("eq{}", index + 1), LABEL_BQ_PEAKING).with_controls([
                ("Freq", f64::from(*freq)),
                ("Q", EQ_Q),
                ("Gain", f64::from(gain)),
            ]),
        );
    }
    if let Some((coeff, gain_db)) = pitch_controls(settings) {
        nodes.push(
            Node::ladspa("pitch", LADSPA_PITCH_SCALE, LABEL_PITCH_SCALE)
                .with_controls([("Pitch co-efficient", coeff)]),
        );
        nodes.push(
            Node::ladspa("pitch_gain", LADSPA_AMP, LABEL_AMP)
                .with_controls([("Amps gain (dB)", gain_db)]),
        );
    }
    nodes.extend(super::gain_safety::nodes(settings));
    nodes.push(Node::builtin("copy_l", LABEL_COPY));
    nodes.push(Node::builtin("copy_r", LABEL_COPY));
    nodes
}

/// One octave between bands; the peaks barely overlap.
const EQ_Q: f64 = 1.41;
const LABEL_BQ_PEAKING: &str = "bq_peaking";

/// SC4 controls, neutral when `enabled` is false: ratio 1 and no makeup leave
/// the level untouched whatever the detector reads.
pub(super) fn compressor_node(config: crate::config::CompressorConfig, enabled: bool) -> Node {
    let comp_d = config.ladspa_controls();
    let (threshold, ratio, makeup) = if enabled {
        (
            f64::from(comp_d.threshold_db),
            f64::from(comp_d.ratio),
            f64::from(comp_d.makeup_gain_db),
        )
    } else {
        (0.0, 1.0, 0.0)
    };
    Node::ladspa("compressor", LADSPA_SC4_MONO, LABEL_SC4_MONO).with_controls([
        ("RMS/peak", f64::from(comp_d.rms_peak)),
        ("Attack time (ms)", f64::from(comp_d.attack_ms)),
        ("Release time (ms)", f64::from(comp_d.release_ms)),
        ("Threshold level (dB)", threshold),
        ("Ratio (1:n)", ratio),
        ("Knee radius (dB)", f64::from(comp_d.knee_db)),
        ("Makeup gain (dB)", makeup),
    ])
}

/// The mic denoiser's `Min SNR gate (dB)`, with a second preset for when the
/// echo canceller runs upstream. Standalone, the gate is the "quiet pauses"
/// value ([`crate::config::NoiseReductionConfig::min_snr_gate_db`], ~-5.5 dB by default) — it needs to
/// gate hard to suppress noise. With the AEC active the echo is already removed,
/// so that aggressive gate only over-suppresses voice during double-talk; cap it
/// gentler (no more aggressive than -20 dB). AECMOS on the AEC+denoiser chain:
/// the cap recovers +0.28 double-talk / +0.15 near-end DEG-MOS over the
/// standalone gate, and echo does not regress (review AEC-01 / VOICE-01).
pub(crate) fn mic_min_snr_gate_db(settings: &AppSettings) -> f64 {
    let standalone = settings.noise_reduction.min_snr_gate_db();
    if settings.echo_cancel.enabled {
        standalone.min(-20.0)
    } else {
        standalone
    }
}

/// The selected denoiser. Off, it attenuates by 0 dB and its voice gate is
/// open, which passes the input through delayed by the model's latency.
fn denoiser_node(settings: &AppSettings) -> Node {
    let (plugin, label) = settings.noise_reduction.model.plugin_and_label();
    let (input, output) = settings.noise_reduction.model.attenuation_ports();
    Node::ladspa("ai", plugin, label)
        .with_ports(input, output)
        .with_controls(denoiser_controls(settings))
}

/// The selected denoiser's controls.
pub(super) fn denoiser_controls(settings: &AppSettings) -> Vec<(&'static str, f64)> {
    let nr = &settings.noise_reduction;
    let on = ai_node_in_mic_chain(settings);
    let atten_db = if on {
        nr.model.attenuation_db(nr.strength)
    } else {
        0.0
    };
    nr.attenuation_controls(atten_db, mic_min_snr_gate_db(settings))
        .into_iter()
        .chain(nr.voice_gate_controls())
        .map(|(control, value)| match control {
            "Voice gate depth (dB)" if !on && value > 0.0 => (control, VOICE_GATE_IDLE_DB),
            _ => (control, value),
        })
        .collect()
}

/// SWH `gate_1410`; `Output select = 1` is its bypass.
fn gate_node(settings: &AppSettings) -> Node {
    let gate_d = settings.gate.ladspa_controls();
    Node::ladspa("gate", LADSPA_SWH_GATE, LABEL_SWH_GATE).with_controls([
        ("Threshold (dB)", gate_d.threshold_db),
        ("Attack (ms)", gate_d.attack_ms),
        ("Hold (ms)", gate_d.hold_ms),
        ("Decay (ms)", gate_d.release_ms),
        ("Range (dB)", gate_d.range_db),
        ("LF key filter (Hz)", 200.0),
        ("HF key filter (Hz)", 6000.0),
        (
            "Output select (-1 = key listen, 0 = gate, 1 = bypass)",
            if settings.gate.enabled { 0.0 } else { 1.0 },
        ),
    ])
}

/// Pitch shifter coefficient + gain-compensation amplifier value when
/// the voice changer is engaged. `None` skips both nodes entirely so
/// the audio path stays free of the phase-vocoder STFT/iSTFT pass.
///
/// `width` is exponential: width=0.0 → 0.5x (deep), width=0.5 → 1.0x
/// (passthrough), width=1.0 → 2.0x (high). The calibrated gain curve gives
/// deep voices +dB to keep loudness and high voices a small attenuation to
/// avoid clipping.
fn pitch_controls(settings: &AppSettings) -> Option<(f64, f64)> {
    if !voice_changer_on(settings) {
        return None;
    }
    let width = f64::from(settings.stereo.width).clamp(0.0, 1.0);
    let coeff = if width == 0.0 {
        0.5
    } else if width == 0.5 {
        1.0
    } else if width == 1.0 {
        2.0
    } else {
        (0.5 * 4.0_f64.powf(width)).clamp(0.5, 2.0)
    };
    let gain_db = if coeff < 1.0 {
        (1.0 - coeff) * 20.0
    } else if coeff > 1.0 {
        -(coeff - 1.0) * 3.0
    } else {
        0.0
    };
    Some((coeff, gain_db))
}

fn mic_links(nodes: &[Node]) -> Vec<Link> {
    // Walk the linear part of the chain (every node except the stereo
    // fan-out copies) and emit a pairwise link using each node's
    // declared `input_port` / `output_port`. PipeWire fans one output
    // to many inputs, so the last linear node feeds both copies
    // directly.
    let linear: Vec<&Node> = nodes
        .iter()
        .filter(|n| n.name != "copy_l" && n.name != "copy_r")
        .collect();

    let mut links = Vec::with_capacity(linear.len() + 1);
    for pair in linear.windows(2) {
        let from = pair[0];
        let to = pair[1];
        links.push(Link::new(
            format!("{}:{}", from.name, from.output_port),
            format!("{}:{}", to.name, to.input_port),
        ));
    }
    if let Some(last) = linear.last() {
        let out = format!("{}:{}", last.name, last.output_port);
        links.push(Link::new(out.clone(), "copy_l:In"));
        links.push(Link::new(out, "copy_r:In"));
    }
    links
}

fn capture_props() -> String {
    // Capture side pulls audio into the graph. No `target.object`: the
    // smart-filter policy anchors it to the default hardware source, and the
    // echo-cancel routing hook moves it to `echo-cancel-source` while the
    // canceller runs.
    //
    // `node.passive = true` keeps PipeWire from spinning the filter
    // when no consumer is reading. Capture is mono: the chain downmixes
    // internally; stereo fan-out is on the playback side.
    //
    // The node name must stay in sync with [`MIC_CAPTURE_NODE_NAME`] —
    // live parameter updates target this name, not the outward-facing
    // `Audio/Source` wrapper.
    // `node.lock-quantum = true` keeps PipeWire from re-negotiating the
    // graph quantum while this chain is active. Without the lock, the
    // graph re-negotiates every time an app connects/disconnects (call
    // clients hot-plug capture streams), and the resulting buffer
    // re-allocations on a USB driver under load show up as the
    // crackle-correlated-with-remote-talk symptom. Per pipewire-props(7)
    // the lock auto-releases once this node deactivates, so devices
    // unrelated to this chain stay on their negotiated defaults. The
    // existing `node.pause-on-idle = false` is enough to ride out
    // brief unlink/relink cycles during a call without falling back
    // to `node.always-process` (which would burn CPU running the
    // denoiser 24/7 even when no app is capturing).
    [
        format!("node.name = \"{MIC_CAPTURE_NODE_NAME}\""),
        "node.passive = true".to_owned(),
        format!(
            "node.latency = \"{}\"",
            super::echo_cancel::AEC_NODE_LATENCY
        ),
        "node.pause-on-idle = false".to_owned(),
        "node.lock-quantum = true".to_owned(),
        "audio.rate = 48000".to_owned(),
        "audio.position = [ MONO ]".to_owned(),
    ]
    .join("\n")
}

fn playback_props(settings: &AppSettings) -> String {
    // Always declare `mic-biglinux` as a WirePlumber smart filter so it
    // inserts itself between every default-following recording app and
    // whichever source the user has picked in their audio manager. The
    // visible default stays the hw mic — KDE/pavucontrol show the
    // user's real device — but the audio apps read is filtered.
    //
    // With AEC on, the routing hook feeds the capture side from
    // `echo-cancel-source`, which is deliberately not a smart filter:
    //
    // ```text
    // app ← mic-biglinux (big.filter-microphone)
    //         ← echo-cancel-source
    //             ← user's selected hw mic
    // ```
    //
    // No `filter.smart.target` is set on playback: apps should keep
    // following the user-visible default source, with `mic-biglinux`
    // inserted transparently.
    //
    // Stereo fan-out (FL / FR via `copy_l` / `copy_r`) keeps apps that
    // require a two-channel source happy; the internal chain is mono
    // and the copies just duplicate the signal.
    let props = vec![
        format!("node.name = \"{MIC_NODE_NAME}\""),
        format!("node.description = \"{MIC_DESCRIPTION}\""),
        "media.class = Audio/Source".to_owned(),
        format!(
            "node.latency = \"{}\"",
            super::echo_cancel::AEC_NODE_LATENCY
        ),
        "node.pause-on-idle = false".to_owned(),
        "node.lock-quantum = true".to_owned(),
        "audio.rate = 48000".to_owned(),
        "audio.position = [ FL FR ]".to_owned(),
        "filter.smart = true".to_owned(),
        "filter.smart.targetable = true".to_owned(),
        "filter.smart.name = \"big.filter-microphone\"".to_owned(),
        format!("biglinux.model = {}", settings.noise_reduction.model as u8),
    ];
    props.join("\n")
}

#[cfg(test)]
mod tests;
