// SPDX-License-Identifier: GPL-3.0-or-later
//! Volume, and where a device keeps it.
//!
//! **Real hardware keeps its volume on the card's Route, not on the node.**
//! Writing `Props` to an ALSA sink gets a software gain applied on top of a
//! mixer control nobody moved: the number in the mixer then disagrees with
//! `alsamixer`, with the volume keys of the laptop, and with whatever
//! WirePlumber restores at the next boot. So a node that belongs to a device
//! is read and written through [`Route`], and only nodes with no device of
//! their own (streams, loopbacks, filter outputs) use their own properties.
//!
//! **The scale is cubic and that is not a detail.** What PipeWire stores is the
//! cube of the fraction a person sees, which is why 45% is `0.0887` in the
//! graph. Reading one as the other puts
//! a slider at 9% on a device playing at 45%.

use pipewire::spa;
use spa::pod::{Object, Pod, Value, ValueArray};

use crate::graph::PortDirection;

/// A level, as the server keeps it: one linear value per channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    /// Linear per channel, cubed relative to what a person sees. Kept per
    /// channel rather than as one number so that changing the level does not
    /// flatten a balance somebody set.
    pub channels: Vec<f32>,
    /// Silenced without losing the level it will come back to.
    pub muted: bool,
    /// What each channel carries, by SPA's `SPA_AUDIO_CHANNEL_*` numbers, in the
    /// order of `channels`. Read only: a write names levels, not positions.
    pub positions: Vec<u32>,
}

impl Volume {
    /// The highest level a write sets: pavucontrol's limit, +11.1 dB.
    pub const MAX_PERCENT: f64 = 153.0;

    /// What to show a person for one channel's linear `level`: its cube root,
    /// as a percentage. Negative and NaN levels read as silence; a level above
    /// [`Self::MAX_PERCENT`] reads as what it is, because another mixer can
    /// have written one.
    #[must_use]
    pub fn percent_of_level(level: f32) -> f64 {
        f64::from(level.max(0.0)).cbrt() * 100.0
    }

    /// The linear level the server keeps for a `percent` a person chose: its
    /// cube, kept between silence and [`Self::MAX_PERCENT`]. NaN is silence.
    #[must_use]
    #[expect(
        clippy::manual_clamp,
        reason = "max then min turns NaN into silence; clamp passes it to the server"
    )]
    pub fn level_of_percent(percent: f64) -> f32 {
        (percent.max(0.0).min(Self::MAX_PERCENT) / 100.0).powi(3) as f32
    }

    /// What to show a person, 0–100 and beyond for the sinks that allow it.
    ///
    /// The loudest channel, which is what every mixer means by "the volume" of
    /// something with a balance.
    #[must_use]
    pub fn percent(&self) -> f64 {
        Self::percent_of_level(self.channels.iter().copied().fold(0.0_f32, f32::max))
    }

    /// The same balance at a different level.
    ///
    /// Scaling every channel by the same factor is what keeps "left is quieter
    /// than right" true across a volume change; writing one value to every
    /// channel is how a balance somebody set silently disappears.
    #[must_use]
    pub(crate) fn at_percent(&self, percent: f64) -> Self {
        let wanted = Self::level_of_percent(percent);
        let loudest = f64::from(self.channels.iter().copied().fold(0.0_f32, f32::max));
        // From silence there is no balance left to preserve, so every channel
        // goes to the same place.
        let channels = if loudest <= f64::EPSILON {
            vec![wanted; self.channels.len().max(1)]
        } else {
            let factor = f64::from(wanted) / loudest;
            self.channels
                .iter()
                .map(|level| (f64::from(*level) * factor) as f32)
                .collect()
        };
        Self {
            channels,
            muted: self.muted,
            positions: self.positions.clone(),
        }
    }

    /// These linear levels in place of the current ones, each kept between
    /// silence and [`Self::MAX_PERCENT`].
    #[must_use]
    pub(crate) fn with_channels(&self, channels: &[f32]) -> Self {
        let loudest = Self::level_of_percent(Self::MAX_PERCENT);
        Self {
            channels: channels
                .iter()
                .map(|level| level.max(0.0).min(loudest))
                .collect(),
            muted: self.muted,
            positions: self.positions.clone(),
        }
    }
}

/// The positions [`channel_abbreviation`] spells, by SPA's numbers.
const NAMED_POSITIONS: [u32; 10] = [
    spa::sys::SPA_AUDIO_CHANNEL_MONO,
    spa::sys::SPA_AUDIO_CHANNEL_FL,
    spa::sys::SPA_AUDIO_CHANNEL_FR,
    spa::sys::SPA_AUDIO_CHANNEL_FC,
    spa::sys::SPA_AUDIO_CHANNEL_LFE,
    spa::sys::SPA_AUDIO_CHANNEL_SL,
    spa::sys::SPA_AUDIO_CHANNEL_SR,
    spa::sys::SPA_AUDIO_CHANNEL_RC,
    spa::sys::SPA_AUDIO_CHANNEL_RL,
    spa::sys::SPA_AUDIO_CHANNEL_RR,
];

impl Volume {
    /// Both front channels at one linear level.
    #[must_use]
    pub(crate) fn stereo(level: f32) -> Self {
        Self {
            channels: vec![level; 2],
            muted: false,
            positions: vec![
                spa::sys::SPA_AUDIO_CHANNEL_FL,
                spa::sys::SPA_AUDIO_CHANNEL_FR,
            ],
        }
    }

    /// A level the session manager stored for a kind of stream, as the
    /// `route-settings` metadata carries it:
    /// `{"mute":false,"volumes":[0.5,0.5],"channels":["FL","FR"]}`. An older
    /// entry has one `volume` in place of `volumes`.
    #[must_use]
    pub(crate) fn from_stored(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let channels: Vec<f32> = match value.get("volumes").and_then(|it| it.as_array()) {
            Some(levels) => levels
                .iter()
                .map(|level| level.as_f64().map(|level| level as f32))
                .collect::<Option<_>>()?,
            None => vec![value.get("volume")?.as_f64()? as f32; 2],
        };
        if channels.is_empty() {
            return None;
        }
        let positions = value
            .get("channels")
            .and_then(|it| it.as_array())
            .and_then(|names| {
                names
                    .iter()
                    .map(|name| {
                        let name = name.as_str()?;
                        NAMED_POSITIONS
                            .into_iter()
                            .find(|position| channel_abbreviation(*position) == Some(name))
                    })
                    .collect::<Option<Vec<u32>>>()
            })
            .filter(|positions| positions.len() == channels.len())
            .unwrap_or_default();
        Some(Self {
            muted: value
                .get("mute")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            channels,
            positions,
        })
    }

