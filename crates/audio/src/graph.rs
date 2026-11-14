// SPDX-License-Identifier: GPL-3.0-or-later
//! The graph as this desktop needs to read it: nodes, ports, links, and the two
//! adjacency lists that make "where does this sound go?" a walk rather than a
//! search.
//!
//! **Ports, not only nodes.** The settings page that draws sound paths keeps
//! links as node→node, and that is enough to say "Firefox reaches the
//! headphones". It is not enough for the question this module exists for:
//! capturing the output of a sink is captured **on a monitor port**, and a graph
//! without ports answers "something is recording" where the right answer is
//! "the speakers are being recorded, nobody is listening to your microphone".
//!
//! Everything here is pure: it is fed by the PipeWire thread and read by the
//! model, and it can be built by hand in a test. No PipeWire type crosses this
//! boundary: the runtime translates, so the walking rules can be exercised
//! without a sound server.

use std::collections::HashMap;

use crate::bluetooth_codec::BluetoothCodec;
use crate::profile::Profile;
use crate::route::{Route, Volume};

/// PipeWire's own id for a live object. **Runtime only**: ids are reused after
/// an object goes away, so nothing may be persisted under one.
pub type GlobalId = u32;

/// What a node is, as far as the desktop's questions go.
///
/// Derived from `media.class`, which is the only classification PipeWire
/// guarantees; everything finer (microphone versus monitor, application versus
/// filter) is a property of the path and lives in the classifier, not here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NodeKind {
    /// `Audio/Sink`: somewhere sound leaves the machine.
    Sink,
    /// `Audio/Source`: somewhere sound enters it.
    Source,
    /// `Stream/Output/Audio`: a program playing.
    PlaybackStream,
    /// `Stream/Input/Audio`: a program recording.
    CaptureStream,
    /// A node with no `media.class` of its own, or one this desktop does not
    /// model. Filter chains land here, and they are on the path rather than at
    /// the end of it: dropping them is how a graph reads "Firefox → speakers"
    /// on a machine where an equaliser sits in between.
    #[default]
    Other,
}

impl NodeKind {
    /// The kind `media.class` names, if any.
    #[must_use]
    pub fn of(media_class: Option<&str>) -> Self {
        match media_class {
            Some("Audio/Sink") => Self::Sink,
            Some("Audio/Source") | Some("Audio/Source/Virtual") => Self::Source,
            Some("Stream/Output/Audio") => Self::PlaybackStream,
            Some("Stream/Input/Audio") => Self::CaptureStream,
            _ => Self::Other,
        }
    }

    /// Whether this is where sound enters or leaves the machine, as opposed to
    /// something on the way.
    #[must_use]
    pub const fn is_device(self) -> bool {
        matches!(self, Self::Sink | Self::Source)
    }
}

