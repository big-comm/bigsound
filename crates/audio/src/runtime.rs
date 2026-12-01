// SPDX-License-Identifier: GPL-3.0-or-later
//! The PipeWire thread: one connection, one loop, and a graph that is republished
//! whenever the server says it has finished changing.
//!
//! The registry says what exists; nodes, cards and the default metadata are
//! bound to read what they say about themselves (properties, levels, routes,
//! profiles, targets) and to carry the writes [`AudioCommand`] asks for.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::spa::utils::dict::DictRef;
use pw::types::ObjectType;

use crate::graph::{Device, GlobalId, Graph, Link, Node, NodeKind, NodeState, Port, PortDirection};

mod command;
mod extension;
mod watch;

pub use extension::{Connected, GraphExtension};

use watch::{
    hold_metadata, watch_defaults, watch_device, watch_named_metadata, watch_node,
    watch_route_settings, watch_settings,
};

/// What the thread sends up. The graph arrives whole: it is tens of objects, and
/// a delta protocol would mean the reader reimplementing the mutation rules that
/// [`Graph`] already owns and tests.
///
/// Non-exhaustive: more than one program reads these, and a kind of event
/// added for one of them must not stop the others from building. A reader
/// ignores an event it does not know.
#[derive(Debug)]
#[non_exhaustive]
// The graph is the point of the enum and the other variant is an outage. Boxing
// it would buy back 264 bytes in a channel that carries a handful of messages a
// second, at the cost of an allocation on the path that matters.
#[expect(
    clippy::large_enum_variant,
    reason = "the big variant is the common one"
)]
pub enum AudioEvent {
    /// A complete reading, coalesced to one per burst of server changes.
    Graph(Graph),
    /// The loudest sample one metered node has seen since the last one of
    /// these, as a linear amplitude. Arrives at about 25 Hz per node and only
    /// for the nodes the reader asked to watch.
    Level {
        /// The node being metered.
        node: GlobalId,
        /// 0.0 to 1.0, linear. A slider's scale is cubic; the two are not the
        /// same number.
        peak: f32,
    },
    /// The spectrum of the node a [`AudioCommand::WatchSpectrum`] named, at
    /// the pace of its [`AudioEvent::Level`].
    #[cfg(feature = "spectrum")]
    Spectrum {
        /// The node being metered.
        node: GlobalId,
        /// Each band's loudest bin in dBFS, from the lowest band up (see
        /// [`crate::spectrum_band_hz`]), never under
        /// [`crate::SPECTRUM_FLOOR_DB`].
        bands: [f32; crate::SPECTRUM_BANDS],
    },
    /// The roundtrip a [`AudioCommand::Roundtrip`] asked for is over: the
    /// last [`AudioEvent::Graph`] sent holds everything the server had said
    /// by then.
    RoundtripDone,
    /// There is no graph right now. A [`AudioEvent::Graph`] follows if the
    /// server comes back; the reader shows what it can and stops offering
    /// actions.
    Unavailable {
        /// Worth logging, not worth showing: PipeWire's own wording.
        reason: String,
    },
}

