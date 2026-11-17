//! The daemon's state behind the D-Bus interface, its locks, and the
//! changes a client asks for: controls, profiles, head models, on/off.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::reconcile::playable_model;
use crate::voice::Voice;
use crate::{heads, pipewire};
use anyhow::{Context, Result};
use bigsound_core::controls::{control_value, depth_controls, with_defaults, DEPTH};
use bigsound_core::head_model::HeadModel;
use bigsound_core::metadata::{mirror_writes, Caps, DEVICES, REVISION};
use bigsound_core::profiles::{adjustment, load_profiles, Profile, ORIGINAL};
use bigsound_core::state_files::{self, Files};
use bigsound_core::{adjustments, Error};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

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
        e @ (Error::NoDevice | Error::Newer { .. }) => zbus::fdo::Error::InvalidArgs(e.to_string()),
        e @ (Error::NotLoaded | Error::Busy { .. }) => zbus::fdo::Error::Failed(e.to_string()),
    }
}

/// Lock order: `presets` before `updates`, `updates` before the lock on the
/// state files (see [`state_files::write`]), and that before `cache`,
/// `head_model`, `voice`, `profiles` or `adjustments`. Every other lock is
/// held alone, briefly.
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
    /// Whether BigSound processes system audio, as the files held when
    /// last read.
    pub enabled: AtomicBool,
    /// Wakes the thread that announces state changes; holds at most one
    /// pending wake-up.
    pub changes: SyncSender<()>,
    /// Controls the user adjusted per listening device, as the files held
    /// when last read.
    pub adjustments: Mutex<adjustments::Adjustments>,
    pub voice: Mutex<Voice>,
    /// Wakes the thread that turns the voice filter on and off; holds at
    /// most one wake-up.
    pub voice_wake: SyncSender<()>,
    /// Why the last reconcile failed; empty once one succeeds.
    pub pipewire_error: Mutex<String>,
}

impl ServiceInner {
    pub fn new(changes: SyncSender<()>, voice_wake: SyncSender<()>) -> Self {
        // A file of a newer BigSound is left alone: every write is refused
        // with the reason, and the defaults show meanwhile.
        let files = Files::read()
            .inspect_err(|e| eprintln!("bigsound-daemon: {e}"))
            .ok();
        let (enabled, adjustments, programs) = files.map_or_else(
            || {
                (
                    true,
                    adjustments::Adjustments::default(),
                    Default::default(),
                )
            },
            |files| (files.enabled, files.adjustments, files.voice_programs),
        );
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
            enabled: AtomicBool::new(enabled),
            changes,
            adjustments: Mutex::new(adjustments),
            voice: Mutex::new(Voice {
                programs,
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

    /// Keep what the files hold now: the on/off choice, what each device
    /// plays and the programs voice cleanup takes.
    pub fn take_files(&self, files: &Files) {
        self.enabled.store(files.enabled, Ordering::Release);
        *lock(&self.adjustments) = files.adjustments.clone();
        lock(&self.voice).programs = files.voice_programs.clone();
    }

    /// Change the state files as `change` does (see [`state_files::write`]),
    /// publishing the `bigsound-devices` mirror under their lock, and keep
    /// what they hold afterwards.
    pub fn write<T>(&self, change: impl FnOnce(&mut Files) -> Result<T, Error>) -> Result<T> {
        #[expect(
            clippy::disallowed_methods,
            reason = "legacy: migrate to bigsound_audio::Sound::change"
        )]
        let done = state_files::write(change, |files| {
            publish(files)?;
            self.take_files(files);
            Ok(())
        })?;
        Ok(done)
    }

    /// Turn processing on or off, then bring PipeWire in line. Nothing is
    /// saved when the mirror cannot be written, as while WirePlumber is
    /// down; the error says why.
    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.write(|files| {
            files.enabled = enabled;
            Ok(())
        })?;
        self.reconcile()
    }

