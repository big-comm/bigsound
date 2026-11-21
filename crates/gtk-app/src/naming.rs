//! How devices and cards read: what a device is, then the product behind
//! it ("Alto-falantes do notebook · Realtek ALC257"), the short name the
//! sidebar uses, and its icon, all from the graph.
use crate::tr;
use bigsound_audio::{GlobalId, Graph, Node, NodeKind, Profile};
use gtk::gio;
use gtk::prelude::*;
use std::sync::OnceLock;

/// Whether this machine is a laptop, from its DMI chassis type.
fn laptop() -> bool {
    static LAPTOP: OnceLock<bool> = OnceLock::new();
    *LAPTOP.get_or_init(|| {
        std::fs::read_to_string("/sys/class/dmi/id/chassis_type")
            .ok()
            .and_then(|kind| kind.trim().parse::<u32>().ok())
            // Portable, laptop, notebook, sub notebook, convertible, detachable.
            .is_some_and(|kind| matches!(kind, 8 | 9 | 10 | 14 | 31 | 32))
    })
}

/// How a device reads: its name, the short name the sidebar and the
/// programs' buttons use, the dimmed detail after the name, and its icon.
pub struct Naming {
    pub name: String,
    pub short: String,
    pub detail: String,
    pub icons: &'static [&'static str],
}

const SPEAKER_ICONS: &[&str] = &["audio-speakers-symbolic"];
const LAPTOP_ICONS: &[&str] = &["laptop-symbolic", "computer-symbolic"];
const HEADPHONE_ICONS: &[&str] = &["audio-headphones-symbolic"];
const HEADSET_ICONS: &[&str] = &["audio-headset-symbolic", "audio-headphones-symbolic"];
const BLUETOOTH_ICONS: &[&str] = &["bluetooth-symbolic", "bluetooth-active-symbolic"];
const SCREEN_ICONS: &[&str] = &["tv-symbolic", "video-display-symbolic"];
const MICROPHONE_ICONS: &[&str] = &["audio-input-microphone-symbolic"];
const CARD_ICONS: &[&str] = &["audio-card-symbolic"];
const WEBCAM_ICONS: &[&str] = &["camera-web-symbolic", "audio-input-microphone-symbolic"];

pub fn icon(icons: &[&str]) -> gio::ThemedIcon {
    gio::ThemedIcon::from_names(icons)
}

/// Show `icons` in `image` unless it shows them already: setting an icon
/// clears the image and queues a resize, and rows show every graph reading.
pub fn show_icon(image: &gtk::Image, icons: &[&str]) {
    let icon = icon(icons);
    if !image.gicon().is_some_and(|shown| shown.equal(Some(&icon))) {
        image.set_from_gicon(&icon);
    }
}

/// Whether `node` is a device of a Bluetooth card.
pub fn on_bluetooth(graph: &Graph, node: &Node) -> bool {
    node.device_id
        .and_then(|id| graph.card(id))
        .is_some_and(|card| card.bus.as_deref() == Some("bluetooth"))
}

/// Whether a card's profiles say it is a display adapter's audio: HDMI or
/// DisplayPort and no analogue. Profile names, which are not translated.
pub fn over_a_screen(graph: &Graph, card: GlobalId) -> bool {
    let mut screen = false;
    for profile in graph.profiles_of(card) {
        if profile.name.contains("analog") {
            return false;
        }
        screen |= profile.name.contains("hdmi") || profile.name.contains("displayport");
    }
    screen
}

/// The monitor's own name, which the HDA driver writes into an HDMI node's
/// nick from the screen's EDID; `None` for the driver's placeholder
/// ("HDMI 1"), which no person can match to a cable.
pub fn screen_named(node: &Node) -> Option<String> {
    let nick = node.nick.as_deref()?.trim();
    let placeholder = nick
        .strip_prefix("HDMI")
        .is_some_and(|rest| rest.trim().chars().all(char::is_numeric));
    (!nick.is_empty() && !placeholder).then(|| nick.to_owned())
}

