//! The daemon's state behind the D-Bus interface, its locks, and the
//! changes a client asks for: controls, profiles, head models, on/off.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::controls::{
    all_values, control_value, depth_controls, device_values, internal_values, with_defaults,
    DEPTH, LIMITER,
};
use crate::head_model::{graph_id, Angle, HeadModel, ORIGINAL_GRAPH};
use crate::profiles::{changes_from, load_profiles, Profile, ORIGINAL};
use crate::reconcile::{crossfade_hrtf, push};
use crate::state_files::{load_adjustments, load_enabled, load_voice_programs, save_enabled};
use crate::voice::Voice;
use crate::{adjustments, heads};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The default sink, when it is a device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub node: u32,
    pub name: String,
    pub description: String,
    /// Its graph reports BigSound's controls: it has run with processing on.
    pub live: bool,
    /// A stream plays on it: its sink runs.
    pub playing: bool,
    /// A BlueZ output, whose limiter [`device_values`] keeps on.
    pub bluetooth: bool,
    /// It declares a headphone or headset form factor.
    pub declares_headphone: bool,
    /// A USB output outside a pro-audio profile that declares no
    /// headphone, headset or speaker form factor, and no profile's pattern
    /// recognizes: an audio interface, or a microphone with a jack.
    pub undeclared_usb: bool,
    /// The profile Automático picks for it.
    pub automatic: String,
    /// Echo canceller references capturing this device, or capturing
    /// nothing yet: they play its controls.
    pub references: Vec<u32>,
    /// The public controls its graph holds otherwise than wanted after
    /// the last reconcile, whose push of them failed.
    pub mismatched_controls: Vec<String>,
}

/// Locks `mutex`, recovering the guard of a poisoned lock.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A D-Bus failure carrying `e` and its causes.
pub fn failed(e: anyhow::Error) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(format!("{e:#}"))
}

/// Lock order: `updates` before `cache`, `head_model` or `voice`; `presets`
/// before `updates` and `profiles`. Every other lock is held alone, briefly.
pub struct ServiceInner {
    /// Serializes everything that changes PipeWire: control writes, the
    /// processing switch and reconciles.
    pub updates: Mutex<()>,
    pub cache: Mutex<HashMap<String, f64>>,
    /// The head model of the listening device's graph, beside `cache`.
    pub head_model: Mutex<HeadModel>,
    /// The SOFA files stored (see `heads.rs`), by name.
    pub own_models: Mutex<Vec<heads::Sofa>>,
    pub profiles: Mutex<HashMap<String, Profile>>,
    /// Serializes changes to the user presets' files.
    pub presets: Mutex<()>,
    pub active_profile: Mutex<String>,
    /// The person chose the active profile for the listening device;
    /// `false` while it plays what Automático picks. Set with
    /// `active_profile`, under `updates`.
    pub chosen: AtomicBool,
    /// The key of the device whose profile was last applied (see
    /// [`crate::reconcile::device_key`]).
    pub listening_device: Mutex<Option<String>>,
    /// The default sink when it is a device, from the last reconcile.
    pub device: Mutex<Option<Device>>,
    /// Whether BigSound processes system audio. Persisted.
    pub enabled: AtomicBool,
    /// Wakes the thread that announces state changes; holds at most one
    /// pending wake-up.
    pub changes: SyncSender<()>,
    /// Controls the user adjusted per listening device. Persisted.
    pub adjustments: Mutex<adjustments::Adjustments>,
    /// Asks for the adjustments to be written; holds at most one request.
    pub save_adjustments: SyncSender<()>,
    pub voice: Mutex<Voice>,
    /// Wakes the thread that turns the voice filter on and off; holds at
    /// most one wake-up.
    pub voice_wake: SyncSender<()>,
    /// Why the last reconcile failed; empty once one succeeds.
    pub pipewire_error: Mutex<String>,
}

impl ServiceInner {
    pub fn new(
        changes: SyncSender<()>,
        save_adjustments: SyncSender<()>,
        voice_wake: SyncSender<()>,
    ) -> Self {
        Self {
            updates: Mutex::new(()),
            cache: Mutex::new(with_defaults(&HashMap::new())),
            head_model: Mutex::new(HeadModel::default()),
            own_models: Mutex::new(heads::list()),
            profiles: Mutex::new(load_profiles()),
            presets: Mutex::new(()),
            // PARAMS holds the BigSound profile's values.
            active_profile: Mutex::new("BigSound".to_string()),
            chosen: AtomicBool::new(false),
            listening_device: Mutex::new(None),
            device: Mutex::new(None),
            enabled: AtomicBool::new(load_enabled()),
            changes,
            adjustments: Mutex::new(load_adjustments()),
            save_adjustments,
            voice: Mutex::new(Voice {
                programs: load_voice_programs(),
                ..Voice::default()
            }),
            voice_wake,
            pipewire_error: Mutex::new(String::new()),
        }
    }

    /// Let clients know the state may have changed; the announcing thread
    /// compares it with what it announced last.
    pub fn changed(&self) {
        // Full: a wake-up is already pending and will see this change too.
        let _ = self.changes.try_send(());
    }

