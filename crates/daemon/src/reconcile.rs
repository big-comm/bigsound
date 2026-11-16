//! Reconciling: bringing PipeWire in line with the daemon after events,
//! the entry each device's graph takes, and the thread that runs one
//! reconcile for each burst of events.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::controls::{all_values, device_values, with_defaults};
use crate::head_model::{original_graph, Angle, HeadModel, CHAIN_GRAPH};
use crate::profiles::{automatic_profile, find_matching_profile, restore, Profile, ORIGINAL};
use crate::service_inner::{lock, Device, ServiceInner};
use crate::{heads, pipewire, pulse, voice};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// What a device plays (see [`ServiceInner::choice_for`]).
pub struct Choice {
    pub profile: Profile,
    /// The person chose `profile`.
    pub chosen: bool,
    /// The name of what Automático picks for the device.
    pub automatic: String,
}

/// The entry `processing.lua` applies to the converter of a device (see
/// [`pipewire::entry_key`]) that plays `profile` with `controls` (complete,
/// see [`with_defaults`]) and head model `model`: for Som original only the
/// graph, [`original_graph`]; for every other profile [`CHAIN_GRAPH`], the
/// head model and angle whose impulse responses it loads, and the values of
/// its internal controls, the limiter held on Bluetooth (see
/// [`device_values`]).
pub fn device_entry(
    profile: &str,
    model: &HeadModel,
    controls: &HashMap<String, f64>,
    bluetooth: bool,
) -> serde_json::Value {
    if profile == ORIGINAL {
        return serde_json::json!({ "graph": original_graph(bluetooth) });
    }
    let angle = Angle::of(controls);
    let params: BTreeMap<&str, f64> = device_values(all_values(controls), bluetooth)
        .into_iter()
        .collect();
    serde_json::json!({
        "graph": CHAIN_GRAPH,
        "model": playable_model(model).id(),
        "azimuth": angle.azimuth,
        "elevation": angle.elevation,
        "params": params,
    })
}

/// `model`, once its sets are there: a SOFA model stored before the grid
/// has them built now. The first model when they cannot be, which is
/// logged.
fn playable_model(model: &HeadModel) -> HeadModel {
    if let HeadModel::Own { sofa } = model {
        if let Err(heads::Error::Refused(why) | heads::Error::Failed(why)) =
            heads::ensure_sets(&sofa.sha256)
        {
            eprintln!(
                "bigsound-daemon: building the sets of head model '{}': {why}; playing the first",
                sofa.name
            );
            return HeadModel::default();
        }
    }
    model.clone()
}

/// The key of `sink`'s entry and remembered controls: the one
/// `processing.lua` gives it while it is the default sink (see
/// [`pipewire::Nodes::listening_key`]), else `<sink>::<active port>` as
/// pipewire-pulse reports it, the same string: both name the card's active
/// Route.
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

/// Reconcile after events, once for those that arrive together.
pub fn follow_events(inner: &ServiceInner, events: &Receiver<()>) {
    while events.recv().is_ok() {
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
    }
}

