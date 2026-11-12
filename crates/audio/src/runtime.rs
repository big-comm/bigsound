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
use std::time::Duration;

use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::utils::dict::DictRef;
use pw::types::ObjectType;

use crate::graph::{Device, GlobalId, Graph, Link, Node, NodeKind, NodeState, Port, PortDirection};
use crate::route;

/// What the thread sends up. The graph arrives whole: it is tens of objects, and
/// a delta protocol would mean the reader reimplementing the mutation rules that
/// [`Graph`] already owns and tests.
#[derive(Debug)]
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
#[derive(Clone, Debug)]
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
    /// Take a stream off the server. Not a mute: the program loses the stream
    /// and decides for itself what to do next.
    End {
        /// The stream node.
        node: GlobalId,
    },
    /// Stop the thread. Sent for you when the connection is dropped.
    Shutdown,
}

/// `-ENOENT` as the server reports it: the object a message named is not there.
///
/// Spelled out rather than pulled from `libc`, which this crate does not depend
/// on and would not gain anything else from. The value is the same everywhere
/// Linux runs.
const NO_SUCH_OBJECT: i32 = 2;

/// How long to wait before dialling a server that is not there, the first time.
///
/// PipeWire is socket-activated and restarts in well under a second, so the
/// first retry is soon. Each failure after it doubles the wait up to
/// [`RETRY_AT_MOST`]: a machine with no PipeWire at all was woken once a second
/// for the whole session. The wait is spent inside the loop, so shutdown during
/// it is still immediate.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_AT_MOST: Duration = Duration::from_secs(60);

