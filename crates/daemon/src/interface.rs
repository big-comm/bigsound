//! The D-Bus interface `com.bigcommunity.BigSound1` and the thread that
//! announces its state changes.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::get_state::State;
use crate::service_inner::{dbus_error, failed, lock, ServiceInner};
use crate::voice;
use bigsound_core::controls::{depth, resolve_internal, DEPTH, PARAMS};
use bigsound_core::head_model::HeadModel;
use bigsound_core::heads;
use bigsound_core::presets::{read_preset_file, write_preset_file};
use bigsound_core::state_files::{valid_voice_program, VOICE_PROGRAMS_LIMIT};
use bigsound_core::Error;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use zbus::interface;
use zbus::object_server::{InterfaceRef, SignalEmitter};

/// An output's `node.name`, as SetDeviceKind and DismissKindPrompt take it.
pub fn check_output_name(name: &str) -> zbus::fdo::Result<()> {
    if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(zbus::fdo::Error::InvalidArgs(
            "an output name is 1 to 256 bytes without control characters".into(),
        ))
    }
}

#[derive(Clone)]
pub struct BigSoundService {
    pub inner: Arc<ServiceInner>,
}

/// Run blocking work (subprocesses, file writes) on zruntime's pool, so the
/// thread serving D-Bus keeps answering other calls meanwhile, then let
/// clients know what changed.
pub async fn offload<T: Send + 'static>(
    inner: &Arc<ServiceInner>,
    work: impl FnOnce(&ServiceInner) -> T + Send + 'static,
) -> T {
    let inner = Arc::clone(inner);
    zruntime::unblock(move || {
        let result = work(&inner);
        inner.changed();
        result
    })
    .await
}