/// What the desktop asks of the sound server, in the words of an intention
/// rather than of a protocol.
///
/// Every command names a node the caller saw in a [`Graph`]. Where that write
/// has to land (the card's route, the node's own properties, the metadata)
/// is worked out here, from the same reading, because the caller getting that
/// wrong is silent: a `Props` volume on an ALSA sink is accepted and does the
/// wrong thing.
#[derive(Debug)]
pub enum AudioCommand {
    /// Put this node at this percentage, keeping whatever balance it has.
    SetVolume {
        /// The node as the last [`Graph`] numbered it.
        node: GlobalId,
        /// 0–100, and up to [`crate::Volume::MAX_PERCENT`] beyond it.
        percent: f64,
    },
    /// Silence this node, or let it back.
    SetMuted {
        /// The node as the last [`Graph`] numbered it.
        node: GlobalId,
        /// `true` silences.
        muted: bool,
    },
    /// Make this node the output everything uses unless it says otherwise.
    SetDefaultSink {
        /// The node as the last [`Graph`] numbered it.
        node: GlobalId,
    },
    /// Make this node the input everything records from by default.
    SetDefaultSource {
        /// The node as the last [`Graph`] numbered it.
        node: GlobalId,
    },
    /// Send one program's sound somewhere, or hand it back to the default.
    PlayOn {
        /// The stream to move.
        stream: GlobalId,
        /// Where it should play; `None` means "follow the default output".
        device: Option<GlobalId>,
    },
    /// Have one program record from somewhere, or hand it back to the default.
    ///
    /// A sink is a valid answer: the program then records what that output
    /// plays, from its monitor ports, which is what pavucontrol lists as
    /// "Monitor of …".
    RecordFrom {
        /// The capture stream to move.
        stream: GlobalId,
        /// A source, or a sink to record what it plays; `None` means "follow
        /// the default input".
        device: Option<GlobalId>,
    },
    /// Watch exactly these nodes' levels and stop watching everything else.
    ///
    /// One list rather than an add and a remove: what the caller knows is which
    /// rows are on screen, and a tap that survives from one reading to the next
    /// is a tap that does not churn the graph. **An empty list stops metering**,
    /// which is what closing the card does: a tap on a sink's monitor holds
    /// that device awake.
    WatchLevels {
        /// The node, and whether it is an output (metered on what it plays)
        /// rather than an input (metered on what it hears).
        nodes: Vec<(GlobalId, bool)>,
    },
    /// Have the level tap of `node`, which [`AudioCommand::WatchLevels`] asks
    /// for, tell its spectrum too ([`AudioEvent::Spectrum`]); `None` stops it.
    #[cfg(feature = "spectrum")]
    WatchSpectrum {
        /// The metered node, or `None` for no spectrum.
        node: Option<GlobalId>,
    },
    /// Send the sound out of one socket of one card.
    ///
    /// The socket, not the sink: the two are not the same thing and this is
    /// the command that says so: the internal card of this machine has one sink
    /// and two jacks behind it, so "play on the headphones" cannot be expressed
    /// as a node at all.
    ///
    /// Changing the card's whole profile first, when the socket needs one, is
    /// part of this command rather than a second one: a profile selected without
    /// the route that follows leaves the card on its own default socket, and the
    /// person pressed a row naming a different one.
    ChooseOutput {
        /// The card, as the last [`Graph`] numbered it.
        card: GlobalId,
        /// The route's own index, from [`crate::Output::route`].
        route: i32,
        /// Also make the sink that carries this socket the default output, as
        /// `default.configured.audio.sink`, once the card is on the socket:
        /// right away when its sink is there, or when it appears, for up to
        /// ten seconds. A later [`Self::SetDefaultSink`], or another choice,
        /// replaces it. For a list of every output on the machine, where
        /// pressing a row means "play here"; `false` for choosing a socket of
        /// one device without changing which device plays.
        make_default: bool,
    },
    /// Put a sound card into one of its profiles, including `off`.
    ///
    /// **The whole card and not one socket**, which is what makes it a separate
    /// command from [`Self::ChooseOutput`]: a profile decides what the card is
    /// (how many sinks and sources it publishes, and whether it publishes any), and
    /// choosing an output only changes a profile as a means to reaching a socket.
    /// A person managing their hardware is doing the first thing.
    ///
    /// `off` is a profile like the others: every card enumerates it, so switching a
    /// card off needs no separate call and no separate state to keep.
    ChooseProfile {
        /// The card, as the last [`Graph`] numbered it.
        card: GlobalId,
        /// The profile's own index, from [`crate::Profile::index`].
        profile: i32,
    },
    /// Put exact linear levels on a node's channels: the balance editor's
    /// write, where the proportion itself is what the person is changing.
    SetChannels {
        /// Which node.
        node: GlobalId,
        /// One linear level per channel, in the node's own channel order, kept
        /// under [`crate::Volume::MAX_PERCENT`].
        channels: Vec<f32>,
    },
    /// Set the delay one socket of one card adds, in nanoseconds.
    SetLatencyOffset {
        /// The card, as the last [`Graph`] numbered it.
        card: GlobalId,
        /// The route's own index.
        route: i32,
        /// The delay.
        nanos: i64,
    },
    /// Choose the formats one HDMI or S/PDIF socket passes to the receiver
    /// untouched. Only for a socket whose [`crate::Route::codecs`] is `Some`;
    /// PCM stays on.
    SetFormats {
        /// The card, as the last [`Graph`] numbered it.
        card: GlobalId,
        /// The route's own index.
        route: i32,
        /// The formats the receiver decodes.
        codecs: Vec<crate::Iec958Codec>,
    },
    /// Switch a Bluetooth card to another codec of its current profile, one
    /// from [`Graph::bluetooth_codecs`]. A codec of another family (a call
    /// codec while in high fidelity) is a profile change: [`Self::ChooseProfile`].
    SetBluetoothCodec {
        /// The card, as the last [`Graph`] numbered it.
        card: GlobalId,
        /// The codec's [`crate::BluetoothCodec::id`].
        codec: u32,
    },
    /// Change one of WirePlumber's boolean settings, such as
    /// `node.features.audio.mono`, and keep it across restarts. The new value
    /// arrives in [`Graph::setting`]; WirePlumber applies the ones it follows
    /// at once.
    SetSetting {
        /// The setting's key, as `wpctl settings` lists it.
        key: String,
        /// Its new value.
        value: bool,
    },
    /// Put an output's monitor at this percentage: how loud a program
    /// recording that output hears it. What the output plays is untouched.
    SetMonitorVolume {
        /// The output, as the last [`Graph`] numbered it.
        node: GlobalId,
        /// 0–100, and up to [`crate::Volume::MAX_PERCENT`] beyond it.
        percent: f64,
    },
    /// Silence an output's monitor, or let it back: a recording of that
    /// output gets silence while the output still plays.
    SetMonitorMuted {
        /// The output, as the last [`Graph`] numbered it.
        node: GlobalId,
        /// `true` silences.
        muted: bool,
    },
    /// Put exact linear levels on an output monitor's channels.
    SetMonitorChannels {
        /// The output, as the last [`Graph`] numbered it.
        node: GlobalId,
        /// One linear level per channel, kept under
        /// [`crate::Volume::MAX_PERCENT`].
        channels: Vec<f32>,
    },
    /// Put the level every notification sound starts at at this percentage.
    SetSystemSoundsVolume {
        /// 0–100, and up to [`crate::Volume::MAX_PERCENT`] beyond it.
        percent: f64,
    },
    /// Silence notification sounds, or let them back.
    SetSystemSoundsMuted {
        /// `true` silences.
        muted: bool,
    },
    /// Put exact linear levels on the channels of notification sounds.
    SetSystemSoundsChannels {
        /// One linear level per channel, kept under
        /// [`crate::Volume::MAX_PERCENT`].
        channels: Vec<f32>,
    },
    /// Play a one-second tone on one channel of an output, a low one on the
    /// subwoofer. It stops by itself; a new one replaces any still playing.
    /// While it plays the graph has a node named [`crate::TEST_TONE_NODE`].
    TestTone {
        /// The output, as the last [`Graph`] numbered it.
        device: GlobalId,
        /// The channel, by SPA's `SPA_AUDIO_CHANNEL_*` number, as in
        /// [`crate::Volume::positions`].
        position: u32,
    },
    /// Play a one-second tone of the hearing test on one channel of an
    /// output: `pitch_hz` at `level_db` dBFS, held between −80 and −20. It
    /// replaces any tone still playing, as [`AudioCommand::TestTone`] does.
    HearingTone {
        /// The output, as the last [`Graph`] numbered it.
        device: GlobalId,
        /// The channel, by SPA's `SPA_AUDIO_CHANNEL_*` number.
        position: u32,
        /// The tone's frequency.
        pitch_hz: f32,
        /// Its peak level.
        level_db: f32,
    },
    /// Play a one-second tone at −20 dBFS on every channel of an output, to
    /// hear whether it plays: through what the output runs (BigSound's
    /// graph included) and at the output's own volume, so it is as loud as
    /// the person set the output. It stops by itself; a new tone replaces
    /// any still playing. While it plays the graph has a node named
    /// [`crate::TEST_TONE_NODE`].
    TestDevice {
        /// The output, as the last [`Graph`] numbered it.
        device: GlobalId,
    },
    /// Take a stream off the server. Not a mute: the program loses the stream
    /// and decides for itself what to do next.
    End {
        /// The stream node.
        node: GlobalId,
    },
    /// Set entry `key`, subject 0, of the metadata object `name` to `value`,
    /// or remove it for `None`; a later [`crate::Graph::metadata`] shows it
    /// once the object's owner took it (see [`crate::read_metadata`]). Logged
    /// and dropped without such an object, or for a NUL byte in key or value.
    SetMetadata {
        /// `metadata.name` of the object, as [`crate::Graph::metadata`]
        /// takes it.
        name: String,
        /// The entry.
        key: String,
        /// Its new value, written without a type; `None` removes it.
        value: Option<String>,
    },
    /// Ask the server for a roundtrip: [`AudioEvent::RoundtripDone`]
    /// follows once every event the server sent before answering has been
    /// read, after the [`AudioEvent::Graph`] that holds them, if any
    /// changed. Dropped while there is no server.
    Roundtrip,
    /// A command for the connection's [`GraphExtension`], handed to
    /// [`GraphExtension::command`] as it is; the extension knows its own
    /// type. Logged and dropped when the connection has no extension, or
    /// while there is no server.
    Extension(Box<dyn std::any::Any + Send>),
    /// Dial the server now, instead of at the end of the wait between two
    /// tries, after something started it again. Nothing while connected.
    Reconnect,
    /// Stop the thread. Sent for you when the connection is dropped.
    Shutdown,
    /// `command`, read from the graph of connection `generation`
    /// ([`Graph::generation`]); dropped once another connection holds the
    /// server, which hands its ids to other objects. See
    /// [`AudioCommand::names_objects`].
    Within {
        /// The generation of the graph `command` was read from.
        generation: u64,
        /// A command that [`AudioCommand::names_objects`].
        command: Box<AudioCommand>,
    },
}