/// One node, with the properties every later question is answered from.
///
/// The set is the one the implementation spec lists as the minimum, and each
/// field earns itself somewhere: `serial` is the only identity that survives an
/// id being reused, `app_*` is how two streams of one browser become one row,
/// `capture_sink` and `virtual_node` keep a monitor from being called a
/// microphone, and `target` is what "this program plays there" is written in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    /// Registry id, good only for this connection.
    pub id: GlobalId,
    /// `object.serial`: monotonic for the life of the server, so two objects
    /// that reused an id are still told apart.
    pub serial: Option<u64>,
    /// What `media.class` says this is.
    pub kind: NodeKind,
    /// What it is doing right now. Arrives after the properties do (the server
    /// sends the two in separate events), so a node is `Unknown` for its first
    /// moment.
    pub state: NodeState,
    /// `media.class` as the server spelled it, for the places that show
    /// identifiers rather than meaning: a bug report needs
    /// `Stream/Output/Audio`, and [`NodeKind::Other`] covers several classes
    /// that are worth telling apart when somebody is diagnosing.
    pub media_class: Option<String>,
    /// `node.name`: stable, machine-facing, and what `target.object` names.
    pub name: String,
    /// What to show a person: `node.description`, then the application's name,
    /// then whatever is left. Never empty for a node worth drawing.
    pub label: String,
    /// `node.nick`: a short name the driver gave this node, when it gave one.
    ///
    /// **The one place a screen's own name arrives.** The HDA driver writes the monitor's
    /// name from its ELD into the PCM's name, WirePlumber copies that into the nick, and
    /// nothing else in the graph carries it: `node.description` is
    /// "TU116 High Definition Audio Controller Estéreo digital (HDMI)" and the label is
    /// that. Useless on anything else (the motherboard's nick is "ALC897 Analog"), so a
    /// reader has to know it is looking at a display adapter before trusting it.
    pub nick: Option<String>,
    /// `media.role`: Music, Notification, Communication…
    pub media_role: Option<String>,
    /// `media.name`: what is playing, as the program describes it.
    pub media_name: Option<String>,
    /// `application.id`, when the program declares one.
    pub app_id: Option<String>,
    /// `application.name`.
    pub app_name: Option<String>,
    /// `application.icon_name`: the icon the program says it has, which is the
    /// only candidate that works for a program whose binary is not its icon.
    ///
    /// Chrome is the case that named it: it is `google-chrome` on disk, its
    /// binary is `chrome`, and it declares no `application.id`, so a lookup
    /// through the id and the binary found nothing and fell back to the generic
    /// executable glyph, while the sound settings window, which reads this
    /// property, showed the real logo two windows away.
    pub app_icon: Option<String>,
    /// `application.process.binary`: the last resort for grouping streams whose
    /// program declares neither an id nor a name.
    pub app_binary: Option<String>,
    /// `application.process.id`.
    pub process_id: Option<u32>,
    /// Whether this node has told us about itself yet.
    ///
    /// **The registry announces a node long before it says what it is**: the
    /// global carries eleven properties and the rest (`node.link-group`,
    /// `application.*`, `card.profile.device`) arrives in an info event a
    /// roundtrip later. Anything that decides something about a person from
    /// those properties has to wait, or it decides from their absence: a first
    /// reading would call filter chains recorders and one of them a microphone,
    /// which is the microphone indicator flashing on at login for no reason.
    pub described: bool,
    /// `node.link-group`: the several nodes a filter publishes are one thing,
    /// and this is the string that says so. **The walk cannot cross a filter
    /// without it**: an echo canceller reads the microphone on one node and
    /// publishes a source on another, and the graph holds no link between the
    /// two: the pair shares a link group such as `echo-cancel-1967-21` and
    /// nothing else joins them.
    pub link_group: Option<String>,
    /// `client.id`: which connected program created this node. **Absent means
    /// the graph is wired this way**: a filter published by a module rather
    /// than something a program asked for, and that is the difference between
    /// "somebody is recording you" and "noise reduction is installed".
    pub client_id: Option<GlobalId>,
    /// The `Device` global this node belongs to, which is where volume of real
    /// hardware is written (as a Route) rather than on the node.
    pub device_id: Option<GlobalId>,
    /// `card.profile.device`: which device of the card's profile this node is.
    /// A `Route` names the same number, and the pair is the whole matching rule
    /// between a sink and the volume that belongs to it.
    pub card_profile_device: Option<i32>,
    /// `target.object`: where this stream was told to play. Read as written:
    /// a name or a serial, both spellings occur in the wild.
    pub target: Option<String>,
    /// `stream.capture.sink=true`: this stream asked for a sink's own output.
    pub capture_sink: bool,
    /// `node.virtual=true`: a node with no hardware behind it: a loopback, a
    /// filter's endpoint. Shown apart from real devices.
    pub virtual_node: bool,
}

impl Node {
    /// Whether this node belongs to BigSound itself: a meter or the test tone.
    ///
    /// The only nodes the stream lists may hide, and they hide them by
    /// identity rather than by guessing from a name: a generic
    /// "looks like a monitor" rule would hide somebody else's recorder too.
    ///
    /// **The name is the fallback for a node whose properties have not arrived**,
    /// and it has to be a name we actually publish: the `meter` module names every
    /// tap `bigsound.meter`, and the tone is [`crate::TEST_TONE_NODE`].
    #[must_use]
    pub fn is_ours(&self, our_app_id: &str) -> bool {
        self.app_id.as_deref() == Some(our_app_id)
            || self.name == "bigsound.meter"
            || self.name == crate::TEST_TONE_NODE
    }
}

/// What a node is doing, which is not the same as what it is connected to.
///
/// A sink with a stream attached that is not playing anything is **in use** but not
/// **playing**, and those are different sentences on a card. This is also how a
/// program that has gone quiet keeps its row instead of vanishing under the
/// pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NodeState {
    /// Sound is moving through it right now.
    Running,
    /// Connected and awake, with nothing going through.
    Idle,
    /// Asleep. A device that suspended is not a device that failed.
    Suspended,
    /// Being created, in error, or a state this desktop does not model.
    #[default]
    Unknown,
}

/// Which way a port faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortDirection {
    /// Sound leaves the node here.
    Output,
    /// Sound enters the node here.
    Input,
}

/// One port. The monitor flag is the reason this type exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    /// Registry id, good only for this connection.
    pub id: GlobalId,
    /// The node this port belongs to.
    pub node_id: GlobalId,
    /// `port.direction`.
    pub direction: PortDirection,
    /// `port.monitor=true`: this output port carries what the node is playing,
    /// for anything that wants to listen in. A link from here is a recording of
    /// the speakers, never of a microphone.
    pub monitor: bool,
    /// `audio.channel`: FL, FR, MONO…
    pub channel: Option<String>,
}

