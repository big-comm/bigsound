//! `GetState`: everything a client shows, in one reply.
use crate::controls::{depth, device_values, DEPTH, LIMITER};
use crate::head_model::{Bundled, HeadModel};
use crate::profiles::changes_from;
use crate::service_inner::{lock, Device, ServiceInner};
use crate::{faults, voice};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

/// Everything a client shows, in one `GetState` reply.
#[derive(Clone, Debug, PartialEq, Serialize, zbus::Type)]
#[zbus(signature = "dict")]
pub struct State {
    #[serde(with = "zbus::as_variant")]
    pub enabled: bool,
    /// Labels of the plugin instances that failed and pass their audio
    /// through unprocessed until their graph reloads.
    #[serde(with = "zbus::as_variant")]
    pub faults: Vec<String>,
    /// The modules of the instances in `faults` (`bigloud`, `bigeq`...),
    /// sorted, once each. A fault file does not say which device's graph
    /// failed, so these are of every graph, not only the device in use's.
    #[serde(with = "zbus::as_variant")]
    pub failed_modules: Vec<String>,
    /// Why the last reconcile could not bring PipeWire in line with
    /// `enabled` and the controls, which the next one tries again; empty
    /// once one succeeds. `enabled` stays what the person chose.
    #[serde(with = "zbus::as_variant")]
    pub pipewire_error: String,
    /// WirePlumber created BigSound's metadata: it runs BigSound's
    /// configuration, without which no device is processed. False too
    /// until the daemon has read PipeWire; `pipewire_error` says why it
    /// cannot.
    #[serde(with = "zbus::as_variant")]
    pub configuration_loaded: bool,
    /// Whether the processed device's limiter is on and its ceiling: the
    /// controls, or what a Bluetooth device holds them to.
    #[serde(with = "zbus::as_variant")]
    pub limiter: bool,
    #[serde(with = "zbus::as_variant")]
    pub ceiling_db: f64,
    /// The profile last applied; BigSound at start. `original` (Som
    /// original) when the device in use plays without BigSound's graph:
    /// `parameters` are then neutral and Set refuses them, and on Bluetooth
    /// `limiter` and `ceiling_db` say the limiter that stays.
    #[serde(with = "zbus::as_variant")]
    pub profile: String,
    /// Some controls differ from `profile`.
    #[serde(with = "zbus::as_variant")]
    pub profile_modified: bool,
    /// `escolher` when the person chose `profile` for the device in use,
    /// `auto` while it plays what Automático picks.
    #[serde(with = "zbus::as_variant")]
    pub mode: String,
    /// What Automático picks for the device in use, whatever the person
    /// chose; "" without a device.
    #[serde(with = "zbus::as_variant")]
    pub auto_profile: String,
    /// Every profile, bundled ones and user presets.
    #[serde(with = "zbus::as_variant")]
    pub profiles: Vec<String>,
    /// The user presets, which RenameProfile and DeleteProfile take.
    #[serde(with = "zbus::as_variant")]
    pub user_profiles: Vec<String>,
    /// The controls, and `depth`, the alias Set also takes.
    #[serde(with = "zbus::as_variant")]
    pub parameters: HashMap<String, f64>,
    /// The HRTF head model, as SetHeadModel takes it.
    #[serde(with = "zbus::as_variant")]
    pub head_model: String,
    /// Every head model SetHeadModel takes, and its name: the bundled
    /// ones, then the SOFA files loaded, by file name.
    #[serde(with = "zbus::as_variant")]
    pub head_models: Vec<(String, String)>,
    /// `node.name` of the default sink when it is a device, else "".
    #[serde(with = "zbus::as_variant")]
    pub device: String,
    #[serde(with = "zbus::as_variant")]
    pub device_description: String,
    #[serde(with = "zbus::as_variant")]
    pub device_bluetooth: bool,
    /// The device in use is Bluetooth, does not declare itself a headphone
    /// or headset, and the person neither said what it is nor dismissed the
    /// question.
    #[serde(with = "zbus::as_variant")]
    pub asks_headphones: bool,
    /// The device in use is a USB output outside a pro-audio profile that
    /// declares no headphone, headset or speaker form factor and that no
    /// profile recognizes, and the person neither said what it is
    /// (SetDeviceKind) nor dismissed the question (DismissKindPrompt):
    /// ask whether they record or stream with it.
    #[serde(with = "zbus::as_variant")]
    pub asks_recording: bool,
    /// BigSound's graph runs on the device: processing is on, BigSound's
    /// WirePlumber script handles the device, a stream plays on it, and it
    /// is not a wired output in Som original.
    #[serde(with = "zbus::as_variant")]
    pub live: bool,
    /// The public controls the device's graph holds otherwise than
    /// `parameters`. Always empty: BigSound's WirePlumber script sets the
    /// controls from the device's entry, and the daemon sets none itself.
    #[serde(with = "zbus::as_variant")]
    pub mismatched_controls: Vec<String>,
    /// Voice cleanup, the first that holds: `not-loaded` (BigSound's
    /// WirePlumber configuration is not running), `missing` (no microphone
    /// app with the contract), `unavailable` (a filter request failed:
    /// `voice_error`), `running`, `starting` or `off`.
    #[serde(with = "zbus::as_variant")]
    pub voice: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_error: String,
    /// The output filter's settings, as the microphone app reports them.
    #[serde(with = "zbus::as_variant")]
    pub voice_model: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_intensity: u32,
    #[serde(with = "zbus::as_variant")]
    pub voice_channels: String,
    /// The programs playing, oldest first.
    #[serde(with = "zbus::as_variant")]
    pub voice_streams: Vec<VoiceStream>,
    /// Programs whose streams are cleaned.
    #[serde(with = "zbus::as_variant")]
    pub voice_programs: Vec<String>,
}