impl AudioCommand {
    /// Whether the command names a node or card by its id, which only the
    /// connection that read it can resolve.
    #[must_use]
    pub fn names_objects(&self) -> bool {
        match self {
            Self::SetVolume { .. }
            | Self::SetMuted { .. }
            | Self::SetDefaultSink { .. }
            | Self::SetDefaultSource { .. }
            | Self::PlayOn { .. }
            | Self::RecordFrom { .. }
            | Self::ChooseOutput { .. }
            | Self::ChooseProfile { .. }
            | Self::SetChannels { .. }
            | Self::SetLatencyOffset { .. }
            | Self::SetFormats { .. }
            | Self::SetBluetoothCodec { .. }
            | Self::SetMonitorVolume { .. }
            | Self::SetMonitorMuted { .. }
            | Self::SetMonitorChannels { .. }
            | Self::TestTone { .. }
            | Self::HearingTone { .. }
            | Self::TestDevice { .. }
            | Self::End { .. } => true,
            // A meter on an id gone shows nothing, and the reader asks again
            // with each reading.
            Self::WatchLevels { .. }
            | Self::SetSetting { .. }
            | Self::SetSystemSoundsVolume { .. }
            | Self::SetSystemSoundsMuted { .. }
            | Self::SetSystemSoundsChannels { .. }
            | Self::SetMetadata { .. }
            | Self::Roundtrip
            | Self::Extension(_)
            | Self::Reconnect
            | Self::Shutdown
            | Self::Within { .. } => false,
            #[cfg(feature = "spectrum")]
            Self::WatchSpectrum { .. } => false,
        }
    }
}

/// `-ENOENT` as the server reports it: the object a message named is not there.
///
/// Spelled out rather than pulled from `libc`, which this crate does not depend
/// on and would not gain anything else from. The value is the same everywhere
/// Linux runs.
pub(crate) const NO_SUCH_OBJECT: i32 = 2;

/// How long to wait before dialing a server that is not there, the first time.
///
/// PipeWire is socket-activated and restarts in well under a second, so the
/// first retry is soon. Each failure after it doubles the wait up to
/// [`RETRY_AT_MOST`]: a machine with no PipeWire at all was woken once a second
/// for the whole session. The wait is spent inside the loop, so shutdown during
/// it is still immediate.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_AT_MOST: Duration = Duration::from_secs(60);

/// How long a chosen socket waits for its sink: a card switches profile in
/// well under a second, and a sink that appears much later was not this
/// choice.
const SOCKET_SWITCHES_IN: Duration = Duration::from_secs(10);

/// How long a shutdown waits for the server to confirm the last writes: a
/// roundtrip takes milliseconds, and a server that has not answered in this
/// long is not going to.
const LEAVING_AT_MOST: Duration = Duration::from_secs(1);

/// One `pw_init` per process. `libpipewire` counts its initializations, so the
/// preview's copy of this and ours can both run.
pub(crate) fn init_once() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(pw::init);
}

/// Connect `context` to the server as `identity`. Without a server on its
/// socket PipeWire says only that creating the core failed, which is said
/// here as what a person can act on.
pub(crate) fn dial(
    context: &pw::context::ContextRc,
    identity: crate::Identity,
) -> Result<pw::core::CoreRc, String> {
    context
        .connect_rc(Some(pw::properties::properties! {
            *pw::keys::APP_NAME => identity.app_name,
            *pw::keys::APP_ID => identity.app_id,
        }))
        .map_err(|error| match error {
            pw::Error::CreationFailed => "not running, or this session cannot reach it".to_owned(),
            error => format!("connecting: {error}"),
        })
}

/// The graph being built, shared with every callback on the loop.
struct Building {
    graph: RefCell<Graph>,
    /// A change has landed and has not been published. Also the "a sync is
    /// already in flight" flag; see [`Building::changed`].
    dirty: Cell<bool>,
    events: flume::Sender<AudioEvent>,
    /// Every proxy we asked to be kept informed by, so that dropping the
    /// connection drops them all.
    watched: RefCell<HashMap<GlobalId, Watched>>,
    /// The live connection, for the commands that need to create something
    /// rather than write to a proxy we already hold. `None` between servers.
    core: RefCell<Option<pw::core::CoreRc>>,
    /// For the one command that removes an object rather than writing to it.
    registry: RefCell<Option<pw::registry::RegistryRc>>,
    /// The level taps, which belong to the connection and go with it.
    meters: crate::meter::Meters,
    /// Each connected program's process, as the kernel reported it to the server
    /// (`pipewire.sec.pid`). A native client such as `pw-record` names its process
    /// only on the client, never on the node it records with, and without this
    /// a recording could not be matched to its program.
    client_pids: RefCell<HashMap<GlobalId, u32>>,
    /// The test tone playing, with its number; at most one at a time.
    tone: RefCell<Option<(u64, crate::tone::Tone)>>,
    /// The number of the last tone started.
    tones: Cell<u64>,
    /// How this program names itself on the connection and on what it makes.
    identity: crate::Identity,
    /// Where a tone reports that it is over. The tone cannot drop its own
    /// stream from inside the stream's callback, so the report comes back
    /// through the loop and the tone is dropped there.
    tone_done: pw::channel::Sender<u64>,
    /// The socket a person last chose with [`AudioCommand::ChooseOutput`] and
    /// asked to make the default output, and when, until the sink that carries
    /// it is there to be named: see [`Building::name_chosen_socket`].
    choosing: Cell<Option<(GlobalId, i32, Instant)>>,
    /// The caller's own work on this thread, if it brought any.
    extension: RefCell<Option<Box<dyn GraphExtension>>>,
    /// The sequence number of the roundtrip a shutdown waits for.
    leaving: Cell<Option<i32>>,
    /// A shutdown had the extension undo its changes: nothing settles them
    /// again on the way out.
    undone: Cell<bool>,
    /// The connection's number, one more for each: see [`Graph::generation`].
    generation: Cell<u64>,
    /// The sequence numbers of the roundtrips [`AudioCommand::Roundtrip`]
    /// asked for and the server has not answered yet.
    roundtrips: RefCell<Vec<i32>>,
}