    /// Play `played`, a profile with the controls and head model it plays
    /// now, `chosen` by the person or not: the device listened on remembers
    /// it under the lock, its entry published, and only then the daemon
    /// holds it. Without such a device the daemon holds it alone. Callers
    /// hold `updates`.
    fn play(&self, played: Profile, chosen: bool) -> Result<()> {
        if let Some(key) = lock(&self.listening_device).clone() {
            let base = lock(&self.profiles).get(&played.name).cloned();
            let base = base.with_context(|| format!("profile '{}' is gone", played.name))?;
            self.write(|files| {
                files
                    .adjustments
                    .remember(adjustment(&key, &played, &base, chosen));
                Ok(())
            })?;
        }
        *lock(&self.cache) = played.params;
        *lock(&self.head_model) = played.hrtf.model;
        *lock(&self.active_profile) = played.name;
        self.chosen.store(chosen, Ordering::Release);
        Ok(())
    }

    /// The profile in use, with the controls and head model it plays now.
    fn played(&self) -> Result<Profile> {
        let name = lock(&self.active_profile).clone();
        let played = lock(&self.profiles).get(&name).cloned();
        let mut played = played.with_context(|| format!("profile '{name}' is gone"))?;
        played.params = lock(&self.cache).clone();
        played.hrtf.model = lock(&self.head_model).clone();
        Ok(played)
    }

    /// Set `params` over the live controls. Callers hold `updates`.
    fn apply_controls(&self, params: &HashMap<String, f64>) -> Result<()> {
        let mut played = self.played()?;
        let params = params.iter().map(|(name, value)| (name.clone(), *value));
        played.params.extend(params);
        self.play(played, self.chosen.load(Ordering::Acquire))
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
        let mut played = profile.clone();
        played.params = with_defaults(&profile.params);
        self.play(played, chosen)
    }

    /// Play `model` on the listening device: its graphs load again with
    /// the model's impulse responses.
    pub fn set_head_model(&self, model: HeadModel) -> Result<()> {
        self.check_tunable()?;
        let _update = lock(&self.updates);
        if *lock(&self.head_model) == model {
            return Ok(());
        }
        let mut played = self.played()?;
        played.hrtf.model = model;
        self.play(played, self.chosen.load(Ordering::Acquire))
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
    pub fn answer(
        &self,
        device: &str,
        answer: impl FnOnce(&mut adjustments::Output),
    ) -> Result<()> {
        self.write(|files| {
            let mut output = files.adjustments.output(device);
            answer(&mut output);
            files.adjustments.set_output(output);
            Ok(())
        })
    }
}

/// How long [`publish`] waits for WirePlumber to hold the revision it wrote.
const ECHO_WAIT: Duration = Duration::from_secs(2);

/// Write the mirror of `files` into `bigsound-devices` (see
/// [`mirror_writes`]), then wait until WirePlumber holds the revision
/// written, so the next writer to take the lock reads it.
fn publish(files: &Files) -> Result<(), Error> {
    let failed = |e: anyhow::Error| Error::Failed(format!("{e:#}"));
    // pw-dump leaves out a metadata object without entries; a write to one
    // that is not there fails.
    let written = pipewire::read().map_err(failed)?.devices;
    let written = written.unwrap_or_default();
    let writes = mirror_writes(&written, files, &load_profiles(), playable_model);
    let mut revision = None;
    for (name, value) in &writes {
        let doing = if value.is_some() {
            "writing"
        } else {
            "removing"
        };
        pipewire::set_entry(DEVICES, name, value.as_deref())
            .with_context(|| format!("{doing} '{name}'"))
            .map_err(failed)?;
        if name == REVISION {
            revision = value.clone();
        }
    }
    let Some(revision) = revision else {
        return Ok(());
    };
    let deadline = Instant::now() + ECHO_WAIT;
    loop {
        let held = pipewire::read().map_err(failed)?.devices;
        if held.as_ref().and_then(|entries| entries.get(REVISION)) == Some(&revision) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::Failed(format!(
                "WirePlumber did not take revision {revision} of bigsound-devices in {ECHO_WAIT:?}"
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