    /// This level as [`Self::from_stored`] reads it.
    #[must_use]
    pub(crate) fn stored(&self) -> String {
        let mut value = serde_json::json!({ "mute": self.muted, "volumes": self.channels });
        let names: Option<Vec<&str>> = self
            .positions
            .iter()
            .map(|position| channel_abbreviation(*position))
            .collect();
        if let Some(names) = names.filter(|names| names.len() == self.channels.len()) {
            value["channels"] = serde_json::json!(names);
        }
        value.to_string()
    }
}

/// A channel position of [`Volume::positions`] as `audio.position` spells it:
/// "FL", "LFE". `None` for the positions past 7.1 surround.
#[must_use]
pub fn channel_abbreviation(position: u32) -> Option<&'static str> {
    use spa::sys::{
        SPA_AUDIO_CHANNEL_FC, SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR, SPA_AUDIO_CHANNEL_LFE,
        SPA_AUDIO_CHANNEL_MONO, SPA_AUDIO_CHANNEL_RC, SPA_AUDIO_CHANNEL_RL, SPA_AUDIO_CHANNEL_RR,
        SPA_AUDIO_CHANNEL_SL, SPA_AUDIO_CHANNEL_SR,
    };
    Some(match position {
        SPA_AUDIO_CHANNEL_MONO => "MONO",
        SPA_AUDIO_CHANNEL_FL => "FL",
        SPA_AUDIO_CHANNEL_FR => "FR",
        SPA_AUDIO_CHANNEL_FC => "FC",
        SPA_AUDIO_CHANNEL_LFE => "LFE",
        SPA_AUDIO_CHANNEL_SL => "SL",
        SPA_AUDIO_CHANNEL_SR => "SR",
        SPA_AUDIO_CHANNEL_RC => "RC",
        SPA_AUDIO_CHANNEL_RL => "RL",
        SPA_AUDIO_CHANNEL_RR => "RR",
        _ => return None,
    })
}

/// Whether a socket or a profile is there to be used.
///
/// **Tri-state, and the third state is the common one.** A card says `yes` for a
/// headphone jack with something in it and `no` for an empty one, but every USB
/// device on this machine says `unknown` about all four of its sockets, because
/// the driver has no way to tell. Reading `unknown` as `no` hides working
/// hardware; reading it as `yes` is the only safe default, and it is what
/// `pavucontrol` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Availability {
    /// The card cannot tell. Offer it.
    #[default]
    Unknown,
    /// There is nothing plugged in. **Do not offer it**: a row reading "Fone com
    /// fio · Disponível" over an empty jack is the desktop inventing hardware.
    No,
    /// It is there.
    Yes,
}

impl Availability {
    /// Whether this is worth putting in front of a person.
    #[must_use]
    pub const fn worth_offering(self) -> bool {
        matches!(self, Self::Yes | Self::Unknown)
    }
}

/// One routing destination of a card ("Speakers", "Line out", "Headphones"),
/// with the level that belongs to it.
///
/// **This is a physical socket, and it is not the same thing as a sink.** The
/// internal card of the machine this was written on publishes one `Audio/Sink`
/// and has two output routes behind it, line-out and headphones; the graphics
/// card publishes no sink at all and has three HDMI routes. Anything that lists
/// sinks therefore cannot answer "where can the sound come out?".
///
/// `index` and `device` are how a write finds its way back to this same route,
/// and both have to be sent with it: a Route written without them lands on
/// whatever the card thinks is current.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    /// The card's own number for this destination, and half of what a write
    /// has to send back for it to land here.
    pub index: i32,
    /// Which device of the card's profile this route serves. A node names the
    /// same number in `card.profile.device`, and that is the whole matching
    /// rule between a sink and its volume.
    ///
    /// For a route the card merely *offers* there is no single answer (see
    /// [`Route::devices`]), and this carries the first of them.
    pub device: i32,
    /// Whether this destination plays or records.
    pub direction: PortDirection,
    /// The card's own name for it: `analog-output-lineout`. Not for showing:
    /// it is the identifier a rule matches a chain against.
    pub name: String,
    /// What to call it in front of a person: "Saída de linha", "Headphones".
    pub description: String,
    /// The level of everything that goes through here. Empty for a route that is
    /// only being offered: a socket the card is not using has no level yet.
    pub volume: Volume,
    /// Whether there is anything plugged into it.
    pub available: Availability,
    /// The card's own ranking, which orders the sockets it offers: the
    /// headphones come above the line in on every machine that ranks them that
    /// way, whatever order the pod arrived in.
    pub priority: i32,
    /// The profiles this socket exists in. **Empty means "whatever is selected
    /// now"**: the active `Route` param does not repeat it.
    ///
    /// A socket whose profiles do not include the selected one cannot be reached
    /// without changing the card's whole job first, which is the reason HDMI is
    /// undiscoverable today.
    pub profiles: Vec<i32>,
    /// The profile-device numbers this socket serves, one per entry of
    /// [`Route::profiles`] when the card lists them that way and one for all of
    /// them when it lists a single number. Cards do both.
    pub devices: Vec<i32>,
    /// Delay this socket adds to what goes through it, in nanoseconds.
    pub latency_offset_ns: i64,
    /// Formats this socket passes to the receiver untouched, for an HDMI or
    /// S/PDIF socket the card is using. `None` for every other socket: the card
    /// only reports the list where passthrough exists, and only on the active
    /// route.
    pub codecs: Option<Vec<Iec958Codec>>,
}

/// A format an HDMI or S/PDIF receiver can decode itself, as pavucontrol offers
/// them. PCM is plain audio and always on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Iec958Codec {
    /// Uncompressed audio.
    Pcm,
    /// Dolby Digital.
    Ac3,
    /// Dolby Digital Plus.
    Eac3,
    /// DTS.
    Dts,
    /// DTS-HD.
    DtsHd,
    /// Dolby TrueHD.
    TrueHd,
    /// MPEG audio.
    Mpeg,
    /// MPEG-2 AAC.
    Aac,
}