/// A program's playback stream, as GetState lists it.
#[derive(Clone, Debug, PartialEq, Serialize, zbus::Type)]
pub struct VoiceStream {
    /// `object.serial`, which SetVoiceCleanup takes.
    pub serial: u64,
    /// What SetVoiceProgram takes for this stream's program; may be empty.
    pub program: String,
    pub application: String,
    pub icon: String,
    /// `media.name`: a browser tab's title, or "Playback" for every
    /// Chromium tab.
    pub title: String,
    pub cleaned: bool,
}

/// `text` without C0 and C1 control characters. Names and titles other
/// programs set reach terminals through `bigsound`, where an escape
/// sequence could retitle the window or rewrite what it shows.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Whether the processed device's limiter is on, and its ceiling: what
/// `parameters` set, or on a processed Bluetooth output what it holds
/// them to.
fn held_limiter(parameters: &HashMap<String, f64>, bluetooth: bool) -> (bool, f64) {
    let held = device_values(
        vec![
            (LIMITER, parameters[LIMITER]),
            ("bigloud:ceiling_db", parameters["bigloud:ceiling_db"]),
        ],
        bluetooth,
    );
    (held[0].1 > 0.5, held[1].1)
}

/// The profile lists of [`State`].
struct ProfileLists {
    profiles: Vec<String>,
    user_profiles: Vec<String>,
    modified: bool,
}

/// The voice cleanup part of [`State`].
struct VoiceState {
    state: &'static str,
    error: String,
    filter: Option<voice::Filter>,
    streams: Vec<VoiceStream>,
    programs: Vec<String>,
    configuration_loaded: bool,
}

