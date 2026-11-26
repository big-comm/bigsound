//! What the command line and the window show: the person's state as the
//! files under `~/.config/bigsound` hold it, the device in use as
//! `processing.lua` tells of it in `listening`, and that device's node in
//! the graph. [`Reading`] is the part read from disk and PipeWire's
//! metadata, off any main loop; [`State::new`] puts it together with the
//! node, without I/O.

use crate::adjustments::MultiOutput;
use crate::change::{Playing, Profiles, in_use, playable, playing_now, tuned};
use crate::controls::{DEPTH, depth, with_defaults};
use crate::correction::{Headphone, Hearing};
use crate::head_model::{Bundled, HeadModel};
use crate::metadata::{
    CANCELLER, CLEANING, Caps, Capturing, Entries, Hosted, Listening, ORIGINAL_GRAPH, choice_entry,
    entry_key,
};
use crate::microphone_chains::{self, ChainView, SharedView};
use crate::microphone_leveling::{self, Leveling};
use crate::profiles::{Profile, Target, changes_from, corrected_base, load_profiles};
use crate::state_files::Files;
use crate::{Error, faults, heads};
use std::collections::{BTreeMap, HashMap};

/// What [`State`] is read from besides the graph.
#[derive(Debug)]
pub struct Reading {
    /// The files as they were read.
    pub files: Files,
    /// Every profile, bundled ones and user presets.
    pub profiles: Profiles,
    /// The entries of BigSound's runtime metadata; `None` while WirePlumber
    /// does not run BigSound's configuration.
    pub runtime: Option<Entries>,
    /// Labels of the plugin instances that failed (see [`faults::read`]).
    faults: Vec<String>,
    /// The SOFA files loaded, by name.
    sofas: Vec<heads::Sofa>,
    /// The head model the device in use's entry plays (see [`playable`]).
    played_model: Option<HeadModel>,
    /// The chain of each microphone `runtime` tells of, or why it could not
    /// be read; empty until [`Reading::read_microphone_app`].
    chains: Result<BTreeMap<String, ChainView>, String>,
    /// The microphone app's settings, or why they could not be read; `None`
    /// until [`Reading::read_microphone_app`].
    shared: Result<Option<SharedView>, String>,
    /// How the microphone app levels each microphone, by `node.name`, or
    /// why it could not be read; empty until
    /// [`Reading::read_microphone_app`].
    levels: Result<BTreeMap<String, Leveling>, String>,
}

impl Reading {
    /// Read the files, the profiles, the faults and the SOFA files loaded,
    /// with `runtime` as read from PipeWire.
    ///
    /// # Errors
    ///
    /// Those of [`Files::read`].
    pub fn read(runtime: Option<Entries>) -> Result<Self, Error> {
        let files = Files::read()?;
        let profiles = load_profiles();
        let listening = runtime.as_ref().and_then(Listening::told);
        let played_model = playing_now(&files, &profiles, listening.as_ref())
            .map(|now| playable(&now.profile.hrtf.model));
        Ok(Reading {
            files,
            profiles,
            runtime,
            faults: faults::dir()
                .map(|dir| faults::read(&dir))
                .unwrap_or_default(),
            sofas: heads::list(),
            played_model,
            chains: Ok(BTreeMap::new()),
            shared: Ok(None),
            levels: Ok(BTreeMap::new()),
        })
    }

    /// Read the microphone app's settings, the chain of each microphone
    /// `processing.lua` tells of in `capturing` and how the app levels each
    /// microphone, through the app's command line (see
    /// [`microphone_chains::show_shared`], [`microphone_chains::show`] and
    /// [`microphone_leveling::read`]). Blocks.
    pub fn read_microphone_app(&mut self) {
        let keys: Vec<String> = self
            .runtime
            .as_ref()
            .map(|runtime| Capturing::told(runtime).into_keys().collect())
            .unwrap_or_default();
        self.chains = microphone_chains::show(&keys).map_err(|e| e.to_string());
        self.shared = microphone_chains::show_shared()
            .map(Some)
            .map_err(|e| e.to_string());
        self.levels = microphone_leveling::read().map_err(|e| e.to_string());
    }