/// A card, for the questions its nodes cannot answer about themselves.
///
/// PulseAudio folded the card's properties into every sink; PipeWire keeps them
/// where they belong, so a sink that wants to know whether it is built into the
/// laptop has to ask the device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// Registry id, good only for this connection.
    pub id: GlobalId,
    /// `device.description`: "Áudio interno".
    pub description: String,
    /// `device.form-factor`: `internal`, `headset`, `speaker`… **Spelled with
    /// a hyphen**, unlike PulseAudio's `device.form_factor`; reading the other
    /// one gives `None` on every machine and no error anywhere.
    pub form_factor: Option<String>,
    /// `device.bus`: `bluetooth`, `usb`, `pci`…
    pub bus: Option<String>,
    /// `alsa.mixer_name`: the codec chip of an HDA card, "Realtek ALC897". A USB
    /// card says "USB Mixer" here, which names nothing.
    pub mixer_name: Option<String>,
}

/// One link, kept with its ports so a monitor path can be told from a normal one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    /// Registry id, good only for this connection.
    pub id: GlobalId,
    /// Where the sound comes from.
    pub output_node: GlobalId,
    /// The port it leaves by: a monitor port here means a recording of an
    /// output rather than of an input.
    pub output_port: GlobalId,
    /// Where it arrives.
    pub input_node: GlobalId,
    /// The port it arrives at.
    pub input_port: GlobalId,
}

/// One place the sound can come out of.
///
/// **A socket, not a sink.** A card publishes a node per profile-device, and a
/// profile-device can have several sockets behind it: the internal card here has
/// one sink and two jacks. Anything that draws a row per sink therefore draws
/// one row where a person can see two holes in the back of their machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// The card this socket belongs to.
    pub card: GlobalId,
    /// The route's own index, which is what a write has to name.
    pub route: i32,
    /// What to call it: "Fones de ouvido", "HDMI / DisplayPort 2".
    pub description: String,
    /// The card's own ranking, kept so the caller can explain an order it did
    /// not choose.
    pub priority: i32,
    /// The sink carrying it **right now**. `None` for a socket that is merely
    /// reachable, which is the case this type exists for.
    pub node: Option<GlobalId>,
    /// What has to happen to the card first, when reaching this socket means
    /// changing its whole job. `None` when it is one write away.
    pub needs: Option<ProfileSwitch>,
}

/// The profile a socket needs, and the price of selecting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSwitch {
    /// The card's number for it.
    pub index: i32,
    /// What to call it: "Saída Digital Stereo (HDMI 2)".
    pub description: String,
    /// The sockets that stop working if this is selected.
    ///
    /// A card that can do HDMI or analogue but not both
    /// is a choice with a consequence, and the person has to read the consequence
    /// before the sound leaves their speakers rather than after. Empty means
    /// nothing is lost and there is nothing to explain.
    pub loses: Vec<String>,
}