impl Iec958Codec {
    /// Every format, in pavucontrol's order.
    pub const ALL: [Self; 8] = [
        Self::Pcm,
        Self::Ac3,
        Self::Eac3,
        Self::Dts,
        Self::DtsHd,
        Self::TrueHd,
        Self::Mpeg,
        Self::Aac,
    ];

    const fn spa(self) -> u32 {
        match self {
            Self::Pcm => spa::sys::SPA_AUDIO_IEC958_CODEC_PCM,
            Self::Ac3 => spa::sys::SPA_AUDIO_IEC958_CODEC_AC3,
            Self::Eac3 => spa::sys::SPA_AUDIO_IEC958_CODEC_EAC3,
            Self::Dts => spa::sys::SPA_AUDIO_IEC958_CODEC_DTS,
            Self::DtsHd => spa::sys::SPA_AUDIO_IEC958_CODEC_DTSHD,
            Self::TrueHd => spa::sys::SPA_AUDIO_IEC958_CODEC_TRUEHD,
            Self::Mpeg => spa::sys::SPA_AUDIO_IEC958_CODEC_MPEG,
            Self::Aac => spa::sys::SPA_AUDIO_IEC958_CODEC_MPEG2_AAC,
        }
    }

    fn from_spa(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|codec| codec.spa() == id)
    }
}

impl Route {
    /// The profile-device number to write when reaching this socket through
    /// `profile`.
    ///
    /// Positional against [`Route::profiles`], falling back to the first: the
    /// HDMI card here pairs `profiles [1,4,5]` with `devices [4,5,6]`, while the
    /// internal card pairs `profiles [2,1]` with the single `devices [4]`. Both
    /// come out right, and a number this cannot resolve would be a write landing
    /// on another socket.
    #[must_use]
    pub(crate) fn device_in(&self, profile: i32) -> i32 {
        self.profiles
            .iter()
            .position(|known| *known == profile)
            .and_then(|at| self.devices.get(at))
            .or_else(|| self.devices.first())
            .copied()
            .unwrap_or(self.device)
    }
}