    /// What `processing.lua` tells of the default output; `None` while it
    /// is no device, or BigSound's configuration is not loaded.
    pub fn listening(&self) -> Option<Listening> {
        Listening::told(self.runtime.as_ref()?)
    }

    /// The entry of the device in use while the hearing test plays, by its
    /// [`entry_key`] (see [`crate::change::hearing_test_entry`]).
    ///
    /// # Errors
    ///
    /// Those of [`crate::change::hearing_test_entry`].
    pub fn hearing_test_entry(&self) -> Result<(String, String), Error> {
        let (key, entry) = crate::change::hearing_test_entry(
            &self.files,
            &self.profiles,
            self.runtime.as_ref(),
            self.played_model.clone(),
        )?;
        Ok((key, entry.to_string()))
    }

    /// The entry of the device in use in `bigsound-devices`, by its
    /// [`entry_key`], once each control of `controls` is set on it in
    /// order: what a slider being dragged publishes before the files
    /// change. With no control, the entry the files hold for it.
    ///
    /// # Errors
    ///
    /// Those of [`in_use`] and [`tuned`].
    pub fn tuned_entry(&self, controls: &[(&str, f64)]) -> Result<(String, String), Error> {
        let mut now: Playing = in_use(&self.files, &self.profiles, self.runtime.as_ref())?;
        for (name, value) in controls {
            now.profile = tuned(&now, name, *value)?;
        }
        let model = self
            .played_model
            .clone()
            .unwrap_or_else(|| now.profile.hrtf.model.clone());
        let corrections = self
            .files
            .adjustments
            .get(&now.key)
            .map(|entry| entry.corrections.clone())
            .unwrap_or_default();
        let entry = choice_entry(
            &now.profile.name,
            now.chosen,
            &model,
            &with_defaults(&now.profile.params),
            &corrections,
        );
        Ok((entry_key(&now.key), entry.to_string()))
    }
}

/// What the graph says of the node of the device in use.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sink<'a> {
    /// `node.name`.
    pub name: &'a str,
    /// `device.api`: `alsa`, `bluez5`...
    pub api: Option<&'a str>,
    /// `device.form-factor`.
    pub form_factor: Option<&'a str>,
    /// `device.bus`.
    pub bus: Option<&'a str>,
    /// Its card is in a pro-audio profile.
    pub pro_audio: bool,
    /// A stream plays on it.
    pub running: bool,
}

/// Everything the command line and the window show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Processing on.
    pub enabled: bool,
    /// The profile the device in use plays; BigSound without one. `original`
    /// is Original sound: `parameters` are then neutral.
    pub profile: String,
    /// Some controls or the head model differ from `profile`, as a headphone
    /// correction has it (see `crate::profiles::corrected_base`).
    pub profile_modified: bool,
    /// The headphone correction of the device in use.
    pub headphone: Option<Headphone>,
    /// What the hearing test found on the device in use.
    pub hearing: Option<Hearing>,
    /// The person chose `profile`; `false` while it plays what Automatic
    /// picks.
    pub chosen: bool,
    /// What Automatic picks for the device in use, whatever the person
    /// chose; "" without a device or until `processing.lua` tells.
    pub auto_profile: String,
    /// Every profile, sorted: bundled ones and user presets.
    pub profiles: Vec<String>,
    /// The user presets, sorted.
    pub user_profiles: Vec<String>,
    /// `node.name` of the device in use, "" without one.
    pub device: String,
    /// Its `node.description`, without control characters.
    pub device_description: String,
    /// It is a Bluetooth device.
    pub device_bluetooth: bool,
    /// The device in use is Bluetooth, declares no headphone or headset, and
    /// the person neither said what it is nor dismissed the question.
    pub asks_headphones: bool,
    /// The device in use is a USB output outside a pro-audio profile that
    /// declares no headphone, headset or speaker, plays BigSound in
    /// Automatic, and the person neither said what it is nor dismissed the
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
    /// The label of the failed plugin that keeps BigSound's graph out of
    /// the device in use until the person resets the faults.
    pub device_fault: Option<String>,
    /// What each ALSA microphone's converter holds, by its key, while the
    /// `microphone` switch is on.
    pub microphones: BTreeMap<String, Capturing>,
    /// Each microphone's chain by key, for the microphones of
    /// `microphones`, once read (see [`Reading::read_microphone_app`]).
    pub chains: BTreeMap<String, ChainView>,
    /// Why the chains could not be read.
    pub chains_error: Option<String>,
    /// The microphone app's settings, which every microphone without its
    /// own chain follows, once read (see [`Reading::read_microphone_app`]).
    pub shared: Option<SharedView>,
    /// Why the microphone app's settings could not be read.
    pub shared_error: Option<String>,
    /// How the microphone app levels each microphone it keeps a leveling
    /// for, by `node.name`, once read (see [`Reading::read_microphone_app`]).
    pub levels: BTreeMap<String, Leveling>,
    /// Why the levelings could not be read.
    pub levels_error: Option<String>,
    /// What `processing.lua` tells of the echo canceller; `None` before it
    /// tells.
    pub canceller: Option<Hosted>,
    /// What `processing.lua` tells of the Voice filter; `None` before it
    /// tells.
    pub voice_filter: Option<Hosted>,
    /// Whether the device's limiter is on, and its ceiling, held within what
    /// its graph holds (see [`Caps::limiter`]).
    pub limiter: bool,
    /// The ceiling in dB.
    pub ceiling_db: f64,
    /// Every control, and `depth`.
    pub parameters: HashMap<String, f64>,
    /// The HRTF head model, as `head-model` takes it.
    pub head_model: String,
    /// Every head model's id and name: the bundled ones, then the SOFA
    /// files loaded, by name.
    pub head_models: Vec<(String, String)>,
    /// The outputs the sound plays on at once, and the sync of the others.
    pub multi_output: MultiOutput,
}

