//! What the microphone app's command line reports and keeps running beside
//! the settings. The microphones' graphs, the echo canceler and the Voice
//! filter are BigSound's script's, from the entries `services::mirror`
//! publishes, and it tells what each holds in its runtime metadata: no unit
//! here runs them. The one process of the app's own is the level daemon.
use bigsound_core::metadata::{CANCELER, CLEANING, Capturing, Entries, Hosted};
use bigsound_core::microphone_chains::MicrophoneChains;
use serde_json::Value;

use super::pipewire;
use crate::config::AppSettings;
use crate::pipeline::{self, capture};

/// Configuration and observed endpoints are separate: an idle source is ready
/// for a client, whereas a saved switch alone says nothing about the graph.
/// What the microphone in use holds is what BigSound's script tells in
/// `capturing`, the echo canceler what it tells in `canceller` and the Voice
/// filter in `cleaning`; each unknown while it cannot be read.
pub fn status(settings: &AppSettings) -> Value {
    let graph = pipewire::graph_snapshot();
    let runtime = bigsound_core::sound::read_runtime(super::mirror::IDENTITY)
        .ok()
        .flatten();
    let chains = bigsound_core::state_files::Files::read()
        .ok()
        .map(|files| files.microphone_chains);
    status_from_graph(
        settings,
        graph.as_deref().ok(),
        runtime.as_ref(),
        chains.as_ref(),
    )
}

/// The control whose value tells whether the denoiser in a graph attenuates.
const ATTENUATION: &str = "voice:Attenuation Limit (dB)";

/// The settings the microphone in use plays: its own chain when it has one,
/// and `None` while BigSound's files cannot be read.
fn played_settings(
    settings: &AppSettings,
    key: Option<&str>,
    chains: Option<&MicrophoneChains>,
) -> Option<AppSettings> {
    match (key, chains) {
        (Some(key), Some(chains)) => super::mirror::microphone_settings(settings, chains, key)
            .ok()
            .map(|(played, _)| played.runtime_settings()),
        (None, Some(_)) => Some(settings.runtime_settings()),
        (_, None) => None,
    }
}

/// Whether the filtered microphone's chain denoises, unless a converter
/// running its graph reports an attenuation other than the saved one.
fn denoising(played: &AppSettings, converters: [Option<&Value>; 2]) -> Option<bool> {
    // A converter reports its graph's controls while it runs: one that
    // reports another attenuation has not taken the saved choice. The graph
    // is in the microphone's converter, or the canceler's while it captures
    // the microphone.
    let wanted = capture::params(played).get(ATTENUATION).copied();
    let running = converters
        .into_iter()
        .flatten()
        .find_map(|node| pipewire::live_control(node, ATTENUATION));
    let stale = matches!((wanted, running), (Some(wanted), Some(running)) if (wanted - running).abs() >= 1e-3);
    (!stale).then(|| pipeline::ai_node_in_mic_chain(played))
}

fn status_from_graph(
    settings: &AppSettings,
    graph: Option<&[Value]>,
    told: Option<&Entries>,
    chains: Option<&MicrophoneChains>,
) -> Value {
    let capturing = told.map(Capturing::told);
    let canceler = told.and_then(|told| Hosted::told(told, CANCELER));
    let cleaning = told.and_then(|told| Hosted::told(told, CLEANING));
    let runtime = settings.runtime_settings();
    let node = |name: &str| {
        let mut nodes = graph.unwrap_or_default().iter().filter(|object| {
            object["type"] == "PipeWire:Interface:Node"
                && object["info"]["props"]["node.name"] == name
        });
        let node = nodes.next();
        if nodes.next().is_none() { node } else { None }
    };
    let microphone = graph.and_then(crate::services::microphone::selected_source_name);
    let source = microphone.as_deref().and_then(node);
    let props = source.map(|node| &node["info"]["props"]);
    let told = microphone
        .as_deref()
        .zip(capturing.as_ref())
        .and_then(|(name, capturing)| Capturing::of(capturing, name));
    let filtered = told.is_some_and(|(_, told)| told.graph == capture::VOICE_GRAPH);
    let played = played_settings(settings, told.map(|(key, _)| key.as_str()), chains);
    let denoising = filtered
        .then(|| denoising(played.as_ref()?, [source, node(pipeline::EC_SOURCE_NAME)]))
        .flatten();
    let model = told
        .and_then(|(_, told)| told.model.as_deref())
        .and_then(capture::graph_parts)
        .and_then(|(model, _)| model)
        .map(u8::from);
    // A mark keeps the filters out of the microphone in use, or the
    // canceler out, until BigSound's Try again; anything else that leaves
    // it unfiltered (none in use, Bluetooth, every filter off) is no fault.
    let fault = told
        .and_then(|(_, told)| told.fault.as_deref())
        .or_else(|| canceler.as_ref()?.fault.as_deref());
    let hosted = |told: &Hosted| serde_json::json!({ "loaded": told.loaded, "reason": told.reason, "fault": told.fault });
    serde_json::json!({
        "settings": settings,
        // The applet's switch, which `set mic` writes.
        "mic_enabled": capture::mic_chain_wanted(&runtime),
        // BigSound sends a program or a stream through the Voice filter.
        "output_enabled": cleaning.as_ref().is_some_and(|told| told.loaded || told.reason != "none"),
        "audio_available": graph.is_some(),
        "mic_running": filtered,
        "mic_fault": fault,
        "output_running": cleaning.as_ref().is_some_and(|told| told.loaded),
        "aec_running": canceler.as_ref().is_some_and(|told| told.loaded),
        "canceller": canceler.as_ref().map(hosted),
        "voice_filter": cleaning.as_ref().map(hosted),
        "mic_state": source.and_then(|node| node["info"]["state"].as_str()),
        "mic_serial": props.and_then(|props| props["object.serial"].as_u64()
            .map(|serial| serial.to_string())
            .or_else(|| props["object.serial"].as_str().map(str::to_owned))),
        "effective_model": if denoising == Some(true) { model } else { None },
        // Why that model is not the one chosen: VoxLock lacks its plugin or a voice.
        "model_fallback": told.and_then(|(_, told)| told.fallback.as_deref()),
        "denoising": denoising,
        "bigsound_installed": bigsound_installed(),
    })
}

