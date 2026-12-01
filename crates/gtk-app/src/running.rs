//! What processing does now, as the status card and the sidebar say it
//! from BigSound's state, and what a failed module leaves undone.
use crate::report::Fix;
use crate::targets::ORIGINAL;
use crate::tr;
use bigsound_core::faults::{self, Part};
use bigsound_core::state::State;

/// What processing does now, as the status card and the sidebar say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Running {
    Off,
    /// The device in use plays through BigSound's graph.
    Live,
    /// On, and the graph of the device in use has not played yet: it
    /// starts with the first sound.
    Waiting,
    /// On, and the system output is not a sound card or Bluetooth device.
    NoDevice,
    /// On, and the person chose Original sound for the device in use: it
    /// plays without BigSound's graph, a Bluetooth one with the limiter.
    Original,
    /// On, and WirePlumber does not run BigSound's configuration, so no
    /// device is processed.
    NotLoaded,
    /// On, and a failed plugin keeps BigSound's graph out of the device in
    /// use until the person tries again.
    Faulted,
    /// PipeWire is away: nothing plays or records.
    Stopped,
}

impl Running {
    /// `away`: the window's connection says PipeWire is away, which leaves
    /// no runtime to read, so `state` would read as WirePlumber without
    /// BigSound's configuration.
    pub fn of(state: &State, away: bool) -> Self {
        if away {
            Running::Stopped
        } else if !state.enabled {
            Running::Off
        } else if !state.configuration_loaded {
            Running::NotLoaded
        } else if state.device.is_empty() {
            Running::NoDevice
        } else if state.device_fault.is_some() {
            Running::Faulted
        } else if state.profile == ORIGINAL {
            // Before `live`: on Bluetooth the limiter's graph runs.
            Running::Original
        } else if state.live {
            Running::Live
        } else {
            Running::Waiting
        }
    }

    /// Something keeps processing from running, which the banner explains.
    pub fn blocked(self) -> bool {
        matches!(
            self,
            Running::NotLoaded | Running::Faulted | Running::Stopped
        )
    }
}

/// What keeps part of the processing from running, as the banner of
/// Listen and Home's state say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// PipeWire is away.
    Stopped,
    /// WirePlumber does not run BigSound's configuration.
    NotLoaded,
    /// A failed plugin, by its label, keeps BigSound's graph out of the
    /// device in use.
    Device(String),
    /// A failed plugin, by its label, keeps a microphone's filters or the
    /// echo canceler out.
    Microphone(String),
    /// These modules failed on a device, which plays without them.
    Modules(Vec<String>),
}

impl Fault {
    /// The first of these that holds in `state`, PipeWire being `away`
    /// (see [`Running::of`]).
    pub fn of(state: &State, away: bool) -> Option<Self> {
        match Running::of(state, away) {
            Running::Stopped => return Some(Fault::Stopped),
            Running::NotLoaded => return Some(Fault::NotLoaded),
            _ => {}
        }
        if let Some(label) = state.device_fault.as_ref().filter(|_| state.enabled) {
            return Some(Fault::Device(label.clone()));
        }
        let microphone = state
            .microphones
            .values()
            .find_map(|microphone| microphone.fault.clone())
            .or_else(|| state.canceler.as_ref()?.fault.clone());
        if let Some(label) = microphone {
            return Some(Fault::Microphone(label));
        }
        (state.enabled && !state.failed_modules.is_empty())
            .then(|| Fault::Modules(state.failed_modules.clone()))
    }

    pub fn sentence(&self) -> String {
        match self {
            Fault::Stopped => tr("The sound service stopped"),
            Fault::NotLoaded => tr(
                "The sound service has not loaded BigSound's configuration, so no device is processed.",
            ),
            Fault::Device(label) => device_fault(label),
            Fault::Microphone(label) => microphone_fault(label),
            Fault::Modules(modules) => modules_failure(modules),
        }
    }

    pub fn fix(&self) -> Fix {
        match self {
            Fault::Stopped => Fix::RestartSoundService,
            Fault::NotLoaded => Fix::RestartWirePlumber,
            Fault::Device(_) | Fault::Microphone(_) => Fix::TryAgain,
            Fault::Modules(_) => Fix::Reload,
        }
    }
}

/// Whether a program recording what the output `device` (its `node.name`)
/// plays hears it without BigSound's adjustments: the one place that
/// decides it for every output. The sound reaches a recorder before the
/// output's graph processes it, so it holds for every output while
/// processing is on, except one that plays Original sound: its recorders
/// hear what it plays. The state says which profile only of the device
/// in use.
pub fn recorded_unprocessed(state: &State, device: &str) -> bool {
    state.enabled && !(state.profile == ORIGINAL && state.device == device)
}

