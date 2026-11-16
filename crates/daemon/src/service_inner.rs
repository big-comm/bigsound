//! The daemon's state behind the D-Bus interface, its locks, and the
//! changes a client asks for: controls, profiles, head models, on/off.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::reconcile::playable_entry;
use crate::voice::Voice;
use crate::{heads, pipewire};
use anyhow::Result;
use bigsound_core::controls::{control_value, depth_controls, with_defaults, DEPTH};
use bigsound_core::head_model::HeadModel;
use bigsound_core::metadata::{entry_key, Caps, DEVICES};
use bigsound_core::profiles::{changes_from, load_profiles, Profile, ORIGINAL};
use bigsound_core::state_files::{
    adjustments_path, atomic_write, load_adjustments, load_enabled, load_voice_programs,
    save_enabled,
};
use bigsound_core::{adjustments, Error};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The default sink, when it is a device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub name: String,
    pub description: String,
    /// BigSound's graph runs on it: processing is on, `processing.lua`
    /// handles it, a stream plays on it, and it is not a wired output in
    /// Som original, which holds no graph.
    pub live: bool,
    /// A BlueZ output.
    pub bluetooth: bool,
    /// What its graph holds whatever its entry asks.
    pub caps: Caps,
    /// It declares a headphone or headset form factor.
    pub declares_headphone: bool,
    /// A USB output outside a pro-audio profile that declares no
    /// headphone, headset or speaker form factor, and that Automático plays
    /// BigSound on, no other rule recognizing it: an audio interface, or a
    /// microphone with a jack.
    pub undeclared_usb: bool,
    /// The profile Automático picks for it, as `processing.lua` tells it;
    /// empty until it does.
    pub automatic: String,
}

/// Locks `mutex`, recovering the guard of a poisoned lock.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A D-Bus failure carrying `e` and its causes.
pub fn failed(e: anyhow::Error) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(format!("{e:#}"))
}