#[interface(name = "com.bigcommunity.BigSound1")]
impl BigSoundService {
    async fn set(&self, name: String, value: f64) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.set_control(&name, value)?;
            Ok(())
        })
        .await
    }

    async fn apply_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.apply_profile(&name)?;
            Ok(())
        })
        .await
    }

    async fn use_automatic(&self) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.use_automatic()?;
            Ok(())
        })
        .await
    }

    /// Play head model `id` (see `head_models` in GetState) on the device
    /// in use; its graph loads again, so the sound pauses for a moment.
    async fn set_head_model(&self, id: String) -> zbus::fdo::Result<()> {
        let model = HeadModel::from_id(&id).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!(
                "a head model is \"Neumann KU100\", \"KEMAR\" or a SOFA file loaded, not '{id}'"
            ))
        })?;
        offload(&self.inner, move |inner| {
            inner.set_head_model(model).map_err(failed)?;
            Ok(())
        })
        .await
    }

    /// Make the SOFA file at `path` a head model and play it on the device
    /// in use; its id. Building its impulse responses takes a few seconds
    /// the first time; a file that cannot be used is InvalidArgs.
    async fn load_head_model(&self, path: String) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| {
            let id = inner.load_head_model(std::path::Path::new(&path))?;
            Ok(id)
        })
        .await
    }

    /// The SOFA file of head model `sofa:<sha256>`, open for reading, for a
    /// preset file: tens of megabytes do not fit a D-Bus message.
    async fn get_head_model_file(&self, id: String) -> zbus::fdo::Result<zbus::OwnedFd> {
        let sha256 = id
            .strip_prefix("sofa:")
            .filter(|sha256| heads::valid_sha256(sha256))
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("'{id}' is no SOFA file")))?
            .to_string();
        zruntime::unblock(move || {
            heads::open(&sha256)
                .map(|file| std::os::fd::OwnedFd::from(file).into())
                .map_err(|e| zbus::fdo::Error::Failed(format!("opening head model {sha256}: {e}")))
        })
        .await
    }

    async fn save_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.save_profile(&name)).await
    }

    async fn rename_profile(&self, old: String, new: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.rename_profile(&old, &new)).await
    }

    async fn import_profile(&self, json: String) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| inner.import_profile(&json)).await
    }

    /// ImportProfile for the preset file open at `file`, which may carry a
    /// SOFA file too large for a D-Bus message.
    async fn import_profile_file(&self, file: zbus::OwnedFd) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| {
            let json = read_preset_file(std::fs::File::from(std::os::fd::OwnedFd::from(file)))
                .map_err(dbus_error)?;
            inner.import_profile(&json)
        })
        .await
    }

    /// Write the preset file of profile `name`, or for "" of the settings
    /// in use, named `preset_name` ("" for a profile, which keeps its own),
    /// into `file`, a regular file open for writing, which it replaces
    /// from the start. The client writes into a file of its own (a
    /// temporary one it renames into place keeps the old file whole).
    async fn export_profile_file(
        &self,
        name: String,
        preset_name: String,
        file: zbus::OwnedFd,
    ) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            let json = inner.export_profile(&name, &preset_name)?;
            write_preset_file(std::fs::File::from(std::os::fd::OwnedFd::from(file)), &json)
                .map_err(dbus_error)
        })
        .await
    }

    async fn delete_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.delete_profile(&name)).await
    }

    /// `headphone`: Automático takes output `device` (a `node.name`) for a
    /// headphone; `recording`: for one the person records or streams with,
    /// which plays Som original; "": for what it declares.
    async fn set_device_kind(&self, device: String, kind: String) -> zbus::fdo::Result<()> {
        let (headphone, recording) = match kind.as_str() {
            "headphone" => (true, false),
            "recording" => (false, true),
            "" => (false, false),
            _ => {
                return Err(zbus::fdo::Error::InvalidArgs(format!(
                    "a device kind is \"headphone\", \"recording\" or \"\", not '{kind}'"
                )))
            }
        };
        check_output_name(&device)?;
        offload(&self.inner, move |inner| {
            inner
                .answer(&device, |output| {
                    output.headphone = headphone;
                    output.recording = recording;
                })
                .map_err(failed)?;
            // processing.lua picks the output's profile again from the
            // answer, and the reconcile that follows what it tells plays it.
            inner.reconcile().map_err(failed)
        })
        .await
    }

    /// Stop asking what output `device` is: whether a Bluetooth output is a
    /// headphone, whether a USB one records or streams.
    async fn dismiss_kind_prompt(&self, device: String) -> zbus::fdo::Result<()> {
        check_output_name(&device)?;
        offload(&self.inner, move |inner| {
            inner
                .answer(&device, |output| output.dismissed = true)
                .map_err(failed)
        })
        .await
    }

    /// Turn processing on or off. The system output stays the device the
    /// user chose; on runs BigSound's chain inside it.
    async fn set_enabled(&self, enabled: bool) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.set_enabled(enabled).map_err(failed)
        })
        .await
    }

    /// Clean one playing stream, by `object.serial`, or stop cleaning it, for
    /// as long as it plays.
    async fn set_voice_cleanup(&self, serial: u64, on: bool) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            {
                let mut voice = lock(&inner.voice);
                if !voice
                    .streams
                    .iter()
                    .any(|stream| stream.serial() == Some(serial))
                {
                    return Err(zbus::fdo::Error::InvalidArgs(format!(
                        "no playing stream {serial}"
                    )));
                }
                voice.choices.insert(serial, on);
                voice.failure = None;
                voice.ask_again = true;
            }
            inner.reconcile().map_err(failed)
        })
        .await
    }

    /// Clean the streams of `program` from now on, or stop.
    async fn set_voice_program(&self, program: String, remembered: bool) -> zbus::fdo::Result<()> {
        if !valid_voice_program(&program) {
            return Err(zbus::fdo::Error::InvalidArgs(
                "a program name is 1..=256 bytes without control characters".into(),
            ));
        }
        offload(&self.inner, move |inner| {
            inner
                .write(|files| {
                    let programs = &mut files.voice_programs;
                    if remembered
                        && !programs.contains(&program)
                        && programs.len() >= VOICE_PROGRAMS_LIMIT
                    {
                        return Err(Error::LimitsExceeded(format!(
                            "at most {VOICE_PROGRAMS_LIMIT} programs are remembered"
                        )));
                    }
                    if remembered {
                        programs.insert(program);
                    } else {
                        programs.remove(&program);
                    }
                    Ok(())
                })
                .map_err(|e| match e.downcast::<Error>() {
                    Ok(e) => dbus_error(e),
                    Err(e) => failed(e),
                })?;
            {
                let mut voice = lock(&inner.voice);
                voice.failure = None;
                voice.ask_again = true;
            }
            inner.reconcile().map_err(failed)
        })
        .await
    }

    /// Set the output filter's `model` (`dfn3`, `dpdfnet`),
    /// `intensity` (0..100) or `channels` (`stereo`, `mono`).
    async fn set_voice_setting(&self, name: String, value: String) -> zbus::fdo::Result<()> {
        let setting = voice::setting(&name, &value).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("no filter setting {name} = {value}"))
        })?;
        offload(&self.inner, move |inner| {
            let result = voice::set(&setting);
            let status = voice::status();
            let mut voice = lock(&inner.voice);
            voice.filter = status.ok();
            drop(voice);
            inner.changed();
            result.map_err(failed)
        })
        .await
    }

    fn get(&self, name: &str) -> zbus::fdo::Result<f64> {
        if name != DEPTH && resolve_internal(name).is_none() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter '{name}'"
            )));
        }
        let cache = self
            .inner
            .cache
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        if name == DEPTH {
            return Ok(depth(&cache));
        }
        cache
            .get(name)
            .copied()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("'{name}' missing from cache")))
    }

    fn list(&self) -> zbus::fdo::Result<Vec<String>> {
        Ok(PARAMS
            .iter()
            .map(|(name, _, _)| name.to_string())
            .chain([DEPTH.to_string()])
            .collect())
    }

    fn list_profiles(&self) -> zbus::fdo::Result<Vec<String>> {
        let profiles = self
            .inner
            .profiles
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let mut names: Vec<String> = profiles.keys().cloned().collect();
        names.sort();
        Ok(names)
    }

    fn get_profile(&self, name: &str) -> zbus::fdo::Result<String> {
        let profiles = self
            .inner
            .profiles
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let profile = profiles
            .get(name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such profile '{name}'")))?;
        serde_json::to_string_pretty(profile).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    fn get_state(&self) -> State {
        self.inner.state()
    }

    /// `GetState` would answer differently than before this signal.
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(property)]
    fn active_profile(&self) -> String {
        self.inner
            .active_profile
            .lock()
            .map(|active| active.clone())
            .unwrap_or_default()
    }
}

/// Announce `StateChanged` whenever `GetState` would answer differently, and
/// send `failures` the modules that fail while processing is on when they
/// change.
pub fn announce_changes(
    inner: &ServiceInner,
    iface: &InterfaceRef<BigSoundService>,
    wakes: &Receiver<()>,
    failures: &Sender<Vec<String>>,
) {
    let mut last: Option<State> = None;
    while wakes.recv().is_ok() {
        let state = inner.state();
        if last.as_ref() == Some(&state) {
            continue;
        }
        let failed = |state: &State| {
            if state.enabled {
                state.failed_modules.clone()
            } else {
                Vec::new()
            }
        };
        if last.as_ref().map_or(Vec::new(), failed) != failed(&state) {
            // The notifier runs as long as the daemon does.
            let _ = failures.send(failed(&state));
        }
        let announced = zbus::block_on(BigSoundService::state_changed(iface.signal_emitter()));
        if let Err(e) = announced {
            eprintln!("bigsound-daemon: announcing a state change failed: {e}");
        }
        last = Some(state);
    }
}
