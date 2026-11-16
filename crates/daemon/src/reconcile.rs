//! Reconciling: bringing PipeWire in line with the daemon after events,
//! the graphs' head models and controls, and the thread that runs one
//! reconcile for each burst of events.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::controls::{
    all_values, control_pod, device_values, differing_controls, internal_values, needs_push,
    with_defaults, AZIMUTH, ELEVATION, HRTF_MODE,
};
use crate::head_model::{graph_id, original_graph, Angle, HeadModel};
use crate::profiles::{automatic_profile, find_matching_profile, restore, Profile, ORIGINAL};
use crate::service_inner::{lock, Device, ServiceInner};
use crate::{heads, pipewire, pulse, voice};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// The mixers step their gains at once, which clicks: a change of the HRTF
/// gains crossfades in up to this many steps, one every `MODE_STEP` plus a
/// `pw-cli` run; a whole mode change takes them all, a small change of the
/// amount (a slider drag) none.
pub const MODE_STEPS: u32 = 16;
pub const MODE_STEP: Duration = Duration::from_millis(15);

/// Push the HRTF gains between the controls `from` and `to` to `nodes`,
/// without the last step: one step per sixteenth of the largest gain
/// change.
pub fn crossfade_hrtf(
    nodes: &[u32],
    from: &HashMap<String, f64>,
    to: &HashMap<String, f64>,
) -> Result<()> {
    let (start, end) = (
        internal_values(HRTF_MODE, from),
        internal_values(HRTF_MODE, to),
    );
    let largest = start
        .iter()
        .zip(&end)
        .map(|(&(_, a), &(_, b))| (b - a).abs())
        .fold(0.0, f64::max);
    let steps = (largest * f64::from(MODE_STEPS))
        .ceil()
        .min(f64::from(MODE_STEPS)) as u32;
    for step in 1..steps {
        let t = f64::from(step) / f64::from(steps);
        let values: Vec<_> = start
            .iter()
            .zip(&end)
            .map(|(&(internal, a), &(_, b))| (internal, a + (b - a) * t))
            .collect();
        for &node in nodes {
            push(node, &values)?;
        }
        thread::sleep(MODE_STEP);
    }
    Ok(())
}

pub fn push(node: u32, values: &[(&str, f64)]) -> Result<()> {
    pipewire::set_controls(node, &control_pod(values)?)
}

/// What a device plays (see [`ServiceInner::choice_for`]).
pub struct Choice {
    pub profile: Profile,
    /// The person chose `profile`.
    pub chosen: bool,
    /// The name of what Automático picks for the device.
    pub automatic: String,
}

