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
    /// On, and the person chose Som original for the device in use: it
    /// plays without BigSound's graph, a Bluetooth one with the limiter.
    Original,
    /// On, and WirePlumber does not run BigSound's configuration, so no
    /// device is processed.
    NotLoaded,
    /// On, and a failed plugin keeps BigSound's graph out of the device in
    /// use until the person tries again.
    Faulted,
}

impl Running {
    pub fn of(state: &State) -> Self {
        if !state.enabled {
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

    /// The word of the status card. Nothing playing is "all good" only
    /// once the graph was read and nothing in it explains a silence:
    /// `all_clear`.
    pub fn word(self, all_clear: bool) -> String {
        match self {
            Running::Off => gettextrs::pgettext("processing", "Off"),
            Running::Live => tr("On"),
            Running::Waiting if all_clear => tr("All good · nothing playing now"),
            Running::Waiting => tr("Nothing playing now"),
            Running::NoDevice => tr("No device processed"),
            Running::Original => tr("Original sound"),
            Running::NotLoaded => tr("Stopped"),
            Running::Faulted => tr("Module failed"),
        }
    }

    /// Something keeps processing from running, which the banner explains.
    pub fn blocked(self) -> bool {
        matches!(self, Running::NotLoaded | Running::Faulted)
    }
}

/// What keeps part of the processing from running, as the banner of
/// Qualidade do som and Início's state say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// WirePlumber does not run BigSound's configuration.
    NotLoaded,
    /// A failed plugin, by its label, keeps BigSound's graph out of the
    /// device in use.
    Device(String),
    /// A failed plugin, by its label, keeps a microphone's filters out.
    Microphone(String),
    /// These modules failed on a device, which plays without them.
    Modules(Vec<String>),
}

impl Fault {
    /// The first of these that holds in `state`.
    pub fn of(state: &State) -> Option<Self> {
        if Running::of(state) == Running::NotLoaded {
            return Some(Fault::NotLoaded);
        }
        if let Some(label) = state.device_fault.as_ref().filter(|_| state.enabled) {
            return Some(Fault::Device(label.clone()));
        }
        let microphone = state
            .microphones
            .values()
            .find_map(|microphone| microphone.fault.clone());
        if let Some(label) = microphone {
            return Some(Fault::Microphone(label));
        }
        (state.enabled && !state.failed_modules.is_empty())
            .then(|| Fault::Modules(state.failed_modules.clone()))
    }

    pub fn sentence(&self) -> String {
        match self {
            Fault::NotLoaded => tr(
                "WirePlumber has not loaded BigSound's configuration, so no device is processed.",
            ),
            Fault::Device(label) => device_fault(label),
            Fault::Microphone(label) => microphone_fault(label),
            Fault::Modules(modules) => modules_failure(modules),
        }
    }

    pub fn fix(&self) -> Fix {
        match self {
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
/// processing is on, except one that plays Som original: its recorders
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
        return tr("{modules} failed on a device: its sound plays without them.")
            .replace("{modules}", &names.join(", "));
    };
    match Part::of(module) {
        Some(Part::NoiseFilter) => {
            return tr(
                "The noise filter failed on a microphone: it records without noise reduction.",
            );
        }
        Some(Part::MicrophoneLimiter) => {
            return tr("The microphone limiter failed: the microphone records without protection.");
        }
        Some(Part::EchoCanceller) => {
            return tr(
                "The echo canceller failed: the microphone records without echo cancelling.",
            );
        }
        Some(Part::DeEsser) => {
            return tr(
                "The de-esser failed: the microphone records without softening its S sounds.",
            );
        }
        None => {}
    }
    match module.as_str() {
        "bigbass" => tr("Bass failed on a device: its sound plays without the recreated bass."),
        "bigclarity" => {
            tr("Clarity failed on a device: its sound plays without the added brightness.")
        }
        "bigspace" => tr("Stereo width failed on a device: its sound plays without widening."),
        "bigcross" => tr("Depth failed on a device: its sound plays without depth."),
        "bigeq" => tr("The equalizer failed on a device: its sound plays without equalization."),
        "bigloud" => tr("The limiter failed on a device: its sound plays without protection."),
        _ => tr("A module failed on a device: its sound plays without part of the processing."),
    }
}

/// What the failed plugin `label` leaves undone while its mark keeps
/// BigSound's graph out of the device in use, until Try again resets it.
pub fn device_fault(label: &str) -> String {
    tr("{module} failed, so the device in use plays without BigSound's processing until you try again.")
        .replace("{module}", &module_name(label))
}

/// What the failed plugin `label` leaves undone while its mark keeps a
/// microphone's filters out, until Try again resets it.
pub fn microphone_fault(label: &str) -> String {
    tr("{module} failed, so the microphone records without its filters until you try again.")
        .replace("{module}", &module_name(label))
}

/// A module, or the plugin `label` of one, as the controls name it.
fn module_name(label: &str) -> String {
    match Part::of(label) {
        Some(Part::NoiseFilter) => return tr("Noise filter"),
        Some(Part::MicrophoneLimiter) => return tr("Microphone limiter"),
        Some(Part::EchoCanceller) => return tr("Echo canceller"),
        Some(Part::DeEsser) => return tr("De-esser"),
        None => {}
    }
    match faults::module(label).as_str() {
        "bigbass" => tr("Bass"),
        "bigclarity" => tr("Clarity"),
        "bigspace" => tr("Stereo width"),
        "bigcross" => tr("Depth"),
        "bigeq" => tr("Equalizer"),
        "bigloud" => tr("Clipping protection"),
        _ => tr("Unknown module"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(Running::of(&live()), Running::Live);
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
            // Som original runs no graph, or on Bluetooth the limiter's.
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
            assert_eq!(Running::of(&state), running, "{state:?}");
        }
    }

    #[test]
    fn what_stops_processing_comes_first() {
        let not_loaded = State {
            configuration_loaded: false,
            live: false,
            ..live()
        };
        assert_eq!(Running::of(&not_loaded), Running::NotLoaded);
        let off = State {
            enabled: false,
            ..not_loaded
        };
        assert_eq!(Running::of(&off), Running::Off);
    }

    /// A recorder hears an output before its graph: unprocessed while
    /// processing is on, except on the device in use playing Som original.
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
            "Clipping protection failed, so the device in use plays without BigSound's \
             processing until you try again."
        );
        assert_eq!(
            microphone_fault("deep_filter_net3_rs_mono"),
            "Noise filter failed, so the microphone records without its filters until you \
             try again."
        );
        assert!(
            microphone_fault("biglinux_lookahead_limiter_mono").starts_with("Microphone limiter ")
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
            "The limiter failed on a device: its sound plays without protection."
        );
        assert_eq!(
            modules_failure(&modules(&["bigeq", "bigloud"])),
            "Equalizer, Clipping protection failed on a device: its sound plays without them."
        );
        assert_eq!(
            modules_failure(&modules(&["spaaecgtcrn"])),
            "The echo canceller failed: the microphone records without echo cancelling."
        );
        assert_eq!(
            modules_failure(&modules(&["deepfilternet3rsmono", "spaaecgtcrn"])),
            "Noise filter, Echo canceller failed on a device: its sound plays without them."
        );
        assert_eq!(
            modules_failure(&modules(&["unknown"])),
            "A module failed on a device: its sound plays without part of the processing."
        );
    }
}