/// One `pw_init` per process. `libpipewire` counts its initialisations, so the
/// preview's copy of this and ours can both run.
fn init_once() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(pw::init);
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
    /// Where a tone reports that it is over. The tone cannot drop its own
    /// stream from inside the stream's callback, so the report comes back
    /// through the loop and the tone is dropped there.
    tone_done: pw::channel::Sender<u64>,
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
    },
    Device {
        _listener: pw::device::DeviceListener,
        proxy: pw::device::Device,
    },
    Metadata {
        _listener: pw::metadata::MetadataListener,
        proxy: pw::metadata::Metadata,
        /// `metadata.name`: which of the server's metadata objects this is.
        name: &'static str,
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
        if self
            .events
            .send(AudioEvent::Graph(self.graph.borrow().clone()))
            .is_err()
        {
            log::debug!("audio: nobody is reading the graph any more");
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
    _registry: pw::registry::RegistryRc,
    _core: pw::core::CoreRc,
}

pub(crate) fn run(
    events: flume::Sender<AudioEvent>,
    commands: pw::channel::Receiver<AudioCommand>,
) {
    init_once();

    let mainloop = match pw::main_loop::MainLoopRc::new(None) {
        Ok(mainloop) => mainloop,
        Err(error) => {
            let _ = events.send(AudioEvent::Unavailable {
                reason: format!("main loop: {error}"),
            });
            return;
        }
    };
    let context = match pw::context::ContextRc::new(&mainloop, None) {
        Ok(context) => context,
        Err(error) => {
            let _ = events.send(AudioEvent::Unavailable {
                reason: format!("context: {error}"),
            });
            return;
        }
    };

    // Set by the shutdown message, read after every `run()`: the loop is left
    // for two reasons and they are told apart here.
    let stopping = Rc::new(Cell::new(false));

    // Armed only while waiting to redial. Waiting inside the loop rather than in
    // `thread::sleep` is what keeps a shutdown during the wait instant.
    let redial = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });

    let (tone_done, tone_over) = pw::channel::channel::<u64>();
    let building = Rc::new(Building {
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
        tone_done,
    });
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
        move |command| {
            if matches!(command, AudioCommand::Shutdown) {
                stopping.set(true);
                mainloop.quit();
                return;
            }
            apply(&building, &command);
        }
    });
    let mut announced_unavailable = false;
    let mut retry = RETRY;

    loop {
        match connect(&context, &mainloop, &building) {
            Ok(live) => {
                announced_unavailable = false;
                retry = RETRY;
                mainloop.run();
                drop(live);
            }
            Err(error) => {
                if !announced_unavailable {
                    announced_unavailable = true;
                    let _ = building.events.send(AudioEvent::Unavailable {
                        reason: error.to_string(),
                    });
                }
            }
        }
        if stopping.get() {
            break;
        }

        // A server that went away takes its numbering with it: the next one
        // hands out the same ids for different objects, so the old reading is
        // dropped whole rather than merged into.
        building.graph.replace(Graph::default());
        building.watched.borrow_mut().clear();
        building.meters.clear();
        building.tone.replace(None);
        building.core.replace(None);
        building.registry.replace(None);
        building.dirty.set(false);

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
) -> Result<Live, pw::Error> {
    let core = context.connect_rc(Some(pw::properties::properties! {
        *pw::keys::APP_NAME => "BigSound",
        *pw::keys::APP_ID => crate::OUR_APP_ID,
    }))?;
    let registry = core.get_registry_rc()?;
    building.core.replace(Some(core.clone()));
    building.registry.replace(Some(registry.clone()));

    let core_listener = core
        .add_listener_local()
        .done({
            let building = building.clone();
            move |_id, _seq| building.publish()
        })
        .error({
            let mainloop = mainloop.clone();
            let building = building.clone();
            move |id, _seq, res, message| {
                if id != pw::sys::PW_ID_CORE {
                    log::debug!("audio: object {id} errored: {message} ({res})");
                    return;
                }
                // **"There is no such object" is not "the connection is
                // broken".** Every object this crate creates can be removed by
                // the server a moment before we let go of our proxy (a meter's
                // target ends, a program closes, a card is unplugged), and the
                // destroy we then send names a resource that has gone. The
                // server reports it on the core, and treating that as an outage
                // tore down every meter and every proxy on the machine.
                //
                // So this one is a race to be logged, and the connection carries
                // on. Anything else is still fatal, because anything else is the
                // socket rather than one object on it.
                if res == -NO_SUCH_OBJECT {
                    log::info!("audio: {message} — an object went before we let go of it");
                    return;
                }
                let _ = building.events.send(AudioEvent::Unavailable {
                    reason: format!("{message} ({res})"),
                });
                mainloop.quit();
            }
        })
        .register();

    let registry_listener = registry
        .add_listener_local()
        .global({
            let building = building.clone();
            let core = core.clone();
            let registry = registry.clone();
            move |global| {
                let Some(props) = global.props else { return };
                let added = match global.type_ {
                    ObjectType::Node => {
                        let node = building.with_process(read_node(global.id, props));
                        // Audio, and anything that might be a filter: a filter
                        // chain publishes no class of its own and is exactly
                        // what the walk must not lose. What this skips is the
                        // video and MIDI nodes, which have no level to read and
                        // no question asked of them.
                        let watch = node.kind != NodeKind::Other || node.media_class.is_none();
                        building.graph.borrow_mut().upsert_node(node);
                        if watch {
                            watch_node(&building, &core, &registry, global);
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
                            watch_device(&building, &core, &registry, global);
                            true
                        }
                        // A camera is not a sound card. Not watched either: the
                        // proxy and its four param subscriptions were work done to
                        // ask a webcam about its audio routes.
                        None => false,
                    },
                    // There is more than one metadata object; the defaults live
                    // in the one called "default", and the others are somebody
                    // else's business.
                    // Only remembered: a client is not in the graph, but its
                    // nodes arrive after it and read their process from here.
                    ObjectType::Client => {
                        if let Some(pid) =
                            props.get("pipewire.sec.pid").and_then(|it| it.parse().ok())
                        {
                            building.client_pids.borrow_mut().insert(global.id, pid);
                        }
                        false
                    }
                    ObjectType::Metadata => {
                        match props.get("metadata.name") {
                            Some("default") => watch_defaults(&building, &core, &registry, global),
                            Some("sm-settings") => {
                                watch_settings(&building, &core, &registry, global);
                            }
                            Some("route-settings") => {
                                watch_route_settings(&building, &core, &registry, global);
                            }
                            Some("persistent-sm-settings") => hold_metadata(
                                &building,
                                &registry,
                                global,
                                "persistent-sm-settings",
                            ),
                            _ => {}
                        }
                        false
                    }
                    _ => false,
                };
                if added {
                    building.changed(&core);
                }
            }
        })
        .global_remove({
            let building = building.clone();
            let core = core.clone();
            move |id| {
                building.graph.borrow_mut().remove(id);
                building.client_pids.borrow_mut().remove(&id);
                building.watched.borrow_mut().remove(&id);
                building.changed(&core);
            }
        })
        .register();

    Ok(Live {
        _listeners: vec![registry_listener],
        _core_listener: core_listener,
        _registry: registry,
        _core: core,
    })
}