/// Whether a device of PipeWire's `device.form-factor` `form` is worn on
/// the head: headphones, a headset, or a Bluetooth hands-free device,
/// which libspa-bluez5 calls `hands-free` or `handsfree`.
pub fn worn_on_head(form: &str) -> bool {
    matches!(form, "headphone" | "headset" | "hands-free" | "handsfree")
}

/// Strip C0 and C1 control characters: names other programs set reach the
/// terminal, where an escape sequence could rewrite what it shows.
pub fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Every head model's id and name: the bundled ones, then the SOFA files
/// `sofas`.
fn head_models(sofas: &[heads::Sofa]) -> Vec<(String, String)> {
    Bundled::ALL
        .iter()
        .map(|model| (model.name().to_string(), model.name().to_string()))
        .chain(sofas.iter().map(|sofa| {
            let id = HeadModel::Own { sofa: sofa.clone() }.id();
            (id, printable(&sofa.name))
        }))
        .collect()
}

/// The profile the device in use plays, with every control, and whether
/// the person chose it; the BigSound profile while no device is in use.
fn profile_in_use(
    files: &Files,
    profiles: &Profiles,
    listening: Option<&Listening>,
) -> Result<(Profile, bool), Error> {
    if let Some(now) = playing_now(files, profiles, listening) {
        return Ok((now.profile, now.chosen));
    }
    let bigsound = Target::Caixas.bundled_profile();
    let mut profile = profiles
        .get(bigsound)
        .cloned()
        .ok_or_else(|| Error::Failed(format!("not even the {bigsound} profile is installed")))?;
    profile.params = with_defaults(&profile.params);
    Ok((profile, false))
}

/// Every profile's name, then the user presets' names, each sorted.
fn profile_names(profiles: &Profiles) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = profiles.keys().cloned().collect();
    names.sort();
    let mut presets: Vec<String> = profiles
        .values()
        .filter(|profile| profile.preset.is_some())
        .map(|profile| profile.name.clone())
        .collect();
    presets.sort();
    (names, presets)
}