/// The whole graph, as one live reading.
#[derive(Debug, Default, Clone)]
pub struct Graph {
    nodes: HashMap<GlobalId, Node>,
    ports: HashMap<GlobalId, Port>,
    links: HashMap<GlobalId, Link>,
    /// Routes by (device global, the route's own `device` number). Keying by
    /// both is what makes a re-sent route overwrite the one it replaces: the
    /// server re-announces routes one at a time with no start or end, so a list
    /// would need boundaries that do not exist in the protocol.
    routes: HashMap<(GlobalId, i32), Route>,
    /// Every socket each card **offers**, by (device global, the route's own
    /// index). Keyed by the route index rather than by the profile-device,
    /// because two sockets of one card share a profile-device (the line out and
    /// the headphone jack here are both device 4), and keying by that would let
    /// one overwrite the other, which is exactly the socket this item is meant
    /// to reveal.
    offered: HashMap<(GlobalId, i32), Route>,
    /// Every whole job each card can be doing, by (device global, profile
    /// index). **A map and not a list per card, for the same reason the routes
    /// are**: `EnumProfile` arrives one entry per event with no start and no end,
    /// so there is no moment at which a list could be published whole. Gathering
    /// them and waiting for an end that the protocol does not have left the list
    /// empty and every socket behind a profile change invisible, and
    /// it is how the USB card's own headphone output stayed hidden.
    profiles: HashMap<(GlobalId, i32), Profile>,
    /// Which job each card is doing. `None` until it has said, a roundtrip after
    /// the registry announced it.
    active_profiles: HashMap<GlobalId, i32>,
    /// The cards, by registry id.
    devices: HashMap<GlobalId, Device>,
    /// The codecs each Bluetooth card offers in its current profile, and the
    /// one it is using. Beside the cards rather than in them, because a card is
    /// replaced whole whenever it re-describes itself.
    bluetooth_codecs: HashMap<GlobalId, Vec<BluetoothCodec>>,
    bluetooth_codec: HashMap<GlobalId, u32>,
    /// A node's own level, for the nodes that keep one: streams, loopbacks,
    /// filter outputs. Hardware keeps its level on the route instead.
    volumes: HashMap<GlobalId, Volume>,
    /// What a recording of an output hears: the level of its monitor ports,
    /// which a node keeps apart from its own level.
    monitor_volumes: HashMap<GlobalId, Volume>,
    /// What the session manager currently calls the default output and input.
    /// Names, because that is what the metadata carries and what a write has to
    /// send back.
    default_sink: Option<String>,
    default_source: Option<String>,
    /// Where a stream has been **told** to play, when somebody told it through
    /// the metadata rather than in the node's own properties.
    ///
    /// **A node's `target.object` property and the metadata of the same name are
    /// two different facts, and the second is the one that decides.** A client
    /// sets the property once when it opens the stream; everything that moves a
    /// stream afterwards (this crate, `wpctl`, the session manager's own
    /// restore) writes metadata against the node's id, and the property never
    /// changes. After "Seguir a saída principal" the metadata reads `-1` while
    /// the node still names the old sink, so a card reading the property alone
    /// would mark the device the person had just moved the sound off.
    ///
    /// Kept beside the nodes rather than in them because a node is replaced
    /// whole every time the server re-describes it, which would drop the
    /// override a moment after it arrived.
    targets: HashMap<GlobalId, String>,
    /// WirePlumber's settings as `sm-settings` holds them: every key
    /// with its JSON value, defaults included.
    settings: HashMap<String, String>,
    /// The `route-settings` metadata, where the session manager keeps the
    /// level it gives every new notification sound; `None` when it keeps none.
    route_settings: Option<GlobalId>,
    /// That level, once it has been stored.
    system_sounds: Option<Volume>,
}

/// How far a walk may go before the graph is assumed to be lying.
///
/// A real chain is two or three hops. Ten is room for an unusual one and a stop
/// for a graph with a loop in it, which a misconfigured filter can build.
const DEEPEST: usize = 10;

impl Graph {
    /// Add or replace a node.
    pub fn upsert_node(&mut self, node: Node) {
        self.nodes.insert(node.id, node);
    }

    /// Record what a node is doing. Kept apart from the properties because the
    /// server reports the two separately, and an update of one must not blank
    /// the other.
    pub fn set_state(&mut self, node: GlobalId, state: NodeState) {
        if let Some(node) = self.nodes.get_mut(&node) {
            node.state = state;
        }
    }

    /// Add or replace a port.
    pub fn upsert_port(&mut self, port: Port) {
        self.ports.insert(port.id, port);
    }

    /// Add or replace a link.
    pub fn upsert_link(&mut self, link: Link) {
        self.links.insert(link.id, link);
    }

    /// Add or replace a card.
    pub fn upsert_device(&mut self, device: Device) {
        self.devices.insert(device.id, device);
    }

    /// The card a node belongs to, if it belongs to one.
    #[must_use]
    pub fn device_of(&self, node: GlobalId) -> Option<&Device> {
        self.devices.get(&self.nodes.get(&node)?.device_id?)
    }

    /// Record one route of one device.
    pub fn upsert_route(&mut self, device: GlobalId, route: Route) {
        self.routes.insert((device, route.device), route);
    }

    /// Record one socket a card is offering, whether or not it is using it.
    pub fn upsert_offered_route(&mut self, device: GlobalId, route: Route) {
        self.offered.insert((device, route.index), route);
    }

    /// Record one whole job a card can be doing.
    pub fn upsert_profile(&mut self, device: GlobalId, profile: Profile) {
        self.profiles.insert((device, profile.index), profile);
    }

    /// Record which of a card's jobs is selected.
    pub fn set_active_profile(&mut self, device: GlobalId, index: i32) {
        self.active_profiles.insert(device, index);
    }

    /// One card by id, if it is still there.
    #[must_use]
    pub fn card(&self, id: GlobalId) -> Option<&Device> {
        self.devices.get(&id)
    }

    /// Every card, in no particular order.
    pub fn cards(&self) -> impl Iterator<Item = &Device> {
        self.devices.values()
    }

    /// Record the codecs a Bluetooth card offers in its current profile.
    pub fn set_bluetooth_codecs(&mut self, card: GlobalId, codecs: Vec<BluetoothCodec>) {
        self.bluetooth_codecs.insert(card, codecs);
    }

    /// Record the codec a Bluetooth card is using.
    pub fn set_bluetooth_codec(&mut self, card: GlobalId, codec: u32) {
        self.bluetooth_codec.insert(card, codec);
    }