/// Carry out one intention, or say in the log why it went nowhere.
///
/// Everything here is looked up in the current reading rather than remembered
/// from when the command was made: a card unplugged between the click and the
/// write leaves nothing to write to, and that is a log line, not a crash.
fn apply(building: &Rc<Building>, command: &AudioCommand) {
    match command {
        AudioCommand::SetVolume { node, percent } => {
            let level = {
                let graph = building.graph.borrow();
                graph
                    .volume_of(*node)
                    .map(|volume| volume.at_percent(*percent))
            };
            match level {
                Some(level) => write_level(building, *node, &level),
                None => log::info!("audio: node {node} has no level to set"),
            }
        }
        AudioCommand::SetMuted { node, muted } => {
            let level = {
                let graph = building.graph.borrow();
                graph.volume_of(*node).map(|volume| crate::Volume {
                    muted: *muted,
                    ..volume.clone()
                })
            };
            match level {
                Some(level) => write_level(building, *node, &level),
                None => log::info!("audio: node {node} cannot be muted"),
            }
        }
        AudioCommand::SetDefaultSink { node } => write_default(building, *node, "sink"),
        AudioCommand::SetDefaultSource { node } => write_default(building, *node, "source"),
        AudioCommand::PlayOn { stream, device } => {
            write_target(building, *stream, *device, &[NodeKind::Sink]);
        }
        AudioCommand::RecordFrom { stream, device } => {
            write_target(
                building,
                *stream,
                *device,
                &[NodeKind::Source, NodeKind::Sink],
            );
        }
        AudioCommand::WatchLevels { nodes } => {
            let core = building.core.borrow().clone();
            match core {
                Some(core) => {
                    building
                        .meters
                        .keep(&core, &building.graph.borrow(), nodes, &building.events)
                }
                None => building.meters.clear(),
            }
        }
        AudioCommand::ChooseOutput { card, route } => choose_route(building, *card, *route),
        AudioCommand::ChooseProfile { card, profile } => {
            choose_profile(building, *card, *profile);
        }
        AudioCommand::SetChannels { node, channels } => {
            let level = building
                .graph
                .borrow()
                .volume_of(*node)
                .map(|volume| volume.with_channels(channels));
            match level {
                Some(level) => write_level(building, *node, &level),
                None => log::info!("audio: node {node} has no level to set"),
            }
        }
        AudioCommand::SetLatencyOffset { card, route, nanos } => {
            let socket = building.graph.borrow().active_route(*card, *route).cloned();
            let watched = building.watched.borrow();
            match (socket, watched.get(card)) {
                (Some(socket), Some(Watched::Device { proxy, .. })) => write_param(
                    proxy,
                    ParamType::Route,
                    route::route_latency_pod(&socket, *nanos),
                ),
                _ => log::info!("audio: card {card} is not using socket {route}"),
            }
        }
        AudioCommand::SetFormats {
            card,
            route,
            codecs,
        } => {
            let socket = building
                .graph
                .borrow()
                .active_route(*card, *route)
                .filter(|socket| socket.codecs.is_some())
                .cloned();
            let watched = building.watched.borrow();
            match (socket, watched.get(card)) {
                (Some(socket), Some(Watched::Device { proxy, .. })) => write_param(
                    proxy,
                    ParamType::Route,
                    route::route_codecs_pod(&socket, codecs),
                ),
                _ => log::info!("audio: card {card} has no passthrough socket {route}"),
            }
        }
        AudioCommand::SetBluetoothCodec { card, codec } => {
            let offered = building
                .graph
                .borrow()
                .bluetooth_codecs(*card)
                .iter()
                .any(|known| known.id == *codec);
            let watched = building.watched.borrow();
            match (offered, watched.get(card)) {
                (true, Some(Watched::Device { proxy, .. })) => {
                    write_param(proxy, ParamType::Props, route::bluetooth_codec_pod(*codec))
                }
                _ => log::info!("audio: card {card} does not offer codec {codec}"),
            }
        }
        // The persistent object is the one `wpctl settings --save` writes:
        // WirePlumber stores it and copies it into `sm-settings`, which is what
        // its scripts and this crate read.
        AudioCommand::SetSetting { key, value } => {
            with_metadata(building, "persistent-sm-settings", |metadata| {
                metadata.set_property(
                    0,
                    key,
                    Some("Spa:String:JSON"),
                    Some(if *value { "true" } else { "false" }),
                );
            });
        }
        AudioCommand::SetMonitorVolume { node, percent } => {
            let level = building
                .graph
                .borrow()
                .monitor_volume_of(*node)
                .map(|volume| volume.at_percent(*percent));
            write_monitor(building, *node, level);
        }
        AudioCommand::SetMonitorMuted { node, muted } => {
            let level = building
                .graph
                .borrow()
                .monitor_volume_of(*node)
                .map(|volume| crate::Volume {
                    muted: *muted,
                    ..volume.clone()
                });
            write_monitor(building, *node, level);
        }
        AudioCommand::SetMonitorChannels { node, channels } => {
            let level = building
                .graph
                .borrow()
                .monitor_volume_of(*node)
                .map(|volume| volume.with_channels(channels));
            write_monitor(building, *node, level);
        }
        AudioCommand::SetSystemSoundsVolume { percent } => {
            let level = building.graph.borrow().system_sounds();
            write_system_sounds(building, level.map(|volume| volume.at_percent(*percent)));
        }
        AudioCommand::SetSystemSoundsMuted { muted } => {
            let level = building.graph.borrow().system_sounds();
            write_system_sounds(
                building,
                level.map(|volume| crate::Volume {
                    muted: *muted,
                    ..volume
                }),
            );
        }
        AudioCommand::SetSystemSoundsChannels { channels } => {
            let level = building.graph.borrow().system_sounds();
            write_system_sounds(building, level.map(|volume| volume.with_channels(channels)));
        }
        AudioCommand::TestTone { device, position } => test_tone(building, *device, *position),
        AudioCommand::End { node } => {
            if let Some(registry) = building.registry.borrow().as_ref() {
                let _ = registry.destroy_global(*node);
            }
        }
        AudioCommand::Shutdown => {}
    }
}

