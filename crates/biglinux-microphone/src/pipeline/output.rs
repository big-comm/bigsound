//! The output filter: a sink BigSound moves chosen programs and browser tabs
//! into, and the chain that cleans what they play.
//!
//! The sink, `output-biglinux`, is a null sink the loader creates and keeps for
//! as long as the filter is wanted. The chain reads the sink's monitor and plays
//! the result into whatever device WirePlumber links it to: the default one,
//! where BigSound's device graph still processes it. A WirePlumber hook keeps
//! the sink from ever becoming the default, which would loop the chain into its
//! own input.
//!
//! The sink and the chain are separate nodes so the chain can be rebuilt
//! without the sink: a new model or channel mode reloads the chain behind the
//! sink, and the streams playing into the sink stay where they are. A
//! recreated sink would disconnect them, and Chromium-based browsers pause
//! HTMLMediaElement playback the moment their sink disappears.
//!
//! Because the denoisers are mono, the economical mono mode sums the stereo
//! input with the `mixer` builtin, processes one channel and fans it out with
//! two `copy` nodes:
//!
//! ```text
//! FL,FR → mixer → hpf → ai → gate → compressor → param_eq
//!                                                  ├→ copy_l → FL
//!                                                  └→ copy_r → FR
//! ```
//!
//! The stereo mode runs two such chains, one per channel. Every effect switch
//! is a live control on a node that stays in place; the denoiser model, the
//! channel mode and switching the denoiser itself change the graph and reload
//! the chain.

use std::fmt::Write as _;

use crate::config::{AppSettings, EQ_BAND_COUNT, EQ_BANDS_HZ, eq_preset_bands};

use super::graph::{Graph, Link};
use super::nodes::{
    LABEL_BQ_HIGHPASS, LABEL_COPY, LABEL_MIXER, LABEL_PARAM_EQ, LABEL_SC4_MONO, LABEL_SWH_GATE,
    LADSPA_SC4_MONO, LADSPA_SWH_GATE, Node,
};

/// `node.name` of the sink programs are moved into. BigSound targets it by
/// this name; renaming it breaks that contract.
pub const OUTPUT_NODE_NAME: &str = "output-biglinux";
/// The chain's input stream, which reads the sink's monitor and carries the
/// filter's live controls.
pub const OUTPUT_CAPTURE_NODE_NAME: &str = "output-biglinux-capture";
pub const OUTPUT_DESCRIPTION: &str = "BigLinux Output Filter";
/// The chain's args body and the sink's properties, both read by the
/// `biglinux-microphone-pwloader` that `biglinux-microphone-output.service`
/// starts.
pub const OUTPUT_CONF_FILE: &str = "output.args";
pub const OUTPUT_SINK_FILE: &str = "output-sink.args";

/// The sink's properties, as the JSON object `pwloader --node` reads.
#[must_use]
pub fn build_output_sink_props() -> String {
    // What sound menus show, in the language of whoever renders it.
    let description = gio::glib::dgettext(
        Some(crate::config::GETTEXT_PACKAGE),
        "Voice cleanup (BigLinux)",
    );
    let props = serde_json::json!({
        "factory.name": "support.null-audio-sink",
        "node.name": OUTPUT_NODE_NAME,
        "node.description": description.as_str(),
        "media.class": "Audio/Sink",
        "audio.position": "FL,FR",
        "node.virtual": "true",
        // The sink's volume reaches the chain, so its slider in a sound menu
        // changes what the person hears.
        "monitor.channel-volumes": "true",
    });
    format!("{props:#}\n")
}

/// Render the output filter-chain config text for the current settings.
#[must_use]
pub fn build_output_conf(settings: &AppSettings) -> String {
    if settings.output_filter.channel_mode == crate::config::OutputChannelMode::Stereo {
        return build_stereo_conf(settings);
    }
    let nodes = output_nodes(settings);
    let links = output_links(&nodes);

    let graph = Graph {
        description: OUTPUT_DESCRIPTION.into(),
        media_name: OUTPUT_DESCRIPTION.into(),
        nodes,
        links,
        // Apps write into the mixer's two `In` ports (FL and FR).
        inputs: vec!["mixer:In 1".into(), "mixer:In 2".into()],
        outputs: vec!["copy_l:Out".into(), "copy_r:Out".into()],
        capture_props: capture_props(),
        playback_props: playback_props(),
    };

    graph.render()
}