/// Read a `Route` param as the server sent it: the active one or one of the
/// `EnumRoute` list, which carry the same object with different fields filled.
///
/// Anything without the fields a write needs is dropped: a route that cannot be
/// written back is not one this desktop can offer. **`device` is not one of
/// them** for an offered route: the card sends `devices` instead, and requiring
/// the singular dropped every socket the card was merely offering.
#[must_use]
pub(crate) fn route_from_pod(pod: &Pod) -> Option<Route> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    let mut index = None;
    let mut device = None;
    let mut direction = None;
    let mut name = String::new();
    let mut description = String::new();
    let mut volume = Volume::default();
    let mut latency_offset_ns = 0;
    let mut codecs = None;
    let mut available = Availability::Unknown;
    let mut priority = 0;
    let mut profiles = Vec::new();
    let mut devices = Vec::new();
    for property in &object.properties {
        match property.key {
            spa::sys::SPA_PARAM_ROUTE_index => index = as_int(&property.value),
            spa::sys::SPA_PARAM_ROUTE_device => device = as_int(&property.value),
            spa::sys::SPA_PARAM_ROUTE_priority => {
                priority = as_int(&property.value).unwrap_or(0);
            }
            spa::sys::SPA_PARAM_ROUTE_available => available = as_availability(&property.value),
            spa::sys::SPA_PARAM_ROUTE_profiles => profiles = as_ints(&property.value),
            spa::sys::SPA_PARAM_ROUTE_devices => devices = as_ints(&property.value),
            spa::sys::SPA_PARAM_ROUTE_direction => {
                direction = match &property.value {
                    Value::Id(id) => match id.0 {
                        spa::sys::SPA_DIRECTION_INPUT => Some(PortDirection::Input),
                        spa::sys::SPA_DIRECTION_OUTPUT => Some(PortDirection::Output),
                        _ => None,
                    },
                    _ => None,
                }
            }
            spa::sys::SPA_PARAM_ROUTE_name => {
                if let Value::String(text) = &property.value {
                    name = text.clone();
                }
            }
            spa::sys::SPA_PARAM_ROUTE_description => {
                if let Value::String(text) = &property.value {
                    description = text.clone();
                }
            }
            spa::sys::SPA_PARAM_ROUTE_props => {
                if let Value::Object(props) = &property.value {
                    volume = volume_from_props(props);
                    for inner in &props.properties {
                        match (inner.key, &inner.value) {
                            (spa::sys::SPA_PROP_latencyOffsetNsec, Value::Long(nanos)) => {
                                latency_offset_ns = *nanos;
                            }
                            (
                                spa::sys::SPA_PROP_iec958Codecs,
                                Value::ValueArray(ValueArray::Id(ids)),
                            ) => {
                                codecs = Some(
                                    ids.iter()
                                        .filter_map(|id| Iec958Codec::from_spa(id.0))
                                        .collect(),
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(Route {
        index: index?,
        device: device.or_else(|| devices.first().copied())?,
        direction: direction?,
        name,
        description,
        volume,
        available,
        priority,
        profiles,
        devices,
        latency_offset_ns,
        codecs,
    })
}

/// One whole job a card can be doing: analogue out plus a microphone in, or
/// HDMI, or nothing at all.
///
/// **A card does one at a time, and that is why HDMI is invisible.** The
/// graphics card here is on `off`, so it publishes no sink; reaching one of its
/// three HDMI sockets means selecting a profile first, and selecting one can
/// take another socket away, which has to be explained before it happens
/// rather than discovered afterwards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// The card's own number, and the only thing a write has to send.
    pub index: i32,
    /// `output:hdmi-stereo-extra1`. For matching, never for showing.
    pub name: String,
    /// What to call it: "Saída Digital Stereo (HDMI 2)".
    pub description: String,
    /// Whether the hardware for it is there.
    pub available: Availability,
    /// How many outputs this job gives the card, and how many inputs.
    ///
    /// **The consequence, in numbers.** Switching a card's job is
    /// asked for once and lived with afterwards, so the interface has to say what
    /// it costs before it happens, and for the case people actually meet, a
    /// Bluetooth headset, the whole answer is here: the high-fidelity jobs have
    /// one sink and no source, the headset job has one of each. "Sem microfone"
    /// is not a guess about Bluetooth, it is `sources` being zero.
    ///
    /// Read from the profile's `classes`, whose shape `pw-dump` shows; see
    /// `classes_of`.
    pub sinks: u32,
    /// See [`Profile::sinks`].
    pub sources: u32,
}

/// Read one entry of `EnumProfile`, or the active `Profile`.
#[must_use]
pub(crate) fn profile_from_pod(pod: &Pod) -> Option<Profile> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    let mut profile = Profile::default();
    let mut index = None;
    for property in &object.properties {
        match property.key {
            spa::sys::SPA_PARAM_PROFILE_index => index = as_int(&property.value),
            spa::sys::SPA_PARAM_PROFILE_available => {
                profile.available = as_availability(&property.value);
            }
            spa::sys::SPA_PARAM_PROFILE_name => {
                if let Value::String(text) = &property.value {
                    profile.name = text.clone();
                }
            }
            spa::sys::SPA_PARAM_PROFILE_description => {
                if let Value::String(text) = &property.value {
                    profile.description = text.clone();
                }
            }
            spa::sys::SPA_PARAM_PROFILE_classes => {
                let (sinks, sources) = classes_of(&property.value);
                profile.sinks = sinks;
                profile.sources = sources;
            }
            _ => {}
        }
    }
    profile.index = index?;
    Some(profile)
}

/// How many outputs and inputs a profile's `classes` promise.
///
/// **The shape, as `pw-dump` reports it for an internal card** (profile
/// `output:analog-stereo+input:analog-stereo`):
///
/// ```text
/// classes = [ 2,
///             [ "Audio/Source", 1, "card.profile.devices", [ 3 ] ],
///             [ "Audio/Sink",   1, "card.profile.devices", [ 4 ] ] ]
/// ```
///
/// A struct whose first field is how many class entries follow, then one struct
/// per class: its name, how many of them, and which devices of the profile they
/// are. The leading count is not a struct, so walking only the structs skips it
/// without having to trust it, and a count that disagreed with the entries would
/// otherwise be a number this desktop repeated wrongly.
///
/// `off` carries `classes = [ 0 ]` and answers `(0, 0)`, which is the right
/// reading: a card in `off` publishes nothing.
fn classes_of(value: &Value) -> (u32, u32) {
    let Value::Struct(entries) = value else {
        return (0, 0);
    };
    let (mut sinks, mut sources) = (0, 0);
    for entry in entries {
        let Value::Struct(fields) = entry else {
            continue;
        };
        let mut fields = fields.iter();
        let Some(Value::String(class)) = fields.next() else {
            continue;
        };
        let count = match fields.next() {
            Some(Value::Int(many)) => u32::try_from(*many).unwrap_or(0),
            _ => 0,
        };
        match class.as_str() {
            "Audio/Sink" => sinks += count,
            "Audio/Source" => sources += count,
            _ => {}
        }
    }
    (sinks, sources)
}

/// The level inside a `Props` object, wherever it came from: a Route's
/// properties or a node's own.
#[must_use]
pub(crate) fn volume_from_props(props: &Object) -> Volume {
    let mut volume = Volume::default();
    for property in &props.properties {
        match property.key {
            spa::sys::SPA_PROP_channelVolumes => {
                if let Value::ValueArray(ValueArray::Float(levels)) = &property.value {
                    volume.channels = levels.clone();
                }
            }
            spa::sys::SPA_PROP_mute => {
                if let Value::Bool(muted) = property.value {
                    volume.muted = muted;
                }
            }
            spa::sys::SPA_PROP_channelMap => {
                if let Value::ValueArray(ValueArray::Id(ids)) = &property.value {
                    volume.positions = ids.iter().map(|id| id.0).collect();
                }
            }
            _ => {}
        }
    }
    volume
}

/// The level of a node's monitor ports in its `Props` param, `None` when the
/// node has none.
#[must_use]
pub(crate) fn monitor_volume_from_pod(pod: &Pod) -> Option<Volume> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(props) = value else {
        return None;
    };
    let mut volume = Volume::default();
    for property in &props.properties {
        match (property.key, &property.value) {
            (spa::sys::SPA_PROP_monitorVolumes, Value::ValueArray(ValueArray::Float(levels))) => {
                volume.channels.clone_from(levels);
            }
            (spa::sys::SPA_PROP_monitorMute, Value::Bool(muted)) => volume.muted = *muted,
            (spa::sys::SPA_PROP_channelMap, Value::ValueArray(ValueArray::Id(ids))) => {
                volume.positions = ids.iter().map(|id| id.0).collect();
            }
            _ => {}
        }
    }
    (!volume.channels.is_empty()).then_some(volume)
}

/// The bytes that set the level of a node's monitor ports.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn monitor_props_pod(volume: &Volume) -> Result<Vec<u8>, String> {
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![
            property(
                spa::sys::SPA_PROP_monitorVolumes,
                Value::ValueArray(ValueArray::Float(volume.channels.clone())),
            ),
            property(spa::sys::SPA_PROP_monitorMute, Value::Bool(volume.muted)),
        ],
    }))
}

/// Read a node's own `Props` param.
#[must_use]
pub(crate) fn volume_from_pod(pod: &Pod) -> Option<Volume> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    match value {
        Value::Object(object) => Some(volume_from_props(&object)),
        _ => None,
    }
}

/// A `Props` object carrying a level, for writing to a node or inside a route.
fn props_object(volume: &Volume) -> Value {
    Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![
            property(
                spa::sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(volume.channels.clone())),
            ),
            property(spa::sys::SPA_PROP_mute, Value::Bool(volume.muted)),
        ],
    })
}

/// The bytes that set a node's own level: streams, loopbacks, filter outputs.
///
/// # Errors
/// Only if the level cannot be serialised, which would be a bug here rather
/// than anything the server did.
pub fn props_pod(volume: &Volume) -> Result<Vec<u8>, String> {
    serialize(&props_object(volume))
}

/// The bytes that put `volume` on `route`.
///
/// The route is passed whole rather than as a level and two numbers, because
/// `index` and `device` are not ours to invent: they name the destination being
/// written, and a Route sent without them lands wherever the card currently
/// points. The direction rides along so that what we write parses back as the
/// same route: a reader stricter than its writer is a pair that will drift.
///
/// `save` is what asks WirePlumber to remember the level for the next time this
/// device appears, which is why headphones come back where they were left.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn route_pod(route: &Route, volume: &Volume) -> Result<Vec<u8>, String> {
    route_with_props(route, props_object(volume))
}