/// What an HDA card's chip is called; a USB card has none worth showing.
fn chip(card: &bigsound_audio::Device) -> Option<String> {
    card.mixer_name
        .clone()
        .filter(|name| !name.is_empty() && name != "USB Mixer")
}

/// How a device node reads. The kind of device comes first, the product
/// after it: "Alto-falantes do notebook · Realtek ALC257".
pub fn naming(graph: &Graph, node: &Node) -> Naming {
    let output = node.kind == NodeKind::Sink;
    let card = node.device_id.and_then(|id| graph.card(id));
    let route = graph.route_of(node.id);
    let socket = route.map(|route| route.name.as_str()).unwrap_or_default();
    let named = |name: String, short: String, detail: String, icons| Naming {
        name,
        short,
        detail,
        icons,
    };
    let Some(card) = card else {
        return named(
            node.label.clone(),
            node.nick.clone().unwrap_or_else(|| node.label.clone()),
            String::new(),
            if output {
                SPEAKER_ICONS
            } else {
                MICROPHONE_ICONS
            },
        );
    };
    match card.bus.as_deref() {
        Some("bluetooth") => return bluetooth_naming(card, output),
        Some("usb") => return usb_naming(card, output),
        _ => {}
    }
    if output && (socket.contains("hdmi") || over_a_screen(graph, card.id)) {
        let profile = graph
            .active_profile(card.id)
            .and_then(|active| graph.profiles_of(card.id).find(|p| p.index == active))
            .map(|profile| profile.description.clone());
        let detail: Vec<String> = screen_named(node).into_iter().chain(profile).collect();
        return named(
            tr("TV or monitor"),
            tr("TV"),
            detail.join(" · "),
            SCREEN_ICONS,
        );
    }
    let described = route.map(|route| route.description.clone());
    socket_naming(card, socket, described, output)
}

/// How an output or input of a sound card in the machine reads: by its
/// `socket` and the socket's description, `described`, with the chip after.
fn socket_naming(
    card: &bigsound_audio::Device,
    socket: &str,
    described: Option<String>,
    output: bool,
) -> Naming {
    let detail = chip(card).unwrap_or_else(|| card.description.clone());
    let (name, short, icons) = if output {
        if socket.contains("speaker") && laptop() {
            (tr("Laptop speakers"), tr("Laptop"), LAPTOP_ICONS)
        } else if socket.contains("headphones") {
            (tr("Headphones"), tr("Headphones"), HEADPHONE_ICONS)
        } else {
            let name = described.unwrap_or_else(|| tr("Speakers"));
            (name.clone(), name, SPEAKER_ICONS)
        }
    } else if socket.contains("internal-mic") {
        (
            tr("Internal microphone"),
            tr("Internal mic."),
            MICROPHONE_ICONS,
        )
    } else {
        let name = described.unwrap_or_else(|| tr("Microphone"));
        (name.clone(), name, MICROPHONE_ICONS)
    };
    Naming {
        name,
        short,
        detail,
        icons,
    }
}

/// How an output or input of a Bluetooth `card` reads.
fn bluetooth_naming(card: &bigsound_audio::Device, output: bool) -> Naming {
    let form = card.form_factor.as_deref().unwrap_or_default();
    let headphone = matches!(form, "headphone" | "headset" | "hands-free" | "handsfree");
    let (name, short) = match (output, headphone, form) {
        (false, _, _) => (tr("Bluetooth headphone microphone"), tr("BT headphones")),
        (true, true, _) => (tr("Bluetooth headphones"), tr("BT headphones")),
        (true, false, "speaker") => (tr("Bluetooth speaker"), tr("BT speaker")),
        (true, false, _) => (tr("Bluetooth device"), tr("Bluetooth")),
    };
    Naming {
        name,
        short,
        detail: card.description.clone(),
        icons: BLUETOOTH_ICONS,
    }
}