impl Building {
    /// The node's own process, or else the one of the program that made it.
    fn with_process(&self, mut node: Node) -> Node {
        if node.process_id.is_none() {
            node.process_id = node
                .client_id
                .and_then(|client| self.client_pids.borrow().get(&client).copied());
        }
        node
    }
}

/// A proxy and the listener reading it. **Order matters**: the listener's hook
/// points into the proxy, so it is declared first and therefore dropped first.
///
/// Holding them is half the effect (the callbacks fire for as long as they are
/// alive), and the other half is that a write needs the same proxy the reading
/// came from.
enum Watched {
    Node {
        _listener: pw::node::NodeListener,
        proxy: pw::node::Node,
        /// The proxy is subscribed to the node's `Format`: its last info event
        /// marked it readable.
        follows_format: Cell<bool>,
    },
    Device {
        _listener: pw::device::DeviceListener,
        proxy: pw::device::Device,
    },
    Metadata {
        _listener: pw::metadata::MetadataListener,
        proxy: pw::metadata::Metadata,
        /// `metadata.name`: which of the server's metadata objects this is.
        name: String,
    },
}

impl Building {
    /// Note a change and ask the server to tell us when the burst is over.
    ///
    /// One sync per burst, not one per object: at startup the registry announces
    /// a few hundred globals, and a roundtrip each would be a few hundred
    /// roundtrips to publish the same graph once.
    fn changed(&self, core: &pw::core::CoreRc) {
        if self.dirty.replace(true) {
            return;
        }
        if let Err(error) = core.sync(0) {
            // Without the roundtrip nothing would ever publish this burst, so
            // publish now and accept a possibly half-built graph over none.
            log::warn!("audio: sync failed ({error}); publishing what we have");
            self.publish();
        }
    }

    /// Send the current reading if anything changed since the last one.
    ///
    /// A `done` we did not ask for lands here too and is harmless: it publishes
    /// a graph that already contains every change made so far, and the sync it
    /// pre-empted then finds nothing left to do. That is why no sequence number
    /// is tracked.
    fn publish(&self) {
        if !self.dirty.replace(false) {
            return;
        }
        if !self.undone.get() {
            self.extend(|extension, connected| extension.settle(connected));
        }
        self.name_chosen_socket();
        if self
            .events
            .send(AudioEvent::Graph(self.graph.borrow().clone()))
            .is_err()
        {
            log::debug!("audio: nobody is reading the graph any more");
        }
    }

    /// Name the sink of the socket a person chose the default output, once
    /// the card is on it.
    ///
    /// A socket in another profile has no sink until the card has switched,
    /// and WirePlumber keeps playing on the chosen output while that one is
    /// there; when the switch takes it away, WirePlumber picks an output of
    /// its own, and the next boot restores the old choice. So the write waits
    /// for the sink, and gives up after [`SOCKET_SWITCHES_IN`].
    fn name_chosen_socket(&self) {
        let Some((card, route, asked)) = self.choosing.get() else {
            return;
        };
        if asked.elapsed() > SOCKET_SWITCHES_IN {
            self.choosing.set(None);
            return;
        }
        let reached = self
            .graph
            .borrow()
            .outputs()
            .into_iter()
            .find(|output| output.card == card && output.route == route)
            .and_then(|output| output.node);
        // Until the default metadata is bound there is nowhere to name it:
        // the choice waits for the publish that follows the bind.
        if let Some(sink) = reached
            && command::write_default(self, sink, "sink")
        {
            self.choosing.set(None);
        }
    }
}

/// Everything that belongs to one connection, dropped as a unit when it breaks.
///
/// Listeners before the objects they listen to: fields drop in declaration
/// order, and a hook outliving its proxy is a use-after-free.
struct Live {
    _listeners: Vec<pw::registry::Listener>,
    _core_listener: pw::core::Listener,
    _core_errors: crate::CoreErrors,
    _registry: pw::registry::RegistryRc,
    _core: pw::core::CoreRc,
}

impl Building {
    fn new(
        identity: crate::Identity,
        events: flume::Sender<AudioEvent>,
        tone_done: pw::channel::Sender<u64>,
        extension: Option<Box<dyn GraphExtension>>,
    ) -> Self {
        Self {
            graph: RefCell::new(Graph::default()),
            dirty: Cell::new(false),
            events,
            watched: RefCell::new(HashMap::new()),
            core: RefCell::new(None),
            registry: RefCell::new(None),
            meters: crate::meter::Meters::default(),
            client_pids: RefCell::new(HashMap::new()),
            tone: RefCell::new(None),
            tones: Cell::new(0),
            identity,
            tone_done,
            choosing: Cell::new(None),
            extension: RefCell::new(extension),
            leaving: Cell::new(None),
            undone: Cell::new(false),
            generation: Cell::new(0),
            roundtrips: RefCell::new(Vec::new()),
        }
    }

    /// Ask the server for the roundtrip [`AudioCommand::Roundtrip`] wants.
    fn roundtrip(&self) {
        let core = self.core.borrow().clone();
        match core.map(|core| core.sync(0)) {
            Some(Ok(seq)) => self.roundtrips.borrow_mut().push(seq.seq()),
            Some(Err(error)) => log::warn!("audio: roundtrip not asked for: {error}"),
            None => log::info!("audio: no server to ask for a roundtrip"),
        }
    }