    /// The nodes whose graphs play the controls, and whether they play on
    /// a Bluetooth output: the default device and the echo canceller
    /// references capturing it, while processing is on and the device does
    /// not play Som original, which has no graph for the controls.
    pub fn processed_nodes(&self) -> Option<(Vec<u32>, bool)> {
        if !self.enabled.load(Ordering::Acquire) || self.plays_original() {
            return None;
        }
        lock(&self.device).as_ref().map(|device| {
            let mut nodes = vec![device.node];
            nodes.extend(&device.references);
            (nodes, device.bluetooth)
        })
    }

    /// After a change made by the person: remember for the device listened
    /// on the profile, whether they chose it, and the controls that differ
    /// from it.
    pub fn remember_adjustment(&self) {
        let Some(device) = lock(&self.listening_device).clone() else {
            return;
        };
        let profile = lock(&self.active_profile).clone();
        let cache = lock(&self.cache).clone();
        let model = lock(&self.head_model).clone();
        let Some((changes, head_model)) = lock(&self.profiles).get(&profile).map(|base| {
            (
                changes_from(&cache, base),
                (model != base.hrtf.model).then_some(model),
            )
        }) else {
            return;
        };
        let changed = lock(&self.adjustments).remember(adjustments::Adjustment {
            device,
            profile,
            changes,
            head_model,
            chosen: Some(self.chosen.load(Ordering::Acquire)),
        });
        if changed {
            self.persist_adjustments();
        }
    }

    pub fn persist_adjustments(&self) {
        // Full: a write is already pending and will include this.
        let _ = self.save_adjustments.try_send(());
    }