impl ServiceInner {
    pub fn state(&self) -> State {
        let profile = lock(&self.active_profile).clone();
        let mut parameters = lock(&self.cache).clone();
        let head_model = lock(&self.head_model).clone();
        let lists = self.profile_lists(&profile, &parameters, &head_model);
        parameters.insert(DEPTH.to_string(), depth(&parameters));
        let device = lock(&self.device).clone().unwrap_or_default();
        let (asks_headphones, asks_recording) = self.kind_questions(&device);
        let enabled = self.enabled.load(Ordering::Acquire);
        let (limiter, ceiling_db) = held_limiter(&parameters, enabled && device.bluetooth);
        let faults = faults::dir()
            .map(|dir| faults::read(&dir))
            .unwrap_or_default();
        let voice = self.voice_state();
        let filter = voice.filter;
        let chosen = self.chosen.load(Ordering::Acquire);
        State {
            enabled,
            failed_modules: faults::modules(&faults),
            faults,
            pipewire_error: printable(&lock(&self.pipewire_error)),
            configuration_loaded: voice.configuration_loaded,
            limiter,
            ceiling_db,
            profile,
            profile_modified: lists.modified,
            mode: if chosen { "escolher" } else { "auto" }.to_string(),
            auto_profile: device.automatic,
            profiles: lists.profiles,
            user_profiles: lists.user_profiles,
            parameters,
            head_model: head_model.id(),
            head_models: self.head_model_list(),
            device: device.name,
            device_description: printable(&device.description),
            device_bluetooth: device.bluetooth,
            asks_headphones,
            asks_recording,
            live: device.live,
            mismatched_controls: Vec::new(),
            voice: voice.state.to_string(),
            voice_error: voice.error,
            voice_model: filter
                .as_ref()
                .map(|f| printable(&f.model))
                .unwrap_or_default(),
            voice_intensity: filter.as_ref().map_or(0, |f| f.intensity),
            voice_channels: filter.map(|f| printable(&f.channels)).unwrap_or_default(),
            voice_streams: voice.streams,
            voice_programs: voice.programs,
        }
    }

    /// Whether to ask if `device` is a headphone (a Bluetooth output that
    /// does not declare one) and whether it records or streams (see
    /// [`Device::undeclared_usb`]), until the person answers either or
    /// dismisses the question.
    fn kind_questions(&self, device: &Device) -> (bool, bool) {
        let said = lock(&self.adjustments).output(&device.name);
        let unanswered = !said.headphone && !said.recording && !said.dismissed;
        (
            device.bluetooth && !device.declares_headphone && unanswered,
            device.undeclared_usb && unanswered,
        )
    }

    /// Every profile, the user presets, and whether `parameters` or
    /// `head_model` differ from `profile`.
    fn profile_lists(
        &self,
        profile: &str,
        parameters: &HashMap<String, f64>,
        head_model: &HeadModel,
    ) -> ProfileLists {
        let profiles = lock(&self.profiles);
        let mut names: Vec<String> = profiles.keys().cloned().collect();
        names.sort();
        let mut presets: Vec<String> = profiles
            .values()
            .filter(|profile| profile.preset.is_some())
            .map(|profile| profile.name.clone())
            .collect();
        presets.sort();
        let modified = profiles.get(profile).is_some_and(|base| {
            !changes_from(parameters, base).is_empty() || *head_model != base.hrtf.model
        });
        ProfileLists {
            profiles: names,
            user_profiles: presets,
            modified,
        }
    }

    /// Every head model SetHeadModel takes, with its name.
    fn head_model_list(&self) -> Vec<(String, String)> {
        Bundled::ALL
            .iter()
            .map(|model| (model.name().to_string(), model.name().to_string()))
            .chain(lock(&self.own_models).iter().map(|sofa| {
                (
                    HeadModel::Own { sofa: sofa.clone() }.id(),
                    sofa.name.clone(),
                )
            }))
            .collect()
    }

    fn voice_state(&self) -> VoiceState {
        let voice = lock(&self.voice);
        let state = voice.state();
        let error = match &voice.failure {
            Some((_, why)) if state == "unavailable" => printable(why),
            _ => String::new(),
        };
        let streams = voice
            .streams
            .iter()
            .filter_map(|stream| {
                Some(VoiceStream {
                    serial: stream.serial()?,
                    program: printable(stream.program()),
                    application: printable(stream.application()),
                    icon: printable(stream.icon()),
                    title: printable(stream.title()),
                    cleaned: voice::cleaned(stream, &voice.choices, &voice.programs),
                })
            })
            .collect();
        VoiceState {
            state,
            error,
            filter: voice.filter.clone(),
            streams,
            programs: voice.programs.iter().cloned().collect(),
            configuration_loaded: voice.hooked == Some(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_never_reach_clients() {
        // ESC ] 0 ; retitles a terminal window, CSI (U+009B) starts a C1
        // sequence, DEL and BEL are C0 controls.
        assert_eq!(
            printable("Tab\u{1b}]0;owned\u{7}\u{9b}2J\u{7f}\nName é ✓"),
            "Tab]0;owned2JName é ✓"
        );
        assert_eq!(printable("plain"), "plain");
    }
}