    /// Drop everything that belonged to the last connection. The listeners in
    /// `watched` hold this `Building`, so without this it never drops and the
    /// core stays connected after the thread ends.
    ///
    /// A server that went away takes its numbering with it: the next one hands
    /// out the same ids for different objects, so the old reading and the client
    /// processes are dropped whole rather than merged into.
    fn forget_the_server(&self) {
        if self.core.borrow().is_some()
            && let Some(extension) = self.extension.borrow_mut().as_mut()
        {
            extension.disconnected();
        }
        self.graph.replace(Graph::default());
        self.watched.borrow_mut().clear();
        self.client_pids.borrow_mut().clear();
        self.meters.clear();
        self.tone.replace(None);
        self.core.replace(None);
        self.registry.replace(None);
        self.dirty.set(false);
        self.choosing.set(None);
        self.leaving.set(None);
        self.roundtrips.borrow_mut().clear();
    }
}

/// The loop and the context the connections are made from.
fn open_loop() -> Result<(pw::main_loop::MainLoopRc, pw::context::ContextRc), String> {
    let mainloop =
        pw::main_loop::MainLoopRc::new(None).map_err(|error| format!("main loop: {error}"))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| format!("context: {error}"))?;
    Ok((mainloop, context))
}

/// Builds a caller's [`GraphExtension`] on the PipeWire thread, where it
/// lives: what it holds there need not be `Send`.
pub(crate) type MakeExtension = Box<dyn FnOnce() -> Box<dyn GraphExtension> + Send>;

pub(crate) fn run(
    identity: crate::Identity,
    make_extension: Option<MakeExtension>,
    events: flume::Sender<AudioEvent>,
    commands: pw::channel::Receiver<AudioCommand>,
) {
    init_once();

    let (mainloop, context) = match open_loop() {
        Ok(opened) => opened,
        Err(reason) => {
            let _ = events.send(AudioEvent::Unavailable { reason });
            return;
        }
    };

    // Set by the shutdown message, read after every `run()`: the loop is left
    // for two reasons and they are told apart here.
    let stopping = Rc::new(Cell::new(false));

    let (tone_done, tone_over) = pw::channel::channel::<u64>();
    let extension = make_extension.map(|make| make());
    let building = Rc::new(Building::new(identity, events, tone_done, extension));
    let _tones = tone_over.attach(mainloop.loop_(), {
        let building = building.clone();
        move |over| {
            let playing = building.tone.borrow().as_ref().map(|(tone, _)| *tone);
            // A report from a tone already replaced by a newer one.
            if playing == Some(over) {
                building.tone.replace(None);
            }
        }
    });
    let _commands = commands.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        let stopping = stopping.clone();
        let building = building.clone();
        move |command| match command {
            AudioCommand::Shutdown => {
                // While the server still answers, so what the extension
                // changed on it can be undone.
                building.extend(|extension, connected| extension.shutting_down(connected));
                building.undone.set(true);
                stopping.set(true);
                mainloop.quit();
            }
            AudioCommand::Reconnect => {
                // Ends the wait in `stay_connected`, which dials at once.
                if building.core.borrow().is_none() {
                    mainloop.quit();
                }
            }
            AudioCommand::Extension(own) => building.extension_command(own),
            AudioCommand::Roundtrip => building.roundtrip(),
            AudioCommand::Within {
                generation,
                command,
            } => {
                if generation == building.generation.get() && command.names_objects() {
                    command::apply(&building, &command);
                } else {
                    log::info!("audio: dropping {command:?}, read from an earlier connection");
                }
            }
            command => command::apply(&building, &command),
        }
    });
    stay_connected(&context, &mainloop, &building, &stopping);
}

/// Connect, run until the connection breaks, wait, and dial again, until a
/// shutdown arrives.
fn stay_connected(
    context: &pw::context::ContextRc,
    mainloop: &pw::main_loop::MainLoopRc,
    building: &Rc<Building>,
    stopping: &Cell<bool>,
) {
    // Armed only while waiting to redial. Waiting inside the loop rather than in
    // `thread::sleep` is what keeps a shutdown during the wait instant.
    let redial = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });
    let mut announced_unavailable = false;
    let mut retry = RETRY;

    loop {
        match connect(context, mainloop, building) {
            Ok(live) => {
                announced_unavailable = false;
                retry = RETRY;
                mainloop.run();
                if stopping.get() {
                    // A roundtrip before hanging up. The last writes (one
                    // sent just before the drop, the extension undoing its
                    // changes on the way out) are still queued in the
                    // connection when the loop is left, and closing it lost
                    // them: measured with an extension's last write, which
                    // one more pass of the loop delivered only sometimes.
                    // Bounded, for a server that stopped answering.
                    let core = building.core.borrow().clone();
                    if let Some(Ok(seq)) = core.map(|core| core.sync(0)) {
                        building.leaving.set(Some(seq.seq()));
                        // Without the timer a server that never answers
                        // would hold the loop, and the drop joining it.
                        match redial
                            .update_timer(Some(LEAVING_AT_MOST), None)
                            .into_result()
                        {
                            Ok(_) => {
                                mainloop.run();
                                let _ = redial.update_timer(None, None).into_result();
                            }
                            Err(error) => log::warn!(
                                "audio: leaving without confirming the last writes: {error}"
                            ),
                        }
                    }
                }
                drop(live);
            }
            Err(error) => {
                if !announced_unavailable {
                    announced_unavailable = true;
                    let _ = building
                        .events
                        .send(AudioEvent::Unavailable { reason: error });
                }
            }
        }
        building.forget_the_server();
        if stopping.get() {
            break;
        }

        let _ = redial.update_timer(Some(retry), None).into_result();
        retry = (retry * 2).min(RETRY_AT_MOST);
        mainloop.run();
        let _ = redial.update_timer(None, None).into_result();
        if stopping.get() {
            break;
        }
    }
}