/// What the failure of `modules` (`bigloud`, `bigeq`...) leaves undone. The
/// fault files cannot tell which device's graph failed, so it is "a device".
pub fn modules_failure(modules: &[String]) -> String {
    let [module] = modules else {
        let names: Vec<String> = modules.iter().map(|module| module_name(module)).collect();
        return tr("{modules} stopped working on a device: its sound plays without them.")
            .replace("{modules}", &names.join(", "));
    };
    match Part::of(module) {
        Some(Part::NoiseFilter) => {
            return tr(
                "The noise filter stopped working on a microphone: it records without noise reduction.",
            );
        }
        Some(Part::OnlyMyVoice) => {
            return tr(
                "Only my voice stopped working on a microphone: it records other voices too.",
            );
        }
        Some(Part::MicrophoneLimiter) => {
            return tr(
                "The microphone's clipping protection stopped working: the microphone records without protection.",
            );
        }
        Some(Part::EchoCanceler) => {
            return tr("Echo removal stopped working: the microphone records with its echo.");
        }
        Some(Part::DeEsser) => {
            return tr(
                "Softening harsh S sounds stopped working: the microphone records without it.",
            );
        }
        None => {}
    }
    match module.as_str() {
        "bigbass" => {
            tr("Bass stopped working on a device: its sound plays without the recreated bass.")
        }
        "bigclarity" => {
            tr("Clarity stopped working on a device: its sound plays without the added brightness.")
        }
        "bigspace" => {
            tr("Stereo width stopped working on a device: its sound plays without widening.")
        }
        "bigcross" => tr("Depth stopped working on a device: its sound plays without depth."),
        "bigeq" => {
            tr("The equalizer stopped working on a device: its sound plays without equalization.")
        }
        "bigloud" => tr(
            "Clipping protection stopped working on a device: its sound plays without protection.",
        ),
        _ => tr("An enhancement stopped working on a device: its sound plays without it."),
    }
}

/// What the failed plugin `label` leaves undone while its mark keeps
/// BigSound's graph out of the device in use, until Try again resets it.
pub fn device_fault(label: &str) -> String {
    tr("{module} stopped working, so the device in use plays without BigSound's enhancements until you try again.")
        .replace("{module}", &module_name(label))
}

/// What the failed plugin `label` leaves undone while its mark keeps a
/// microphone's filters out, until Try again resets it.
pub fn microphone_fault(label: &str) -> String {
    match Part::of(label) {
        // BigSound's script marks VoxLock first when its graph crashed
        // twice: most likely a processor that cannot run it in real time.
        Some(Part::OnlyMyVoice) => tr(
            "Only my voice stopped working, perhaps because this computer lacks the processing power for it, so the microphone records without its filters until you try again.",
        ),
        // The canceler's mark leaves the microphone its own graph.
        Some(Part::EchoCanceler) => tr(
            "Echo removal stopped working, so the microphone records with its echo until you try again.",
        ),
        _ => tr(
            "{module} stopped working, so the microphone records without its filters until you try again.",
        )
        .replace("{module}", &module_name(label)),
    }
}