/// BigSound's WirePlumber script gives the devices their graphs right after
/// processing turns on. A graph reports its controls once it runs, so this waits
/// for those of the devices playing; the others take their controls before
/// they first run.
pub fn wait_for_graphs(graph: &pulse::Graph) -> Result<pipewire::Nodes> {
    const SETTLE: Duration = Duration::from_millis(200);
    const LIMIT: Duration = Duration::from_secs(2);
    let playing: Vec<u32> = graph
        .devices()
        .filter(|sink| sink.state == "RUNNING")
        .filter_map(pulse::Sink::node_id)
        .collect();
    let deadline = Instant::now() + LIMIT;
    thread::sleep(SETTLE);
    loop {
        let nodes = pipewire::read()?;
        if Instant::now() >= deadline
            || playing.iter().all(|node| nodes.controls.contains_key(node))
        {
            return Ok(nodes);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// The impulse responses of the configuration's graph, which the metadata
/// leaves unnamed: the first head model at the default angle.
fn template_graph() -> String {
    graph_id(
        &HeadModel::default(),
        Angle::of(&with_defaults(&HashMap::new())),
    )
}

/// Name the graph of each node in `graphs` (by `object.serial`, see
/// [`graph_id`]) in [`pipewire::DEVICES`], where `entries` hold others, and
/// remove the entries of graphs that are gone; the graphs whose name
/// changed. `processing.lua` reads them when processing turns on, and when
/// WirePlumber starts again.
fn name_graphs(
    entries: &BTreeMap<String, String>,
    graphs: &[(u64, String)],
) -> Result<Vec<(u64, String)>> {
    let template = template_graph();
    let mut changed = Vec::new();
    for (serial, graph) in graphs {
        let key = pipewire::model_key(*serial);
        let named = (*graph != template).then_some(graph);
        if entries.get(&key) != named {
            pipewire::set_entry(pipewire::DEVICES, &key, named.map(String::as_str))?;
            changed.push((*serial, graph.clone()));
        }
    }
    let wanted: BTreeSet<String> = graphs
        .iter()
        .map(|&(serial, _)| pipewire::model_key(serial))
        .collect();
    for key in entries.keys() {
        if key.starts_with(pipewire::MODEL_PREFIX) && !wanted.contains(key) {
            pipewire::set_entry(pipewire::DEVICES, key, None)?;
        }
    }
    Ok(changed)
}

/// Name the graph of each node in `graphs` (see [`name_graphs`]), and wait
/// for `processing.lua` to load the graphs whose name changed, or to take
/// the graph out of a converter for Som original. A graph loaded starts
/// from the template's controls; the serials of those it loaded are
/// returned, and `nodes` becomes what `pw-dump` shows then.
pub fn load_head_models(nodes: &mut pipewire::Nodes, graphs: &[(u64, String)]) -> Result<Vec<u64>> {
    const LIMIT: Duration = Duration::from_secs(2);
    // Without the metadata BigSound's configuration is not loaded, and
    // nothing can carry a model.
    let Some(entries) = &nodes.devices else {
        return Ok(Vec::new());
    };
    let changed = name_graphs(entries, graphs)?;
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + LIMIT;
    loop {
        *nodes = pipewire::read()?;
        let loaded = |(serial, id): &(u64, String)| {
            nodes
                .metadata
                .as_ref()
                .and_then(|entries| entries.get(&pipewire::loaded_key(*serial)))
                == Some(id)
        };
        if changed.iter().all(loaded) {
            return Ok(changed.iter().map(|&(serial, _)| serial).collect());
        }
        if Instant::now() >= deadline {
            bail!(
                "WirePlumber did not load the graphs with their impulse responses within {LIMIT:?}"
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// The device an echo canceller `reference` captures, else the default
/// device, whose sound it hears once something records.
pub fn captured_device<'a>(
    graph: &'a pulse::Graph,
    reference: &pipewire::Reference,
) -> Option<&'a pulse::Sink> {
    reference
        .source
        .and_then(|source| graph.devices().find(|sink| sink.node_id() == Some(source)))
        .or_else(|| graph.default_device())
}

/// The impulse responses and controls one graph takes.
struct GraphTarget<'a> {
    node: u32,
    serial: Option<u64>,
    /// The device whose controls it plays.
    sink: &'a pulse::Sink,
    /// Empty for Som original, whose converter holds no graph to set, or
    /// the limiter graph, whose values are the configuration's.
    values: Vec<(&'static str, f64)>,
    /// See [`graph_id`] and [`original_graph`].
    graph: String,
}

/// The controls an output's graph takes, and the graph (see [`graph_id`]),
/// when it plays `profile` with `controls` (complete, see [`with_defaults`])
/// and head model `model`: none and [`original_graph`] for Som original.
fn profile_graph(
    profile: &str,
    model: &HeadModel,
    controls: &HashMap<String, f64>,
    bluetooth: bool,
) -> (Vec<(&'static str, f64)>, String) {
    if profile == ORIGINAL {
        return (Vec::new(), original_graph(bluetooth).to_string());
    }
    (
        device_values(all_values(controls), bluetooth),
        playable_graph(model, Angle::of(controls)),
    )
}

/// The graph each target with a serial takes, by serial.
fn graph_names(targets: &[GraphTarget<'_>]) -> Vec<(u64, String)> {
    targets
        .iter()
        .filter_map(|target| Some((target.serial?, target.graph.clone())))
        .collect()
}

/// The graph id of `model` at `angle` (see [`graph_id`]), once its sets
/// are there: a SOFA model stored before the grid has them built now. The
/// first model's when they cannot be, which is logged.
fn playable_graph(model: &HeadModel, angle: Angle) -> String {
    if let HeadModel::Own { sofa } = model {
        if let Err(heads::Error::Refused(why) | heads::Error::Failed(why)) =
            heads::ensure_sets(&sofa.sha256)
        {
            eprintln!(
                "bigsound-daemon: building the sets of head model '{}': {why}; playing the first",
                sofa.name
            );
            return graph_id(&HeadModel::default(), angle);
        }
    }
    graph_id(model, angle)
}

/// The angle controls whose value differs between graph ids `wanted` and
/// `loaded`: both, when `loaded` names no angle.
fn differing_angle(wanted: &str, loaded: &str) -> Vec<&'static str> {
    let angle = |id: &str| -> Option<(String, String)> {
        let (_, angle) = id.rsplit_once('@')?;
        let (azimuth, elevation) = angle.split_once(',')?;
        Some((azimuth.to_string(), elevation.to_string()))
    };
    match (angle(wanted), angle(loaded)) {
        (Some(wanted), Some(loaded)) => {
            let mut differing = Vec::new();
            if wanted.0 != loaded.0 {
                differing.push(AZIMUTH);
            }
            if wanted.1 != loaded.1 {
                differing.push(ELEVATION);
            }
            differing
        }
        _ => vec![AZIMUTH, ELEVATION],
    }
}

/// The key of `sink`'s remembered controls: the one `processing.lua` gives
/// it while it is the default sink (see [`pipewire::Nodes::listening_key`]),
/// else `<sink>::<active port>` as pipewire-pulse reports it, the same
/// string: both name the card's active Route.
pub fn device_key(sink: &pulse::Sink, nodes: &pipewire::Nodes) -> String {
    match nodes.listening_key() {
        Some(key) if names_sink(&key, &sink.name) => key,
        _ => pulse::device_id(sink),
    }
}

/// Whether device key `key` belongs to the sink named `name`.
fn names_sink(key: &str, name: &str) -> bool {
    key.strip_prefix(name)
        .is_some_and(|port| port.is_empty() || port.starts_with("::"))
}

/// Events that arrive together (a device appearing brings several) are
/// handled by one reconcile.
pub const COALESCE: Duration = Duration::from_millis(250);

/// Looks again after a reconcile that left something unsettled, which no
/// event will report: after `first`, then twice as long each time, four
/// looks at most. A reconcile after that starts it over.
struct Retry {
    first: Duration,
    /// The wait before the next look; `None` when none is due.
    wait: Option<Duration>,
    due: Option<Instant>,
}

impl Retry {
    fn new(first: Duration) -> Self {
        Self {
            first,
            wait: None,
            due: None,
        }
    }

    /// After a reconcile at `now`: no look while `settled`; else the next
    /// one, unless this one's look is still ahead.
    fn after(&mut self, now: Instant, settled: bool) {
        if settled {
            (self.wait, self.due) = (None, None);
            return;
        }
        if self.due.is_some_and(|due| now < due) {
            return;
        }
        self.wait = match self.wait {
            None => Some(self.first),
            Some(wait) if wait < self.first * 8 => Some(wait * 2),
            Some(_) => None,
        };
        self.due = self.wait.map(|wait| now + wait);
    }
}

/// Reconcile after events, once for those that arrive together.
pub fn follow_events(inner: &ServiceInner, events: &Receiver<()>) {
    // WirePlumber creates BigSound's metadata a moment after it starts, and
    // no Pulse event tells when: a reconcile that misses it, or fails to
    // write it, looks again after 1, 2, 4 and 8 s.
    let mut hook = Retry::new(Duration::from_secs(1));
    // A device that starts playing sets its graph up again, which reports
    // its controls a moment later with no event: a reconcile that misses
    // them looks again after 0.25, 0.5, 1 and 2 s.
    let mut graph = Retry::new(Duration::from_millis(250));
    loop {
        let event = match hook.due.into_iter().chain(graph.due).min() {
            Some(due) => events.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if event == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        let deadline = Instant::now() + COALESCE;
        loop {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if let Err(e) = inner.reconcile() {
            eprintln!("bigsound-daemon: {e:#}");
        }
        let now = Instant::now();
        let hooked = lock(&inner.voice).hooked == Some(true);
        hook.after(now, hooked && lock(&inner.pipewire_error).is_empty());
        graph.after(now, !inner.awaits_graph());
    }
}

impl ServiceInner {
    /// Bring PipeWire in line with the daemon after events: the on/off
    /// choice in [`pipewire::DEVICES`], the controls with the profile of the
    /// default device, and every device's graph with its controls.
    /// Its failure stays in `pipewire_error` until one succeeds.
    pub fn reconcile(&self) -> Result<()> {
        let result = self.bring_in_line();
        *lock(&self.pipewire_error) = match &result {
            Ok(()) => String::new(),
            Err(e) => format!("{e:#}"),
        };
        self.changed();
        result
    }

    fn bring_in_line(&self) -> Result<()> {
        let _update = lock(&self.updates);
        let graph = pulse::read().context("reading the outputs")?;
        let mut nodes = pipewire::read()?;
        let enabled = self.enabled.load(Ordering::Acquire);
        let default = graph.default_device();
        match default {
            Some(sink) => self.follow_listening_device(sink, &device_key(sink, &nodes)),
            // Controls changed now belong to no device; the next device
            // listened on takes its own.
            None => *lock(&self.listening_device) = None,
        }
        self.switch_processing(enabled, &graph, &mut nodes)?;
        let mismatched = if enabled {
            self.push_graphs(&graph, &mut nodes)
        } else {
            Vec::new()
        };
        let device = default.and_then(|sink| self.device_in_use(sink, &graph, &nodes, mismatched));
        *lock(&self.device) = device;
        self.follow_voice(&graph, &nodes);
        Ok(())
    }

    /// Processing is on and the default device plays, but its graph has
    /// not reported its controls yet. A device in Som original without the
    /// Bluetooth limiter has no graph to report any.
    pub fn awaits_graph(&self) -> bool {
        let original = *lock(&self.active_profile) == ORIGINAL;
        self.enabled.load(Ordering::Acquire)
            && lock(&self.device).as_ref().is_some_and(|device| {
                device.playing && !device.live && !(original && !device.bluetooth)
            })
    }

    /// Write `enabled` into [`pipewire::DEVICES`] where it holds another
    /// value or none; `nodes` becomes what PipeWire shows then. Once the
    /// entry is there, a switch node of an earlier release is destroyed.
    fn switch_processing(
        &self,
        enabled: bool,
        graph: &pulse::Graph,
        nodes: &mut pipewire::Nodes,
    ) -> Result<()> {
        let (value, word) = if enabled {
            ("true", "on")
        } else {
            ("false", "off")
        };
        let entries = nodes.devices.clone().unwrap_or_default();
        if entries.get(pipewire::ENABLED).map(String::as_str) != Some(value) {
            if enabled {
                // processing.lua reads them as it gives each node its
                // graph, so a device in Som original never gets one.
                let default = graph.default_device().and_then(pulse::Sink::node_id);
                name_graphs(
                    &entries,
                    &graph_names(&self.graph_targets(graph, nodes, default)),
                )
                .context("naming the graphs")?;
            }
            pipewire::set_entry(pipewire::DEVICES, pipewire::ENABLED, Some(value))
                .with_context(|| format!("turning processing {word}"))?;
            eprintln!("bigsound-daemon: processing {word}");
            if enabled {
                *nodes = wait_for_graphs(graph)?;
            } else {
                nodes.controls.clear();
            }
        }
        for _ in 0..nodes.leftover_switches {
            pipewire::destroy_leftover_switch()
                .context("removing the switch node of an earlier release")?;
        }
        nodes.leftover_switches = 0;
        Ok(())
    }

    /// The default device `sink` as GetState shows it; `mismatched` are the
    /// public controls its graph holds otherwise after this reconcile.
    fn device_in_use(
        &self,
        sink: &pulse::Sink,
        graph: &pulse::Graph,
        nodes: &pipewire::Nodes,
        mismatched: Vec<&'static str>,
    ) -> Option<Device> {
        let node = sink.node_id()?;
        let unrecognized = || {
            find_matching_profile(&lock(&self.profiles), &pulse::match_text(sink, false)).is_none()
        };
        Some(Device {
            node,
            name: sink.name.clone(),
            description: sink.description().to_string(),
            live: nodes.controls.contains_key(&node),
            playing: sink.state == "RUNNING",
            bluetooth: sink.is_bluetooth(),
            declares_headphone: pulse::declares_headphone(sink),
            undeclared_usb: sink.is_usb()
                && !sink.is_pro_audio()
                && !pulse::declares_listening_kind(sink)
                && unrecognized(),
            automatic: self
                .choice_for(sink, &device_key(sink, nodes))
                .map(|choice| choice.automatic)
                .unwrap_or_default(),
            references: nodes
                .references
                .iter()
                .filter(|reference| {
                    captured_device(graph, reference).and_then(pulse::Sink::node_id) == Some(node)
                })
                .map(|reference| reference.node)
                .collect(),
            mismatched_controls: mismatched.into_iter().map(String::from).collect(),
        })
    }

    /// Give each graph its head model and its controls where it holds
    /// others or none yet: the live ones on the default device, the
    /// device's own profile on the rest, so an application playing on one
    /// directly hears that device's tuning. An echo canceller reference
    /// takes those of the device it captures. `nodes` becomes what
    /// `pw-dump` shows once the graphs loaded with another model are back.
    /// Returns the public controls the default device's graph still holds
    /// otherwise: those of a push that failed.
    pub fn push_graphs(
        &self,
        graph: &pulse::Graph,
        nodes: &mut pipewire::Nodes,
    ) -> Vec<&'static str> {
        let default = graph.default_device().and_then(pulse::Sink::node_id);
        let targets = self.graph_targets(graph, nodes, default);
        let reloaded = load_head_models(nodes, &graph_names(&targets)).unwrap_or_else(|e| {
            eprintln!("bigsound-daemon: loading head models: {e:#}");
            Vec::new()
        });
        // The default device's graph holds another angle when WirePlumber
        // did not load the one asked for.
        let mut mismatched = targets
            .iter()
            .filter(|target| Some(target.node) == default && !target.values.is_empty())
            .filter_map(|target| {
                let loaded = nodes
                    .metadata
                    .as_ref()?
                    .get(&pipewire::loaded_key(target.serial?))?;
                (*loaded != target.graph).then(|| differing_angle(&target.graph, loaded))
            })
            .flatten()
            .collect::<Vec<_>>();
        for target in targets {
            let live = nodes.controls.get(&target.node);
            let reloaded = target
                .serial
                .is_some_and(|serial| reloaded.contains(&serial));
            if target.values.is_empty() || !reloaded && !needs_push(live, &target.values) {
                continue;
            }
            if let Err(e) = push(target.node, &target.values) {
                eprintln!(
                    "bigsound-daemon: setting the controls of node {} ('{}'): {e:#}",
                    target.node, target.sink.name
                );
                if Some(target.node) == default {
                    mismatched.extend(
                        live.map(|live| differing_controls(live, &target.values))
                            .unwrap_or_default(),
                    );
                }
            }
        }
        mismatched.sort_unstable();
        mismatched.dedup();
        mismatched
    }

    /// What each graph takes: every device's, and every echo canceller
    /// reference's for the device it captures.
    fn graph_targets<'a>(
        &self,
        graph: &'a pulse::Graph,
        nodes: &pipewire::Nodes,
        default: Option<u32>,
    ) -> Vec<GraphTarget<'a>> {
        let cache = lock(&self.cache).clone();
        let live_model = lock(&self.head_model).clone();
        let live_profile = lock(&self.active_profile).clone();
        let devices = graph
            .devices()
            .filter_map(|sink| Some((sink.node_id()?, sink.serial(), sink)));
        let references = nodes.references.iter().filter_map(|reference| {
            Some((
                reference.node,
                reference.serial,
                captured_device(graph, reference)?,
            ))
        });
        let mut targets = Vec::new();
        for (node, serial, sink) in devices.chain(references) {
            let bluetooth = sink.is_bluetooth();
            let (values, graph) = if sink.node_id() == default {
                profile_graph(&live_profile, &live_model, &cache, bluetooth)
            } else {
                let Some(choice) = self.choice_for(sink, &device_key(sink, nodes)) else {
                    continue;
                };
                let controls = with_defaults(&choice.profile.params);
                let model = &choice.profile.hrtf.model;
                profile_graph(&choice.profile.name, model, &controls, bluetooth)
            };
            targets.push(GraphTarget {
                node,
                serial,
                sink,
                values,
                graph,
            });
        }
        targets
    }

    /// Carry the voice cleanup choices to WirePlumber and wake the thread
    /// that turns the filter on and off.
    pub fn follow_voice(&self, graph: &pulse::Graph, nodes: &pipewire::Nodes) {
        // Missing from pw-dump while empty; the marker tells whether
        // WirePlumber created it.
        let current = nodes.metadata.clone().or_else(|| {
            pipewire::set_entry(pipewire::METADATA, pipewire::MARKER, Some("1"))
                .is_ok()
                .then(BTreeMap::new)
        });
        let wanted = {
            let mut voice = lock(&self.voice);
            let playing: BTreeSet<u64> = graph
                .streams
                .iter()
                .filter_map(pulse::Stream::serial)
                .collect();
            voice.choices.retain(|serial, _| playing.contains(serial));
            voice.streams = graph.streams.clone();
            voice.sink = graph
                .sinks
                .iter()
                .any(|sink| sink.name == voice::FILTER_SINK);
            voice.hooked = Some(current.is_some());
            voice::entries(&voice.streams, &voice.choices, &voice.programs)
        };
        if let Some(current) = &current {
            let stale = current
                .keys()
                .filter(|key| key.starts_with("voice.") && !wanted.contains_key(*key));
            let changes = wanted
                .iter()
                .filter(|(key, value)| current.get(*key) != Some(value))
                .map(|(key, value)| (key, Some(value.as_str())))
                .chain(stale.map(|key| (key, None)));
            for (key, value) in changes {
                if let Err(e) = pipewire::set_entry(pipewire::METADATA, key, value) {
                    eprintln!("bigsound-daemon: voice cleanup choice '{key}': {e:#}");
                }
            }
        }
        // Full: a wake-up is already pending and will see this too.
        let _ = self.voice_wake.try_send(());
    }

    /// What `sink`, whose key is `key` (see [`device_key`]), plays with:
    /// what the person left it with, else what Automático picks (see
    /// [`restore`]).
    pub fn choice_for(&self, sink: &pulse::Sink, key: &str) -> Option<Choice> {
        let (entry, said) = {
            let adjustments = lock(&self.adjustments);
            (
                adjustments.get(key).cloned(),
                adjustments.output(&sink.name),
            )
        };
        let profiles = lock(&self.profiles);
        let automatic = automatic_profile(&profiles, sink, &said)?;
        let (profile, chosen) = restore(&profiles, entry.as_ref(), automatic);
        Some(Choice {
            profile,
            chosen,
            automatic: automatic.name.clone(),
        })
    }

    /// Take the profile of the default device `sink`, whose key is `key`,
    /// when it changes. The new device's graph already holds that profile,
    /// so nothing crossfades.
    pub fn follow_listening_device(&self, sink: &pulse::Sink, key: &str) {
        let device = key.to_string();
        {
            let mut last = lock(&self.listening_device);
            if last.as_deref() == Some(device.as_str()) {
                return;
            }
            eprintln!("bigsound-daemon: listening device {:?} → '{device}'", *last);
            *last = Some(device);
        }
        let Some(choice) = self.choice_for(sink, key) else {
            eprintln!("bigsound-daemon: no profile matched and no BigSound fallback found");
            return;
        };
        eprintln!(
            "bigsound-daemon: applying profile '{}' for '{key}'{}",
            choice.profile.name,
            if choice.chosen { ", as chosen" } else { "" }
        );
        lock(&self.cache).extend(choice.profile.params);
        *lock(&self.head_model) = choice.profile.hrtf.model;
        *lock(&self.active_profile) = choice.profile.name;
        self.chosen.store(choice.chosen, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backs_off_then_stops() {
        let first = Duration::from_millis(250);
        let mut retry = Retry::new(first);
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..5 {
            retry.after(now, false);
            waits.push(retry.wait);
            now += retry.wait.unwrap_or_default();
        }
        let ms = |ms| Some(Duration::from_millis(ms));
        assert_eq!(waits, [ms(250), ms(500), ms(1000), ms(2000), None]);
        // The next reconcile, from an event, starts it over.
        retry.after(now, false);
        assert_eq!(retry.wait, Some(first));
        retry.after(now, true);
        assert_eq!((retry.wait, retry.due), (None, None));
    }

    /// A key belongs to the sink it starts with, alone or before `::` and
    /// a port, and to no sink whose name it merely starts with.
    #[test]
    fn key_names_its_own_sink() {
        let sink = "alsa_output.pci-0000_00_1f.3.analog-stereo";
        for (key, names) in [
            (sink.to_string(), true),
            (format!("{sink}::[Out] Headphones"), true),
            (format!("{sink}::analog-output-headphones"), true),
            (format!("{sink}.2::analog-output-headphones"), false),
            (format!("{sink}-x"), false),
            ("alsa_output.usb".to_string(), false),
        ] {
            assert_eq!(names_sink(&key, sink), names, "{key}");
        }
    }

    /// A graph WirePlumber loaded at another angle than the one asked for
    /// shows as the angle controls that differ.
    #[test]
    fn loaded_angle_names_mismatched_controls() {
        let wanted = "KEMAR@30,15";
        for (loaded, differing) in [
            ("KEMAR@30,0", vec![ELEVATION]),
            ("Neumann KU100@45,15", vec![AZIMUTH]),
            ("KEMAR@45,0", vec![AZIMUTH, ELEVATION]),
            ("KEMAR", vec![AZIMUTH, ELEVATION]),
        ] {
            assert_eq!(differing_angle(wanted, loaded), differing, "{loaded}");
        }
    }

    /// Som original takes the graph out of a wired output's converter and
    /// leaves a Bluetooth one the limiter alone, with no control to set;
    /// every other profile, Studio Reference's neutral one included, keeps
    /// the whole graph and its controls, the limiter held on Bluetooth.
    #[test]
    fn original_has_no_graph_but_bluetooth_limiter() {
        let profiles = crate::profiles::bundled_profiles();
        let graph = |name: &str, bluetooth| {
            let profile = &profiles[name];
            let controls = with_defaults(&profile.params);
            profile_graph(name, &profile.hrtf.model, &controls, bluetooth)
        };
        let whole = "Neumann KU100@47,0";
        for (name, bluetooth, expected_graph, limiter) in [
            (ORIGINAL, false, "original", None),
            (ORIGINAL, true, "limiter", None),
            ("Studio Reference", false, whole, Some((0.0, 0.0))),
            ("Studio Reference", true, whole, Some((1.0, -1.5))),
            ("BigSound", false, whole, Some((1.0, -1.0))),
            ("Headphones", true, whole, Some((1.0, -1.5))),
        ] {
            let (values, graph) = graph(name, bluetooth);
            assert_eq!(graph, expected_graph, "{name} bluetooth {bluetooth}");
            let value = |control| values.iter().find(|(c, _)| *c == control).map(|v| v.1);
            let held = value(crate::controls::LIMITER).zip(value("bigloud:ceiling_db"));
            assert_eq!(held, limiter, "{name} bluetooth {bluetooth}");
            assert_eq!(values.is_empty(), name == ORIGINAL, "{name}");
        }
    }

    /// A reconcile before a retry's look, for another reason, leaves the
    /// look where it was.
    #[test]
    fn retry_keeps_a_look_ahead() {
        let mut retry = Retry::new(Duration::from_secs(1));
        let now = Instant::now();
        retry.after(now, false);
        let due = retry.due;
        retry.after(now + Duration::from_millis(250), false);
        assert_eq!(retry.due, due);
        assert_eq!(retry.wait, Some(Duration::from_secs(1)));
    }
}
