//! Reconcile saved intent, live controls and independently recoverable services.
//!
//! Call on a worker while holding SettingsLock. Unknown graph state is not
//! absence. A failed controls-only write must not destroy an existing endpoint;
//! leave the desired configuration pending and report the failure instead.
//! The microphones' graphs are BigSound's script's, from the entries
//! [`super::mirror`] publishes: no unit here runs them.
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bigsound_core::metadata::Capturing;
use serde_json::Value;

use super::pipewire::{self, LiveOutcome, UpdateTargets};
use crate::config::{AppSettings, NoiseModel};
use crate::pipeline::{self, capture};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Observed {
    pub output_present: bool,
    pub aec_present: bool,
}

impl Observed {
    fn wanted(settings: &AppSettings) -> Self {
        Self {
            output_present: settings.output_filter.requested,
            aec_present: settings.echo_cancel.enabled,
        }
    }
}

pub fn observe() -> io::Result<Observed> {
    pipewire::graph_snapshot().map(|graph| from_graph(&graph))
}

/// Configuration and observed endpoints are separate: an idle source is ready
/// for a client, whereas a saved switch alone says nothing about the graph.
/// What the microphone in use holds is what BigSound's script tells in
/// `capturing`, unknown while it cannot be read.
pub fn status(settings: &AppSettings) -> Value {
    let graph = pipewire::graph_snapshot();
    let capturing = bigsound_core::sound::read_runtime(super::mirror::IDENTITY)
        .ok()
        .flatten()
        .map(|runtime| Capturing::told(&runtime));
    status_from_graph(settings, graph.as_deref().ok(), capturing.as_ref())
}

/// The control whose value tells whether the denoiser in a graph attenuates.
const ATTENUATION: &str = "voice:Attenuation Limit (dB)";