/// A module, or the plugin `label` of one, as the controls name it.
fn module_name(label: &str) -> String {
    match Part::of(label) {
        Some(Part::NoiseFilter) => return tr("Noise filter"),
        Some(Part::OnlyMyVoice) => return tr("Only my voice"),
        Some(Part::MicrophoneLimiter) => return tr("Microphone's clipping protection"),
        Some(Part::EchoCanceler) => return tr("Echo removal"),
        Some(Part::DeEsser) => return tr("Soften harsh S sounds"),
        None => {}
    }
    match faults::module(label).as_str() {
        "bigbass" => tr("Bass"),
        "bigclarity" => tr("Clarity"),
        "bigspace" => tr("Stereo width"),
        "bigcross" => tr("Depth"),
        "bigeq" => tr("Equalizer"),
        "bigloud" => tr("Clipping protection"),
        _ => tr("One of the enhancements"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_core::metadata::Hosted;

    /// Processing on, WirePlumber running BigSound's configuration, and the
    /// graph of a sound card playing.
    fn live() -> State {
        State {
            enabled: true,
            configuration_loaded: true,
            device: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
            live: true,
            ..State::default()
        }
    }

    #[test]
    fn on_only_while_graph_runs() {
        assert_eq!(Running::of(&live(), false), Running::Live);
        let cases = [
            (
                State {
                    enabled: false,
                    ..live()
                },
                Running::Off,
            ),
            (
                State {
                    live: false,
                    ..live()
                },
                Running::Waiting,
            ),
            (
                State {
                    device: String::new(),
                    live: false,
                    ..live()
                },
                Running::NoDevice,
            ),
            // Original sound runs no graph, or on Bluetooth the limiter's.
            (
                State {
                    profile: ORIGINAL.into(),
                    live: false,
                    ..live()
                },
                Running::Original,
            ),
            (
                State {
                    profile: ORIGINAL.into(),
                    device_bluetooth: true,
                    ..live()
                },
                Running::Original,
            ),
            // A mark keeps the graph out, whichever profile plays.
            (
                State {
                    device_fault: Some("big_loud".into()),
                    live: false,
                    ..live()
                },
                Running::Faulted,
            ),
        ];
        for (state, running) in cases {
            assert_eq!(Running::of(&state, false), running, "{state:?}");
        }
    }

    #[test]
    fn what_stops_processing_comes_first() {
        let not_loaded = State {
            configuration_loaded: false,
            live: false,
            ..live()
        };
        assert_eq!(Running::of(&not_loaded, false), Running::NotLoaded);
        let off = State {
            enabled: false,
            ..not_loaded.clone()
        };
        assert_eq!(Running::of(&off, false), Running::Off);
        // Without PipeWire the runtime goes unread, which reads as not
        // loaded: the stopped service says so, and its fix restarts it.
        for state in [&not_loaded, &off] {
            assert_eq!(Running::of(state, true), Running::Stopped);
            assert_eq!(Fault::of(state, true), Some(Fault::Stopped));
        }
        assert_eq!(Fault::Stopped.fix(), Fix::RestartSoundService);
    }

    /// A mark that keeps the echo canceler out, as `processing.lua` tells
    /// it in `canceller`, keeps a microphone filter out until Try again.
    #[test]
    fn canceler_mark_is_microphone_fault() {
        let canceler = |reason: &str, fault: Option<&str>| State {
            canceler: Some(Hosted {
                loaded: false,
                reason: reason.into(),
                fault: fault.map(str::to_owned),
            }),
            ..live()
        };
        let marked = Fault::of(&canceler("fault", Some("spa_aec_gtcrn")), false);
        assert_eq!(marked, Some(Fault::Microphone("spa_aec_gtcrn".into())));
        assert_eq!(marked.map(|fault| fault.fix()), Some(Fix::TryAgain));
        assert_eq!(
            microphone_fault("spa_aec_gtcrn"),
            "Echo removal stopped working, so the microphone records with its echo \
             until you try again."
        );
        for reason in ["off", "headphones", "no-microphone", "failed"] {
            assert_eq!(Fault::of(&canceler(reason, None), false), None, "{reason}");
        }
    }

    /// A recorder hears an output before its graph: unprocessed while
    /// processing is on, except on the device in use playing Original sound.
    #[test]
    fn recorders_hear_before_the_graph() {
        let speakers = live();
        let device = speakers.device.clone();
        let original = State {
            profile: ORIGINAL.into(),
            ..live()
        };
        let off = State {
            enabled: false,
            ..live()
        };
        let cases = [
            (&speakers, device.as_str(), true),
            (&original, device.as_str(), false),
            (
                &original,
                "alsa_output.usb-Interface-00.analog-stereo",
                true,
            ),
            (&off, device.as_str(), false),
        ];
        for (state, output, unprocessed) in cases {
            assert_eq!(
                recorded_unprocessed(state, output),
                unprocessed,
                "{output} with {}",
                state.profile
            );
        }
    }

    /// A mark names its module in the controls' words, by the plugin's
    /// label, for the output and for a microphone.
    #[test]
    fn marks_name_the_module() {
        assert_eq!(
            device_fault("big_loud"),
            "Clipping protection stopped working, so the device in use plays without \
             BigSound's enhancements until you try again."
        );
        assert_eq!(
            microphone_fault("deep_filter_net3_rs_mono"),
            "Noise filter stopped working, so the microphone records without its filters \
             until you try again."
        );
        assert!(
            microphone_fault("biglinux_lookahead_limiter_mono")
                .starts_with("Microphone's clipping protection ")
        );
        assert_eq!(
            microphone_fault("voxlock_native_raw"),
            "Only my voice stopped working, perhaps because this computer lacks the \
             processing power for it, so the microphone records without its filters \
             until you try again."
        );
    }

    #[test]
    fn module_failures_name_what_stops() {
        let modules = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            modules_failure(&modules(&["bigloud"])),
            "Clipping protection stopped working on a device: its sound plays without protection."
        );
        assert_eq!(
            modules_failure(&modules(&["bigeq", "bigloud"])),
            "Equalizer, Clipping protection stopped working on a device: its sound plays without them."
        );
        assert_eq!(
            modules_failure(&modules(&["spaaecgtcrn"])),
            "Echo removal stopped working: the microphone records with its echo."
        );
        assert_eq!(
            modules_failure(&modules(&["deepfilternet3rsmono", "spaaecgtcrn"])),
            "Noise filter, Echo removal stopped working on a device: its sound plays without them."
        );
        assert_eq!(
            modules_failure(&modules(&["unknown"])),
            "An enhancement stopped working on a device: its sound plays without it."
        );
    }
}
