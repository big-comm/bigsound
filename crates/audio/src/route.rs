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
use crate::pod::{as_availability, as_int, as_ints, property, serialize};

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
    /// There is nothing plugged in. **Do not offer it**: a row reading "Headphones ·
    /// Available" over an empty jack is the desktop inventing hardware.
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
    /// What to call it in front of a person: "Line Out", "Headphones".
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
    /// The linear level at which the card's own gain neither cuts nor boosts:
    /// above it an input is being amplified. 1.0 when the card does not say.
    pub base_volume: f32,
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
    let mut props = None;
    let mut available = Availability::Unknown;
    let mut priority = 0;
    let mut profiles = Vec::new();
    let mut devices = Vec::new();
    for property in &object.properties {
        let value = &property.value;
        match (property.key, value) {
            (spa::sys::SPA_PARAM_ROUTE_index, _) => index = as_int(value),
            (spa::sys::SPA_PARAM_ROUTE_device, _) => device = as_int(value),
            (spa::sys::SPA_PARAM_ROUTE_priority, _) => priority = as_int(value).unwrap_or(0),
            (spa::sys::SPA_PARAM_ROUTE_available, _) => available = as_availability(value),
            (spa::sys::SPA_PARAM_ROUTE_profiles, _) => profiles = as_ints(value),
            (spa::sys::SPA_PARAM_ROUTE_devices, _) => devices = as_ints(value),
            (spa::sys::SPA_PARAM_ROUTE_direction, _) => direction = as_direction(value),
            (spa::sys::SPA_PARAM_ROUTE_name, Value::String(text)) => name = text.clone(),
            (spa::sys::SPA_PARAM_ROUTE_description, Value::String(text)) => {
                description = text.clone();
            }
            (spa::sys::SPA_PARAM_ROUTE_props, Value::Object(found)) => props = Some(found),
            _ => {}
        }
    }
    let mut route = Route {
        index: index?,
        device: device.or_else(|| devices.first().copied())?,
        direction: direction?,
        name,
        description,
        volume: Volume::default(),
        available,
        priority,
        profiles,
        devices,
        base_volume: 1.0,
        latency_offset_ns: 0,
        codecs: None,
    };
    if let Some(props) = props {
        read_route_props(&mut route, props);
    }
    Some(route)
}

/// What a route's `props` say: its level and base level, the delay it adds,
/// and the formats it passes through when it is a socket that can.
fn read_route_props(route: &mut Route, props: &Object) {
    route.volume = volume_from_props(props);
    for inner in &props.properties {
        match (inner.key, &inner.value) {
            (spa::sys::SPA_PROP_volumeBase, Value::Float(base)) => route.base_volume = *base,
            (spa::sys::SPA_PROP_latencyOffsetNsec, Value::Long(nanos)) => {
                route.latency_offset_ns = *nanos;
            }
            (spa::sys::SPA_PROP_iec958Codecs, Value::ValueArray(ValueArray::Id(ids))) => {
                route.codecs = Some(
                    ids.iter()
                        .filter_map(|id| Iec958Codec::from_spa(id.0))
                        .collect(),
                );
            }
            _ => {}
        }
    }
}

fn as_direction(value: &Value) -> Option<PortDirection> {
    match value {
        Value::Id(id) => match id.0 {
            spa::sys::SPA_DIRECTION_INPUT => Some(PortDirection::Input),
            spa::sys::SPA_DIRECTION_OUTPUT => Some(PortDirection::Output),
            _ => None,
        },
        _ => None,
    }
}

/// Channel levels as another program wrote them, or none at all when one of
/// them is not a gain: NaN, infinite or below silence. Taken as a level, such
/// a value draws a slider nowhere and goes back to the server with the next
/// write.
fn checked_levels(levels: &[f32]) -> Vec<f32> {
    if levels
        .iter()
        .all(|level| level.is_finite() && *level >= 0.0)
    {
        levels.to_vec()
    } else {
        log::debug!("audio: ignored channel levels that are not gains: {levels:?}");
        Vec::new()
    }
}

/// The level inside a `Props` object, wherever it came from: a Route's
/// properties or a node's own. No channels when the levels sent are not gains
/// (see [`checked_levels`]).
#[must_use]
pub(crate) fn volume_from_props(props: &Object) -> Volume {
    let mut volume = Volume::default();
    for property in &props.properties {
        match property.key {
            spa::sys::SPA_PROP_channelVolumes => {
                if let Value::ValueArray(ValueArray::Float(levels)) = &property.value {
                    volume.channels = checked_levels(levels);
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
/// node has none or its levels are not gains.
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
                volume.channels = checked_levels(levels);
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

/// The level in a node's own `Props` param, `None` when it carries no
/// `channelVolumes` or its levels are not gains: a node that keeps no level
/// sends one without them, which is no level of zero.
#[must_use]
pub(crate) fn volume_from_pod(pod: &Pod) -> Option<Volume> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    Some(volume_from_props(&object)).filter(|volume| !volume.channels.is_empty())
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
/// Only if the level cannot be serialized, which would be a bug here rather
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

#[cfg(test)]
mod tests;
