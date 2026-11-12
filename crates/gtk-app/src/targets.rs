//! What "Otimizado para" offers: the six device targets, each a bundled
//! profile of the daemon, and how a profile name reads on screen.
use crate::{n, tr};
use gtk::gio;

/// One target: the bundled profile behind it, its `base` id in profile
/// files, its icon (with the Adwaita fallback for themes without the first)
/// and the words of its tile.
pub struct Target {
    pub profile: &'static str,
    pub base: &'static str,
    icons: [&'static str; 2],
    title: &'static str,
    subtitle: &'static str,
}

/// The tiles in the order they show.
pub const TARGETS: [Target; 6] = [
    Target {
        profile: "Laptop Speaker",
        base: "notebook",
        icons: ["laptop-symbolic", "computer-symbolic"],
        title: n("Laptop speakers"),
        subtitle: n("Stronger bass and steady volume for small speakers"),
    },
    Target {
        profile: "Headphones",
        base: "fones",
        icons: ["audio-headphones-symbolic", "audio-headphones-symbolic"],
        title: n("Headphones"),
        subtitle: n("Sound in front of you, as from speakers"),
    },
    Target {
        profile: "Bluetooth",
        base: "bluetooth",
        icons: ["bluetooth-symbolic", "bluetooth-active-symbolic"],
        title: n("Bluetooth speaker"),
        subtitle: n("More bass and treble, without distortion at full volume"),
    },
    Target {
        profile: "HDMI / TV",
        base: "tv",
        icons: ["tv-symbolic", "video-display-symbolic"],
        title: n("TV or monitor"),
        subtitle: n("Light enhancement that leaves a soundbar or receiver alone"),
    },
    Target {
        profile: "BigSound",
        base: "caixas",
        icons: ["audio-speakers-symbolic", "audio-speakers-symbolic"],
        title: n("Speakers"),
        subtitle: n("Balanced enhancement for desktop, USB and other speakers"),
    },
    Target {
        profile: "Studio Reference",
        base: "neutro",
        icons: ["list-remove-symbolic", "list-remove-symbolic"],
        title: n("Neutral"),
        subtitle: n("No enhancement; depth and adjustments start off"),
    },
];

impl Target {
    pub fn title(&self) -> String {
        tr(self.title)
    }

    pub fn subtitle(&self) -> String {
        tr(self.subtitle)
    }

    pub fn icon(&self) -> gio::ThemedIcon {
        gio::ThemedIcon::from_names(&self.icons)
    }
}

/// The target a bundled profile stands for.
pub fn of_profile(profile: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|target| target.profile == profile)
}

pub fn of_base(base: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|target| target.base == base)
}

/// How a profile reads on screen: a target's title, else the preset's name.
pub fn title(profile: &str) -> String {
    of_profile(profile).map_or_else(|| profile.to_string(), Target::title)
}

/// The icon of a saved preset's tile.
pub const PRESET_ICON: &str = "starred-symbolic";

/// The equalizer's icon, which only some themes carry, then a fallback.
pub const EQUALIZER_ICONS: [&str; 2] =
    ["multimedia-equalizer-symbolic", "audio-x-generic-symbolic"];

pub fn equalizer_icon() -> gio::ThemedIcon {
    gio::ThemedIcon::from_names(&EQUALIZER_ICONS)
}