/// How an output or input of a USB `card` reads, by what it declares it is.
fn usb_naming(card: &bigsound_audio::Device, output: bool) -> Naming {
    let form = card.form_factor.as_deref().unwrap_or_default();
    let (name, short, icons) = match (output, form) {
        (true, "headset") => (tr("USB headset"), tr("USB headset"), HEADSET_ICONS),
        (false, "headset") => (
            tr("USB headset microphone"),
            tr("USB headset"),
            HEADSET_ICONS,
        ),
        (true, "headphone") => (tr("USB headphones"), tr("USB headphones"), HEADPHONE_ICONS),
        (false, "webcam") => (tr("Webcam microphone"), tr("Webcam"), WEBCAM_ICONS),
        (false, "microphone") => (tr("USB microphone"), tr("USB mic."), MICROPHONE_ICONS),
        // A microphone's own output is the socket on it for listening while
        // recording.
        (true, "microphone") => (
            tr("Headphones on the microphone"),
            tr("Microphone jack"),
            HEADPHONE_ICONS,
        ),
        (true, _) => (tr("USB sound card"), tr("USB"), CARD_ICONS),
        (false, _) => (tr("USB input"), tr("USB"), MICROPHONE_ICONS),
    };
    Naming {
        name,
        short,
        detail: card.description.clone(),
        icons,
    }
}

/// How a card's profile reads: what it is for, its own technical name where
/// the use replaces it, and what choosing it costs, each empty for none.
#[derive(Debug, Default, PartialEq)]
pub struct ProfileNaming {
    pub usage: String,
    pub technical: String,
    pub consequence: String,
}

/// Whether a Bluetooth card's `profile` plays and records at once, which
/// costs the music its quality.
pub fn plays_and_records(profile: &Profile) -> bool {
    profile.sinks > 0 && profile.sources > 0
}

/// "5.1" for a mapping ending in "-51", and 5.1 for HDMI's plain surround.
fn surround_channels(mapping: &str) -> Option<String> {
    let digits = mapping.rsplit('-').next()?;
    match digits.as_bytes() {
        [front @ b'0'..=b'9', back @ b'0'..=b'9'] => {
            Some(format!("{}.{}", char::from(*front), char::from(*back)))
        }
        _ if mapping.ends_with("surround") => Some("5.1".to_owned()),
        _ => None,
    }
}

/// What an ALSA output mapping plays on, as a person names it, when it
/// plays alone; `None` keeps the profile's own name.
fn output_use(mapping: &str) -> Option<String> {
    if let Some(rest) = mapping.strip_prefix("hdmi-") {
        // "hdmi-stereo-extra1" is the card's second HDMI socket.
        let (layout, socket) = match rest.split_once("-extra") {
            Some((layout, extra)) => (layout, extra.parse::<u32>().ok().map(|n| n + 1)),
            None => (rest, None),
        };
        let said = match (surround_channels(layout), socket) {
            (None, None) => tr("Stereo over HDMI"),
            (None, Some(n)) => tr("Stereo over HDMI {number}").replace("{number}", &n.to_string()),
            (Some(c), None) => tr("{channels} surround over HDMI").replace("{channels}", &c),
            (Some(c), Some(n)) => tr("{channels} surround over HDMI {number}")
                .replace("{channels}", &c)
                .replace("{number}", &n.to_string()),
        };
        return Some(said);
    }
    if mapping.starts_with("iec958") {
        return Some(match surround_channels(mapping) {
            Some(c) => tr("{channels} surround over the digital output").replace("{channels}", &c),
            None => tr("Digital output (optical or coaxial)"),
        });
    }
    if mapping.starts_with("analog-surround") {
        return surround_channels(mapping)
            .map(|c| tr("{channels} speakers").replace("{channels}", &c));
    }
    None
}

/// What a card's `profile` is for, in the person's words: a Bluetooth
/// profile by whether it records, an ALSA profile by what its output plays
/// on and whether it records the microphone, a card off as off. Any other
/// profile keeps its own name. Profile names, which are not translated,
/// decide.
pub fn profile_naming(card: &bigsound_audio::Device, profile: &Profile) -> ProfileNaming {
    let technical = profile.description.clone();
    if profile.name == "off" {
        return ProfileNaming {
            usage: tr("Off (no sound)"),
            ..ProfileNaming::default()
        };
    }
    if card.bus.as_deref() == Some("bluetooth") && profile.sinks > 0 {
        let (usage, consequence) = if plays_and_records(profile) {
            (
                tr("Listening and speaking"),
                tr("Music loses quality while its microphone records"),
            )
        } else {
            (tr("Listening only"), tr("Best sound, no microphone"))
        };
        return ProfileNaming {
            usage,
            technical,
            consequence,
        };
    }
    match alsa_use(&profile.name) {
        Some(usage) => ProfileNaming {
            usage,
            technical,
            ..ProfileNaming::default()
        },
        None => ProfileNaming {
            usage: technical,
            ..ProfileNaming::default()
        },
    }
}