/// Two independent mono processors preserve left/right phase and panning.
/// Only the channel mode picks this or the mono variant below; the equalizer
/// and the neural processing never change it.
fn build_stereo_conf(settings: &AppSettings) -> String {
    let mono: Vec<Node> = output_nodes(settings)
        .into_iter()
        .filter(|node| !matches!(node.name.as_str(), "mixer" | "copy_l" | "copy_r"))
        .collect();
    let mut nodes = Vec::with_capacity(mono.len() * 2);
    let mut links = Vec::with_capacity(mono.len().saturating_sub(1) * 2);
    let mut inputs = Vec::with_capacity(2);
    let mut outputs = Vec::with_capacity(2);
    for prefix in ["", "right_"] {
        let chain: Vec<Node> = mono
            .iter()
            .cloned()
            .map(|mut node| {
                node.name = format!("{prefix}{}", node.name);
                node
            })
            .collect();
        if let (Some(first), Some(last)) = (chain.first(), chain.last()) {
            inputs.push(format!("{}:{}", first.name, first.input_port));
            outputs.push(format!("{}:{}", last.name, last.output_port));
        }
        for pair in chain.windows(2) {
            links.push(Link::new(
                format!("{}:{}", pair[0].name, pair[0].output_port),
                format!("{}:{}", pair[1].name, pair[1].input_port),
            ));
        }
        nodes.extend(chain);
    }
    Graph {
        description: OUTPUT_DESCRIPTION.into(),
        media_name: OUTPUT_DESCRIPTION.into(),
        nodes,
        links,
        inputs,
        outputs,
        capture_props: capture_props(),
        playback_props: playback_props(),
    }
    .render()
}

/// True when the output denoiser attenuates. Switched off, the node is a copy.
#[must_use]
pub fn output_ai_processing(settings: &AppSettings) -> bool {
    settings.output_filter.noise_reduction.enabled
}

/// Where a switched-off SWH `gate_1410` parks its threshold, under its
/// "Output select" bypass: the plugin's lowest. A value below it reads back
/// as -70 dB, and a live write of it never confirms.
pub(crate) const GATE_THRESHOLD_FLOOR_DB: f64 = -70.0;

fn output_nodes(settings: &AppSettings) -> Vec<Node> {
    let of = &settings.output_filter;
    let hpf_enabled = of.hpf.enabled;
    let gate_enabled = of.gate.enabled;
    let comp_enabled = of.compressor.enabled;
    let ai_processing = output_ai_processing(settings);

    let hpf_freq = if hpf_enabled {
        f64::from(of.hpf.frequency)
    } else {
        5.0
    };

    let nr = &of.noise_reduction;
    // A model change emits a different plugin, controls and port names; the
    // reconciler treats it as a restart.
    let denoiser = if nr.enabled {
        let atten_db = if ai_processing {
            nr.model.attenuation_db(nr.strength)
        } else {
            0.0
        };
        let (plugin, label) = nr.model.plugin_and_label();
        let (input, output) = nr.model.attenuation_ports();
        Node::ladspa("ai", plugin, label)
            .with_ports(input, output)
            .with_controls(nr.attenuation_controls(atten_db, nr.min_snr_gate_db()))
    } else {
        Node::builtin("ai", LABEL_COPY)
    };

    let gate_d = of.gate.ladspa_controls();
    let gate_threshold = if gate_enabled {
        gate_d.threshold_db
    } else {
        GATE_THRESHOLD_FLOOR_DB
    };

    let gate = Node::ladspa("gate", LADSPA_SWH_GATE, LABEL_SWH_GATE).with_controls([
        ("Threshold (dB)", gate_threshold),
        ("Attack (ms)", gate_d.attack_ms),
        ("Hold (ms)", gate_d.hold_ms),
        ("Decay (ms)", gate_d.release_ms),
        ("Range (dB)", gate_d.range_db),
        ("LF key filter (Hz)", 200.0),
        ("HF key filter (Hz)", 6000.0),
        (
            "Output select (-1 = key listen, 0 = gate, 1 = bypass)",
            if gate_enabled { 0.0 } else { 1.0 },
        ),
    ]);

    let compressor = compressor_node(of.compressor, comp_enabled);

    let mut nodes = vec![
        // FL + FR → mono. Both inputs feed channel 1 of the mixer; channel
        // 2 stays at gain 0 so it contributes nothing.
        Node::builtin("mixer", LABEL_MIXER).with_controls([("Gain 1", 0.5), ("Gain 2", 0.5)]),
        Node::builtin("hpf", LABEL_BQ_HIGHPASS).with_controls([("Freq", hpf_freq), ("Q", 0.707)]),
    ];
    nodes.extend([denoiser, gate, compressor, param_eq_node(settings)]);
    nodes.extend(super::gain_safety::nodes(settings));
    nodes.push(Node::builtin("copy_l", LABEL_COPY));
    nodes.push(Node::builtin("copy_r", LABEL_COPY));
    nodes
}

