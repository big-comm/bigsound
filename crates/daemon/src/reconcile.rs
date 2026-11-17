//! Reconciling: bringing PipeWire in line with the files after events, and
//! the thread that runs one reconcile for each burst of events.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::service_inner::{lock, Device, ServiceInner};
use crate::{heads, pipewire, pulse, voice};
use anyhow::{Context, Result};
use bigsound_core::head_model::HeadModel;
use bigsound_core::metadata::{self, Listening, ORIGINAL_GRAPH};
use bigsound_core::profiles::{load_profiles, playing, Target};
use bigsound_core::state_files::Files;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// `model`, once its sets are there: a SOFA model stored before the grid
/// has them built now. The first model when they cannot be, which is
/// logged.
pub fn playable_model(model: &HeadModel) -> HeadModel {
    if let HeadModel::Own { sofa } = model {
        if let Err(why) = heads::ensure_sets(&sofa.sha256) {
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
/// [`Listening`]), else `<sink>::<active port>` as pipewire-pulse
/// reports it, the same string: both name the card's active Route.
pub fn device_key(sink: &pulse::Sink, listening: Option<&Listening>) -> String {
    match listening {
        Some(listening) if names_sink(&listening.key, &sink.name) => listening.key.clone(),
        _ => pulse::device_id(sink),
    }
}

/// Whether device key `key` belongs to the sink named `name`.
fn names_sink(key: &str, name: &str) -> bool {
    key.strip_prefix(name)
        .is_some_and(|port| port.is_empty() || port.starts_with("::"))
}

/// What `processing.lua` tells of the device whose key is `key`, once it
/// handles it as the default sink.
fn told_of<'a>(key: &str, listening: Option<&'a Listening>) -> Option<&'a Listening> {
    listening.filter(|listening| listening.key == key)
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
    /// the default device, every device's entry, what the person said of
    /// each output, and the on/off choice in [`DEVICES`]. Its
    /// failure stays in `pipewire_error` until one succeeds.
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
        let listening = nodes.listening();
        let default = graph.default_device();
        // Another program may have changed the files since the daemon last
        // read them: what they hold now is what plays.
        self.take_files(&Files::read()?);
        *lock(&self.profiles) = load_profiles();
        match default {
            Some(sink) => {
                let key = device_key(sink, listening.as_ref());
                let automatic = told_of(&key, listening.as_ref())
                    .and_then(|listening| listening.automatic.as_deref());
                self.follow_listening_device(&key, automatic);
            }
            // Controls changed now belong to no device; the next device
            // listened on takes its own.
            None => *lock(&self.listening_device) = None,
        }
        // The entries, what the person said of each output and `enabled`, as
        // the files hold them.
        self.write(|_| Ok(()))?;
        for _ in 0..nodes.leftover_switches {
            pipewire::destroy_leftover_switch()
                .context("removing the switch node of an earlier release")?;
        }
        let device = default.map(|sink| self.device_in_use(sink, &nodes, listening.as_ref()));
        *lock(&self.device) = device;
        self.follow_voice(&graph, &nodes);
        Ok(())
    }

    /// The default device `sink` as GetState shows it.
    fn device_in_use(
        &self,
        sink: &pulse::Sink,
        nodes: &pipewire::Nodes,
        listening: Option<&Listening>,
    ) -> Device {
        // processing.lua tells of the default sink once it handles it.
        let told = told_of(&device_key(sink, listening), listening);
        let automatic = told
            .and_then(|listening| listening.automatic.clone())
            .unwrap_or_default();
        Device {
            name: sink.name.clone(),
            description: sink.description().to_string(),
            live: self.enabled.load(Ordering::Acquire)
                && told.is_some_and(|listening| listening.graph != ORIGINAL_GRAPH)
                && sink.state == "RUNNING",
            bluetooth: sink.is_bluetooth(),
            caps: nodes.caps(sink.api()),
            declares_headphone: pulse::declares_headphone(sink),
            // No rule but the first, BigSound's, recognizes it.
            undeclared_usb: sink.is_usb()
                && !sink.is_pro_audio()
                && !pulse::declares_listening_kind(sink)
                && automatic == Target::Caixas.bundled_profile(),
            automatic,
        }
    }

    /// Carry the voice cleanup choices to WirePlumber and wake the thread
    /// that turns the filter on and off.
    pub fn follow_voice(&self, graph: &pulse::Graph, nodes: &pipewire::Nodes) {
        // Missing from pw-dump while empty; the marker tells whether
        // WirePlumber created it.
        let current = nodes.metadata.clone().or_else(|| {
            pipewire::set_entry(metadata::METADATA, pipewire::MARKER, Some("1"))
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
                if let Err(e) = pipewire::set_entry(metadata::METADATA, key, value) {
                    eprintln!("bigsound-daemon: voice cleanup choice '{key}': {e:#}");
                }
            }
        }
        // Full: a wake-up is already pending and will see this too.
        let _ = self.voice_wake.try_send(());
    }

    /// Hold what the default device, whose key is `key`, plays as the files
    /// remember it (see [`playing`]), with `automatic` the profile
    /// Automático picks for it. Another program may have changed it; the
    /// device's graph already holds it, so nothing crossfades.
    pub fn follow_listening_device(&self, key: &str, automatic: Option<&str>) {
        {
            let mut last = lock(&self.listening_device);
            if last.as_deref() != Some(key) {
                eprintln!("bigsound-daemon: listening device {:?} → '{key}'", *last);
                *last = Some(key.to_string());
            }
        }
        let entry = lock(&self.adjustments).get(key).cloned();
        let Some((profile, chosen)) = playing(&lock(&self.profiles), entry.as_ref(), automatic)
        else {
            eprintln!("bigsound-daemon: no profile to play, not even BigSound");
            return;
        };
        let held = (
            lock(&self.active_profile).clone(),
            self.chosen.load(Ordering::Acquire),
        );
        if held != (profile.name.clone(), chosen) {
            eprintln!(
                "bigsound-daemon: playing profile '{}' for '{key}'{}",
                profile.name,
                if chosen { ", as chosen" } else { "" }
            );
        }
        lock(&self.cache).extend(profile.params);
        *lock(&self.head_model) = profile.hrtf.model;
        *lock(&self.active_profile) = profile.name;
        self.chosen.store(chosen, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