/// What an ALSA card profile such as "output:hdmi-stereo+input:analog-stereo"
/// is for: what its output plays on and whether it records the microphone.
/// `None` keeps the profile's own name.
fn alsa_use(name: &str) -> Option<String> {
    if name == "pro-audio" {
        return Some(tr("Professional mode (every channel apart)"));
    }
    let mut output = None;
    let mut input = None;
    for part in name.split('+') {
        if let Some(mapping) = part.strip_prefix("output:") {
            output = Some(mapping);
        } else if let Some(mapping) = part.strip_prefix("input:") {
            input = Some(mapping);
        }
    }
    // A card's analogue input is its microphone socket or built-in microphone.
    let microphone = input.is_some_and(|mapping| mapping.starts_with("analog"));
    let speakers = |mapping: &str| matches!(mapping, "analog-stereo" | "analog-mono");
    match (output, input) {
        (Some(out), Some(_)) if microphone && speakers(out) => Some(tr("Speakers and microphone")),
        (Some(out), Some(_)) if microphone => {
            output_use(out).map(|said| tr("{output} and microphone").replace("{output}", &said))
        }
        (Some(out), None) if speakers(out) => Some(tr("Speakers only, no microphone")),
        (Some(out), None) => output_use(out),
        (None, Some(_)) if microphone => Some(tr("Microphone only, no sound")),
        _ => None,
    }
}

/// How a card reads: what it is, then the product or chip behind it.
pub fn card_naming(graph: &Graph, card: &bigsound_audio::Device) -> Naming {
    let form = card.form_factor.as_deref().unwrap_or_default();
    let (name, icons): (String, &'static [&'static str]) = match card.bus.as_deref() {
        Some("bluetooth") => (
            match form {
                "headphone" | "headset" | "hands-free" | "handsfree" => tr("Bluetooth headphones"),
                "speaker" => tr("Bluetooth speaker"),
                _ => tr("Bluetooth device"),
            },
            BLUETOOTH_ICONS,
        ),
        Some("usb") if form == "headset" => (tr("USB headset"), HEADSET_ICONS),
        Some("usb") if form == "webcam" => (tr("Webcam"), WEBCAM_ICONS),
        Some("usb") if form == "microphone" => (tr("USB microphone"), MICROPHONE_ICONS),
        _ if over_a_screen(graph, card.id) => (tr("TV or monitor"), SCREEN_ICONS),
        _ => (card.description.clone(), CARD_ICONS),
    };
    let detail = if name == card.description {
        card.mixer_name
            .clone()
            .filter(|chip| !chip.is_empty() && chip != "USB Mixer")
            .unwrap_or_default()
    } else {
        screen_played_on(graph, card.id).unwrap_or_else(|| card.description.clone())
    };
    Naming {
        short: name.clone(),
        name,
        detail,
        icons,
    }
}

