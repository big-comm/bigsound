//! How devices and cards read: what a device is, then the product behind
//! it ("Laptop speakers · Realtek ALC257"), the short name the
//! sidebar uses, and its icon, all from the graph.
use crate::tr;
use bigsound_audio::{GlobalId, Graph, Node, NodeKind, Profile};
use bigsound_core::state::worn_on_head;
use gtk::gio;
use gtk::prelude::*;
use std::sync::OnceLock;

/// Whether this machine is a laptop, from its DMI chassis type.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: a sysfs DMI field, never a FIFO"
)]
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

pub(crate) const SPEAKER_ICONS: &[&str] = &["audio-speakers-symbolic"];
pub(crate) const LAPTOP_ICONS: &[&str] = &["laptop-symbolic", "computer-symbolic"];
pub(crate) const HEADPHONE_ICONS: &[&str] = &["audio-headphones-symbolic"];
const HEADSET_ICONS: &[&str] = &["audio-headset-symbolic", "audio-headphones-symbolic"];
pub(crate) const BLUETOOTH_ICONS: &[&str] = &["bluetooth-symbolic", "bluetooth-active-symbolic"];
pub(crate) const SCREEN_ICONS: &[&str] = &["tv-symbolic", "video-display-symbolic"];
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
/// after it: "Laptop speakers · Realtek ALC257".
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
    if output && (socket.contains("hdmi") || graph.over_a_screen(card.id)) {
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
    let headphone = worn_on_head(form);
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

/// What a Bluetooth codec, by the name PipeWire gives it ("SBC", "aptX HD",
/// "LC3-SWB"), is good for; `None` for one this does not know.
pub fn codec_use(codec: &str) -> Option<String> {
    let said = if codec.starts_with("LDAC") {
        gettextrs::pgettext(
            "bluetooth codec",
            "Best quality near the headphones; uses more battery",
        )
    } else if codec.starts_with("aptX HD") {
        gettextrs::pgettext("bluetooth codec", "High quality")
    } else if codec.starts_with("aptX-LL") {
        gettextrs::pgettext("bluetooth codec", "Little delay, for games and videos")
    } else if codec.starts_with("FastStream") {
        gettextrs::pgettext("bluetooth codec", "Little delay, plain sound")
    } else if codec.starts_with("SBC-XQ") {
        gettextrs::pgettext(
            "bluetooth codec",
            "Better than the standard one; some headphones fail",
        )
    } else if codec == "SBC" {
        gettextrs::pgettext("bluetooth codec", "Standard: works with every headphone")
    } else if codec.starts_with("aptX") || codec.starts_with("AAC") {
        gettextrs::pgettext("bluetooth codec", "Good quality")
    } else if codec == "LC3" {
        gettextrs::pgettext("bluetooth codec", "Good quality, uses little battery")
    } else if codec == "mSBC" {
        gettextrs::pgettext("bluetooth codec", "Voice in calls, good")
    } else if codec.starts_with("LC3-SWB") {
        gettextrs::pgettext("bluetooth codec", "Voice in calls, better")
    } else if codec == "CVSD" {
        gettextrs::pgettext("bluetooth codec", "Voice in calls, basic")
    } else {
        return None;
    };
    Some(said)
}

/// Whether a codec is PipeWire's own Opus, which plays only between two
/// computers that run PipeWire, so headphones never take it.
pub fn codec_hidden(codec: &str) -> bool {
    codec.starts_with("Opus")
}

/// "5.1" for a mapping ending in "-51", "7.1" for HDMI's "surround71", and
/// 5.1 for HDMI's plain surround.
fn surround_channels(mapping: &str) -> Option<String> {
    let last = mapping.rsplit('-').next()?;
    match last.trim_prefix("surround").as_bytes() {
        [front @ b'0'..=b'9', back @ b'0'..=b'9'] => {
            Some(format!("{}.{}", char::from(*front), char::from(*back)))
        }
        [] if last == "surround" => Some("5.1".to_owned()),
        _ => None,
    }
}

/// Whether an ALSA output mapping is a card's plain analogue output, which
/// plays on what the card is built for.
fn plain_analog(mapping: &str) -> bool {
    matches!(mapping, "analog-stereo" | "analog-mono")
}

/// What an ALSA output mapping of `card` plays on, as a person names it;
/// `None` keeps the profile's own name.
fn output_use(card: &bigsound_audio::Device, mapping: &str) -> Option<String> {
    if plain_analog(mapping) {
        // The output of a USB microphone or webcam is its headphone socket;
        // elsewhere the port decides whether speakers or headphones play.
        return Some(if headset_like(card) {
            gettextrs::pgettext("card mode", "Headphones")
        } else {
            gettextrs::pgettext("card mode", "Sound")
        });
    }
    if let Some(rest) = mapping.strip_prefix("hdmi-") {
        // The card's title already says it plays on a screen, and a
        // DisplayPort screen takes the same profile. "hdmi-stereo-extra1" is
        // the card's second video output. DTS is encoded, as on a digital
        // output, and plays beside the plain surround.
        let (layout, output) = match rest.split_once("-extra") {
            Some((layout, extra)) => (layout, extra.parse::<u32>().ok().map(|n| n + 1)),
            None => (rest, None),
        };
        let dts = layout.starts_with("dts-");
        let said = match (surround_channels(layout), output) {
            (None, None) => gettextrs::pgettext("card mode", "Stereo"),
            (None, Some(n)) => tr("Stereo, output {number}").replace("{number}", &n.to_string()),
            (Some(c), None) if dts => {
                tr("{channels} surround for a receiver, other format").replace("{channels}", &c)
            }
            (Some(c), Some(n)) if dts => {
                tr("{channels} surround for a receiver, other format, output {number}")
                    .replace("{channels}", &c)
                    .replace("{number}", &n.to_string())
            }
            (Some(c), None) => tr("{channels} surround").replace("{channels}", &c),
            (Some(c), Some(n)) => tr("{channels} surround, output {number}")
                .replace("{channels}", &c)
                .replace("{number}", &n.to_string()),
        };
        return Some(said);
    }
    if mapping.starts_with("iec958") {
        // Surround over a digital output is encoded, which only a receiver
        // decodes; AC3 and DTS are two profiles and need two names.
        return Some(match surround_channels(mapping) {
            Some(c) if mapping.contains("-dts-") => {
                tr("{channels} surround for a receiver, other format").replace("{channels}", &c)
            }
            Some(c) => tr("{channels} surround for a receiver").replace("{channels}", &c),
            None => tr("Digital stereo output"),
        });
    }
    if mapping.starts_with("analog-surround") {
        return surround_channels(mapping)
            .map(|c| tr("{channels} speakers").replace("{channels}", &c));
    }
    None
}

/// Whether `card` is a USB microphone, webcam or headset: one microphone and,
/// at most, a headphone socket, whatever profiles ALSA lists for it.
fn headset_like(card: &bigsound_audio::Device) -> bool {
    matches!(
        card.form_factor.as_deref(),
        Some("microphone" | "webcam" | "headset" | "headphone")
    )
}

/// Whether `profile` is one ALSA makes up for `card`: the digital (IEC958)
/// output or input its generic USB profiles offer on a microphone, webcam or
/// headset, which have no digital socket.
pub fn phantom_profile(card: &bigsound_audio::Device, profile: &Profile) -> bool {
    headset_like(card) && profile.name.contains("iec958")
}

/// Where `profile` goes in a card's list of modes: off first, then the modes
/// with a microphone, then those that only play, the separate channels last.
pub fn profile_rank(profile: &Profile) -> u8 {
    if profile.name == "off" {
        0
    } else if profile.name == "pro-audio" {
        3
    } else if profile.sources > 0 {
        1
    } else {
        2
    }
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
            usage: gettextrs::pgettext("card mode", "Off"),
            ..ProfileNaming::default()
        };
    }
    if card.bus.as_deref() == Some("bluetooth") && profile.sinks > 0 {
        let (usage, consequence) = if plays_and_records(profile) {
            (
                tr("Listening and speaking"),
                tr("For calls; the sound loses quality"),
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
    match alsa_use(card, &profile.name) {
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

/// What an ALSA profile of `card`, such as
/// "output:hdmi-stereo+input:analog-stereo", is for: what its output plays on
/// and what its input records. `None` keeps the profile's own name.
fn alsa_use(card: &bigsound_audio::Device, name: &str) -> Option<String> {
    if name == "pro-audio" {
        return Some(tr("Separate channels (advanced)"));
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
    match (output, input) {
        (Some(out), Some(inp)) => {
            let (out, inp) = (output_use(card, out)?, input_use(card, inp)?);
            Some(
                tr("{output} and {input}")
                    .replace("{output}", &out)
                    .replace("{input}", &inp),
            )
        }
        // A plain analogue output alone leaves the card's microphone off.
        (Some(out), None) if plain_analog(out) => Some(if headset_like(card) {
            tr("Headphones only, no microphone")
        } else {
            tr("Sound only, no microphone")
        }),
        (Some(out), None) => output_use(card, out),
        (None, Some(inp)) => input_use(card, inp)
            .map(|inp| tr("Only {input}, nothing plays").replace("{input}", &inp)),
        (None, None) => None,
    }
}

/// What an ALSA input mapping of `card` records, in lower case after an
/// output's name: an analogue input is a microphone socket or a built-in
/// microphone, and every input of a USB microphone, webcam or headset is its
/// microphone, the IEC958 one included.
fn input_use(card: &bigsound_audio::Device, mapping: &str) -> Option<String> {
    if mapping.starts_with("analog") || headset_like(card) {
        Some(gettextrs::pgettext("card mode", "microphone"))
    } else if mapping.starts_with("iec958") {
        Some(gettextrs::pgettext("card mode", "digital input"))
    } else {
        None
    }
}

/// How a card reads: what it is, then the product or chip behind it.
pub fn card_naming(graph: &Graph, card: &bigsound_audio::Device) -> Naming {
    let form = card.form_factor.as_deref().unwrap_or_default();
    let (name, icons): (String, &'static [&'static str]) = match card.bus.as_deref() {
        Some("bluetooth") => (
            if worn_on_head(form) {
                tr("Bluetooth headphones")
            } else if form == "speaker" {
                tr("Bluetooth speaker")
            } else {
                tr("Bluetooth device")
            },
            BLUETOOTH_ICONS,
        ),
        Some("usb") if form == "headset" => (tr("USB headset"), HEADSET_ICONS),
        Some("usb") if form == "webcam" => (tr("Webcam"), WEBCAM_ICONS),
        Some("usb") if form == "microphone" => (tr("USB microphone"), MICROPHONE_ICONS),
        _ if graph.over_a_screen(card.id) => (tr("TV or monitor"), SCREEN_ICONS),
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
    if !graph.over_a_screen(card) {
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

/// The device line of the status card: "Laptop speakers · Realtek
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
            devices: Vec::new(),
        }
    }

    /// Oracle: a USB microphone such as the AKG C44-USB lists ALSA's IEC958
    /// profiles though it has no digital socket; an internal card's are real.
    #[test]
    fn phantom_profiles_and_order() {
        let microphone = Device {
            bus: Some("usb".to_owned()),
            form_factor: Some("microphone".to_owned()),
            ..Device::default()
        };
        let internal = Device {
            bus: Some("pci".to_owned()),
            ..Device::default()
        };
        let digital = profile("output:iec958-stereo+input:analog-stereo", "", 1, 1);
        let duplex = profile("output:analog-stereo+input:analog-stereo", "", 1, 1);
        assert!(phantom_profile(&microphone, &digital));
        assert!(!phantom_profile(&microphone, &duplex));
        assert!(!phantom_profile(&internal, &digital));
        let mut listed = [
            profile("pro-audio", "", 2, 2),
            profile("output:analog-stereo", "", 1, 0),
            duplex,
            profile("off", "", 0, 0),
        ];
        listed.sort_by_key(profile_rank);
        let names: Vec<&str> = listed.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "off",
                "output:analog-stereo+input:analog-stereo",
                "output:analog-stereo",
                "pro-audio"
            ]
        );
    }

    /// Oracle: the codec names in PipeWire's bluez5 codec plugins; a longer
    /// name sharing a prefix ("aptX HD", "SBC-XQ", "LC3-SWB") keeps its own use.
    #[test]
    fn codecs_named_by_use() {
        for (codec, said) in [
            ("SBC", Some("Standard: works with every headphone")),
            (
                "SBC-XQ",
                Some("Better than the standard one; some headphones fail"),
            ),
            ("aptX", Some("Good quality")),
            ("aptX HD", Some("High quality")),
            ("aptX-LL", Some("Little delay, for games and videos")),
            (
                "LDAC",
                Some("Best quality near the headphones; uses more battery"),
            ),
            ("LC3", Some("Good quality, uses little battery")),
            ("LC3-SWB", Some("Voice in calls, better")),
            ("mSBC", Some("Voice in calls, good")),
            ("CVSD", Some("Voice in calls, basic")),
            ("FastStream", Some("Little delay, plain sound")),
            ("G722", None),
        ] {
            assert_eq!(codec_use(codec).as_deref(), said, "{codec}");
        }
    }

    /// Oracle: the uses the window names, from what each profile gives.
    #[test]
    fn profiles_named_by_use() {
        // "usb/microphone": the card's bus, then its form factor if it says one.
        let card = |spec: &str| {
            let (bus, form) = spec.split_once('/').unwrap_or((spec, ""));
            Device {
                bus: Some(bus.to_owned()),
                form_factor: (!form.is_empty()).then(|| form.to_owned()),
                ..Device::default()
            }
        };
        let cases = [
            ("bluetooth", profile("off", "Off", 0, 0), ("Off", "", "")),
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
                    "For calls; the sound loses quality",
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
                ("Sound and microphone", "Analog Stereo Duplex", ""),
            ),
            (
                "pci",
                profile("output:analog-stereo", "Analog Stereo Output", 1, 0),
                ("Sound only, no microphone", "Analog Stereo Output", ""),
            ),
            (
                "pci",
                profile("input:analog-stereo", "Analog Stereo Input", 0, 1),
                ("Only microphone, nothing plays", "Analog Stereo Input", ""),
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
                    "Digital stereo output",
                    "Digital Stereo (IEC958) Output",
                    "",
                ),
            ),
            (
                "pci",
                profile("output:hdmi-stereo", "Digital Stereo (HDMI)", 1, 0),
                ("Stereo", "Digital Stereo (HDMI)", ""),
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
                    "5.1 surround, output 2",
                    "Digital Surround 5.1 (HDMI 2)",
                    "",
                ),
            ),
            // alsa-card-profile's default.conf maps these on every HDA HDMI.
            (
                "pci",
                profile(
                    "output:hdmi-surround71",
                    "Digital Surround 7.1 (HDMI)",
                    1,
                    0,
                ),
                ("7.1 surround", "Digital Surround 7.1 (HDMI)", ""),
            ),
            (
                "pci",
                profile(
                    "output:hdmi-surround71-extra1",
                    "Digital Surround 7.1 (HDMI 2)",
                    1,
                    0,
                ),
                (
                    "7.1 surround, output 2",
                    "Digital Surround 7.1 (HDMI 2)",
                    "",
                ),
            ),
            (
                "pci",
                profile(
                    "output:hdmi-dts-surround",
                    "Digital Surround 5.1 (HDMI/DTS)",
                    1,
                    0,
                ),
                (
                    "5.1 surround for a receiver, other format",
                    "Digital Surround 5.1 (HDMI/DTS)",
                    "",
                ),
            ),
            (
                "pci",
                profile(
                    "output:hdmi-dts-surround-extra1",
                    "Digital Surround 5.1 (HDMI 2/DTS)",
                    1,
                    0,
                ),
                (
                    "5.1 surround for a receiver, other format, output 2",
                    "Digital Surround 5.1 (HDMI 2/DTS)",
                    "",
                ),
            ),
            (
                "pci",
                profile("pro-audio", "Pro Audio", 4, 2),
                ("Separate channels (advanced)", "Pro Audio", ""),
            ),
            (
                "pci",
                profile("output:multichannel-output", "Multichannel Output", 1, 0),
                ("Multichannel Output", "", ""),
            ),
            (
                "usb/microphone",
                profile(
                    "output:analog-stereo+input:analog-stereo",
                    "Analog Stereo Duplex",
                    1,
                    1,
                ),
                ("Headphones and microphone", "Analog Stereo Duplex", ""),
            ),
            (
                "usb/microphone",
                profile(
                    "output:analog-stereo+input:iec958-stereo",
                    "Analog Stereo Output + Digital Stereo (IEC958) Input",
                    1,
                    1,
                ),
                (
                    "Headphones and microphone",
                    "Analog Stereo Output + Digital Stereo (IEC958) Input",
                    "",
                ),
            ),
            (
                "usb/microphone",
                profile(
                    "output:iec958-stereo+input:analog-stereo",
                    "Digital Stereo (IEC958) Output + Analog Stereo Input",
                    1,
                    1,
                ),
                (
                    "Digital stereo output and microphone",
                    "Digital Stereo (IEC958) Output + Analog Stereo Input",
                    "",
                ),
            ),
            (
                "usb/webcam",
                profile("input:analog-mono", "Analog Mono Input", 0, 1),
                ("Only microphone, nothing plays", "Analog Mono Input", ""),
            ),
            (
                "usb",
                profile("output:analog-stereo", "Analog Stereo Output", 1, 0),
                ("Sound only, no microphone", "Analog Stereo Output", ""),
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