    /// The codecs a Bluetooth card can switch between without changing
    /// profile, in the card's order. Empty for any other card.
    #[must_use]
    pub fn bluetooth_codecs(&self, card: GlobalId) -> &[BluetoothCodec] {
        self.bluetooth_codecs.get(&card).map_or(&[], Vec::as_slice)
    }

    /// The codec a Bluetooth card is using, by [`BluetoothCodec::id`].
    #[must_use]
    pub fn bluetooth_codec(&self, card: GlobalId) -> Option<u32> {
        self.bluetooth_codec.get(&card).copied()
    }

    /// Which job a card is doing, once it has said.
    #[must_use]
    pub fn active_profile(&self, card: GlobalId) -> Option<i32> {
        self.active_profiles.get(&card).copied()
    }

    /// The card's `off` profile and its selected one, when the card has no
    /// working node of `kind` for its profile-device `device`: selecting the two
    /// in turn has the card publish that node again.
    ///
    /// A card whose device was busy as its node was made (another account's
    /// PipeWire, on the login screen, still held it) publishes no node, or one
    /// with no format and no ports, and stays that way after the device is free;
    /// WirePlumber will not make it the default. A configured node has ports.
    #[must_use]
    pub fn card_to_reopen(
        &self,
        card: GlobalId,
        device: i32,
        kind: NodeKind,
    ) -> Option<(i32, i32)> {
        let working = self.nodes.values().any(|node| {
            node.device_id == Some(card)
                && node.card_profile_device == Some(device)
                && node.kind == kind
                && self.ports_of(node.id).next().is_some()
        });
        if working {
            return None;
        }
        let off = self
            .profiles_of(card)
            .find(|profile| profile.name == "off")?
            .index;
        let selected = self
            .active_profile(card)
            .filter(|selected| *selected != off)?;
        Some((off, selected))
    }

    /// Every job a card can be doing, in no particular order.
    pub fn profiles_of(&self, card: GlobalId) -> impl Iterator<Item = &Profile> {
        self.profiles
            .iter()
            .filter(move |((device, _), _)| *device == card)
            .map(|(_, profile)| profile)
    }

    /// One socket a card offers, by the route index that names it.
    #[must_use]
    pub(crate) fn offered_route(&self, card: GlobalId, route: i32) -> Option<&Route> {
        self.offered.get(&(card, route))
    }

    /// Every socket a card offers, in no particular order.
    ///
    /// For the question a single socket cannot answer: how many of a display adapter's
    /// sockets have a screen in them. The card declares one of these per socket whatever
    /// mode it is in, with its own availability, which is the only place that answer
    /// exists: an inactive socket publishes no node to ask.
    pub fn offered_routes(&self, card: GlobalId) -> impl Iterator<Item = &Route> {
        self.offered
            .iter()
            .filter(move |((device, _), _)| *device == card)
            .map(|(_, route)| route)
    }

    /// Record a node's own level, and say whether it differs from the one kept.
    pub fn set_volume(&mut self, node: GlobalId, volume: Volume) -> bool {
        if self.volumes.get(&node) == Some(&volume) {
            return false;
        }
        self.volumes.insert(node, volume);
        true
    }

    /// Record the level of a node's monitor ports, and say whether it differs
    /// from the one kept.
    pub fn set_monitor_volume(&mut self, node: GlobalId, volume: Volume) -> bool {
        if self.monitor_volumes.get(&node) == Some(&volume) {
            return false;
        }
        self.monitor_volumes.insert(node, volume);
        true
    }

    /// What a program recording this output hears of it: the level of its
    /// monitor ports, independent of what the output plays.
    #[must_use]
    pub fn monitor_volume_of(&self, node: GlobalId) -> Option<&Volume> {
        self.monitor_volumes.get(&node)
    }

    /// Name the default output; `None` forgets it.
    pub fn set_default_sink(&mut self, name: Option<String>) {
        self.default_sink = name;
    }

    /// Name the default input; `None` forgets it.
    pub fn set_default_source(&mut self, name: Option<String>) {
        self.default_source = name;
    }

    /// Record where the metadata says this stream has been told to play. `None`
    /// forgets the override, which is the metadata key being cleared.
    pub fn set_target(&mut self, node: GlobalId, target: Option<String>) {
        match target {
            Some(target) => self.targets.insert(node, target),
            None => self.targets.remove(&node),
        };
    }

    /// Where this stream has been told to play, as the session manager sees it.
    ///
    /// The metadata override first and the node's own property after it; see
    /// the `targets` field for why those are two facts. `-1` is carried through
    /// as written rather than turned into `None`: "told to follow the default"
    /// and "never told anything" are the same behaviour and different states,
    /// and only the caller knows whether it cares.
    #[must_use]
    pub fn target_of(&self, node: GlobalId) -> Option<&str> {
        if let Some(told) = self.targets.get(&node) {
            return Some(told.as_str());
        }
        self.nodes.get(&node)?.target.as_deref()
    }