/// Start a tone on one channel of one output, in place of any still playing.
///
/// A channel the output does not have is refused: with no port of that
/// position to link to, the tone would play nowhere.
fn test_tone(building: &Building, device: GlobalId, position: u32) {
    let target = {
        let graph = building.graph.borrow();
        let has_channel = graph.volume_of(device).is_none_or(|volume| {
            volume.positions.is_empty() || volume.positions.contains(&position)
        });
        graph
            .node(device)
            .filter(|node| node.kind == NodeKind::Sink && has_channel)
            .and_then(|node| node.serial)
    };
    let core = building.core.borrow().clone();
    let (Some(target), Some(core)) = (target, core) else {
        log::info!("audio: no channel {position} on output {device} to test");
        return;
    };
    building.tone.replace(None);
    let tone = building.tones.get() + 1;
    building.tones.set(tone);
    match crate::tone::Tone::play(
        &core,
        &target.to_string(),
        position,
        tone,
        building.tone_done.clone(),
    ) {
        Ok(playing) => {
            building.tone.replace(Some((tone, playing)));
        }
        Err(error) => log::info!("audio: no test tone on {device}: {error}"),
    }
}

/// Put a level on a node's monitor ports, which every node keeps in its own
/// `Props`, a card's included.
fn write_monitor(building: &Building, node: GlobalId, level: Option<crate::Volume>) {
    let Some(level) = level else {
        log::info!("audio: node {node} has no monitor level to set");
        return;
    };
    let watched = building.watched.borrow();
    let Some(Watched::Node { proxy, .. }) = watched.get(&node) else {
        log::info!("audio: node {node} is not one we follow");
        return;
    };
    match route::monitor_props_pod(&level) {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => proxy.set_param(ParamType::Props, 0, pod),
            None => log::warn!("audio: the monitor level we built is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Put a level where this node actually keeps it.
///
/// The route when the node belongs to a card, its own properties otherwise.
/// Writing `Props` to an ALSA sink is accepted by the server and applies a
/// software gain on top of a mixer control nobody moved, which is a slider that
/// works once and then disagrees with everything else on the machine.
fn write_level(building: &Rc<Building>, node: GlobalId, level: &crate::Volume) {
    let route = building.graph.borrow().route_of(node).cloned();
    let watched = building.watched.borrow();
    if let Some(route) = route {
        let device = building
            .graph
            .borrow()
            .node(node)
            .and_then(|node| node.device_id);
        let Some(Watched::Device { proxy: device, .. }) = device.and_then(|id| watched.get(&id))
        else {
            log::info!("audio: node {node} has a route but its card is gone");
            return;
        };
        match route::route_pod(&route, level) {
            Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
                Some(pod) => device.set_param(ParamType::Route, 0, pod),
                None => log::warn!("audio: the route we built is not a pod"),
            },
            Err(error) => log::warn!("audio: {error}"),
        }
        return;
    }
    let Some(Watched::Node { proxy, .. }) = watched.get(&node) else {
        log::info!("audio: node {node} is not one we follow");
        return;
    };
    match route::props_pod(level) {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => proxy.set_param(ParamType::Props, 0, pod),
            None => log::warn!("audio: the level we built is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Send the sound out of one socket, changing the card's job first if that is
/// what reaching it takes.
///
/// **The profile before the route, and both in the same command.** A profile
/// selected on its own leaves the card on whichever socket it prefers, which is
/// how pressing "HDMI 3" would land the sound on HDMI 2; and a route written for
/// a profile that is not selected is refused by the card with no error anybody
/// sees. The route write is sent immediately after: the card rebuilds its nodes
/// asynchronously, but a `Route` param does not wait for them.
/// Write one card's profile, and nothing else.
///
/// No route write follows, which is the difference from [`choose_route`]: the card
/// rebuilds its nodes and picks its own default route for the profile, and a route
/// index from the old profile would name a socket the new one may not have.
fn choose_profile(building: &Rc<Building>, card: GlobalId, profile: i32) {
    let offered = building
        .graph
        .borrow()
        .profiles_of(card)
        .any(|known| known.index == profile);
    if !offered {
        log::info!("audio: card {card} does not offer profile {profile}");
        return;
    }
    let watched = building.watched.borrow();
    let Some(Watched::Device { proxy, .. }) = watched.get(&card) else {
        log::info!("audio: card {card} is not one we follow");
        return;
    };
    write_param(proxy, ParamType::Profile, route::profile_pod(profile));
}

fn choose_route(building: &Rc<Building>, card: GlobalId, route: i32) {
    let (wanted, socket, selected) = {
        let graph = building.graph.borrow();
        let wanted = graph
            .outputs()
            .into_iter()
            .find(|output| output.card == card && output.route == route);
        let socket = graph.offered_route(card, route).cloned();
        let selected = graph.active_profile(card);
        (wanted, socket, selected)
    };
    let Some(socket) = socket else {
        log::info!("audio: card {card} no longer offers socket {route}");
        return;
    };
    let watched = building.watched.borrow();
    let Some(Watched::Device { proxy, .. }) = watched.get(&card) else {
        log::info!("audio: card {card} is not one we follow");
        return;
    };
    // Inputs are not in `outputs()`, and a socket of the selected profile needs
    // no switch either way.
    let profile = match wanted.and_then(|wanted| wanted.needs) {
        Some(switch) => {
            write_param(proxy, ParamType::Profile, route::profile_pod(switch.index));
            switch.index
        }
        // Already in the selected profile, so the route is the whole change,
        // unless the card never made the node that carries it.
        None => {
            let kind = match socket.direction {
                PortDirection::Output => NodeKind::Sink,
                PortDirection::Input => NodeKind::Source,
            };
            let reopen = building
                .graph
                .borrow()
                .card_to_reopen(card, socket.device, kind);
            if let Some(profiles) = reopen {
                reopen_card(building, card, profiles);
            }
            selected.unwrap_or_default()
        }
    };
    write_param(
        proxy,
        ParamType::Route,
        route::route_choice_pod(&socket, profile),
    );
}

/// Select a card's `off` profile and then its selected one, so it publishes its
/// nodes again: see [`Graph::card_to_reopen`].
fn reopen_card(building: &Building, card: GlobalId, (off, selected): (i32, i32)) {
    if let Some(Watched::Device { proxy, .. }) = building.watched.borrow().get(&card) {
        log::info!("audio: reopening card {card}");
        write_param(proxy, ParamType::Profile, route::profile_pod(off));
        write_param(proxy, ParamType::Profile, route::profile_pod(selected));
    }
}

/// Send one built param to a card, saying which one failed if it did.
fn write_param(device: &pw::device::Device, kind: ParamType, built: Result<Vec<u8>, String>) {
    match built {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => device.set_param(kind, 0, pod),
            None => log::warn!("audio: what we built for {kind:?} is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Name the default output or input.
///
/// **The configured key, not the current one.** `default.audio.sink` is
/// WirePlumber's own answer, recomputed whenever devices come and go; writing
/// there is arguing with the session manager and it wins at the next hotplug.
/// `default.configured.audio.sink` is where a person's choice belongs, and it is
/// what `wpctl set-default` writes.
///
/// A node its card has to publish again is reopened first; the configured name
/// then applies to the node that replaces it.
fn write_default(building: &Rc<Building>, node: GlobalId, kind: &str) {
    let (name, card) = {
        let graph = building.graph.borrow();
        let found = graph.node(node);
        let card = found.and_then(|found| {
            let card = found.device_id?;
            let profiles = graph.card_to_reopen(card, found.card_profile_device?, found.kind)?;
            Some((card, profiles))
        });
        (found.map(|found| found.name.clone()), card)
    };
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        log::info!("audio: node {node} has no name to make default");
        return;
    };
    if let Some((card, profiles)) = card {
        reopen_card(building, card, profiles);
    }
    with_metadata(building, "default", |metadata| {
        metadata.set_property(
            0,
            &format!("default.configured.audio.{kind}"),
            Some("Spa:String:JSON"),
            Some(&format!("{{\"name\":{}}}", json_string(&name))),
        );
    });
}

/// Point one stream at a device of one of `kinds`, or hand it back to the
/// default.
///
/// **"Follow the default" is `-1`, not an empty key.** Removing `target.object`
/// leaves the last saved target in WirePlumber's own state, so the stream goes
/// back where it was told to go last week; `-1` is the value the session manager
/// reads as "no target" and the value that clears what it remembered.
///
/// **The serial, not the name**, as `pipewire-pulse` writes it. WirePlumber
/// matches a name only against devices facing the stream, so a recording
/// pointed at a sink by name falls back to the default input, and it saves a
/// target only when it can resolve it as a serial: a name was saved as no target
/// and the choice was forgotten when the program played again.
fn write_target(
    building: &Building,
    stream: GlobalId,
    device: Option<GlobalId>,
    kinds: &[NodeKind],
) {
    let target = match device {
        None => String::from("-1"),
        Some(device) => {
            let serial = building
                .graph
                .borrow()
                .node(device)
                .filter(|node| kinds.contains(&node.kind))
                .and_then(|node| node.serial);
            match serial {
                Some(serial) => serial.to_string(),
                None => {
                    log::info!("audio: there is no device {device} to send stream {stream} to");
                    return;
                }
            }
        }
    };
    with_metadata(building, "default", |metadata| {
        metadata.set_property(stream, "target.object", Some("Spa:Id"), Some(&target));
    });
}

fn with_metadata(building: &Building, name: &str, write: impl FnOnce(&pw::metadata::Metadata)) {
    let watched = building.watched.borrow();
    let metadata = watched.values().find_map(|watched| match watched {
        Watched::Metadata {
            proxy, name: of, ..
        } if *of == name => Some(proxy),
        _ => None,
    });
    match metadata {
        Some(metadata) => write(metadata),
        None => log::info!("audio: the server has no {name} metadata to write to"),
    }
}

/// Follow a node's own level. Streams and virtual nodes keep it here; a node
/// that belongs to a card keeps the one that matters on its route instead, and
/// [`Graph::volume_of`](crate::Graph::volume_of) knows which to believe.
fn watch_node(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
        return;
    };
    let id = global.id;
    let listener = node
        .add_listener_local()
        // **The registry global is not the node.** It carries a handful of
        // properties, and `card.profile.device`,
        // `application.*`, `target.object` and `stream.capture.sink` are not
        // among them. Reading identity from the global is how every stream ends
        // up belonging to nobody and every sink loses the route its volume is
        // on. The info event carries the lot.
        .info({
            let building = building.clone();
            let core = core.clone();
            move |info| {
                // What it is doing arrives in its own event, and separately from
                // the properties: the two masks are read one after the other and
                // neither may blank the other.
                if info.change_mask().contains(pw::node::NodeChangeMask::STATE) {
                    let state = match info.state() {
                        pw::node::NodeState::Running => NodeState::Running,
                        pw::node::NodeState::Idle => NodeState::Idle,
                        pw::node::NodeState::Suspended => NodeState::Suspended,
                        _ => NodeState::Unknown,
                    };
                    let mut graph = building.graph.borrow_mut();
                    if graph.node(id).map(|node| node.state) != Some(state) {
                        graph.set_state(id, state);
                        drop(graph);
                        building.changed(&core);
                    }
                }
                // **Only when the mask says so.** An info event fires for a
                // state change too, and then `props()` is empty rather than
                // unchanged: rebuilding the node from it would wipe the name of
                // every device the moment anything was written.
                if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS) {
                    return;
                }
                let Some(props) = info.props() else { return };
                let mut fresh = building.with_process(read_node(id, props));
                // This is the event the rest of the node comes in; from here on
                // its absences mean something.
                fresh.described = true;
                // Replacing the node wholesale would put every device back to
                // Unknown whenever anything about it changed name.
                fresh.state = building
                    .graph
                    .borrow()
                    .node(id)
                    .map_or(NodeState::Unknown, |node| node.state);
                let mut graph = building.graph.borrow_mut();
                if graph.node(id) == Some(&fresh) {
                    return;
                }
                graph.upsert_node(fresh);
                drop(graph);
                building.changed(&core);
            }
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            move |_seq, kind, _index, _next, param| {
                let Some(param) = param.filter(|_| kind == ParamType::Props) else {
                    return;
                };
                let monitor = route::monitor_volume_from_pod(param).is_some_and(|volume| {
                    building.graph.borrow_mut().set_monitor_volume(id, volume)
                });
                if monitor {
                    building.changed(&core);
                }
                // A `Props` with no `channelVolumes` is not a level of zero; it
                // is a node that does not keep one. Storing it would draw a
                // slider at the bottom under a device that is playing.
                let Some(volume) =
                    route::volume_from_pod(param).filter(|volume| !volume.channels.is_empty())
                else {
                    return;
                };
                // Props come again for keys that are not the level, and each
                // change republishes the whole graph.
                if building.graph.borrow_mut().set_volume(id, volume) {
                    building.changed(&core);
                }
            }
        })
        .register();
    // Both, and neither is redundant: `subscribe_params` reports later changes,
    // `enum_params` is what delivers the value the object already has. With only
    // the subscription a device never sent its routes at all.
    node.subscribe_params(&[ParamType::Props]);
    node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);
    building.watched.borrow_mut().insert(
        id,
        Watched::Node {
            _listener: listener,
            proxy: node,
        },
    );
}

/// What a card is asked about: what it is doing, what it could be doing, which
/// socket it is on, and which sockets it has.
///
/// The first two give levels and profiles. The last two are
/// what makes a socket the card is not currently using visible at all: the
/// internal card here reports one sink and two jacks, and the
/// graphics card reports no node and three HDMI outputs.
const PARAMS: [ParamType; 4] = [
    ParamType::Route,
    ParamType::EnumRoute,
    ParamType::Profile,
    ParamType::EnumProfile,
];

/// A BlueZ card is also asked which codecs it offers and which one it uses;
/// other cards publish no codec, so they are not asked.
const BLUETOOTH_PARAMS: [ParamType; 6] = [
    ParamType::Route,
    ParamType::EnumRoute,
    ParamType::Profile,
    ParamType::EnumProfile,
    ParamType::PropInfo,
    ParamType::Props,
];

/// Follow a card's routes, which is to say the volume and mute of everything
/// with real hardware behind it.
fn watch_device(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(device) = registry.bind::<pw::device::Device, _>(global) else {
        return;
    };
    let id = global.id;
    let params: &'static [ParamType] = if global
        .props
        .is_some_and(|props| props.get(*pw::keys::DEVICE_API) == Some("bluez5"))
    {
        &BLUETOOTH_PARAMS
    } else {
        &PARAMS
    };
    let listener = device
        .add_listener_local()
        // **A card does not push its routes.** Writing a volume to a route
        // changes it on the server (`wpctl` sees the new value immediately),
        // and the only thing that arrives here is an info event saying the
        // params moved. Without this the mixer would write 50%, the card would
        // go to 50%, and the slider would stay where it was until something
        // else disturbed the graph.
        .info({
            let building = building.clone();
            let core = core.clone();
            move |info| {
                // As with nodes, the registry global is the poor relation: the
                // card's description and form factor are in the info.
                if info
                    .change_mask()
                    .contains(pw::device::DeviceChangeMask::PROPS)
                    && let Some(props) = info.props()
                    && let Some(device) = read_device(id, props)
                {
                    building.graph.borrow_mut().upsert_device(device);
                    building.changed(&core);
                }
                if !info
                    .change_mask()
                    .contains(pw::device::DeviceChangeMask::PARAMS)
                {
                    return;
                }
                let watched = building.watched.borrow();
                if let Some(Watched::Device { proxy, .. }) = watched.get(&id) {
                    // **All four, because a profile change moves all four.**
                    // Selecting HDMI replaces the active route, the active
                    // profile, and which sockets are reachable at all; asking
                    // only for `Route` left the mixer still offering the
                    // analogue jack of a card that had stopped having one.
                    for kind in params {
                        proxy.enum_params(0, Some(*kind), 0, u32::MAX);
                    }
                }
            }
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            // **One entry per event, straight into the graph.** These lists
            // arrive one item at a time with no start and no end, exactly as the
            // routes do. Gathering `EnumProfile` until the enumeration looks
            // finished would wait forever (it never looks finished) and leave
            // the profile list empty and a USB card's own headphone output hidden
            // behind a profile change nobody could see.
            move |_seq, kind, _index, _next, param| {
                let Some(param) = param else { return };
                match kind {
                    ParamType::Route => {
                        if let Some(route) = route::route_from_pod(param) {
                            building.graph.borrow_mut().upsert_route(id, route);
                        }
                    }
                    ParamType::EnumRoute => {
                        if let Some(route) = route::route_from_pod(param) {
                            building.graph.borrow_mut().upsert_offered_route(id, route);
                        }
                    }
                    ParamType::Profile => {
                        if let Some(profile) = route::profile_from_pod(param) {
                            building
                                .graph
                                .borrow_mut()
                                .set_active_profile(id, profile.index);
                        }
                    }
                    ParamType::EnumProfile => {
                        if let Some(profile) = route::profile_from_pod(param) {
                            building.graph.borrow_mut().upsert_profile(id, profile);
                        }
                    }
                    ParamType::PropInfo => {
                        if let Some(codecs) = route::bluetooth_codecs_from_pod(param) {
                            building.graph.borrow_mut().set_bluetooth_codecs(id, codecs);
                        }
                    }
                    ParamType::Props => {
                        if let Some(codec) = route::bluetooth_codec_from_pod(param) {
                            building.graph.borrow_mut().set_bluetooth_codec(id, codec);
                        }
                    }
                    _ => return,
                }
                building.changed(&core);
            }
        })
        .register();
    device.subscribe_params(params);
    for kind in params {
        device.enum_params(0, Some(*kind), 0, u32::MAX);
    }
    building.watched.borrow_mut().insert(
        id,
        Watched::Device {
            _listener: listener,
            proxy: device,
        },
    );
}

/// Follow which output and input everything uses by default.
///
/// The **current** keys, not the configured ones: `default.audio.sink` is what
/// the session manager settled on and therefore what is true right now, while
/// `default.configured.audio.sink` is what somebody asked for and may name a
/// device that is not plugged in. Reading the wish instead of the fact is how a
/// card would claim a headset that is in a drawer.
fn watch_defaults(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |subject, key, _type, value| {
                match key {
                    Some("default.audio.sink") => {
                        let name = value.and_then(named_in_json);
                        building.graph.borrow_mut().set_default_sink(name);
                    }
                    Some("default.audio.source") => {
                        let name = value.and_then(named_in_json);
                        building.graph.borrow_mut().set_default_source(name);
                    }
                    // **Where a stream has been told to play**, which is not the
                    // property it opened with: this is the key everything that
                    // moves a stream writes (this crate, `wpctl`, the session
                    // manager's own restore), and the node's own
                    // `target.object` never changes when it is written. A card
                    // reading the property alone marked the device somebody had
                    // just moved the sound off, and the row would have come back
                    // saying so on the next reading.
                    //
                    // A bare string here, not the `{"name":…}` shape the default
                    // keys carry: measured as `value:'-1'` and as a plain node
                    // name. `target.node` is the deprecated spelling and is left
                    // alone.
                    Some("target.object") => {
                        building
                            .graph
                            .borrow_mut()
                            .set_target(subject, value.map(str::to_owned));
                    }
                    _ => return 0,
                }
                building.changed(&core);
                0
            }
        })
        .register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "default",
        },
    );
}