/// The bytes that set the delay `route` adds, leaving its level alone.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn route_latency_pod(route: &Route, nanos: i64) -> Result<Vec<u8>, String> {
    route_with_props(
        route,
        Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Props,
            id: spa::sys::SPA_PARAM_Props,
            properties: vec![property(
                spa::sys::SPA_PROP_latencyOffsetNsec,
                Value::Long(nanos),
            )],
        }),
    )
}

/// The bytes that set which formats `route` passes to the receiver, leaving its
/// level alone. PCM is added when missing: without it the socket plays nothing
/// but compressed streams.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn route_codecs_pod(route: &Route, codecs: &[Iec958Codec]) -> Result<Vec<u8>, String> {
    let mut ids = vec![spa::utils::Id(Iec958Codec::Pcm.spa())];
    for codec in codecs {
        let id = spa::utils::Id(codec.spa());
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    route_with_props(
        route,
        Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Props,
            id: spa::sys::SPA_PARAM_Props,
            properties: vec![property(
                spa::sys::SPA_PROP_iec958Codecs,
                Value::ValueArray(ValueArray::Id(ids)),
            )],
        }),
    )
}

fn route_with_props(route: &Route, props: Value) -> Result<Vec<u8>, String> {
    let direction = match route.direction {
        PortDirection::Input => spa::sys::SPA_DIRECTION_INPUT,
        PortDirection::Output => spa::sys::SPA_DIRECTION_OUTPUT,
    };
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
        id: spa::sys::SPA_PARAM_Route,
        properties: vec![
            property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(route.index)),
            property(spa::sys::SPA_PARAM_ROUTE_device, Value::Int(route.device)),
            property(
                spa::sys::SPA_PARAM_ROUTE_direction,
                Value::Id(spa::utils::Id(direction)),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_name,
                Value::String(route.name.clone()),
            ),
            property(spa::sys::SPA_PARAM_ROUTE_props, props),
            property(spa::sys::SPA_PARAM_ROUTE_save, Value::Bool(true)),
        ],
    }))
}

/// The bytes that send the sound out of `route` instead of wherever it is going.
///
/// **No level travels with it.** A socket the card was not using has no volume
/// of its own to send, and writing one would set the level as a side effect of
/// choosing where to listen, so the card keeps whatever it had for this socket
/// and the mixer reads the answer back out of the next `Route` param.
///
/// `save` asks WirePlumber to remember the choice, which is why headphones stay
/// chosen across a reboot.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn route_choice_pod(route: &Route, profile: i32) -> Result<Vec<u8>, String> {
    let direction = match route.direction {
        PortDirection::Input => spa::sys::SPA_DIRECTION_INPUT,
        PortDirection::Output => spa::sys::SPA_DIRECTION_OUTPUT,
    };
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
        id: spa::sys::SPA_PARAM_Route,
        properties: vec![
            property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(route.index)),
            property(
                spa::sys::SPA_PARAM_ROUTE_device,
                Value::Int(route.device_in(profile)),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_direction,
                Value::Id(spa::utils::Id(direction)),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_name,
                Value::String(route.name.clone()),
            ),
            property(spa::sys::SPA_PARAM_ROUTE_save, Value::Bool(true)),
        ],
    }))
}

/// The bytes that put a card on one of its profiles.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn profile_pod(index: i32) -> Result<Vec<u8>, String> {
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
        id: spa::sys::SPA_PARAM_Profile,
        properties: vec![
            property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(index)),
            property(spa::sys::SPA_PARAM_PROFILE_save, Value::Bool(true)),
        ],
    }))
}

/// One codec a Bluetooth card can use in its current profile.
///
/// BlueZ cards publish the list as the `PropInfo` of
/// `SPA_PROP_bluetoothAudioCodec` and the codec in use in their `Props`, which
/// is what pavucontrol's codec choice reads through `pipewire-pulse`. The list
/// holds the codecs of the profile's family only: A2DP codecs while playing in
/// high fidelity, the call codecs in the headset profile. Each A2DP codec is
/// also a profile of its own (`a2dp-sink-aac`), so [`crate::Graph::profiles_of`]
/// lists the same choices across families.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothCodec {
    /// SPA's number for it, `SPA_BLUETOOTH_AUDIO_CODEC_*`: what a write names.
    pub id: u32,
    /// The codec's own name, untranslated: "SBC", "AAC", "LDAC", "aptX HD".
    pub description: String,
}

/// The codecs a `PropInfo` param offers, or `None` when it describes another
/// property.
///
/// The labels carry `(id, name)` pairs for exactly the codecs in the type's
/// choice, so they are the whole list. Ids are `Int` there, not `Id`, as
/// `bluez5-device.c` notes.
#[must_use]
pub(crate) fn bluetooth_codecs_from_pod(pod: &Pod) -> Option<Vec<BluetoothCodec>> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    let mut ours = false;
    let mut codecs = Vec::new();
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa::sys::SPA_PROP_INFO_id, Value::Id(id)) => {
                ours = id.0 == spa::sys::SPA_PROP_bluetoothAudioCodec;
            }
            (spa::sys::SPA_PROP_INFO_labels, Value::Struct(labels)) => {
                for [id, description] in labels.as_chunks::<2>().0 {
                    if let (Value::Int(id), Value::String(description)) = (id, description)
                        && let Ok(id) = u32::try_from(*id)
                    {
                        codecs.push(BluetoothCodec {
                            id,
                            description: description.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    ours.then_some(codecs)
}

/// The codec a card's `Props` says it is using.
#[must_use]
pub(crate) fn bluetooth_codec_from_pod(pod: &Pod) -> Option<u32> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    object
        .properties
        .iter()
        .find_map(|property| match (property.key, &property.value) {
            (spa::sys::SPA_PROP_bluetoothAudioCodec, Value::Id(id)) => Some(id.0),
            _ => None,
        })
}

/// The bytes that switch a Bluetooth card to `codec` within its profile.
///
/// # Errors
/// As [`props_pod`].
pub(crate) fn bluetooth_codec_pod(codec: u32) -> Result<Vec<u8>, String> {
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![property(
            spa::sys::SPA_PROP_bluetoothAudioCodec,
            Value::Id(spa::utils::Id(codec)),
        )],
    }))
}

fn property(key: u32, value: Value) -> spa::pod::Property {
    spa::pod::Property {
        key,
        flags: spa::pod::PropertyFlags::empty(),
        value,
    }
}