/// Dial the server and start listening. The graph fills from the registry burst
/// that follows, and publishes itself when the server says it is done.
fn connect(
    context: &pw::context::ContextRc,
    mainloop: &pw::main_loop::MainLoopRc,
    building: &Rc<Building>,
) -> Result<Live, String> {
    let core = dial(context, building.identity)?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| format!("registry: {error}"))?;
    let generation = building.generation.get() + 1;
    building.generation.set(generation);
    building.graph.borrow_mut().set_generation(generation);
    building.core.replace(Some(core.clone()));
    building.registry.replace(Some(registry.clone()));

    let core_listener = core
        .add_listener_local()
        .info({
            let building = building.clone();
            let core = core.clone();
            move |info| {
                let changed = building
                    .graph
                    .borrow_mut()
                    .set_server_version(info.version());
                if changed {
                    building.changed(&core);
                }
            }
        })
        .done({
            let building = building.clone();
            let mainloop = mainloop.clone();
            move |_id, seq| {
                // The roundtrip a shutdown waits for: everything before it
                // has reached the server.
                if building.leaving.get() == Some(seq.seq()) {
                    mainloop.quit();
                    return;
                }
                building.publish();
                let asked = building.roundtrips.borrow().contains(&seq.seq());
                if asked {
                    building
                        .roundtrips
                        .borrow_mut()
                        .retain(|&asked| asked != seq.seq());
                    if building.events.send(AudioEvent::RoundtripDone).is_err() {
                        log::debug!("audio: nobody is reading the graph any more");
                    }
                }
            }
        })
        .register();
    let core_errors = crate::listen_core_errors(&core, {
        let mainloop = mainloop.clone();
        let building = building.clone();
        move |id, res, message| core_errored(&building, &mainloop, id, res, message)
    });

    let registry_listener = registry
        .add_listener_local()
        .global({
            let building = building.clone();
            let core = core.clone();
            let registry = registry.clone();
            move |global| {
                if read_global(&building, &core, &registry, global) {
                    building.changed(&core);
                }
            }
        })
        .global_remove({
            let building = building.clone();
            let core = core.clone();
            move |id| {
                // A program that connects and leaves is a client global the
                // reading never held: publishing for it would wake every reader
                // with the graph it already has.
                let held = building.graph.borrow_mut().remove(id);
                building.client_pids.borrow_mut().remove(&id);
                building.watched.borrow_mut().remove(&id);
                if held {
                    building.changed(&core);
                }
            }
        })
        .register();

    Ok(Live {
        _listeners: vec![registry_listener],
        _core_listener: core_listener,
        _core_errors: core_errors,
        _registry: registry,
        _core: core,
    })
}

/// An error the server sent: logged when it is about one object, the end of
/// the connection when it is about the connection itself.
fn core_errored(
    building: &Building,
    mainloop: &pw::main_loop::MainLoopRc,
    id: u32,
    res: i32,
    message: &str,
) {
    if id != pw::sys::PW_ID_CORE {
        log::debug!("audio: object {id} errored: {message} ({res})");
        return;
    }
    // **"There is no such object" is not "the connection is broken".** Every
    // object this crate creates can be removed by the server a moment before we
    // let go of our proxy (a meter's target ends, a program closes, a card is
    // unplugged), and the destroy we then send names a resource that has gone.
    // The server reports it on the core, and treating that as an outage tore
    // down every meter and every proxy on the machine.
    //
    // So this one is a race to be logged, and the connection carries on.
    // Anything else is still fatal, because anything else is the socket rather
    // than one object on it.
    if res == -NO_SUCH_OBJECT {
        log::info!("audio: {message}: an object went before we let go of it");
        return;
    }
    let _ = building.events.send(AudioEvent::Unavailable {
        reason: format!("{message} ({res})"),
    });
    mainloop.quit();
}

/// Take in one object the registry announced, and start watching it when it
/// has more to say. Whether the graph changed.
fn read_global(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) -> bool {
    let Some(props) = global.props else {
        return false;
    };
    match global.type_ {
        ObjectType::Node => {
            let node = building.with_process(read_node(global.id, props));
            // Audio, and anything that might be a filter: a filter chain
            // publishes no class of its own and is exactly what the walk must
            // not lose. What this skips is the video and MIDI nodes, which have
            // no level to read and no question asked of them.
            let watch = node.kind != NodeKind::Other || node.media_class.is_none();
            building.graph.borrow_mut().upsert_node(node);
            if watch {
                watch_node(building, core, registry, global);
            }
            true
        }
        ObjectType::Port => read_port(global.id, props)
            .map(|port| building.graph.borrow_mut().upsert_port(port))
            .is_some(),
        ObjectType::Link => read_link(global.id, props)
            .map(|link| building.graph.borrow_mut().upsert_link(link))
            .is_some(),
        ObjectType::Device => match read_device(global.id, props) {
            Some(device) => {
                building.graph.borrow_mut().upsert_device(device);
                watch_device(building, core, registry, global);
                true
            }
            // A camera is not a sound card. Not watched either: the proxy and
            // its four param subscriptions were work done to ask a webcam about
            // its audio routes.
            None => false,
        },
        // Only remembered: a client is not in the graph, but its nodes arrive
        // after it and read their process from here.
        ObjectType::Client => {
            if let Some(pid) = props.get("pipewire.sec.pid").and_then(|it| it.parse().ok()) {
                building.client_pids.borrow_mut().insert(global.id, pid);
            }
            false
        }
        ObjectType::Metadata => watch_metadata(building, core, registry, global, props),
        _ => false,
    }
}

/// There is more than one metadata object; the defaults live in the one called
/// "default", the session manager's settings in two more, and the others are
/// read as they are (see [`Graph::metadata`](crate::Graph::metadata)).
/// Whether the graph changed: `sm-settings` arriving says WirePlumber runs.
fn watch_metadata(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    props: &DictRef,
) -> bool {
    match props.get("metadata.name") {
        Some("default") => watch_defaults(building, core, registry, global),
        Some("sm-settings") => {
            building.graph.borrow_mut().set_session_manager(global.id);
            watch_settings(building, core, registry, global);
            return true;
        }
        Some("route-settings") => watch_route_settings(building, core, registry, global),
        Some("persistent-sm-settings") => {
            hold_metadata(building, registry, global, "persistent-sm-settings");
        }
        Some(name) => watch_named_metadata(building, core, registry, global, name),
        None => {}
    }
    false
}

fn with_metadata(
    building: &Building,
    name: &str,
    write: impl FnOnce(&pw::metadata::Metadata),
) -> bool {
    let watched = building.watched.borrow();
    let metadata = watched.values().find_map(|watched| match watched {
        Watched::Metadata {
            proxy, name: of, ..
        } if of == name => Some(proxy),
        _ => None,
    });
    match metadata {
        Some(metadata) => write(metadata),
        None => log::info!("audio: the server has no {name} metadata to write to"),
    }
    metadata.is_some()
}