/// Follow WirePlumber's settings. `sm-settings` lists every one, defaults
/// included, and changes as they are written.
fn watch_settings(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |_subject, key, _type, value| {
                // No key clears the whole object, which only WirePlumber
                // leaving does.
                let Some(key) = key else {
                    return 0;
                };
                building
                    .graph
                    .borrow_mut()
                    .set_setting(key, value.map(str::to_owned));
                building.changed(&core);
                0
            }
        })
        .register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "sm-settings",
        },
    );
}

/// The key where WirePlumber keeps the level of notification sounds, which
/// pavucontrol calls System Sounds.
const SYSTEM_SOUNDS: &str = "restore.stream.Output/Audio.media.role:Notification";

/// Follow the level the session manager gives notification sounds.
fn watch_route_settings(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |_subject, key, _type, value| {
                // No key clears the whole object.
                if key.is_some_and(|key| key != SYSTEM_SOUNDS) {
                    return 0;
                }
                building
                    .graph
                    .borrow_mut()
                    .set_system_sounds(value.and_then(crate::Volume::from_stored));
                building.changed(&core);
                0
            }
        })
        .register();
    building
        .graph
        .borrow_mut()
        .set_route_settings(Some(global.id));
    building.changed(core);
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "route-settings",
        },
    );
}