/// The D-Bus error of `e`: InvalidArgs for what is refused.
pub fn dbus_error(e: Error) -> zbus::fdo::Error {
    match e {
        Error::Refused(why) => zbus::fdo::Error::InvalidArgs(why),
        Error::Failed(why) => zbus::fdo::Error::Failed(why),
        Error::LimitsExceeded(why) => zbus::fdo::Error::LimitsExceeded(why),
    }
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
    /// The SOFA files stored (see [`bigsound_core::heads`]), by name.
    pub own_models: Mutex<Vec<bigsound_core::heads::Sofa>>,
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
            own_models: Mutex::new(bigsound_core::heads::list()),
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

    /// Write the adjustments once the controls have been still for a
    /// second: a slider drag is one write, not one per step.
    pub fn save_adjustments_later(&self, requests: &Receiver<()>) {
        const STILL: Duration = Duration::from_secs(1);
        while requests.recv().is_ok() {
            while let Ok(()) = requests.recv_timeout(STILL) {}
            let json = lock(&self.adjustments).to_json();
            let path = adjustments_path();
            if let Err(e) = atomic_write(&path, json.as_bytes(), false) {
                eprintln!("bigsound-daemon: saving {}: {e}", path.display());
            }
        }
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

    /// Write the entry of the device listened on as it plays `profile`,
    /// `chosen` by the person or not, with `controls` and head model `model`
    /// (see [`playable_entry`]), which `processing.lua` applies to its graphs;
    /// nothing while the default sink is no device. Callers hold `updates`,
    /// and keep the new state only once this succeeds.
    fn publish_entry(
        &self,
        profile: &str,
        chosen: bool,
        model: &HeadModel,
        controls: &HashMap<String, f64>,
    ) -> Result<()> {
        let Some(key) = lock(&self.listening_device).clone() else {
            return Ok(());
        };
        let entry = playable_entry(profile, chosen, model, controls);
        pipewire::set_entry(DEVICES, &entry_key(&key), Some(&entry.to_string()))
    }

    /// Set `params` over the live controls once the device's entry holds
    /// them. Callers hold `updates`.
    fn apply_controls(&self, params: &HashMap<String, f64>) -> Result<()> {
        let mut controls = lock(&self.cache).clone();
        controls.extend(params.iter().map(|(name, value)| (name.clone(), *value)));
        let profile = lock(&self.active_profile).clone();
        let model = lock(&self.head_model).clone();
        let chosen = self.chosen.load(Ordering::Acquire);
        self.publish_entry(&profile, chosen, &model, &controls)?;
        *lock(&self.cache) = controls;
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
    /// Automático.
    pub fn apply_profile_inner(&self, profile: &Profile, chosen: bool) -> Result<()> {
        let _update = lock(&self.updates);
        let mut controls = lock(&self.cache).clone();
        controls.extend(profile.params.clone());
        self.publish_entry(&profile.name, chosen, &profile.hrtf.model, &controls)?;
        *lock(&self.cache) = controls;
        *lock(&self.active_profile) = profile.name.clone();
        self.chosen.store(chosen, Ordering::Release);
        *lock(&self.head_model) = profile.hrtf.model.clone();
        Ok(())
    }

    /// Play `model` on the listening device: its graphs load again with
    /// the model's impulse responses.
    pub fn set_head_model(&self, model: HeadModel) -> Result<()> {
        self.check_tunable()?;
        let _update = lock(&self.updates);
        if *lock(&self.head_model) == model {
            return Ok(());
        }
        let profile = lock(&self.active_profile).clone();
        let controls = lock(&self.cache).clone();
        let chosen = self.chosen.load(Ordering::Acquire);
        self.publish_entry(&profile, chosen, &model, &controls)?;
        *lock(&self.head_model) = model;
        Ok(())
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
        let sofa = bigsound_core::heads::read(path)
            .and_then(|bytes| heads::add(&name, &bytes))
            .map_err(|e| {
                let e = dbus_error(e);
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
    pub fn store_model(&self, sofa: &bigsound_core::heads::Sofa) {
        let mut models = lock(&self.own_models);
        if !models.contains(sofa) {
            models.push(sofa.clone());
            bigsound_core::heads::sort(&mut models);
        }
    }

    /// Set control `name` (or the depth alias) to `value`; an angle loads
    /// the graphs again.
    pub fn set_control(&self, name: &str, value: f64) -> zbus::fdo::Result<()> {
        self.check_tunable()?;
        let _update = lock(&self.updates);
        let controls = if name == DEPTH {
            depth_controls(value, &lock(&self.cache)).ok_or_else(|| {
                zbus::fdo::Error::InvalidArgs(
                    "depth is 0 (off), 1 (Suave), 2 (Natural) or 3 (Intensa)".into(),
                )
            })?
        } else {
            let value = control_value(name, value).ok_or_else(|| {
                zbus::fdo::Error::InvalidArgs(format!(
                    "unknown parameter or value outside its finite range: '{name}'"
                ))
            })?;
            HashMap::from([(name.to_string(), value)])
        };
        self.apply_controls(&controls).map_err(failed)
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
        if lock(&self.device).is_none() {
            return Err(zbus::fdo::Error::Failed(
                "no sound card or Bluetooth device is in use".into(),
            ));
        }
        let automatic = self.automatic();
        if automatic.is_empty() {
            return Err(zbus::fdo::Error::Failed(
                "BigSound's WirePlumber script has not picked a profile for the device in use; \
                 is its configuration loaded?"
                    .into(),
            ));
        }
        let profile = lock(&self.profiles)
            .get(&automatic)
            .cloned()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("profile '{automatic}' is gone")))?;
        self.apply_profile_inner(&profile, false).map_err(failed)
    }

    /// The profile Automático picks for the device in use, as
    /// `processing.lua` tells it; empty without a device, or until it does.
    pub fn automatic(&self) -> String {
        lock(&self.device)
            .as_ref()
            .map(|device| device.automatic.clone())
            .unwrap_or_default()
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