fn param_eq_node(settings: &AppSettings) -> Node {
    let of = &settings.output_filter;
    let eq = &of.equalizer;
    // The node stays in the graph with the equalizer off, flat, so the preset
    // does not bleed through.
    let bands: Vec<f32> = if !eq.enabled {
        vec![0.0; EQ_BAND_COUNT]
    } else if eq.bands.len() == EQ_BAND_COUNT {
        eq.bands.clone()
    } else {
        eq_preset_bands(&eq.preset).map_or_else(|| vec![0.0; EQ_BAND_COUNT], |a| a.to_vec())
    };

    let mut filter_config = String::from("config = {\n    filters = [\n");
    for (i, gain) in bands.iter().enumerate() {
        let freq = EQ_BANDS_HZ[i];
        let _ = writeln!(
            filter_config,
            "        {{ type = bq_peaking freq = {freq} gain = {gain:.2} q = 1.41 }}",
        );
    }
    filter_config.push_str("    ]\n}");

    Node::builtin("eq", LABEL_PARAM_EQ)
        .with_ports("In 1", "Out 1")
        .with_config(filter_config)
}

fn output_links(nodes: &[Node]) -> Vec<Link> {
    let linear: Vec<&Node> = nodes
        .iter()
        .filter(|node| !matches!(node.name.as_str(), "mixer" | "copy_l" | "copy_r"))
        .collect();
    let mut links = Vec::with_capacity(linear.len() + 2);
    if let Some(first) = linear.first() {
        links.push(Link::new(
            "mixer:Out",
            format!("{}:{}", first.name, first.input_port),
        ));
    }
    for pair in linear.windows(2) {
        links.push(Link::new(
            format!("{}:{}", pair[0].name, pair[0].output_port),
            format!("{}:{}", pair[1].name, pair[1].input_port),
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
    // The chain reads the sink's monitor. `node.dont-fallback`: before the sink
    // exists, a capture stream would otherwise fall back to the default source,
    // the microphone, and play it into the speakers. Passive, so an idle sink
    // can suspend.
    //
    // No `node.async`: async scheduling is *not* the resampler. A downstream
    // sink with a different negotiated rate (Bluetooth, USB) is reconciled by
    // PipeWire's own adapter/resampler regardless of this flag, and when the
    // device is another process's node (e.g. `jamesdsp_sink`), the async
    // producer keeps that consumer's data-loop fd hot every cycle, spinning its
    // RT thread to ~100% of a core with no extra work done. No explicit
    // `node.latency` / `node.lock-quantum` either: pinning a quantum forces a
    // buffer size the device may not have negotiated.
    [
        format!("node.name = \"{OUTPUT_CAPTURE_NODE_NAME}\""),
        format!("target.object = \"{OUTPUT_NODE_NAME}\""),
        "stream.capture.sink = true".to_owned(),
        "node.dont-fallback = true".to_owned(),
        "node.passive = true".to_owned(),
        "node.pause-on-idle = false".to_owned(),
        "audio.rate = 48000".to_owned(),
        "audio.channels = 2".to_owned(),
        "audio.position = [ FL FR ]".to_owned(),
    ]
    .join("\n")
}

fn playback_props() -> String {
    // No target: WirePlumber links the playback to the default device and
    // follows it when it changes. Passive, so the chain does not hold the
    // device awake while nothing plays. Same latency and async rationale as
    // the capture side.
    [
        format!("node.name = \"{OUTPUT_NODE_NAME}-out\""),
        "node.passive = true".to_owned(),
        "node.pause-on-idle = false".to_owned(),
        "audio.rate = 48000".to_owned(),
        "audio.channels = 2".to_owned(),
        "audio.position = [ FL FR ]".to_owned(),
        "stream.dont-remix = true".to_owned(),
    ]
    .join("\n")
}

/// SC4 controls, neutral when `enabled` is false: ratio 1 and no makeup leave
/// the level untouched whatever the detector reads.
fn compressor_node(config: crate::config::CompressorConfig, enabled: bool) -> Node {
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

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