/// A program's name, out of the wrapper that is answering for it.
///
/// A program using the old ALSA interface never speaks to the sound server itself: a
/// compatibility layer does, and it announces its own name with the program's in
/// brackets. So every surface that names a program would say "ALSA plug-in
/// [VBoxHeadless]" where every other row says what a person launched, and
/// the words in front of the bracket are identical on every such row, which makes them
/// the one part that cannot tell two of them apart.
///
/// **Named and not guessed at.** "Anything before a bracket goes" would turn a program
/// calling itself "Spotify [Premium]" into "Premium", and a person's music player
/// losing its name is worse than a virtual machine keeping the plumbing in front of
/// its own. This one string is written by the layer itself (`"ALSA plug-in [%s]"`, a C
/// format string in `pulseaudio-alsa`), so it is the same in every language.
///
/// Here, where the property is read, rather than in each surface that shows it: the
/// row, the microphone's subtitle and the bar's own tooltip were three copies of the
/// same wrong name.
#[must_use]
pub(crate) fn out_of_the_plumbing(name: &str) -> String {
    let trimmed = name.trim_end();
    let Some(inside) = trimmed
        .strip_prefix("ALSA plug-in [")
        .and_then(|rest| rest.strip_suffix(']'))
        .map(str::trim)
        .filter(|inside| !inside.is_empty())
    else {
        return name.to_owned();
    };
    inside.to_owned()
}

/// One sound card, or `None` for a device that is not one.
///
/// **The registry's devices are not all sound cards.** A webcam shows up as
/// `Video/Device` nodes named after its microphone ("Lenovo FHD Webcam Audio"), from
/// v4l2 and libcamera alike; let in, each would be an extra card with no profiles and
/// a proxy with four param subscriptions asking a camera for its audio routes.
fn read_device(id: u32, props: &DictRef) -> Option<Device> {
    if props.get(*pw::keys::MEDIA_CLASS) != Some("Audio/Device") {
        return None;
    }
    Some(Device {
        id,
        description: props
            .get(*pw::keys::DEVICE_DESCRIPTION)
            .unwrap_or_default()
            .to_owned(),
        form_factor: props.get("device.form-factor").map(str::to_owned),
        bus: props.get(*pw::keys::DEVICE_BUS).map(str::to_owned),
        mixer_name: props.get("alsa.mixer_name").map(str::to_owned),
    })
}

fn read_node(id: u32, props: &DictRef) -> Node {
    let name = props
        .get(*pw::keys::NODE_NAME)
        .unwrap_or_default()
        .to_owned();
    // What to call it in front of a person, best first. The name is the last
    // resort rather than nothing: a row with an empty title is worse than a row
    // with a technical one.
    let label = props
        .get(*pw::keys::NODE_DESCRIPTION)
        .or_else(|| props.get(*pw::keys::NODE_NICK))
        .or_else(|| props.get(*pw::keys::APP_NAME))
        .or_else(|| props.get(*pw::keys::MEDIA_NAME))
        .unwrap_or(&name)
        .to_owned();
    Node {
        id,
        serial: props.get("object.serial").and_then(|it| it.parse().ok()),
        // pipewire-pulse loads PulseAudio's `module-always-sink`, which adds this sink
        // while there is no other: it plays into nothing, so it is no output.
        kind: if name == "auto_null" {
            NodeKind::Other
        } else {
            NodeKind::of(props.get(*pw::keys::MEDIA_CLASS))
        },
        // Filled by the info event that carries it; see `watch_node`.
        state: NodeState::Unknown,
        media_class: props.get(*pw::keys::MEDIA_CLASS).map(str::to_owned),
        name,
        label,
        media_role: props.get(*pw::keys::MEDIA_ROLE).map(str::to_owned),
        media_name: props.get(*pw::keys::MEDIA_NAME).map(str::to_owned),
        app_id: props.get(*pw::keys::APP_ID).map(str::to_owned),
        nick: props.get(*pw::keys::NODE_NICK).map(str::to_owned),
        app_name: props.get(*pw::keys::APP_NAME).map(out_of_the_plumbing),
        app_icon: props.get(*pw::keys::APP_ICON_NAME).map(str::to_owned),
        app_binary: props.get(*pw::keys::APP_PROCESS_BINARY).map(str::to_owned),
        process_id: props
            .get(*pw::keys::APP_PROCESS_ID)
            .and_then(|it| it.parse().ok()),
        // Only the info event sets this; see `Node::described`.
        described: false,
        link_group: props.get("node.link-group").map(str::to_owned),
        client_id: props.get("client.id").and_then(|it| it.parse().ok()),
        device_id: props
            .get(*pw::keys::DEVICE_ID)
            .and_then(|it| it.parse().ok()),
        card_profile_device: props
            .get("card.profile.device")
            .and_then(|it| it.parse().ok()),
        target: props.get(*pw::keys::TARGET_OBJECT).map(str::to_owned),
        capture_sink: props.get("stream.capture.sink") == Some("true"),
        virtual_node: props.get("node.virtual") == Some("true"),
        // Filled by the `Format` param; see `watch_node`.
        format: None,
        device_api: props.get(*pw::keys::DEVICE_API).map(str::to_owned),
        form_factor: props.get("device.form-factor").map(str::to_owned),
        bus: props.get(*pw::keys::DEVICE_BUS).map(str::to_owned),
        pro_audio: props.get("device.profile.pro") == Some("true")
            || props.get("device.profile.name").is_some_and(|name| {
                name.starts_with("pro-output-") || name.starts_with("pro-input-")
            }),
    }
}

/// A port without a direction or an owner is not something the graph can place,
/// so it is dropped rather than guessed at.
fn read_port(id: u32, props: &DictRef) -> Option<Port> {
    let direction = match props.get(*pw::keys::PORT_DIRECTION)? {
        "out" => PortDirection::Output,
        "in" => PortDirection::Input,
        other => {
            log::debug!("audio: port {id} has direction {other:?}");
            return None;
        }
    };
    Some(Port {
        id,
        node_id: props.get(*pw::keys::NODE_ID)?.parse().ok()?,
        direction,
        monitor: props.get(*pw::keys::PORT_MONITOR) == Some("true"),
        channel: props.get(*pw::keys::AUDIO_CHANNEL).map(str::to_owned),
    })
}