/// What the display adapter `card` plays on, the screen's own name and its
/// socket: "AVR-X1700H · HDMI / DisplayPort". `None` for another card, and
/// while it has no output.
fn screen_played_on(graph: &Graph, card: GlobalId) -> Option<String> {
    if !over_a_screen(graph, card) {
        return None;
    }
    let output = graph
        .nodes()
        .find(|node| node.device_id == Some(card) && node.kind == NodeKind::Sink)?;
    let socket = graph
        .route_of(output.id)
        .map(|route| route.description.clone());
    let parts: Vec<String> = screen_named(output).into_iter().chain(socket).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The device line of the status card: "Alto-falantes do notebook · Realtek
/// ALC257" for the output named `device`.
pub fn described(graph: &Graph, device: &str) -> Option<String> {
    let node = graph
        .nodes()
        .find(|node| node.name == device && node.kind == NodeKind::Sink)?;
    let naming = naming(graph, node);
    Some(if naming.detail.is_empty() {
        naming.name
    } else {
        format!("{} · {}", naming.name, naming.detail)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_audio::{Availability, Device};

    /// A profile by its name, description and how many outputs and inputs it
    /// gives, as `pactl list cards` shows them.
    fn profile(name: &str, description: &str, sinks: u32, sources: u32) -> Profile {
        Profile {
            index: 0,
            name: name.to_owned(),
            description: description.to_owned(),
            available: Availability::Yes,
            priority: 0,
            sinks,
            sources,
        }
    }

    /// Oracle: the uses the window names, from what each profile gives.
    #[test]
    fn profiles_named_by_use() {
        let card = |bus: &str| Device {
            bus: Some(bus.to_owned()),
            ..Device::default()
        };
        let cases = [
            (
                "bluetooth",
                profile("off", "Off", 0, 0),
                ("Off (no sound)", "", ""),
            ),
            (
                "bluetooth",
                profile("a2dp-sink", "High Fidelity (A2DP)", 1, 0),
                (
                    "Listening only",
                    "High Fidelity (A2DP)",
                    "Best sound, no microphone",
                ),
            ),
            (
                "bluetooth",
                profile("headset-head-unit", "Headset (HFP)", 1, 1),
                (
                    "Listening and speaking",
                    "Headset (HFP)",
                    "Music loses quality while its microphone records",
                ),
            ),
            (
                "pci",
                profile(
                    "output:analog-stereo+input:analog-stereo",
                    "Analog Stereo Duplex",
                    1,
                    1,
                ),
                ("Speakers and microphone", "Analog Stereo Duplex", ""),
            ),
            (
                "pci",
                profile("output:analog-stereo", "Analog Stereo Output", 1, 0),
                ("Speakers only, no microphone", "Analog Stereo Output", ""),
            ),
            (
                "pci",
                profile("input:analog-stereo", "Analog Stereo Input", 0, 1),
                ("Microphone only, no sound", "Analog Stereo Input", ""),
            ),
            (
                "pci",
                profile(
                    "output:analog-surround-51+input:analog-stereo",
                    "Analog Surround 5.1 Output + Analog Stereo Input",
                    1,
                    1,
                ),
                (
                    "5.1 speakers and microphone",
                    "Analog Surround 5.1 Output + Analog Stereo Input",
                    "",
                ),
            ),
            (
                "pci",
                profile(
                    "output:iec958-stereo",
                    "Digital Stereo (IEC958) Output",
                    1,
                    0,
                ),
                (
                    "Digital output (optical or coaxial)",
                    "Digital Stereo (IEC958) Output",
                    "",
                ),
            ),
            (
                "pci",
                profile("output:hdmi-stereo", "Digital Stereo (HDMI)", 1, 0),
                ("Stereo over HDMI", "Digital Stereo (HDMI)", ""),
            ),
            (
                "pci",
                profile(
                    "output:hdmi-surround-extra1",
                    "Digital Surround 5.1 (HDMI 2)",
                    1,
                    0,
                ),
                (
                    "5.1 surround over HDMI 2",
                    "Digital Surround 5.1 (HDMI 2)",
                    "",
                ),
            ),
            (
                "pci",
                profile("pro-audio", "Pro Audio", 4, 2),
                ("Professional mode (every channel apart)", "Pro Audio", ""),
            ),
            (
                "pci",
                profile("output:multichannel-output", "Multichannel Output", 1, 0),
                ("Multichannel Output", "", ""),
            ),
        ];
        for (bus, profile, (usage, technical, consequence)) in cases {
            assert_eq!(
                profile_naming(&card(bus), &profile),
                ProfileNaming {
                    usage: usage.to_owned(),
                    technical: technical.to_owned(),
                    consequence: consequence.to_owned(),
                },
                "{}",
                profile.name
            );
        }
    }
}
