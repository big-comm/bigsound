//! What the commands show: the person's state as the files under
//! `~/.config/bigsound` hold it, the device in use as `processing.lua` tells
//! of it in `listening`, and that device's node in the graph.

use crate::sound::Sound;
use anyhow::Result;
use bigsound_audio::NodeState;
use bigsound_core::controls::{depth, with_defaults, DEPTH};
use bigsound_core::metadata::{Caps, Listening, CAPS, ORIGINAL_GRAPH};
use bigsound_core::profiles::{load_profiles, playing, Profile, Target};
use bigsound_core::state_files::Files;
use bigsound_core::{faults, Error};
use std::collections::HashMap;

/// What the device in use plays (see [`playing`]).
pub struct Playing {
    /// Its key, as `listening` names it and the files remember it.
    pub key: String,
    /// The profile it plays, with every control and the head model as it
    /// plays them.
    pub profile: Profile,
    /// The person chose `profile`; `false` while it plays what Automático
    /// picks.
    pub chosen: bool,
}

/// What the device `listening` tells of plays, as `files` remember it; `None`
/// without one.
pub fn playing_now(
    files: &Files,
    profiles: &HashMap<String, Profile>,
    listening: Option<&Listening>,
) -> Option<Playing> {
    let listening = listening?;
    let entry = files.adjustments.get(&listening.key);
    let (mut profile, chosen) = playing(profiles, entry, listening.automatic.as_deref())?;
    profile.params = with_defaults(&profile.params);
    Some(Playing {
        key: listening.key.clone(),
        profile,
        chosen,
    })
}

/// The refusal of a change that needs a device in use.
pub fn no_device() -> Error {
    Error::Refused(
        "no sound card or Bluetooth device is in use: the system output is something else, \
         or WirePlumber does not run BigSound's configuration"
            .into(),
    )
}

/// Everything a command shows.
#[derive(Default)]
pub struct State {
    pub enabled: bool,
    /// The profile the device in use plays; BigSound without one. `original`
    /// is Som original: `parameters` are then neutral.
    pub profile: String,
    /// Some controls or the head model differ from `profile`.
    pub profile_modified: bool,
    /// The person chose `profile`; `false` while it plays what Automático
    /// picks.
    pub chosen: bool,
    /// What Automático picks for the device in use, whatever the person
    /// chose; "" without a device or until `processing.lua` tells.
    pub auto_profile: String,
    /// `node.name` of the device in use, "" without one.
    pub device: String,
    pub device_description: String,
    pub device_bluetooth: bool,
    /// The device in use is Bluetooth, declares no headphone or headset, and
    /// the person neither said what it is nor dismissed the question.
    pub asks_headphones: bool,
    /// The device in use is a USB output outside a pro-audio profile that
    /// declares no headphone, headset or speaker, plays BigSound in
    /// Automático, and the person neither said what it is nor dismissed the
    /// question.
    pub asks_recording: bool,
    /// BigSound's graph runs on the device: processing is on, the device
    /// holds a graph and a stream plays on it.
    pub live: bool,
    /// WirePlumber runs BigSound's configuration: its metadata is there.
    pub configuration_loaded: bool,
    /// Labels of the plugin instances that failed (see [`faults::read`]).
    pub faults: Vec<String>,
    /// The modules of `faults`.
    pub failed_modules: Vec<String>,
    /// Whether the device's limiter is on, and its ceiling, held within what
    /// its graph holds (see [`Caps::limiter`]).
    pub limiter: bool,
    pub ceiling_db: f64,
    /// Every control, and `depth`.
    pub parameters: HashMap<String, f64>,
    /// The HRTF head model, as `head-model` takes it.
    pub head_model: String,
}

/// Strip C0 and C1 control characters: names other programs set reach the
/// terminal, where an escape sequence could rewrite what it shows.
pub fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

impl State {
    /// Read the files and what `sound` shows.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or is of a newer version (see
    /// [`Files::read`]), or not even the BigSound profile is there.
    pub fn read(sound: &Sound) -> Result<Self> {
        let files = Files::read()?;
        let profiles = load_profiles();
        let listening = sound.listening();
        let now = playing_now(&files, &profiles, listening.as_ref());
        let (profile, chosen) = match now {
            Some(now) => (now.profile, now.chosen),
            None => {
                let bigsound = Target::Caixas.bundled_profile();
                let mut profile = profiles.get(bigsound).cloned().ok_or_else(|| {
                    anyhow::anyhow!("not even the {bigsound} profile is installed")
                })?;
                profile.params = with_defaults(&profile.params);
                (profile, false)
            }
        };
        let profile_modified = profiles.get(&profile.name).is_some_and(|base| {
            !bigsound_core::profiles::changes_from(&profile.params, base).is_empty()
                || profile.hrtf.model != base.hrtf.model
        });
        let mut parameters = profile.params.clone();
        parameters.insert(DEPTH.to_string(), depth(&parameters));
        let faults = faults::dir()
            .map(|dir| faults::read(&dir))
            .unwrap_or_default();
        let mut state = State {
            enabled: files.enabled,
            failed_modules: faults::modules(&faults),
            faults,
            configuration_loaded: sound.runtime_entries().is_some(),
            profile: profile.name.clone(),
            profile_modified,
            chosen,
            parameters,
            head_model: profile.hrtf.model.id(),
            ..State::default()
        };
        let caps = match &listening {
            Some(listening) => state.take_device(sound, &files, listening),
            None => Caps::default(),
        };
        (state.limiter, state.ceiling_db) = caps.limiter(&profile.params);
        Ok(state)
    }

    /// Take what `listening` and its node say of the device in use; the
    /// bounds of its graph while processing is on.
    fn take_device(&mut self, sound: &Sound, files: &Files, listening: &Listening) -> Caps {
        let node = sound.node_of(listening);
        let property = |read: fn(&bigsound_audio::Node) -> Option<&str>| node.and_then(read);
        let api = property(|node| node.device_api.as_deref()).unwrap_or_default();
        let form_factor = property(|node| node.form_factor.as_deref());
        let usb = property(|node| node.bus.as_deref()) == Some("usb");
        let pro_audio = node.is_some_and(|node| node.pro_audio);
        let running = node.is_some_and(|node| node.state == NodeState::Running);
        self.device = node.map_or_else(
            || {
                listening
                    .key
                    .split("::")
                    .next()
                    .unwrap_or_default()
                    .to_string()
            },
            |node| node.name.clone(),
        );
        self.device_description = printable(&listening.description);
        self.device_bluetooth = api == "bluez5";
        self.auto_profile = listening.automatic.clone().unwrap_or_default();
        self.live = self.enabled && listening.graph != ORIGINAL_GRAPH && running;
        let said = files.adjustments.output(&self.device);
        let unanswered = !said.headphone && !said.recording && !said.dismissed;
        let headphone = matches!(form_factor, Some("headphone" | "headset"));
        let listening_kind = headphone || form_factor == Some("speaker");
        let undeclared_usb = usb
            && !self.device_bluetooth
            && !pro_audio
            && !listening_kind
            && self.auto_profile == Target::Caixas.bundled_profile();
        self.asks_headphones = self.device_bluetooth && !headphone && unanswered;
        self.asks_recording = undeclared_usb && unanswered;
        if !self.enabled {
            return Caps::default();
        }
        let published = sound
            .runtime_entries()
            .and_then(|entries| entries.get(CAPS));
        published
            .and_then(|value| serde_json::from_str::<HashMap<String, Caps>>(value).ok())
            .and_then(|mut caps| caps.remove(api))
            .unwrap_or_default()
    }
}