fn read_link(id: u32, props: &DictRef) -> Option<Link> {
    Some(Link {
        id,
        output_node: props.get(*pw::keys::LINK_OUTPUT_NODE)?.parse().ok()?,
        output_port: props.get(*pw::keys::LINK_OUTPUT_PORT)?.parse().ok()?,
        input_node: props.get(*pw::keys::LINK_INPUT_NODE)?.parse().ok()?,
        input_port: props.get(*pw::keys::LINK_INPUT_PORT)?.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::{Building, Node, NodeKind, out_of_the_plumbing, pw, read_device, read_node};

    /// A `Building` with no loop and no server, for what it decides from the
    /// graph alone.
    fn offline() -> Building {
        Building::new(
            crate::TEST_PROGRAM,
            flume::unbounded().0,
            pw::channel::channel().0,
            None,
        )
    }

    /// A new server reuses client ids, so a process remembered from the last one
    /// would be credited with another program's nodes.
    #[test]
    fn redial_forgets_client_processes() {
        let building = offline();
        building.client_pids.borrow_mut().insert(45, 1234);
        let node = Node {
            client_id: Some(45),
            ..Node::default()
        };
        assert_eq!(building.with_process(node.clone()).process_id, Some(1234));
        building.forget_the_server();
        assert_eq!(building.with_process(node).process_id, None);
    }

    /// This machine's graphics card, card 51, on `off`, with its HDMI socket
    /// (route 0) behind profile 1. The socket.
    fn card_off_with_hdmi(graph: &mut crate::Graph) -> crate::Route {
        use crate::route::{Availability, Volume};

        let hdmi = crate::Route {
            index: 0,
            device: 4,
            direction: crate::PortDirection::Output,
            name: String::from("hdmi-output-0"),
            description: String::from("HDMI / DisplayPort"),
            volume: Volume::default(),
            available: Availability::Yes,
            priority: 900,
            profiles: vec![1],
            devices: vec![4],
            base_volume: 1.0,
            latency_offset_ns: 0,
            codecs: None,
        };
        graph.upsert_device(crate::Device {
            id: 51,
            ..crate::Device::default()
        });
        for (index, name) in [(0, "off"), (1, "output:hdmi-stereo")] {
            graph.upsert_profile(
                51,
                crate::Profile {
                    index,
                    name: name.to_owned(),
                    available: Availability::Yes,
                    ..crate::Profile::default()
                },
            );
        }
        graph.set_active_profile(51, 0);
        graph.upsert_offered_route(51, hdmi.clone());
        hdmi
    }

    /// The same card switched to HDMI: the socket is active and its sink,
    /// node 60, is there.
    fn card_on_hdmi(graph: &mut crate::Graph, hdmi: crate::Route) {
        graph.set_active_profile(51, 1);
        graph.upsert_route(51, hdmi);
        graph.upsert_node(Node {
            id: 60,
            kind: NodeKind::Sink,
            name: String::from("alsa_output.pci-0000_01_00.1.hdmi-stereo"),
            device_id: Some(51),
            card_profile_device: Some(4),
            ..Node::default()
        });
    }

    /// A socket in a profile the card is not on waits for its sink before it
    /// is named the default, and a choice long past is dropped. The card is
    /// this machine's graphics card: `off`, and HDMI behind a profile change.
    #[test]
    fn chosen_socket_waits_for_its_sink() {
        use std::time::Instant;

        let building = offline();
        let hdmi = card_off_with_hdmi(&mut building.graph.borrow_mut());
        building.choosing.set(Some((51, 0, Instant::now())));
        building.name_chosen_socket();
        assert!(
            building.choosing.get().is_some(),
            "the card is still off, so there is nothing to name yet"
        );
        let long_ago = Instant::now()
            .checked_sub(super::SOCKET_SWITCHES_IN * 2)
            .expect("the clock reaches back 20 s");
        building.choosing.set(Some((51, 0, long_ago)));
        building.name_chosen_socket();
        assert!(
            building.choosing.get().is_none(),
            "a choice long past is not waited on"
        );

        building.choosing.set(Some((51, 0, Instant::now())));
        card_on_hdmi(&mut building.graph.borrow_mut(), hdmi);
        building.name_chosen_socket();
        assert!(
            building.choosing.get().is_some(),
            "the sink is there, and the default metadata is not yet: the choice waits"
        );

        // A default named by hand afterwards is not overwritten when the
        // socket's sink turns up.
        let building = std::rc::Rc::new(building);
        building.choosing.set(Some((51, 0, Instant::now())));
        super::command::apply(&building, &super::AudioCommand::SetDefaultSink { node: 60 });
        assert!(building.choosing.get().is_none());
    }

    /// The sink pipewire-pulse adds while there is no other plays into nothing; a
    /// null sink somebody made is an output.
    #[test]
    fn always_sink_is_no_output() {
        for (name, kind) in [("auto_null", NodeKind::Other), ("my_sink", NodeKind::Sink)] {
            let props = pw::properties::properties! {
                *pw::keys::NODE_NAME => name,
                *pw::keys::MEDIA_CLASS => "Audio/Sink",
                *pw::keys::FACTORY_NAME => "support.null-audio-sink",
                *pw::keys::NODE_DESCRIPTION => "Dummy Output",
            };
            assert_eq!(read_node(7, props.dict()).kind, kind, "{name}");
        }
    }

    /// Only a sound card is a card: a webcam's `Video/Device` and a device
    /// without a class are left out.
    #[test]
    fn only_audio_devices_are_cards() {
        for (class, card) in [
            (Some("Audio/Device"), true),
            (Some("Video/Device"), false),
            (None, false),
        ] {
            let mut props = pw::properties::properties! {
                *pw::keys::DEVICE_DESCRIPTION => "Lenovo FHD Webcam Audio",
            };
            if let Some(class) = class {
                props.insert(*pw::keys::MEDIA_CLASS, class);
            }
            assert_eq!(read_device(7, props.dict()).is_some(), card, "{class:?}");
        }
    }

    /// The compatibility layer's name comes off; a program whose own name happens to
    /// end in brackets keeps every word of it.
    #[test]
    fn alsa_plugin_program_keeps_its_name() {
        assert_eq!(
            out_of_the_plumbing("ALSA plug-in [VBoxHeadless]"),
            "VBoxHeadless"
        );
        assert_eq!(
            out_of_the_plumbing("Spotify [Premium]"),
            "Spotify [Premium]",
            "only the one wrapper this desktop can name is unwrapped"
        );
        assert_eq!(out_of_the_plumbing("ALSA plug-in []"), "ALSA plug-in []");
        assert_eq!(out_of_the_plumbing("Firefox"), "Firefox");
    }
}