fn serialize(value: &Value) -> Result<Vec<u8>, String> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), value)
        .map(|(bytes, _)| bytes.into_inner())
        .map_err(|error| format!("{error}"))
}

fn as_int(value: &Value) -> Option<i32> {
    match value {
        Value::Int(number) => Some(*number),
        _ => None,
    }
}

/// The numbers inside a `profiles` or `devices` array. Absent or of another
/// shape reads as empty, which the callers treat as "the card did not say".
fn as_ints(value: &Value) -> Vec<i32> {
    match value {
        Value::ValueArray(ValueArray::Int(numbers)) => numbers.clone(),
        // A card with one entry sends a bare Int rather than an array of one,
        // and dropping it would lose the profile-device number a write needs.
        Value::Int(number) => vec![*number],
        _ => Vec::new(),
    }
}

fn as_availability(value: &Value) -> Availability {
    match value {
        Value::Id(id) => match id.0 {
            spa::sys::SPA_PARAM_AVAILABILITY_yes => Availability::Yes,
            spa::sys::SPA_PARAM_AVAILABILITY_no => Availability::No,
            _ => Availability::Unknown,
        },
        _ => Availability::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One output socket, for the tests that do not care what else it says.
    fn socket(index: i32, device: i32, name: &str) -> Route {
        Route {
            index,
            device,
            direction: PortDirection::Output,
            name: String::from(name),
            description: String::from("Saída de linha"),
            volume: Volume::default(),
            available: Availability::Yes,
            priority: 9000,
            profiles: Vec::new(),
            devices: vec![device],
            latency_offset_ns: 0,
            codecs: None,
        }
    }

    /// What pipewire-pulse and WirePlumber store for notification sounds,
    /// read and written back in the same shape.
    #[test]
    fn stored_level_round_trips() {
        let stored =
            Volume::from_stored(r#"{"mute":true,"volumes":[0.125,0.25],"channels":["FL","FR"]}"#)
                .expect("a stored level");
        assert_eq!(stored.channels, [0.125, 0.25]);
        assert!(stored.muted);
        assert_eq!(stored.positions, Volume::stereo(0.0).positions);
        assert_eq!(Volume::from_stored(&stored.stored()), Some(stored));
        let older = Volume::from_stored(r#"{"volume":0.5}"#).expect("one volume");
        assert_eq!((older.channels, older.muted), (vec![0.5, 0.5], false));
        for broken in ["", "[]", r#"{"volumes":[]}"#, r#"{"volumes":["loud"]}"#] {
            assert_eq!(Volume::from_stored(broken), None, "{broken}");
        }
    }

    /// The reader and the writer are one pair, and they have to agree about
    /// every field or a volume write lands somewhere else on the card. Reading
    /// back what we write is the cheapest way to keep them in step; the shape
    /// is checked against the real server by the numbers in the commit that
    /// added it.
    #[test]
    fn route_write_round_trips() {
        let quieter = Volume {
            channels: vec![0.088_725, 0.088_725],
            muted: true,
            positions: Vec::new(),
        };
        let speakers = socket(3, 4, "analog-output-lineout");
        let bytes = route_pod(&speakers, &quieter).expect("a route serialises");
        let read =
            route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back");
        assert_eq!(read.index, speakers.index);
        assert_eq!(read.device, speakers.device);
        assert_eq!(read.direction, speakers.direction);
        assert_eq!(read.name, speakers.name);
        assert_eq!(read.volume, quieter);
    }

    /// No write goes past 153% or below silence, whichever way it is asked for.
    #[test]
    fn writes_stop_at_the_limit() {
        let stereo = Volume {
            channels: vec![1.0, 0.5],
            muted: false,
            positions: Vec::new(),
        };
        assert!((stereo.at_percent(400.0).percent() - 153.0).abs() < 0.01);
        assert!((stereo.at_percent(-5.0).percent()).abs() < 0.01);
        let wild = stereo.with_channels(&[9.0, -1.0, f32::NAN]);
        assert!((wild.percent() - 153.0).abs() < 0.01);
        assert_eq!(&wild.channels[1..], &[0.0, 0.0]);
    }

    /// **A profile says how many outputs and inputs it gives the card**, and this
    /// is the pod shape it says it in, built here exactly as this machine's
    /// internal card sends it, `pw-dump`'s
    /// `classes = [ 2, [ "Audio/Source", 1, … ], [ "Audio/Sink", 1, … ] ]`.
    ///
    /// The numbers are the consequence of a job: "sem microfone" is `sources == 0`, and
    /// a reader that skipped `classes` could only guess at it.
    #[test]
    fn profile_counts_outputs_and_inputs() {
        let classes = Value::Struct(vec![
            Value::Int(2),
            Value::Struct(vec![
                Value::String(String::from("Audio/Source")),
                Value::Int(1),
                Value::String(String::from("card.profile.devices")),
                Value::ValueArray(ValueArray::Int(vec![3])),
            ]),
            Value::Struct(vec![
                Value::String(String::from("Audio/Sink")),
                Value::Int(1),
                Value::String(String::from("card.profile.devices")),
                Value::ValueArray(ValueArray::Int(vec![4])),
            ]),
        ]);
        let bytes = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::sys::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(1)),
                property(
                    spa::sys::SPA_PARAM_PROFILE_name,
                    Value::String(String::from("output:analog-stereo+input:analog-stereo")),
                ),
                property(spa::sys::SPA_PARAM_PROFILE_classes, classes),
            ],
        }))
        .expect("a profile serialises");
        let read =
            profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses");
        assert_eq!((read.sinks, read.sources), (1, 1));

        // `off` sends the count and no entries, and answers `(0, 0)`.
        let bytes = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::sys::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(0)),
                property(
                    spa::sys::SPA_PARAM_PROFILE_classes,
                    Value::Struct(vec![Value::Int(0)]),
                ),
            ],
        }))
        .expect("a profile serialises");
        let read =
            profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses");
        assert_eq!((read.sinks, read.sources), (0, 0));
    }

    /// Same for a node's own level, which is the other half of the write table.
    #[test]
    fn node_write_round_trips() {
        let volume = Volume {
            channels: vec![0.5, 0.25],
            muted: false,
            positions: Vec::new(),
        };
        let bytes = props_pod(&volume).expect("props serialise");
        let read = volume_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(read, volume);
    }

    /// The numbers here are this machine's, read out of `pw-dump` while the
    /// applet showed 45%: the cube is the difference between a slider at 45%
    /// and a slider at 9%.
    #[test]
    fn the_scale_is_cubic_both_ways() {
        let volume = Volume {
            channels: vec![0.088_725, 0.088_725],
            muted: false,
            positions: Vec::new(),
        };
        assert!(
            (volume.percent() - 44.60).abs() < 0.01,
            "got {}",
            volume.percent()
        );
        let louder = volume.at_percent(80.0);
        assert!((louder.percent() - 80.0).abs() < 0.01);
        assert!((f64::from(louder.channels[0]) - 0.512).abs() < 0.001);
    }

    /// Changing the level must not flatten a balance somebody set.
    #[test]
    fn balance_survives_level_change() {
        let lopsided = Volume {
            channels: vec![0.008, 0.064],
            muted: false,
            positions: Vec::new(),
        };
        let quieter = lopsided.at_percent(20.0);
        assert!((quieter.percent() - 20.0).abs() < 0.01);
        let ratio = f64::from(quieter.channels[1]) / f64::from(quieter.channels[0]);
        assert!((ratio - 8.0).abs() < 0.01, "the ratio moved: {ratio}");
    }

    /// **The two pairings this machine actually reports**, and getting either
    /// wrong is a write that lands on another socket.
    ///
    /// The graphics card pairs `profiles [1,4,5]` with `devices [4,5,6]`, one
    /// device per profile. The internal card pairs `profiles [2,1]` with the
    /// single `devices [4]`, because both of its profiles reach that socket
    /// through the same profile-device. Read out of `pw-dump`, not derived.
    #[test]
    fn socket_profile_device_found_both_ways() {
        let hdmi = Route {
            profiles: vec![1, 4, 5],
            devices: vec![4, 5, 6],
            ..socket(0, 4, "hdmi-output-1")
        };
        assert_eq!(hdmi.device_in(1), 4);
        assert_eq!(hdmi.device_in(4), 5);
        assert_eq!(hdmi.device_in(5), 6);

        let lineout = Route {
            profiles: vec![2, 1],
            devices: vec![4],
            ..socket(3, 4, "analog-output-lineout")
        };
        assert_eq!(lineout.device_in(1), 4, "one device serves both profiles");
        assert_eq!(lineout.device_in(2), 4);

        // A profile the card never listed for this socket: the first device is
        // the only sound guess, and it is better than refusing to act.
        assert_eq!(lineout.device_in(99), 4);
    }

    /// Choosing a socket is a different write from setting its level, and it
    /// carries no level at all: a card that was not using this socket has none
    /// to send, and inventing one would change the volume as a side effect of
    /// choosing where to listen.
    #[test]
    fn choosing_a_socket_carries_no_level() {
        let headphones = Route {
            profiles: vec![2, 1],
            devices: vec![4],
            ..socket(4, 4, "analog-output-headphones")
        };
        let bytes = route_choice_pod(&headphones, 1).expect("a choice serialises");
        let read =
            route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back");
        assert_eq!(read.index, 4);
        assert_eq!(read.device, 4);
        assert_eq!(read.name, "analog-output-headphones");
        assert_eq!(
            read.volume,
            Volume::default(),
            "no level travelled with the choice"
        );
    }

    /// **A socket the card is only offering has no `device`, and requiring one
    /// dropped every single offer.** `EnumRoute` sends `devices`; the active
    /// `Route` sends both. This is the whole reason HDMI was invisible.
    #[test]
    fn offered_socket_parses_without_device() {
        let offered = Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
            id: spa::sys::SPA_PARAM_EnumRoute,
            properties: vec![
                property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(0)),
                property(
                    spa::sys::SPA_PARAM_ROUTE_direction,
                    Value::Id(spa::utils::Id(spa::sys::SPA_DIRECTION_OUTPUT)),
                ),
                property(
                    spa::sys::SPA_PARAM_ROUTE_name,
                    Value::String(String::from("hdmi-output-1")),
                ),
                property(
                    spa::sys::SPA_PARAM_ROUTE_description,
                    Value::String(String::from("HDMI / DisplayPort 2")),
                ),
                property(spa::sys::SPA_PARAM_ROUTE_priority, Value::Int(5800)),
                property(
                    spa::sys::SPA_PARAM_ROUTE_available,
                    Value::Id(spa::utils::Id(spa::sys::SPA_PARAM_AVAILABILITY_no)),
                ),
                property(
                    spa::sys::SPA_PARAM_ROUTE_profiles,
                    Value::ValueArray(ValueArray::Int(vec![1, 4, 5])),
                ),
                property(
                    spa::sys::SPA_PARAM_ROUTE_devices,
                    Value::ValueArray(ValueArray::Int(vec![4, 5, 6])),
                ),
            ],
        });
        let bytes = serialize(&offered).expect("serialises");
        let read = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod"))
            .expect("an offered socket is still a route");
        assert_eq!(read.description, "HDMI / DisplayPort 2");
        assert_eq!(read.device, 4, "the first of the listed profile-devices");
        assert_eq!(read.available, Availability::No);
        assert_eq!(read.priority, 5800);
        assert_eq!(read.profiles, vec![1, 4, 5]);
    }

    /// **`unknown` is the common answer and it means "offer it".** Every USB
    /// card on this machine says it about all four of its sockets; reading it as
    /// absent would hide working hardware, which is the defect this whole item
    /// exists to fix.
    #[test]
    fn unknown_availability_is_offered() {
        assert!(Availability::Unknown.worth_offering());
        assert!(Availability::Yes.worth_offering());
        assert!(
            !Availability::No.worth_offering(),
            "an empty jack is not a place the sound can come out of"
        );
    }

    /// A profile write carries its number and nothing else; reading it back is
    /// how the pair stays in step.
    #[test]
    fn profile_write_round_trips() {
        let bytes = profile_pod(7).expect("a profile serialises");
        let read = profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(read.index, 7);
    }

    /// From silence there is no ratio to keep, and dividing by it would put
    /// every channel back at zero however far the slider was dragged.
    #[test]
    fn coming_up_from_silence_sets_every_channel() {
        let silent = Volume {
            channels: vec![0.0, 0.0],
            muted: false,
            positions: Vec::new(),
        };
        let audible = silent.at_percent(50.0);
        assert!((audible.percent() - 50.0).abs() < 0.01);
        assert_eq!(audible.channels.len(), 2);
    }

    /// An active HDMI route as `alsa-acp-device.c` builds it: the codec list
    /// sits in the route's props, and only on sockets that can pass formats.
    #[test]
    fn hdmi_route_lists_its_formats() {
        let hdmi = |codecs: Option<Vec<u32>>| {
            let mut props = vec![
                property(spa::sys::SPA_PROP_mute, Value::Bool(false)),
                property(
                    spa::sys::SPA_PROP_channelVolumes,
                    Value::ValueArray(ValueArray::Float(vec![1.0, 1.0])),
                ),
            ];
            if let Some(codecs) = codecs {
                props.push(property(
                    spa::sys::SPA_PROP_iec958Codecs,
                    Value::ValueArray(ValueArray::Id(
                        codecs.into_iter().map(spa::utils::Id).collect(),
                    )),
                ));
            }
            let route = Value::Object(Object {
                type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
                id: spa::sys::SPA_PARAM_Route,
                properties: vec![
                    property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(2)),
                    property(spa::sys::SPA_PARAM_ROUTE_device, Value::Int(5)),
                    property(
                        spa::sys::SPA_PARAM_ROUTE_direction,
                        Value::Id(spa::utils::Id(spa::sys::SPA_DIRECTION_OUTPUT)),
                    ),
                    property(
                        spa::sys::SPA_PARAM_ROUTE_props,
                        Value::Object(Object {
                            type_: spa::sys::SPA_TYPE_OBJECT_Props,
                            id: spa::sys::SPA_PARAM_Route,
                            properties: props,
                        }),
                    ),
                ],
            });
            let bytes = serialize(&route).expect("serialises");
            route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses")
        };
        // 99 is a codec this crate does not know; it is not offered.
        assert_eq!(
            hdmi(Some(vec![1, 3, 8, 99])).codecs,
            Some(vec![Iec958Codec::Pcm, Iec958Codec::Ac3, Iec958Codec::DtsHd])
        );
        assert_eq!(hdmi(None).codecs, None, "an analogue socket has no formats");
    }

    /// The write carries the formats and no level, and PCM stays on whatever
    /// the caller asked for.
    #[test]
    fn formats_write_keeps_pcm() {
        let hdmi = socket(2, 5, "hdmi-output-1");
        let bytes = route_codecs_pod(
            &hdmi,
            &[Iec958Codec::Ac3, Iec958Codec::Dts, Iec958Codec::Ac3],
        )
        .expect("serialises");
        let read = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!((read.index, read.device), (2, 5));
        assert_eq!(
            read.codecs,
            Some(vec![Iec958Codec::Pcm, Iec958Codec::Ac3, Iec958Codec::Dts])
        );
        assert_eq!(read.volume, Volume::default(), "no level travelled with it");
    }

    /// A headset in A2DP offering SBC, AAC and LDAC, built the way
    /// `build_prop_info_codec` in `bluez5-device.c` builds it: an enum choice
    /// of `Int` whose first entry repeats as the default, and labels pairing
    /// each id with its name.
    fn codec_info(property_id: u32) -> Vec<u8> {
        use spa::utils::{Choice, ChoiceEnum, ChoiceFlags};
        let ids = [
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_SBC,
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC,
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC,
        ]
        .map(|id| i32::try_from(id).expect("small"));
        let mut labels = Vec::new();
        for (id, name) in ids.iter().zip(["SBC", "AAC", "LDAC"]) {
            labels.push(Value::Int(*id));
            labels.push(Value::String(String::from(name)));
        }
        serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_PropInfo,
            id: spa::sys::SPA_PARAM_PropInfo,
            properties: vec![
                property(
                    spa::sys::SPA_PROP_INFO_id,
                    Value::Id(spa::utils::Id(property_id)),
                ),
                property(
                    spa::sys::SPA_PROP_INFO_description,
                    Value::String(String::from("Air codec")),
                ),
                property(
                    spa::sys::SPA_PROP_INFO_type,
                    Value::Choice(spa::pod::ChoiceValue::Int(Choice(
                        ChoiceFlags::empty(),
                        ChoiceEnum::Enum {
                            default: ids[0],
                            alternatives: ids.to_vec(),
                        },
                    ))),
                ),
                property(spa::sys::SPA_PROP_INFO_labels, Value::Struct(labels)),
            ],
        }))
        .expect("serialises")
    }

    #[test]
    fn bluetooth_codecs_read_from_prop_info() {
        let bytes = codec_info(spa::sys::SPA_PROP_bluetoothAudioCodec);
        let codecs = bluetooth_codecs_from_pod(Pod::from_bytes(&bytes).expect("valid pod"))
            .expect("the codec property");
        let names: Vec<(u32, &str)> = codecs
            .iter()
            .map(|codec| (codec.id, codec.description.as_str()))
            .collect();
        assert_eq!(names, vec![(1, "SBC"), (4, "AAC"), (8, "LDAC")]);

        // The card's other PropInfo, the offload switch, is not a codec list.
        let bytes = codec_info(spa::sys::SPA_PROP_bluetoothOffloadActive);
        assert_eq!(
            bluetooth_codecs_from_pod(Pod::from_bytes(&bytes).expect("valid pod")),
            None
        );
    }

    /// The card's `Props` as `build_props` sends them, and the write that
    /// switches codec read back through the same reader.
    #[test]
    fn bluetooth_codec_round_trips() {
        let props = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Props,
            id: spa::sys::SPA_PARAM_Props,
            properties: vec![
                property(
                    spa::sys::SPA_PROP_bluetoothAudioCodec,
                    Value::Id(spa::utils::Id(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC)),
                ),
                property(
                    spa::sys::SPA_PROP_bluetoothOffloadActive,
                    Value::Bool(false),
                ),
                property(
                    spa::sys::SPA_PROP_params,
                    Value::Struct(vec![
                        Value::String(String::from("bluez5.autoswitch-routes")),
                        Value::Bool(true),
                    ]),
                ),
            ],
        }))
        .expect("serialises");
        assert_eq!(
            bluetooth_codec_from_pod(Pod::from_bytes(&props).expect("valid pod")),
            Some(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC)
        );

        let write =
            bluetooth_codec_pod(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC).expect("serialises");
        assert_eq!(
            bluetooth_codec_from_pod(Pod::from_bytes(&write).expect("valid pod")),
            Some(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC)
        );
    }
}