/// Store the level of notification sounds; WirePlumber gives it to every new
/// one.
fn write_system_sounds(building: &Building, level: Option<crate::Volume>) {
    let Some(level) = level else {
        log::info!("audio: the server keeps no level for notification sounds");
        return;
    };
    with_metadata(building, "route-settings", |metadata| {
        metadata.set_property(
            0,
            SYSTEM_SOUNDS,
            Some("Spa:String:JSON"),
            Some(&level.stored()),
        );
    });
}

/// Keep a metadata object to write to, without reading it.
fn hold_metadata(
    building: &Building,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    name: &'static str,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata.add_listener_local().register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name,
        },
    );
}

/// The metadata carries `{"name":"alsa_output…"}` rather than a bare name.
///
/// Parsed by hand because it is one field of one shape, and the alternative is
/// a JSON dependency in a crate that otherwise has three. Any client names its
/// nodes, so the name is read and written with JSON's escapes.
fn named_in_json(value: &str) -> Option<String> {
    let (_, rest) = value.split_once("\"name\"")?;
    let (_, rest) = rest.split_once(':')?;
    let mut rest = rest.trim_start().strip_prefix('"')?.chars();
    let mut name = String::new();
    loop {
        match rest.next()? {
            '"' => return Some(name),
            '\\' => name.push(match rest.next()? {
                'b' => '\u{8}',
                'f' => '\u{c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let high = hex_unit(&mut rest)?;
                    let code = if (0xd800..0xdc00).contains(&high) {
                        let low = (rest.next()? == '\\' && rest.next()? == 'u')
                            .then(|| hex_unit(&mut rest))??;
                        if !(0xdc00..0xe000).contains(&low) {
                            return None;
                        }
                        0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                    } else {
                        high
                    };
                    char::from_u32(code)?
                }
                other => other,
            }),
            letter => name.push(letter),
        }
    }
}