impl ServiceInner {
    /// Bring PipeWire in line with the daemon after events: the profile of
    /// the default device, every device's entry, and the on/off choice in
    /// [`pipewire::DEVICES`]. Its failure stays in `pipewire_error` until
    /// one succeeds.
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
        let nodes = pipewire::read()?;
        let default = graph.default_device();
        match default {
            Some(sink) => self.follow_listening_device(sink, &device_key(sink, &nodes)),
            // Controls changed now belong to no device; the next device
            // listened on takes its own.
            None => *lock(&self.listening_device) = None,
        }
        // Before processing turns on, so a device in Som original never
        // gets the chain.
        self.write_entries(&graph, &nodes)?;
        self.switch_processing(&nodes)?;
        let device = default.map(|sink| self.device_in_use(sink, &nodes));
        *lock(&self.device) = device;
        self.follow_voice(&graph, &nodes);
        Ok(())
    }

    /// Write into [`pipewire::DEVICES`] the entry of every device (see
    /// [`device_entry`]) where it holds another: the live controls on the
    /// default device, its own profile on the others, so an application
    /// playing on one directly hears that device's tuning. The entries of
    /// devices neither present nor remembered (see
    /// [`crate::adjustments::LIMIT`]) are removed.
    fn write_entries(&self, graph: &pulse::Graph, nodes: &pipewire::Nodes) -> Result<()> {
        let written = nodes.devices.clone().unwrap_or_default();
        let default = graph.default_device().map(|sink| &sink.name);
        let mut present = BTreeSet::new();
        for sink in graph.devices() {
            let key = device_key(sink, nodes);
            let entry = if Some(&sink.name) == default {
                self.live_entry(sink.is_bluetooth())
            } else {
                let Some(choice) = self.choice_for(sink, &key) else {
                    continue;
                };
                let controls = with_defaults(&choice.profile.params);
                let model = &choice.profile.hrtf.model;
                device_entry(&choice.profile.name, model, &controls, sink.is_bluetooth())
            };
            let name = pipewire::entry_key(&key);
            let current = written
                .get(&name)
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok());
            if current.as_ref() != Some(&entry) {
                pipewire::set_entry(pipewire::DEVICES, &name, Some(&entry.to_string()))
                    .with_context(|| format!("writing the entry of '{key}'"))?;
            }
            present.insert(name);
        }
        let stale: Vec<&String> = {
            let adjustments = lock(&self.adjustments);
            written
                .keys()
                .filter(|name| !present.contains(*name))
                .filter(|name| {
                    name.strip_prefix(pipewire::ENTRY_PREFIX)
                        .is_some_and(|key| adjustments.get(key).is_none())
                })
                .collect()
        };
        for name in stale {
            pipewire::set_entry(pipewire::DEVICES, name, None)
                .with_context(|| format!("removing the entry '{name}'"))?;
        }
        Ok(())
    }

    /// The entry of the device listened on, with the live controls; a
    /// `bluetooth` one holds its limiter.
    fn live_entry(&self, bluetooth: bool) -> serde_json::Value {
        let profile = lock(&self.active_profile).clone();
        let model = lock(&self.head_model).clone();
        let controls = lock(&self.cache).clone();
        device_entry(&profile, &model, &controls, bluetooth)
    }

    /// Write `enabled` into [`pipewire::DEVICES`] where it holds another
    /// value or none. Once the entry is there, a switch node of an earlier
    /// release is destroyed.
    fn switch_processing(&self, nodes: &pipewire::Nodes) -> Result<()> {
        let (value, word) = if self.enabled.load(Ordering::Acquire) {
            ("true", "on")
        } else {
            ("false", "off")
        };
        let written = nodes
            .devices
            .as_ref()
            .and_then(|entries| entries.get(pipewire::ENABLED));
        if written.map(String::as_str) != Some(value) {
            pipewire::set_entry(pipewire::DEVICES, pipewire::ENABLED, Some(value))
                .with_context(|| format!("turning processing {word}"))?;
            eprintln!("bigsound-daemon: processing {word}");
        }
        for _ in 0..nodes.leftover_switches {
            pipewire::destroy_leftover_switch()
                .context("removing the switch node of an earlier release")?;
        }
        Ok(())
    }

    /// The default device `sink` as GetState shows it.
    fn device_in_use(&self, sink: &pulse::Sink, nodes: &pipewire::Nodes) -> Device {
        let unrecognized = || {
            find_matching_profile(&lock(&self.profiles), &pulse::match_text(sink, false)).is_none()
        };
        // processing.lua names the default sink once it handles it; Som
        // original leaves a wired output without a graph.
        let handled = nodes
            .listening_key()
            .is_some_and(|key| names_sink(&key, &sink.name));
        let graph = !(self.plays_original() && !sink.is_bluetooth());
        Device {
            name: sink.name.clone(),
            description: sink.description().to_string(),
            live: self.enabled.load(Ordering::Acquire)
                && handled
                && graph
                && sink.state == "RUNNING",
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
        }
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
    use crate::controls::LIMITER;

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

    /// Som original names no graph on a wired output and the limiter alone
    /// on a Bluetooth one, with no control to set; every other profile,
    /// Studio Reference's neutral one included, names the chain at the
    /// default angle with every control, the limiter held on Bluetooth.
    #[test]
    fn original_has_no_graph_but_bluetooth_limiter() {
        let profiles = crate::profiles::bundled_profiles();
        for (name, bluetooth, graph, limiter) in [
            (ORIGINAL, false, "original", None),
            (ORIGINAL, true, "limiter", None),
            ("Studio Reference", false, "chain", Some((0.0, 0.0))),
            ("Studio Reference", true, "chain", Some((1.0, -1.5))),
            ("BigSound", false, "chain", Some((1.0, -1.0))),
            ("Headphones", true, "chain", Some((1.0, -1.5))),
        ] {
            let profile = &profiles[name];
            let controls = with_defaults(&profile.params);
            let entry = device_entry(name, &profile.hrtf.model, &controls, bluetooth);
            let row = format!("{name} bluetooth {bluetooth}");
            assert_eq!(entry["graph"], graph, "{row}");
            let value = |control: &str| entry["params"][control].as_f64();
            let held = value(LIMITER).zip(value("bigloud:ceiling_db"));
            assert_eq!(held, limiter, "{row}");
            if name == ORIGINAL {
                assert_eq!(entry.as_object().unwrap().len(), 1, "{row}");
            } else {
                assert_eq!(entry["params"].as_object().unwrap().len(), 43, "{row}");
                assert_eq!(
                    (&entry["model"], &entry["azimuth"], &entry["elevation"]),
                    (
                        &serde_json::json!("Neumann KU100"),
                        &serde_json::json!(47.0),
                        &serde_json::json!(0.0)
                    ),
                    "{row}"
                );
            }
        }
    }
}