    /// Turn processing on or off. The choice is kept, and saved, even when
    /// PipeWire cannot follow it now: the next reconcile tries again, and
    /// `pipewire_error` says why it has not. The error is the first of
    /// saving and applying that failed.
    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.enabled.store(enabled, Ordering::Release);
        let saved = save_enabled(enabled);
        let applied = self.reconcile();
        saved.and(applied)
    }

    /// Set `params` over the controls of the processed graphs, crossfading
    /// a change of the HRTF gains, and keep them once PipeWire took them.
    /// Callers hold `updates`, and reload the graphs when the angle changed
    /// (see [`Self::graph`]).
    pub fn apply_controls(&self, params: &HashMap<String, f64>) -> Result<()> {
        let previous = lock(&self.cache).clone();
        let mut snapshot = previous.clone();
        for (k, v) in params {
            snapshot.insert(k.clone(), *v);
        }
        // Commit the visible state only after PipeWire accepts the update.
        if let Some((nodes, bluetooth)) = self.processed_nodes() {
            // Before the crossfade, whose steps belong to neither profile:
            // the new profile's ceiling holds over them.
            if previous[LIMITER] == 0.0 && snapshot[LIMITER] != 0.0 {
                for &node in &nodes {
                    push(node, &[(LIMITER, 1.0)])?;
                }
            }
            crossfade_hrtf(&nodes, &previous, &snapshot)?;
            let values = device_values(all_values(&snapshot), bluetooth);
            for node in nodes {
                push(node, &values)?;
            }
        }
        *lock(&self.cache) = snapshot;
        Ok(())
    }

    /// The device in use plays Som original: its converter holds no graph
    /// for the controls (see [`ORIGINAL`]).
    pub fn plays_original(&self) -> bool {
        *lock(&self.active_profile) == ORIGINAL
    }

    /// Refuse a change of the controls or head model while the device in
    /// use plays Som original, where nothing plays them.
    fn check_tunable(&self) -> zbus::fdo::Result<()> {
        if self.plays_original() {
            return Err(zbus::fdo::Error::Failed(
                "the device in use plays the original sound (Som original), which has nothing to \
                 adjust; choose another optimization first"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Play `profile`; `chosen` when the person chose it rather than
    /// Automático. Into or out of Som original the controls only change
    /// here: the graph is loaded or taken out after, and a graph loaded
    /// takes its controls then.
    pub fn apply_profile_inner(&self, profile: &Profile, chosen: bool) -> Result<()> {
        let before = self.graph();
        {
            let _update = lock(&self.updates);
            if self.plays_original() || profile.name == ORIGINAL {
                lock(&self.cache).extend(profile.params.clone());
            } else {
                self.apply_controls(&profile.params)?;
            }
            *lock(&self.active_profile) = profile.name.clone();
            self.chosen.store(chosen, Ordering::Release);
            *lock(&self.head_model) = profile.hrtf.model.clone();
        }
        self.reload_after(&before)
    }

    /// The graph the listening device plays (see [`graph_id`]), or
    /// [`ORIGINAL_GRAPH`] for none.
    fn graph(&self) -> String {
        if self.plays_original() {
            return ORIGINAL_GRAPH.to_string();
        }
        let model = lock(&self.head_model).clone();
        graph_id(&model, Angle::of(&lock(&self.cache)))
    }

    /// Load the graphs again when the impulse responses they play are no
    /// longer `before`; they take their controls back.
    fn reload_after(&self, before: &str) -> Result<()> {
        if self.graph() == before {
            Ok(())
        } else {
            self.reconcile()
        }
    }

    /// Play `model` on the listening device. Its graphs load again with
    /// the model's impulse responses, then take their controls back.
    pub fn set_head_model(&self, model: HeadModel) -> Result<()> {
        self.check_tunable()?;
        let mut current = lock(&self.head_model);
        if *current == model {
            return Ok(());
        }
        *current = model;
        drop(current);
        self.reconcile()
    }

    /// Store the SOFA file at `path`, build its impulse responses and play
    /// them on the listening device; the model's id.
    pub fn load_head_model(&self, path: &std::path::Path) -> zbus::fdo::Result<String> {
        self.check_tunable()?;
        if !path.is_absolute() {
            return Err(zbus::fdo::Error::InvalidArgs(
                "the SOFA file's path must be absolute".into(),
            ));
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sofa = heads::read(path)
            .and_then(|bytes| heads::add(&name, &bytes))
            .map_err(|e| {
                let e = zbus::fdo::Error::from(e);
                eprintln!("bigsound-daemon: loading {}: {e}", path.display());
                e
            })?;
        self.store_model(&sofa);
        let model = HeadModel::Own { sofa };
        let id = model.id();
        self.set_head_model(model).map_err(failed)?;
        Ok(id)
    }

    /// List stored model `sofa` among the head models.
    pub fn store_model(&self, sofa: &heads::Sofa) {
        let mut models = lock(&self.own_models);
        if !models.contains(sofa) {
            models.push(sofa.clone());
            heads::sort(&mut models);
        }
    }

    /// Set control `name` (or the depth alias) to `value`; an angle loads
    /// the graphs again.
    pub fn set_control(&self, name: &str, value: f64) -> zbus::fdo::Result<()> {
        self.check_tunable()?;
        let before = self.graph();
        self.set_graph_control(name, value)?;
        self.reload_after(&before).map_err(failed)
    }

    /// [`Self::set_control`] on the graphs' controls, under `updates`.
    fn set_graph_control(&self, name: &str, value: f64) -> zbus::fdo::Result<()> {
        let _update = lock(&self.updates);
        if name == DEPTH {
            let controls = depth_controls(value, &lock(&self.cache)).ok_or_else(|| {
                zbus::fdo::Error::InvalidArgs(
                    "depth is 0 (off), 1 (Suave), 2 (Natural) or 3 (Intensa)".into(),
                )
            })?;
            return self.apply_controls(&controls).map_err(failed);
        }
        let value = control_value(name, value).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter or value outside its finite range: '{name}'"
            ))
        })?;
        let previous = lock(&self.cache).clone();
        let mut snapshot = previous.clone();
        snapshot.insert(name.to_string(), value);
        if let Some((nodes, bluetooth)) = self.processed_nodes() {
            crossfade_hrtf(&nodes, &previous, &snapshot).map_err(failed)?;
            let values = device_values(internal_values(name, &snapshot), bluetooth);
            for node in nodes {
                push(node, &values).map_err(failed)?;
            }
        }
        *lock(&self.cache) = snapshot;
        Ok(())
    }

    pub fn apply_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        let profile = {
            let profiles = self
                .profiles
                .lock()
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            profiles
                .get(name)
                .cloned()
                .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such profile '{name}'")))?
        };
        self.apply_profile_inner(&profile, true).map_err(failed)
    }

    /// The device in use plays what Automático picks, without the controls
    /// changed on it.
    pub fn use_automatic(&self) -> zbus::fdo::Result<()> {
        let automatic = self.automatic();
        if automatic.is_empty() {
            return Err(zbus::fdo::Error::Failed(
                "no sound card or Bluetooth device is in use".into(),
            ));
        }
        let profile = lock(&self.profiles)
            .get(&automatic)
            .cloned()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("profile '{automatic}' is gone")))?;
        self.apply_profile_inner(&profile, false).map_err(failed)
    }

    /// The profile Automático picks for the device in use; empty without one.
    pub fn automatic(&self) -> String {
        lock(&self.device)
            .as_ref()
            .map(|device| device.automatic.clone())
            .unwrap_or_default()
    }

    /// When Automático picks another profile for the device in use, play it
    /// there, unless the person chose one.
    pub fn follow_automatic(&self) -> zbus::fdo::Result<()> {
        let automatic = self.automatic();
        let active = lock(&self.active_profile).clone();
        if self.chosen.load(Ordering::Acquire) || automatic.is_empty() || active == automatic {
            return Ok(());
        }
        self.use_automatic()?;
        self.remember_adjustment();
        Ok(())
    }

    /// Record what the person said about an output.
    pub fn answer(&self, device: &str, answer: impl FnOnce(&mut adjustments::Output)) {
        let changed = {
            let mut adjustments = lock(&self.adjustments);
            let mut output = adjustments.output(device);
            answer(&mut output);
            adjustments.set_output(output)
        };
        if changed {
            self.persist_adjustments();
        }
    }
}