    /// The device this stream is pinned to, or `None` when it follows the
    /// default output (or input, for a recording).
    ///
    /// The target is a serial or a node name, both spellings occur. A target
    /// that names no node in this reading is also `None`: WirePlumber plays the
    /// stream on the default until that device comes back, so following the
    /// default is what is happening.
    #[must_use]
    pub fn pinned_to(&self, stream: GlobalId) -> Option<GlobalId> {
        let target = self.target_of(stream).filter(|target| *target != "-1")?;
        let serial: Option<u64> = target.parse().ok();
        self.nodes
            .values()
            .find(|node| {
                node.kind.is_device()
                    && match serial {
                        Some(serial) => node.serial == Some(serial),
                        None => node.name == target,
                    }
            })
            .map(|node| node.id)
    }

    /// Note one of WirePlumber's settings, or its removal.
    pub fn set_setting(&mut self, key: &str, value: Option<String>) {
        match value {
            Some(value) => self.settings.insert(key.to_owned(), value),
            None => self.settings.remove(key),
        };
    }

    /// A boolean setting of WirePlumber, `None` when this version does not
    /// have it.
    #[must_use]
    pub fn setting(&self, key: &str) -> Option<bool> {
        self.settings.get(key)?.trim().parse().ok()
    }

    /// Note the metadata that keeps the level of notification sounds, or that
    /// there is none.
    pub fn set_route_settings(&mut self, metadata: Option<GlobalId>) {
        self.route_settings = metadata;
        if metadata.is_none() {
            self.system_sounds = None;
        }
    }

    /// Note the stored level of notification sounds; `None` forgets it.
    pub fn set_system_sounds(&mut self, volume: Option<Volume>) {
        self.system_sounds = volume;
    }

    /// The level every notification sound starts at: what the session manager
    /// stored, else its default for a new stream, in stereo. `None` when it
    /// keeps no such level.
    #[must_use]
    pub fn system_sounds(&self) -> Option<Volume> {
        self.route_settings?;
        Some(self.system_sounds.clone().unwrap_or_else(|| {
            let level = self
                .settings
                .get("node.stream.default-playback-volume")
                .and_then(|value| value.trim().parse::<f32>().ok())
                .unwrap_or(1.0);
            Volume::stereo(level)
        }))
    }

    /// The output everything plays to unless it said otherwise.
    #[must_use]
    pub fn default_sink(&self) -> Option<&Node> {
        let name = self.default_sink.as_deref()?;
        self.nodes.values().find(|node| node.name == name)
    }

    /// The input everything records from unless it said otherwise.
    #[must_use]
    pub fn default_source(&self) -> Option<&Node> {
        let name = self.default_source.as_deref()?;
        self.nodes.values().find(|node| node.name == name)
    }

    /// The route a node's sound actually goes through, for the nodes that have
    /// one. This is where their volume lives and what a write has to name.
    #[must_use]
    pub fn route_of(&self, node: GlobalId) -> Option<&Route> {
        let node = self.nodes.get(&node)?;
        self.routes
            .get(&(node.device_id?, node.card_profile_device?))
    }

    /// The socket a card is using, by the route's own index.
    #[must_use]
    pub fn active_route(&self, card: GlobalId, index: i32) -> Option<&Route> {
        self.routes
            .iter()
            .find(|((owner, _), route)| *owner == card && route.index == index)
            .map(|(_, route)| route)
    }

    /// What this node is playing at, wherever it keeps that.
    ///
    /// The route first, because a node that belongs to a card has a `Props`
    /// volume too and it is not the one the person hears: it is a software gain
    /// on top of the mixer control, usually sitting at 1.0 while the card is at
    /// 45%.
    #[must_use]
    pub fn volume_of(&self, node: GlobalId) -> Option<&Volume> {
        if let Some(route) = self.route_of(node) {
            return Some(&route.volume);
        }
        self.volumes.get(&node)
    }