/// BigSound applies the output filter per program; its desktop entry, where
/// the XDG data directories put it, says it is installed.
fn bigsound_installed() -> bool {
    let system = std::env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    big_os_kit::settings::data_home_checked()
        .into_iter()
        .chain(std::env::split_paths(&system))
        .any(|dir| {
            dir.join("applications/com.bigcommunity.BigSound.desktop")
                .is_file()
        })
}

/// Run the level daemon exactly while it has something to do: it exists
/// for devices whose owner drew a window by speaking close and far.
///
/// It is not part of the audio path, so failing to start it is not a reason to
/// report the settings as unapplied. It is logged and left for the next
/// reconcile.
pub fn apply(settings: &AppSettings) {
    let unit = pipewire::AGC_UNIT;
    let wanted = settings.mic_calibration.any_window();
    if let Err(error) = pipewire::set_unit_running(unit, wanted) {
        log::warn!(
            "{unit} could not be {}: {error}",
            if wanted { "started" } else { "stopped" }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MicrophoneChain, NoiseModel};

    const MICROPHONE: &str = "alsa_input.usb-mic.mono";

    /// The status with no microphone keeping its own chain.
    fn status_of(settings: &AppSettings, graph: Option<&[Value]>, told: Option<&Entries>) -> Value {
        status_from_graph(settings, graph, told, Some(&MicrophoneChains::default()))
    }

    /// The microphone in use with its own chain is judged by it: at half
    /// strength it attenuates 8.3 dB, where the app's settings ask 30.
    #[test]
    fn status_judges_by_own_chain() {
        let settings = AppSettings::default();
        let mut own = settings.clone();
        own.noise_reduction.strength = 0.5;
        let mut chains = MicrophoneChains::default();
        chains
            .set(
                &format!("{MICROPHONE}::analog-input-mic"),
                MicrophoneChain::of(&own).to_chain(),
            )
            .unwrap();
        let voice = told(capture::VOICE_GRAPH, Some("dfn3"), None);
        let status = |attenuation| {
            status_from_graph(
                &settings,
                Some(&graph_with(Some(attenuation))),
                Some(&voice),
                Some(&chains),
            )["denoising"]
                .clone()
        };
        assert_eq!(status(8.3), true);
        assert!(
            status(30.0).is_null(),
            "the app's attenuation is stale here"
        );
        let unread = status_from_graph(&settings, Some(&graph_with(Some(8.3))), Some(&voice), None);
        assert!(unread["denoising"].is_null() && unread["mic_running"] == true);
    }

    /// A graph whose default source is [`MICROPHONE`], its Props reporting
    /// `attenuation` when given.
    fn graph_with(attenuation: Option<f64>) -> Vec<Value> {
        let mut microphone = serde_json::json!({"type": "PipeWire:Interface:Node", "info": {
            "state": "idle", "props": {"node.name": MICROPHONE, "media.class": "Audio/Source",
                "object.serial": 42}
        }});
        if let Some(value) = attenuation {
            microphone["info"]["params"] =
                serde_json::json!({"Props": [{"params": [ATTENUATION, value]}]});
        }
        vec![
            serde_json::json!({"id": 1, "type": "PipeWire:Interface:Metadata",
                "props": {"metadata.name": "default"},
                "metadata": [{"subject": 0, "key": "default.audio.source", "value": {"name": MICROPHONE}}]}),
            microphone,
        ]
    }

    /// What BigSound's script tells: the microphone plays `graph` of
    /// `model`, and the canceler, when given.
    fn told(graph: &str, model: Option<&str>, canceler: Option<Value>) -> Entries {
        let mut capturing = serde_json::json!({ "graph": graph });
        if let Some(model) = model {
            capturing["model"] = model.into();
        }
        let key = format!("{MICROPHONE}::analog-input-mic");
        let mut entries = Entries::from([(
            bigsound_core::metadata::CAPTURING.to_owned(),
            serde_json::json!({ key: capturing }).to_string(),
        )]);
        if let Some(canceler) = canceler {
            entries.insert(
                bigsound_core::metadata::CANCELER.to_owned(),
                canceler.to_string(),
            );
        }
        entries
    }

    #[test]
    fn status_reports_what_the_microphone_holds() {
        let settings = AppSettings::default();
        let voice = told(capture::VOICE_GRAPH, Some("dfn3"), None);
        let ready = status_of(&settings, Some(&graph_with(Some(30.0))), Some(&voice));
        assert_eq!(ready["mic_running"], true);
        assert_eq!(ready["effective_model"], 11);
        assert_eq!(ready["denoising"], true);
        assert_eq!(ready["mic_serial"], "42");
        assert_eq!(ready["mic_state"], "idle");
        // A suspended converter reports no controls: what the script tells stands.
        let suspended = status_of(&settings, Some(&graph_with(None)), Some(&voice));
        assert_eq!(suspended["denoising"], true);
        // A graph still carrying another attenuation has not taken the saved choice.
        let pending = status_of(&settings, Some(&graph_with(Some(0.0))), Some(&voice));
        assert!(pending["denoising"].is_null() && pending["effective_model"].is_null());
        let mut off = settings.clone();
        off.noise_reduction.enabled = false;
        off.compressor.enabled = true;
        let quiet = status_of(&off, Some(&graph_with(Some(0.0))), Some(&voice));
        assert_eq!(quiet["denoising"], false);
        let original = told(bigsound_core::metadata::ORIGINAL_GRAPH, None, None);
        let unfiltered = status_of(&settings, Some(&graph_with(None)), Some(&original));
        assert_eq!(unfiltered["mic_running"], false);
        assert!(unfiltered["denoising"].is_null());
        let unknown = status_of(&settings, Some(&graph_with(None)), None);
        assert_eq!(unknown["mic_running"], false);
        assert_eq!(
            status_of(&settings, None, Some(&voice))["audio_available"],
            false
        );
    }

    /// Only my voice after the noise filter plays `dfn3-voxlock`, whose noise
    /// model is DFN3; VoxLock alone runs none.
    #[test]
    fn status_reads_the_model_before_voxlock() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.only_my_voice = true;
        let chained = told(capture::VOICE_GRAPH, Some("dfn3-voxlock"), None);
        let status = status_of(&settings, Some(&graph_with(Some(30.0))), Some(&chained));
        assert_eq!(status["effective_model"], u8::from(NoiseModel::Dfn3));
        let alone = told(capture::VOICE_GRAPH, Some(capture::VOXLOCK_GRAPH), None);
        let status = status_of(&settings, Some(&graph_with(Some(30.0))), Some(&alone));
        assert!(status["effective_model"].is_null());
    }

    /// While the canceler captures the microphone, the graph and its
    /// controls are in `echo-cancel-source`'s converter.
    #[test]
    fn status_reads_the_canceler_graph() {
        let settings = AppSettings::default();
        let mut graph = graph_with(None);
        graph.push(
            serde_json::json!({"type": "PipeWire:Interface:Node", "info": {
                "state": "running", "props": {"node.name": pipeline::EC_SOURCE_NAME},
                "params": {"Props": [{"params": [ATTENUATION, 0.0]}]}
            }}),
        );
        let voice = told(capture::VOICE_GRAPH, Some("dfn3"), None);
        assert!(status_of(&settings, Some(&graph), Some(&voice))["denoising"].is_null());
        graph[2]["info"]["params"]["Props"][0]["params"][1] = 30.0.into();
        assert_eq!(
            status_of(&settings, Some(&graph), Some(&voice))["denoising"],
            true
        );
    }

    /// Whether the canceler runs, and why, is what BigSound's script tells
    /// in `canceller`; nothing told is not running.
    #[test]
    fn status_reports_what_the_canceler_tells() {
        let settings = AppSettings::default();
        let graph = graph_with(None);
        let status = |canceler| {
            let told = told(capture::VOICE_GRAPH, Some("dfn3"), canceler);
            status_of(&settings, Some(&graph), Some(&told))
        };
        let loaded = status(Some(
            serde_json::json!({"loaded": true, "reason": "speakers"}),
        ));
        assert_eq!(loaded["aec_running"], true);
        assert_eq!(
            loaded["canceller"],
            serde_json::json!({"loaded": true, "reason": "speakers", "fault": null})
        );
        let refused =
            serde_json::json!({"loaded": false, "reason": "fault", "fault": "spa_aec_gtcrn"});
        let faulted = status(Some(refused.clone()));
        assert_eq!(faulted["aec_running"], false);
        assert_eq!(faulted["canceller"], refused);
        let untold = status(None);
        assert_eq!(untold["aec_running"], false);
        assert!(untold["canceller"].is_null());
    }

    /// `mic_enabled` reads what `set mic` writes: every microphone filter,
    /// echo removal among them, so turning it on reads on, and off reads off.
    #[test]
    fn mic_switch_reads_what_it_writes() {
        use crate::config::EchoMode;
        let enabled =
            |settings: &AppSettings| status_of(settings, None, None)["mic_enabled"].clone();
        let mut echo_only = AppSettings::default();
        echo_only.noise_reduction.enabled = false;
        assert_eq!(echo_only.echo_cancel.mode, EchoMode::Automatic);
        assert_eq!(enabled(&echo_only), true, "echo removal runs");
        let mut nothing = echo_only.clone();
        nothing.echo_cancel.mode = EchoMode::Never;
        assert_eq!(enabled(&nothing), false);
        for settings in [echo_only, nothing] {
            let mut switched = settings.clone();
            switched.set_microphone_enabled(true);
            assert_eq!(enabled(&switched), true, "{settings:?}");
            switched.set_microphone_enabled(false);
            assert_eq!(enabled(&switched), false, "{settings:?}");
        }
    }

    /// `mic_fault` names the mark that keeps the filters out of the
    /// microphone in use, or the echo canceler out; a microphone without a
    /// graph and without a mark, or none BigSound's script handles, is no
    /// fault.
    #[test]
    fn status_tells_a_fault_apart() {
        let settings = AppSettings::default();
        let graph = graph_with(None);
        let mut marked = told(bigsound_core::metadata::ORIGINAL_GRAPH, None, None);
        let key = format!("{MICROPHONE}::analog-input-mic");
        marked.insert(
            bigsound_core::metadata::CAPTURING.to_owned(),
            serde_json::json!({ key: {"graph": "original", "fault": "deep_filter_net3_rs_mono"} })
                .to_string(),
        );
        let fault =
            |told: &Entries| status_of(&settings, Some(&graph), Some(told))["mic_fault"].clone();
        assert_eq!(fault(&marked), "deep_filter_net3_rs_mono");
        let canceler = told(
            capture::VOICE_GRAPH,
            Some("dfn3"),
            Some(serde_json::json!({"loaded": false, "reason": "fault", "fault": "spa_aec_gtcrn"})),
        );
        assert_eq!(fault(&canceler), "spa_aec_gtcrn");
        let original = told(bigsound_core::metadata::ORIGINAL_GRAPH, None, None);
        assert!(fault(&original).is_null());
        assert!(fault(&Entries::new()).is_null());
    }

    /// The window's output row reads `output_enabled` (BigSound sends
    /// something through the voice filter) and `output_running` from what
    /// BigSound's script tells in `cleaning`.
    #[test]
    fn status_reports_voice_filter_cleaning() {
        let settings = AppSettings::default();
        let graph = graph_with(None);
        let status = |cleaning: Option<Value>| {
            let mut told = told(capture::VOICE_GRAPH, Some("dfn3"), None);
            if let Some(cleaning) = cleaning {
                told.insert(CLEANING.to_owned(), cleaning.to_string());
            }
            let status = status_of(&settings, Some(&graph), Some(&told));
            (
                status["output_enabled"].clone(),
                status["output_running"].clone(),
            )
        };
        let shown = |loaded: bool, reason: &str| {
            status(Some(
                serde_json::json!({"loaded": loaded, "reason": reason}),
            ))
        };
        assert_eq!(shown(true, "chosen"), (true.into(), true.into()));
        assert_eq!(shown(false, "none"), (false.into(), false.into()));
        assert_eq!(shown(false, "fault"), (true.into(), false.into()));
        assert_eq!(status(None), (false.into(), false.into()));
    }
}