fn status_from_graph(
    settings: &AppSettings,
    graph: Option<&[Value]>,
    capturing: Option<&BTreeMap<String, Capturing>>,
) -> Value {
    let runtime = settings.runtime_settings();
    let observed = graph.map(from_graph).unwrap_or_default();
    let node = |name: &str| {
        let mut nodes = graph.unwrap_or_default().iter().filter(|object| {
            object["type"] == "PipeWire:Interface:Node"
                && object["info"]["props"]["node.name"] == name
        });
        let node = nodes.next();
        if nodes.next().is_none() { node } else { None }
    };
    let microphone = graph.and_then(crate::services::echo::selected_source_name);
    let source = microphone.as_deref().and_then(node);
    let props = source.map(|node| &node["info"]["props"]);
    let told = microphone
        .as_deref()
        .zip(capturing)
        .and_then(|(name, capturing)| super::mirror::capturing_of(capturing, name));
    let filtered = told.is_some_and(|told| told.graph == capture::VOICE_GRAPH);
    // A converter reports its graph's controls while it runs: one that
    // reports another attenuation has not taken the saved choice. The graph
    // is in the microphone's converter, or the canceller's while it captures
    // the microphone.
    let wanted = capture::params(&runtime).get(ATTENUATION).copied();
    let running = [source, node(pipeline::EC_SOURCE_NAME)]
        .into_iter()
        .flatten()
        .find_map(|node| pipewire::live_control(node, ATTENUATION));
    let stale = matches!((wanted, running), (Some(wanted), Some(running)) if (wanted - running).abs() >= 1e-3);
    let denoising = (filtered && !stale).then(|| pipeline::ai_node_in_mic_chain(&runtime));
    let model = told
        .and_then(|told| told.model.as_deref())
        .and_then(NoiseModel::parse)
        .map(u8::from);
    serde_json::json!({
        "settings": settings,
        "mic_enabled": capture::filter_wanted(&runtime),
        "output_enabled": settings.output_filter.requested,
        "audio_available": graph.is_some(),
        "mic_running": filtered,
        "output_running": observed.output_present,
        "aec_running": observed.aec_present,
        "mic_state": source.and_then(|node| node["info"]["state"].as_str()),
        "mic_serial": props.and_then(|props| props["object.serial"].as_u64()
            .map(|serial| serial.to_string())
            .or_else(|| props["object.serial"].as_str().map(str::to_owned))),
        "effective_model": if denoising == Some(true) { model } else { None },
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
    dirs::data_dir()
        .into_iter()
        .chain(std::env::split_paths(&system))
        .any(|dir| {
            dir.join("applications/com.bigcommunity.BigSound.desktop")
                .is_file()
        })
}

/// The output filter's contract with BigSound: whether it was asked for,
/// whether its sink and chain are in the graph (`null` when the graph cannot
/// be read), and its settings in the words `set` takes.
pub fn output_status(settings: &AppSettings) -> Value {
    let graph = pipewire::graph_snapshot();
    output_status_from_graph(settings, graph.as_deref().ok())
}

fn output_status_from_graph(settings: &AppSettings, graph: Option<&[Value]>) -> Value {
    let output = &settings.output_filter;
    serde_json::json!({
        "contract": OUTPUT_CONTRACT,
        "version": crate::config::app_version(),
        "requested": output.requested,
        "running": graph.map(|graph| from_graph(graph).output_present),
        "sink": pipeline::OUTPUT_NODE_NAME,
        "model": output.noise_reduction.model.word(),
        "intensity": (output.noise_reduction.strength * 100.0).round() as u8,
        "channels": output.channel_mode,
    })
}

/// Raised when a field, verb or node name BigSound relies on changes meaning.
pub const OUTPUT_CONTRACT: u32 = 1;

fn from_graph(graph: &[Value]) -> Observed {
    let nodes: HashSet<&str> = graph
        .iter()
        .filter(|object| object["type"] == "PipeWire:Interface:Node")
        .filter(|object| {
            matches!(
                object["info"]["state"].as_str(),
                Some("running" | "idle" | "suspended")
            )
        })
        .filter_map(|object| object["info"]["props"]["node.name"].as_str())
        .collect();
    Observed {
        output_present: nodes.contains(pipeline::OUTPUT_NODE_NAME)
            && nodes.contains(pipeline::OUTPUT_CAPTURE_NODE_NAME),
        aec_present: nodes.contains(pipeline::EC_SOURCE_NAME),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Keep,
    Restart,
    /// Rebuild the output chain behind a sink that stays.
    Reload,
    Stop,
}

fn action(
    wanted: bool,
    present: bool,
    was_wanted: bool,
    changed: bool,
    force: bool,
    pushed: bool,
) -> Action {
    if !wanted {
        if force || present || was_wanted {
            Action::Stop
        } else {
            Action::Keep
        }
    } else if force || changed || !present || !pushed {
        Action::Restart
    } else {
        Action::Keep
    }
}

#[derive(Debug, Clone, Copy)]
struct Changes {
    output: bool,
    output_topology: bool,
    /// The canceller's arguments changed: its settings, or the microphone
    /// it captures and is the smart filter of.
    canceller: bool,
    force: bool,
}

impl Changes {
    fn between(
        previous: Option<&AppSettings>,
        settings: &AppSettings,
        canceller_args: bool,
        force: bool,
    ) -> Self {
        Self {
            // These are graph projections, not window/UI preferences.
            output: previous.is_none_or(|old| {
                pipeline::build_output_conf_for(old) != pipeline::build_output_conf_for(settings)
            }),
            output_topology: output_topology_changed(previous, settings),
            canceller: canceller_args
                || previous.is_some_and(|old| {
                    old.echo_cancel.gtcrn_async_delay != settings.echo_cancel.gtcrn_async_delay
                        || old.echo_cancel.gtcrn_track_delay
                            != settings.echo_cancel.gtcrn_track_delay
                        || old.echo_cancel.gtcrn_hb_guard != settings.echo_cancel.gtcrn_hb_guard
                        || old.echo_cancel.gtcrn_reference_bypass
                            != settings.echo_cancel.gtcrn_reference_bypass
                }),
            force: force || previous.is_some_and(|old| old.runtime != settings.runtime),
        }
    }

    fn live_targets(self, settings: &AppSettings) -> UpdateTargets {
        UpdateTargets {
            output: !self.force
                && self.output
                && !self.output_topology
                && settings.output_filter.requested,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Plan {
    aec: Action,
    output: Action,
}

impl Plan {
    fn new(
        settings: &AppSettings,
        previous: Option<&AppSettings>,
        observed: Observed,
        changes: Changes,
        live: LiveOutcome,
    ) -> Self {
        Self {
            aec: action(
                settings.echo_cancel.enabled,
                observed.aec_present,
                previous.is_some_and(|s| s.echo_cancel.enabled),
                changes.canceller,
                changes.force,
                true,
            ),
            // Streams moved into the sink stay only while the sink does, so a
            // running output takes a new graph as a reload, except in a repair.
            output: match action(
                settings.output_filter.requested,
                observed.output_present,
                previous.is_some_and(|s| s.output_filter.requested),
                changes.output_topology && changes.output,
                changes.force,
                live.output_pushed || !changes.output,
            ) {
                Action::Restart if observed.output_present && !changes.force => Action::Reload,
                output => output,
            },
        }
    }

    fn changed(self) -> bool {
        [self.aec, self.output]
            .iter()
            .any(|step| *step != Action::Keep)
    }
}

fn baseline_path() -> PathBuf {
    dirs::runtime_dir()
        .map_or_else(crate::config::config_dir, |path| {
            path.join("biglinux-microphone")
        })
        .join("last-applied.json")
}

// A genuinely absent node can be repaired; a live/suspended node must not be
// replaced merely because a parameter write/read-back failed. Explicit repair
// has no live targets, so remains available through the normal forced path.
fn live_update_pending(targets: UpdateTargets, observed: Observed, live: LiveOutcome) -> bool {
    targets.output && observed.output_present && !live.output_pushed
}

/// The arguments of the loaders, with the canceller the smart filter of the
/// microphone `graph` selects; whether the canceller's changed.
fn write_args(settings: &AppSettings, graph: &[Value]) -> io::Result<bool> {
    let microphone = crate::services::echo::selected_source_name(graph);
    pipeline::apply(settings, microphone.as_deref())
}

pub fn apply(settings: &AppSettings, force: bool) -> io::Result<()> {
    let settings = settings.runtime_settings();
    let previous: Option<AppSettings> = std::fs::read(baseline_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    // A failed observation cannot justify stopping a graph that may still be
    // carrying a call. Desired args are persisted, but not marked applied.
    let graph = match pipewire::graph_snapshot() {
        Ok(graph) => graph,
        Err(error) => {
            pipeline::apply(&settings, None)?;
            return Err(error);
        }
    };
    let canceller_args = write_args(&settings, &graph)?;
    let changes = Changes::between(previous.as_ref(), &settings, canceller_args, force);
    let observed = from_graph(&graph);
    let targets = changes.live_targets(&settings);
    let report = pipewire::apply_live_to_graph(&settings, &graph, targets);
    for failure in &report.failures {
        log::warn!("{failure}; live update not confirmed");
    }
    if live_update_pending(targets, observed, report.pushed) {
        let detail = if report.failures.is_empty() {
            "the existing node is not ready to accept controls".to_owned()
        } else {
            report.failures.join("; ")
        };
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("Audio settings pending; the output was not restarted: {detail}"),
        ));
    }
    let plan = Plan::new(
        &settings,
        previous.as_ref(),
        observed,
        changes,
        report.pushed,
    );
    let result = execute_plan(plan, Observed::wanted(&settings), &mut NativeBackend);
    if let Err(error) = result {
        let mut causes = report.failures;
        causes.push(error.to_string());
        return Err(io::Error::other(causes.join("; ")));
    }
    reconcile_feature_daemons(&settings);
    let bytes = serde_json::to_vec(&settings).map_err(io::Error::other)?;
    let path = baseline_path();
    if !std::fs::read(&path).is_ok_and(|existing| existing == bytes) {
        crate::config::atomic_write_private(&path, &bytes)?;
    }
    Ok(())
}

/// Run the two feature daemons exactly while their feature is on.
///
/// Neither is part of the audio path, so failing to start one is not a reason to
/// report the settings as unapplied — the filters the user asked for are already
/// running by this point. It is logged and left for the next reconcile.
///
/// Route watching is pointless in `Never`: every graph event would be parsed to
/// reach a decision that is always "do nothing".
fn reconcile_feature_daemons(settings: &AppSettings) {
    use crate::config::EchoMode;
    for (unit, wanted) in [
        // The level daemon exists for devices whose owner drew a window by
        // speaking close and far. With no such device there is nothing for it to
        // stay resident for.
        (
            pipewire::AGC_UNIT,
            settings
                .mic_calibration
                .devices
                .values()
                .any(|d| d.window().is_some()),
        ),
        (
            pipewire::ROUTE_UNIT,
            settings.echo_cancel.mode != EchoMode::Never,
        ),
    ] {
        if let Err(error) = pipewire::set_unit_running(unit, wanted) {
            log::warn!(
                "{unit} could not be {}: {error}",
                if wanted { "started" } else { "stopped" }
            );
        }
    }
}

/// Restart the canceller after a route change, under the same lock as settings
/// updates, with its arguments written again: the microphone it captures and
/// is the smart filter of is part of the route.
pub fn reprime_aec() -> io::Result<()> {
    let _guard = crate::config::storage::SettingsLock::acquire()?;
    let settings = AppSettings::load_strict()?.runtime_settings();
    if !settings.echo_cancel.enabled {
        return Ok(());
    }
    write_args(&settings, &pipewire::graph_snapshot()?)?;
    execute_plan(
        Plan {
            aec: Action::Restart,
            output: Action::Keep,
        },
        Observed::wanted(&settings),
        &mut NativeBackend,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chain {
    Aec,
    Output,
}

trait Backend {
    fn service(&mut self, chain: Chain, action: Action) -> io::Result<()>;
    fn wait_state(&mut self, wanted: Observed) -> io::Result<()>;
}

struct NativeBackend;

impl Backend for NativeBackend {
    fn service(&mut self, chain: Chain, action: Action) -> io::Result<()> {
        match (chain, action) {
            (_, Action::Keep) => Ok(()),
            (Chain::Aec, Action::Restart | Action::Reload) => pipewire::restart_aec_service(),
            (Chain::Aec, Action::Stop) => pipewire::stop_aec_service(),
            (Chain::Output, Action::Restart) => pipewire::restart_output_service(),
            (Chain::Output, Action::Reload) => reload_output_chain(),
            (Chain::Output, Action::Stop) => pipewire::stop_output_service(),
        }
    }
    fn wait_state(&mut self, wanted: Observed) -> io::Result<()> {
        wait_for(
            |state| state == wanted,
            "audio services did not reach the requested state",
        )
    }
}

/// Each chain is independent: the output does not wait for the canceller.
fn execute_plan(plan: Plan, wanted: Observed, backend: &mut impl Backend) -> io::Result<()> {
    let mut failures = Vec::new();
    for (chain, action, label) in [
        (Chain::Aec, plan.aec, "echo cancellation"),
        (Chain::Output, plan.output, "output"),
    ] {
        if let Err(error) = backend.service(chain, action) {
            failures.push(format!("{label}: {error}"));
        }
    }
    if plan.changed()
        && let Err(error) = backend.wait_state(wanted)
    {
        failures.push(error.to_string());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(failures.join("; ")))
    }
}

/// The reload is a signal the loader handles after `systemctl` returns, so it
/// is done when a chain node of another generation is in the graph.
fn reload_output_chain() -> io::Result<()> {
    let serial = |graph: &[Value]| {
        let mut nodes = graph.iter().filter(|object| {
            object["type"] == "PipeWire:Interface:Node"
                && object["info"]["props"]["node.name"] == pipeline::OUTPUT_CAPTURE_NODE_NAME
        });
        let serial = nodes.next()?["info"]["props"]["object.serial"].clone();
        (nodes.next().is_none() && !serial.is_null()).then_some(serial)
    };
    let before = serial(&pipewire::graph_snapshot()?);
    pipewire::reload_output_service()?;
    let started = Instant::now();
    loop {
        if let Ok(graph) = pipewire::graph_snapshot()
            && let Some(now) = serial(&graph)
            && Some(&now) != before.as_ref()
        {
            return Ok(());
        }
        if started.elapsed() >= Duration::from_secs(3) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the output chain did not come back after a reload",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for(predicate: impl Fn(Observed) -> bool, failure: &str) -> io::Result<()> {
    let started = Instant::now();
    let mut last_error = None;
    loop {
        match observe() {
            Ok(state) if predicate(state) => return Ok(()),
            Ok(_) => {}
            Err(error) => last_error = Some(error),
        }
        if started.elapsed() >= Duration::from_secs(3) {
            let detail = last_error
                .map_or_else(|| failure.to_owned(), |error| format!("{failure}: {error}"));
            return Err(io::Error::new(io::ErrorKind::TimedOut, detail));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn output_topology_changed(prev: Option<&AppSettings>, now: &AppSettings) -> bool {
    // Master toggles set the denoiser's attenuation via the live update path.
    // EQ band/preset changes rewrite the graph, and so does selecting a
    // different denoiser, since the LADSPA plugin and port names differ.
    prev.is_none_or(|p| {
        p.gain_safety != now.gain_safety
            || p.output_filter.channel_mode != now.output_filter.channel_mode
            || p.output_filter.noise_reduction.enabled != now.output_filter.noise_reduction.enabled
            || p.output_filter.equalizer.bands != now.output_filter.equalizer.bands
            || p.output_filter.equalizer.preset != now.output_filter.equalizer.preset
            || p.output_filter.equalizer.enabled != now.output_filter.equalizer.enabled
            || p.output_filter.noise_reduction.model != now.output_filter.noise_reduction.model
            || p.output_filter.noise_reduction.startup_mute_ms
                != now.output_filter.noise_reduction.startup_mute_ms
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MICROPHONE: &str = "alsa_input.usb-mic.mono";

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

    fn told(graph: &str, model: Option<&str>) -> BTreeMap<String, Capturing> {
        BTreeMap::from([(
            format!("{MICROPHONE}::analog-input-mic"),
            Capturing {
                graph: graph.into(),
                model: model.map(str::to_owned),
                fault: None,
            },
        )])
    }

    #[test]
    fn status_reports_what_the_microphone_holds() {
        let settings = AppSettings::default();
        let voice = told(capture::VOICE_GRAPH, Some("dfn3"));
        let ready = status_from_graph(&settings, Some(&graph_with(Some(30.0))), Some(&voice));
        assert_eq!(ready["mic_running"], true);
        assert_eq!(ready["effective_model"], 11);
        assert_eq!(ready["denoising"], true);
        assert_eq!(ready["mic_serial"], "42");
        assert_eq!(ready["mic_state"], "idle");
        // A suspended converter reports no controls: what the script tells stands.
        let suspended = status_from_graph(&settings, Some(&graph_with(None)), Some(&voice));
        assert_eq!(suspended["denoising"], true);
        // A graph still carrying another attenuation has not taken the saved choice.
        let pending = status_from_graph(&settings, Some(&graph_with(Some(0.0))), Some(&voice));
        assert!(pending["denoising"].is_null() && pending["effective_model"].is_null());
        let mut off = settings.clone();
        off.noise_reduction.enabled = false;
        off.gate.enabled = true;
        let quiet = status_from_graph(&off, Some(&graph_with(Some(0.0))), Some(&voice));
        assert_eq!(quiet["denoising"], false);
        let original = told(bigsound_core::metadata::ORIGINAL_GRAPH, None);
        let unfiltered = status_from_graph(&settings, Some(&graph_with(None)), Some(&original));
        assert_eq!(unfiltered["mic_running"], false);
        assert!(unfiltered["denoising"].is_null());
        let unknown = status_from_graph(&settings, Some(&graph_with(None)), None);
        assert_eq!(unknown["mic_running"], false);
        assert_eq!(
            status_from_graph(&settings, None, Some(&voice))["audio_available"],
            false
        );
    }

    /// While the canceller captures the microphone, the graph and its
    /// controls are in `echo-cancel-source`'s converter.
    #[test]
    fn status_reads_the_canceller_graph() {
        let settings = AppSettings::default();
        let mut graph = graph_with(None);
        graph.push(
            serde_json::json!({"type": "PipeWire:Interface:Node", "info": {
                "state": "running", "props": {"node.name": pipeline::EC_SOURCE_NAME},
                "params": {"Props": [{"params": [ATTENUATION, 0.0]}]}
            }}),
        );
        let voice = told(capture::VOICE_GRAPH, Some("dfn3"));
        assert!(status_from_graph(&settings, Some(&graph), Some(&voice))["denoising"].is_null());
        graph[2]["info"]["params"]["Props"][0]["params"][1] = 30.0.into();
        assert_eq!(
            status_from_graph(&settings, Some(&graph), Some(&voice))["denoising"],
            true
        );
    }

    #[test]
    fn output_status_reports_the_sink_and_its_settings() {
        let mut settings = AppSettings::default();
        settings.output_filter.requested = true;
        settings.output_filter.noise_reduction.strength = 0.7;
        let node = |name: &str| {
            serde_json::json!({"type": "PipeWire:Interface:Node",
                "info": {"state": "suspended", "props": {"node.name": name}}})
        };
        let graph = [
            node(pipeline::OUTPUT_NODE_NAME),
            node(pipeline::OUTPUT_CAPTURE_NODE_NAME),
        ];
        assert_eq!(
            output_status_from_graph(&settings, Some(&graph)),
            serde_json::json!({
                "contract": 1, "version": crate::config::app_version(),
                "requested": true, "running": true, "sink": "output-biglinux",
                "model": "dfn3", "intensity": 70, "channels": "mono",
            })
        );
        // The sink without its chain plays nothing.
        assert_eq!(
            output_status_from_graph(&settings, Some(&graph[..1]))["running"],
            false
        );
        assert!(output_status_from_graph(&settings, None)["running"].is_null());
    }

    /// The microphone's settings reach its graph through the mirror: none
    /// restarts or stops a unit.
    #[test]
    fn microphone_settings_restart_no_unit() {
        let before = AppSettings::default();
        let changes: [fn(&mut AppSettings); 11] = [
            |s| s.noise_reduction.enabled = false,
            |s| s.noise_reduction.strength = 0.4,
            |s| s.noise_reduction.model = crate::config::NoiseModel::Dpdfnet,
            |s| s.noise_reduction.voice_gate = false,
            |s| s.gate.enabled = true,
            |s| s.hpf.enabled = !s.hpf.enabled,
            |s| s.compressor.enabled = !s.compressor.enabled,
            |s| {
                s.equalizer.enabled = true;
                s.equalizer.bands = vec![3.0; crate::config::EQ_BAND_COUNT];
            },
            |s| s.gain_safety = crate::config::GainSafety::Unrestricted,
            |s| s.noise_reduction.post_filter_beta = 0.5,
            |s| s.noise_reduction.voice_gate_depth_db = 20,
        ];
        for change in changes {
            let mut now = before.clone();
            change(&mut now);
            let changes = Changes::between(Some(&before), &now, false, false);
            let plan = Plan::new(
                &now,
                Some(&before),
                Observed::wanted(&before),
                changes,
                LiveOutcome::default(),
            );
            assert!(!plan.changed(), "{now:?}");
        }
    }

    /// Streams moved into the sink survive a new model or channel mode: the
    /// chain behind the sink reloads, and only a repair or an absent sink
    /// starts the unit again.
    #[test]
    fn a_new_output_graph_reloads_behind_the_sink() {
        let mut before = AppSettings::default();
        before.output_filter.requested = true;
        let changes: [fn(&mut AppSettings); 2] = [
            |s| s.output_filter.noise_reduction.model = crate::config::NoiseModel::Dpdfnet,
            |s| s.output_filter.channel_mode = crate::config::OutputChannelMode::Stereo,
        ];
        for change in changes {
            let mut now = before.clone();
            change(&mut now);
            let plan = |observed, force| {
                let changes = Changes::between(Some(&before), &now, false, force);
                Plan::new(
                    &now,
                    Some(&before),
                    observed,
                    changes,
                    LiveOutcome::default(),
                )
                .output
            };
            assert_eq!(plan(Observed::wanted(&before), false), Action::Reload);
            assert_eq!(plan(Observed::wanted(&before), true), Action::Restart);
            assert_eq!(plan(Observed::default(), false), Action::Restart);
        }
    }

    /// A GTCRN experiment, or another microphone for the canceller to
    /// capture, restarts the canceller alone.
    #[test]
    fn canceller_changes_restart_only_the_canceller() {
        let before = AppSettings::default();
        let mut experiment = before.clone();
        experiment.echo_cancel.gtcrn_track_delay = !before.echo_cancel.gtcrn_track_delay;
        for (now, args) in [(&experiment, false), (&before, true)] {
            let changes = Changes::between(Some(&before), now, args, false);
            let plan = Plan::new(
                now,
                Some(&before),
                Observed::wanted(&before),
                changes,
                LiveOutcome::default(),
            );
            assert_eq!(plan.aec, Action::Restart);
            assert_eq!(plan.output, Action::Keep);
        }
        let changes = Changes::between(Some(&before), &before, false, false);
        let plan = Plan::new(
            &before,
            Some(&before),
            Observed::wanted(&before),
            changes,
            LiveOutcome::default(),
        );
        assert_eq!(plan.aec, Action::Keep);
    }

    #[test]
    fn forced_repair_does_not_depend_on_live_updates() {
        let mut settings = AppSettings::default();
        settings.echo_cancel.enabled = true;
        let changes = Changes::between(Some(&settings), &settings, false, true);
        assert!(!changes.live_targets(&settings).output);
        let plan = Plan::new(
            &settings,
            Some(&settings),
            Observed::wanted(&settings),
            changes,
            LiveOutcome::default(),
        );
        assert_eq!(plan.aec, Action::Restart);
    }

    #[test]
    fn failed_controls_on_an_existing_endpoint_are_pending_not_restarted() {
        let mut before = AppSettings::default();
        before.output_filter.requested = true;
        let mut now = before.clone();
        now.output_filter.noise_reduction.strength = 0.23;
        let changes = Changes::between(Some(&before), &now, false, false);
        assert!(live_update_pending(
            changes.live_targets(&now),
            Observed::wanted(&now),
            LiveOutcome::default()
        ));
        // A missing sink must still be repairable.
        let observed = Observed {
            output_present: false,
            ..Observed::wanted(&now)
        };
        assert!(!live_update_pending(
            changes.live_targets(&now),
            observed,
            LiveOutcome::default()
        ));
        let forced = Changes::between(Some(&before), &now, false, true);
        assert!(!live_update_pending(
            forced.live_targets(&now),
            Observed::wanted(&now),
            LiveOutcome::default()
        ));
        assert!(!live_update_pending(
            changes.live_targets(&now),
            Observed::wanted(&now),
            LiveOutcome {
                output_pushed: true
            },
        ));
    }

    #[test]
    fn unchanged_suspended_graphs_do_not_need_a_push_or_restart() {
        let before = AppSettings::default();
        let mut now = before.clone();
        now.window.width += 100;
        now.ui.show_advanced = !now.ui.show_advanced;
        let changes = Changes::between(Some(&before), &now, false, false);
        assert!(!changes.live_targets(&now).output);
        let plan = Plan::new(
            &now,
            Some(&before),
            Observed::wanted(&now),
            changes,
            LiveOutcome::default(),
        );
        assert!(!plan.changed());
    }

    #[test]
    fn a_missing_endpoint_is_recovered_even_without_a_setting_change() {
        let mut settings = AppSettings::default();
        settings.echo_cancel.enabled = true;
        let changes = Changes::between(Some(&settings), &settings, false, false);
        let plan = Plan::new(
            &settings,
            Some(&settings),
            Observed::default(),
            changes,
            LiveOutcome::default(),
        );
        assert_eq!(plan.aec, Action::Restart);
    }

    #[derive(Default)]
    struct FakeBackend {
        calls: Vec<(Chain, Action)>,
        fail_aec: bool,
    }
    impl Backend for FakeBackend {
        fn service(&mut self, chain: Chain, action: Action) -> io::Result<()> {
            self.calls.push((chain, action));
            if chain == Chain::Aec && self.fail_aec {
                Err(io::Error::other("injected AEC failure"))
            } else {
                Ok(())
            }
        }
        fn wait_state(&mut self, _: Observed) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn aec_failure_does_not_block_the_other_chains() {
        let mut backend = FakeBackend {
            fail_aec: true,
            ..Default::default()
        };
        let plan = Plan {
            aec: Action::Restart,
            output: Action::Restart,
        };
        assert!(execute_plan(plan, Observed::default(), &mut backend).is_err());
        assert_eq!(
            backend.calls,
            [
                (Chain::Aec, Action::Restart),
                (Chain::Output, Action::Restart),
            ]
        );
    }

    #[test]
    fn suspended_nodes_exist_but_error_nodes_do_not_count_as_ready() {
        let graph = serde_json::json!([
            {"type":"PipeWire:Interface:Node","info":{"state":"suspended","props":{"node.name":"output-biglinux"}}},
            {"type":"PipeWire:Interface:Node","info":{"state":"suspended","props":{"node.name":"output-biglinux-capture"}}},
            {"type":"PipeWire:Interface:Node","info":{"state":"error","props":{"node.name":"echo-cancel-source"}}}
        ]);
        let result = from_graph(graph.as_array().unwrap());
        assert!(result.output_present);
        assert!(!result.aec_present);
    }
}