    /// Forget an object of any kind, by the id the registry removed.
    ///
    /// One entry point rather than three, because the registry's `global_remove`
    /// carries an id and nothing else: the caller does not know which of the
    /// three tables it was in, and asking would mean keeping a fourth.
    pub fn remove(&mut self, id: GlobalId) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.links.remove(&id);
        self.volumes.remove(&id);
        self.monitor_volumes.remove(&id);
        self.devices.remove(&id);
        // The override belongs to the stream. Left behind, it would answer for
        // whatever node the server numbers next with this id.
        self.targets.remove(&id);
        self.routes.retain(|(device, _), _| *device != id);
        self.offered.retain(|(device, _), _| *device != id);
        self.profiles.retain(|(device, _), _| *device != id);
        self.active_profiles.remove(&id);
        self.bluetooth_codecs.remove(&id);
        self.bluetooth_codec.remove(&id);
        if self.route_settings == Some(id) {
            self.set_route_settings(None);
        }
        // A node that goes away takes its ports and links with it. PipeWire does
        // send the removals, but not always before the next question is asked,
        // and a link to a node that is gone is a path to nowhere.
        self.ports
            .retain(|_, port| self.nodes.contains_key(&port.node_id));
        self.links.retain(|_, link| {
            self.nodes.contains_key(&link.output_node) && self.nodes.contains_key(&link.input_node)
        });
    }

    /// **Every place the sound can come out of, whether or not it has a node.**
    ///
    /// This is the answer a list of sinks cannot give.
    /// Three cases:
    ///
    /// - a socket the card is using: the line out, which has a sink and a level;
    /// - a socket of the *selected* profile that the card is not using: the
    ///   headphone jack, reachable with one `Route` write and no consequence;
    /// - a socket of *another* profile: the three HDMI outputs of a graphics
    ///   card sitting on `off`, reachable only by changing the card's whole job,
    ///   which has to be explained before it happens.
    ///
    /// Sockets with nothing plugged into them are left out: a row reading
    /// "Disponível" over an empty jack invents hardware, and `available` is the
    /// card's own answer rather than our guess. Ordered by the card's own
    /// priority so the headphones come above the line in wherever the driver
    /// ranks them that way, then by description so two identical cards do not
    /// swap places between readings.
    #[must_use]
    pub fn outputs(&self) -> Vec<Output> {
        let mut found: Vec<Output> = Vec::new();
        for ((card, _), socket) in &self.offered {
            if socket.direction != PortDirection::Output || !socket.available.worth_offering() {
                continue;
            }
            if !self.devices.contains_key(card) {
                continue;
            }
            let active = self.active_profile(*card);
            // In the selected profile: either being used right now, or one write
            // away. `profiles` empty means the card did not say, and the only
            // profile it can belong to is the one that is on.
            let in_profile = socket.profiles.is_empty()
                || active.is_some_and(|active| socket.profiles.contains(&active));
            let needs = if in_profile {
                None
            } else {
                match self.cheapest_profile(*card, socket) {
                    Some(switch) => Some(switch),
                    // No available profile reaches it. Offering it would be a row
                    // that cannot do what it says.
                    None => continue,
                }
            };
            found.push(Output {
                card: *card,
                route: socket.index,
                description: socket.description.clone(),
                priority: socket.priority,
                // The node only exists while the card is using this very socket,
                // which is the route it reports as active, not merely any route
                // sharing the profile-device.
                node: in_profile
                    .then(|| self.node_on(*card, socket))
                    .flatten()
                    .map(|node| node.id),
                needs,
            });
        }
        found.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.description.cmp(&right.description))
                .then_with(|| left.card.cmp(&right.card))
                .then_with(|| left.route.cmp(&right.route))
        });
        found
    }

    /// The sink carrying this socket, if the card is on this socket right now.
    fn node_on(&self, card: GlobalId, socket: &Route) -> Option<&Node> {
        let active = self.routes.get(&(card, socket.device))?;
        if active.index != socket.index {
            return None;
        }
        self.nodes.values().find(|node| {
            node.device_id == Some(card)
                && node.card_profile_device == Some(socket.device)
                && node.kind == NodeKind::Sink
        })
    }

    /// The least disruptive profile that reaches this socket, and what selecting
    /// it would take away.
    ///
    /// Least disruptive means "loses the fewest sockets somebody might be using".
    /// A card can reach one HDMI output through three different profiles and they
    /// are not equivalent: one of them also keeps the analogue output alive.
    ///
    /// **Inputs count, and they count most.** Reaching the headphone socket of a
    /// USB microphone can mean selecting an output-only profile, which takes the
    /// microphone itself away. Counting only outputs would report "nothing is
    /// lost" for a change that silences the person in their own meeting.
    fn cheapest_profile(&self, card: GlobalId, socket: &Route) -> Option<ProfileSwitch> {
        let in_use: Vec<&Route> = self
            .active_profile(card)
            .map(|active| {
                self.offered
                    .iter()
                    .filter(|((device, _), other)| {
                        *device == card
                            && other.available.worth_offering()
                            && other.profiles.contains(&active)
                    })
                    .map(|(_, other)| other)
                    .collect()
            })
            .unwrap_or_default();
        socket
            .profiles
            .iter()
            .filter_map(|index| {
                let profile = self
                    .profiles
                    .get(&(card, *index))
                    .filter(|known| known.available.worth_offering())?;
                let loses: Vec<String> = in_use
                    .iter()
                    .filter(|other| !other.profiles.contains(index))
                    .map(|other| other.description.clone())
                    .collect();
                Some(ProfileSwitch {
                    index: profile.index,
                    description: profile.description.clone(),
                    loses,
                })
            })
            .min_by(|left, right| {
                left.loses
                    .len()
                    .cmp(&right.loses.len())
                    .then_with(|| left.index.cmp(&right.index))
            })
    }

    /// Every node, in no particular order.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// One node by id, if it is still there.
    #[must_use]
    pub fn node(&self, id: GlobalId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// One port by id, if it is still there.
    #[must_use]
    pub fn port(&self, id: GlobalId) -> Option<&Port> {
        self.ports.get(&id)
    }

    /// Every port of one node.
    pub(crate) fn ports_of(&self, node: GlobalId) -> impl Iterator<Item = &Port> {
        self.ports.values().filter(move |port| port.node_id == node)
    }

    /// Every link into `node`, with the port each one arrives from.
    pub fn links_into(&self, node: GlobalId) -> impl Iterator<Item = &Link> {
        self.links
            .values()
            .filter(move |link| link.input_node == node)
    }

    /// Every link out of `node`.
    pub fn links_out_of(&self, node: GlobalId) -> impl Iterator<Item = &Link> {
        self.links
            .values()
            .filter(move |link| link.output_node == node)
    }

    /// Whether anything is playing into this node right now: a sink some
    /// programme's sound reaches, however many hops away.
    ///
    /// This is what the mixer's "Em uso" says, what decides whether a meter is
    /// worth opening, and what keeps an output on the card when the list is
    /// summarised: a sink nothing feeds is silence by construction, and a tap on
    /// it would keep the device awake to measure nothing.
    ///
    /// **Through the filters, not only the direct link.** This desktop ships a
    /// filter chain, so a card playing a video reads
    /// `vem de jamesdsp_filter ← JamesDSP Sink ← Google Chrome`; asking only for a
    /// `Stream/Output/Audio` wired straight in would answer "not in use", and the
    /// output the person is listening to would show no level, say nothing about
    /// playing, and be the first to be folded away when the list grows.
    /// **Only a sink can have sound arriving in it**, and that is what keeps a
    /// recorder out of this answer rather than any rule about the links: a
    /// capture stream reading a monitor is listening, and walking back from one
    /// would find the programme behind it and call it a destination.
    ///
    /// Refusing monitor legs cannot make that distinction: a filter chain reads
    /// the previous sink's monitor, so refusing those legs would cut the walk one
    /// hop from the programme and the card would still read as silent.
    #[must_use]
    pub fn is_in_use(&self, node: GlobalId) -> bool {
        if self.nodes.get(&node).map(|node| node.kind) != Some(NodeKind::Sink) {
            return false;
        }
        let mut seen = vec![node];
        let mut frontier = vec![(node, 0_usize)];
        while let Some((at, depth)) = frontier.pop() {
            if depth >= DEEPEST {
                continue;
            }
            for link in self.links_into(at) {
                let Some(source) = self.nodes.get(&link.output_node) else {
                    continue;
                };
                if source.kind == NodeKind::PlaybackStream {
                    return true;
                }
                if !seen.contains(&link.output_node) {
                    seen.push(link.output_node);
                    frontier.push((link.output_node, depth + 1));
                }
            }
        }
        false
    }

    /// Walk upstream from `node` and return the nodes the sound in it comes
    /// from, nearest first.
    ///
    /// Cycle-safe and depth-bounded: `visited` because a filter chain can be
    /// wired back on itself, and `DEEPEST` because a graph that lies must
    /// still return.
    #[must_use]
    pub fn upstream(&self, node: GlobalId) -> Vec<GlobalId> {
        let mut found = Vec::new();
        let mut visited = vec![node];
        let mut frontier = vec![(node, 0_usize)];
        while let Some((current, depth)) = frontier.pop() {
            if depth >= DEEPEST {
                continue;
            }
            for link in self.links_into(current) {
                if visited.contains(&link.output_node) {
                    continue;
                }
                visited.push(link.output_node);
                found.push(link.output_node);
                frontier.push((link.output_node, depth + 1));
            }
        }
        found
    }

    /// Whether the sound arriving at `node` comes through a **monitor port**,
    /// the signature of recording an output rather than an input.
    #[must_use]
    pub fn reads_a_monitor(&self, node: GlobalId) -> bool {
        self.links_into(node).any(|link| {
            self.ports
                .get(&link.output_port)
                .is_some_and(|port| port.monitor)
        })
    }

    /// Whether an output offers what it plays for recording: monitor ports,
    /// which make it a valid [`crate::AudioCommand::RecordFrom`] device.
    #[must_use]
    pub fn has_monitor(&self, node: GlobalId) -> bool {
        self.ports_of(node).any(|port| port.monitor)
    }
}

#[cfg(test)]
mod tests;