/// The four hexadecimal digits of a `\\u` escape.
fn hex_unit(rest: &mut std::str::Chars<'_>) -> Option<u32> {
    let digits: String = rest.take(4).collect();
    if digits.len() != 4 {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok()
}

/// `text` as a JSON string, quotes included.
fn json_string(text: &str) -> String {
    let mut quoted = String::from('"');
    for letter in text.chars() {
        match letter {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            letter if letter.is_control() => {
                quoted.push_str(&format!("\\u{:04x}", u32::from(letter)));
            }
            letter => quoted.push(letter),
        }
    }
    quoted.push('"');
    quoted
}

/// A program's name, out of the wrapper that is answering for it.
///
/// A program using the old ALSA interface never speaks to the sound server itself: a
/// compatibility layer does, and it announces its own name with the program's in
/// brackets. So every surface that names a programme would say "ALSA plug-in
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
        kind: NodeKind::of(props.get(*pw::keys::MEDIA_CLASS)),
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
    use super::{json_string, named_in_json, out_of_the_plumbing};

    #[test]
    fn a_default_name_survives_json() {
        for name in [
            "alsa_output.pci",
            r#"a","name":"b"#,
            "back\\slash",
            "tab\there",
            "😀",
        ] {
            let value = format!("{{\"name\":{}}}", json_string(name));
            assert_eq!(named_in_json(&value).as_deref(), Some(name), "{value}");
        }
        assert_eq!(
            named_in_json(r#"{ "name": "a\u00e9\ud83d\ude00" }"#).as_deref(),
            Some("aé😀")
        );
        assert_eq!(named_in_json(r#"{"name":"cut"#), None);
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