impl State {
    /// The state `reading` and `sink`, the node of the device in use, give.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when not even the BigSound profile is there.
    pub fn new(reading: &Reading, sink: Option<Sink<'_>>) -> Result<Self, Error> {
        let files = &reading.files;
        let profiles = &reading.profiles;
        let listening = reading.listening();
        let (profile, chosen) = profile_in_use(files, profiles, listening.as_ref())?;
        let corrections = listening
            .as_ref()
            .and_then(|listening| files.adjustments.get(&listening.key))
            .map(|entry| entry.corrections.clone())
            .unwrap_or_default();
        let profile_modified = profiles.get(&profile.name).is_some_and(|base| {
            let base = corrected_base(base, &corrections);
            !changes_from(&profile.params, &base).is_empty()
                || profile.hrtf.model != base.hrtf.model
        });
        let mut parameters = profile.params.clone();
        parameters.insert(DEPTH.to_string(), depth(&parameters));
        let (names, presets) = profile_names(profiles);
        let mut state = State {
            enabled: files.enabled,
            failed_modules: faults::modules(&reading.faults),
            faults: reading.faults.clone(),
            configuration_loaded: reading.runtime.is_some(),
            device_fault: listening
                .as_ref()
                .and_then(|listening| listening.fault.clone()),
            microphones: reading
                .runtime
                .as_ref()
                .map(Capturing::told)
                .unwrap_or_default(),
            chains: reading.chains.clone().unwrap_or_default(),
            chains_error: reading.chains.clone().err(),
            shared: reading.shared.clone().ok().flatten(),
            shared_error: reading.shared.clone().err(),
            levels: reading.levels.clone().unwrap_or_default(),
            levels_error: reading.levels.clone().err(),
            canceller: reading
                .runtime
                .as_ref()
                .and_then(|runtime| Hosted::told(runtime, CANCELLER)),
            voice_filter: reading
                .runtime
                .as_ref()
                .and_then(|runtime| Hosted::told(runtime, CLEANING)),
            profile: profile.name.clone(),
            profile_modified,
            headphone: corrections.headphone,
            hearing: corrections.hearing,
            chosen,
            profiles: names,
            user_profiles: presets,
            parameters,
            head_model: profile.hrtf.model.id(),
            head_models: head_models(&reading.sofas),
            multi_output: files.adjustments.multi_output.clone(),
            ..State::default()
        };
        let caps = match &listening {
            Some(listening) => state.take_device(reading, listening, sink),
            None => Caps::default(),
        };
        (state.limiter, state.ceiling_db) = caps.limiter(&profile.params);
        Ok(state)
    }

    /// Take what `listening` and `sink`, its node, say of the device in
    /// use; the bounds of its graph while processing is on.
    fn take_device(
        &mut self,
        reading: &Reading,
        listening: &Listening,
        sink: Option<Sink<'_>>,
    ) -> Caps {
        let sink = sink.unwrap_or_default();
        let api = sink.api.unwrap_or_default();
        let form_factor = sink.form_factor;
        let usb = sink.bus == Some("usb");
        self.device = if sink.name.is_empty() {
            listening
                .key
                .split("::")
                .next()
                .unwrap_or_default()
                .to_string()
        } else {
            sink.name.to_string()
        };
        self.device_description = printable(&listening.description);
        self.device_bluetooth = api == "bluez5";
        self.auto_profile = listening.automatic.clone().unwrap_or_default();
        self.live = self.enabled && listening.graph != ORIGINAL_GRAPH && sink.running;
        let said = reading.files.adjustments.output(&self.device);
        let unanswered = !said.headphone && !said.recording && !said.dismissed;
        let headphone = form_factor.is_some_and(worn_on_head);
        let listening_kind = headphone || form_factor == Some("speaker");
        let undeclared_usb = usb
            && !self.device_bluetooth
            && !sink.pro_audio
            && !listening_kind
            && self.auto_profile == Target::Caixas.bundled_profile();
        self.asks_headphones = self.device_bluetooth && !headphone && unanswered;
        self.asks_recording = undeclared_usb && unanswered;
        match &reading.runtime {
            Some(runtime) if self.enabled => Caps::told(runtime, api),
            _ => Caps::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::worn_on_head;

    /// The `device.form-factor` values of PipeWire's ALSA and libspa-bluez5
    /// devices: only those worn on the head ask no headphone question.
    #[test]
    fn form_factors_worn_on_head() {
        for (form, worn) in [
            ("headphone", true),
            ("headset", true),
            ("hands-free", true),
            ("handsfree", true),
            ("speaker", false),
            ("internal", false),
            ("handset", false),
            ("microphone", false),
            ("webcam", false),
            ("tv", false),
            ("car", false),
            ("hifi", false),
            ("portable", false),
            ("", false),
        ] {
            assert_eq!(worn_on_head(form), worn, "{form}");
        }
    }
}
