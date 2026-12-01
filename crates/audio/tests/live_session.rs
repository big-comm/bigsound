// SPDX-License-Identifier: GPL-3.0-or-later
//! The core against a real PipeWire: the private one, never the machine's.
//!
//! ```text
//! scripts/audio-session.sh --fixtures cargo test -p bigsound-audio --test live_session -- --ignored
//! ```
//!
//! Ignored by default, so a plain `cargo test` reports them as not run rather
//! than as passed. Asked for outside that harness they fail without touching
//! anything: a test that drives audio has no business running against whatever
//! the person is listening to, and the session variable is the only proof it is
//! not.
//!
//! **One test, with the restart last.** Stopping the daemon ends the session
//! the harness built: WirePlumber, pipewire-pulse and the fixtures go with it,
//! and the daemon the test starts in its place dies with the test. A second
//! test run after it in the same session waits for fixtures that are gone, so
//! every scenario that needs them runs before the restart.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use std::sync::mpsc;

use bigsound_audio::{
    AudioCommand, AudioConnection, AudioEvent, Connected, Graph, GraphExtension, Identity,
    NodeKind, NodeState, PortDirection,
};

/// Not BigSound's words, so a check that passes only for BigSound's own
/// names fails: the meter and the tone carry these.
const TESTED: Identity = Identity {
    app_id: "org.example.LiveSession",
    app_name: "LiveSession",
    meter_name: "live-session.meter",
};

/// A boolean WirePlumber setting every session lists, default included.
const MONO: &str = "node.features.audio.mono";

/// Generous: the point is to fail rather than hang, not to measure latency.
const PATIENCE: Duration = Duration::from_secs(10);

/// A process this test started in the private session, killed again however
/// the test ends. The harness removes the session's runtime directory on exit,
/// so a client that outlives a killed test runner loses its server with it.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(argv: &[&str]) -> Daemon {
    let child = Command::new(argv[0])
        .args(&argv[1..])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("{} does not start: {error}", argv[0]));
    Daemon(child)
}

/// The private daemon's pid, which `scripts/audio-session.sh` exports, once
/// it names a running `pipewire` serving this test's runtime directory.
///
/// # Panics
/// Outside that harness, or when the pid no longer names its daemon, before
/// anything reaches the person's own session.
fn private_pipewire() -> u32 {
    let pid: u32 = std::env::var("AUDIO_SESSION_PIPEWIRE_PID")
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .expect("not inside scripts/audio-session.sh --fixtures");
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .unwrap_or_else(|error| panic!("the private daemon {pid} is gone: {error}"));
    assert_eq!(
        exe.file_name().and_then(|name| name.to_str()),
        Some("pipewire"),
        "pid {pid} is {exe:?}, not the private daemon"
    );
    assert!(
        std::env::var_os("PIPEWIRE_REMOTE").is_none(),
        "PIPEWIRE_REMOTE would send this test to another server"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "kept: a procfs file of the daemon just checked, never a FIFO; this crate has no big_os_kit"
    )]
    let environ = std::fs::read(format!("/proc/{pid}/environ"))
        .unwrap_or_else(|error| panic!("the private daemon {pid} is gone: {error}"));
    let served = environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(b"XDG_RUNTIME_DIR="));
    let ours = std::env::var("XDG_RUNTIME_DIR").expect("the harness sets XDG_RUNTIME_DIR");
    assert_eq!(
        served,
        Some(ours.as_bytes()),
        "pid {pid} serves another runtime directory than {ours}"
    );
    pid
}

/// Read events until one satisfies `wanted`, or give up.
fn wait_for<T>(
    audio: &AudioConnection,
    what: &str,
    mut wanted: impl FnMut(AudioEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + PATIENCE;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match audio.events.recv_timeout(left) {
            Ok(event) => {
                if let Some(found) = wanted(event) {
                    return found;
                }
            }
            Err(why) => panic!("waiting for {what}: {why}"),
        }
    }
    panic!("waited {PATIENCE:?} for {what} and it never came");
}

fn wait_for_graph(audio: &AudioConnection, what: &str, ready: impl Fn(&Graph) -> bool) -> Graph {
    wait_for(audio, what, |event| match event {
        AudioEvent::Graph(graph) if ready(&graph) => Some(graph),
        _ => None,
    })
}

fn named<'a>(graph: &'a Graph, name: &str) -> Option<&'a bigsound_audio::Node> {
    graph.nodes().find(|node| node.name == name)
}

/// Ask something outside this process what the server thinks. Our own model
/// agreeing with itself proves nothing about a write.
fn witness(argv: &[&str]) -> String {
    let output = Command::new(argv[0])
        .args(&argv[1..])
        .output()
        .unwrap_or_else(|error| panic!("{} does not run: {error}", argv[0]));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// `pw-dump`'s description of the object numbered `id`.
///
/// **Picked out by id, not taken first.** `pw-dump N` lists every object
/// whose id or `object.serial` is N (`object_matches` in pw-dump.c), and a
/// client registered just before a node often has a serial equal to the
/// node's id: it then comes first and the node second.
fn dumped_object(id: u32) -> serde_json::Value {
    let dump: serde_json::Value =
        serde_json::from_str(&witness(&["pw-dump", &id.to_string()])).expect("pw-dump JSON");
    dump.as_array()
        .and_then(|objects| objects.iter().find(|object| object["id"] == id))
        .cloned()
        .unwrap_or_else(|| panic!("pw-dump lists no object {id}: {dump}"))
}

/// The witness's own number for a sink, in percent. `pactl` prints the same
/// cubic percentage a person sees, which is what the mixer writes in.
fn witnessed_percent(sink: &str) -> f64 {
    let line = witness(&["pactl", "get-sink-volume", sink]);
    let percent = line
        .split('/')
        .nth(1)
        .unwrap_or_default()
        .trim()
        .trim_end_matches('%');
    percent
        .parse()
        .unwrap_or_else(|_| panic!("no percentage in {line:?}"))
}

#[test]
#[ignore = "needs scripts/audio-session.sh"]
fn core_survives_pipewire_restart() {
    let daemon_pid = private_pipewire();

    // One settled reading already names the default the fixtures set.
    let once = bigsound_audio::read_once(TESTED, Duration::from_secs(5))
        .expect("the private server answers");
    assert_eq!(
        once.default_sink().map(|node| node.name.as_str()),
        Some("test_speakers")
    );

    let (seen_tx, seen) = mpsc::channel();
    let audio = AudioConnection::spawn_extended(TESTED, move || Probe {
        seen: seen_tx,
        links: Vec::new(),
    });
    let (graph, speakers, hdmi) = fixtures_read(&audio);
    server_version_read(&graph);
    named_metadata_written(&audio, &graph);
    settings_and_monitor_writes_land(&audio, &graph, speakers);
    level_and_mute_land(&audio, speakers);
    let (_player, player) = player_pinned(&audio, speakers, hdmi);
    health_read_and_stopped();
    let graph = player_unpinned(&audio, player, hdmi);
    extension_wires_and_points(&audio, &seen, player, speakers, hdmi);
    extension_undoes_on_leaving(&audio, player, speakers, hdmi);
    let (_recorder, recorder, microphone) = recorder_named(&audio, &graph);
    recorder_moved(&audio, recorder, speakers, microphone);
    tone_on_one_channel(&audio, hdmi);
    meters_close(&audio);

    // Scenario J: the server goes away and comes back. The old ids are handed
    // out again to different objects, so the reading has to be rebuilt and not
    // merged.
    let (_, signal) = bigsound_audio::stopper();
    let watching =
        std::thread::spawn(move || bigsound_audio::watch_health(Duration::from_secs(60), signal));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(private_pipewire(), daemon_pid);
    let killed = Command::new("kill")
        .arg(daemon_pid.to_string())
        .status()
        .expect("kill runs");
    assert!(
        killed.success(),
        "the private daemon should be ours to stop"
    );

    wait_for(&audio, "the outage to be reported", |event| {
        matches!(event, AudioEvent::Unavailable { .. }).then_some(())
    });
    let measured = watching.join().expect("the watch does not panic");
    assert!(
        measured.is_err(),
        "a window the server left is no measurement: {measured:?}"
    );

    let _daemon = pipewire_again();

    // The fixtures died with the first daemon, so a graph that still lists them
    // is a graph that was merged into instead of rebuilt.
    let rebuilt = wait_for_graph(&audio, "the graph to come back", |graph| {
        graph.nodes().count() > 0
    });
    assert!(
        named(&rebuilt, "test_speakers").is_none(),
        "the fixtures went with the daemon; this reading still has {} of them",
        rebuilt.nodes().count()
    );

    // The extension heard the outage, and hears its owner leave while the new
    // server still answers: undo first, then the connection goes.
    drop(audio);
    let seen: Vec<Seen> = seen
        .try_iter()
        .filter(|seen| !matches!(seen, Seen::Settled { .. }))
        .collect();
    assert_eq!(
        seen,
        [Seen::Disconnected, Seen::ShuttingDown, Seen::Disconnected]
    );
}

/// What the probe extension saw, sent from the PipeWire thread.
#[derive(Debug, PartialEq)]
enum Seen {
    /// A burst ended; whether its reading had the fixtures.
    Settled {
        fixtures: bool,
    },
    Disconnected,
    ShuttingDown,
}

/// What the test asks the probe extension to do.
enum Ask {
    /// Link each output port of one node to the input port of the same
    /// channel of another, on the probe's own proxies.
    Wire { from: u32, to: u32 },
    /// Drop those links.
    Unwire,
    /// Point a stream at a node by name, or back at the default.
    Point {
        stream: u32,
        at: Option<&'static str>,
    },
}

/// An extension that does what BigDesktop's screen share does with the
/// connection (links of its own, a target by name) and reports every call.
struct Probe {
    seen: mpsc::Sender<Seen>,
    links: Vec<pipewire::link::Link>,
}

impl GraphExtension for Probe {
    fn settle(&mut self, connected: &Connected<'_>) {
        let fixtures = named(connected.graph(), "test_speakers").is_some();
        let _ = self.seen.send(Seen::Settled { fixtures });
    }

    fn command(&mut self, connected: &Connected<'_>, command: Box<dyn std::any::Any + Send>) {
        let ask = command
            .downcast::<Ask>()
            .expect("only the test sends commands");
        match *ask {
            Ask::Wire { from, to } => {
                let graph = connected.graph();
                for out in graph
                    .ports_of(from)
                    .filter(|port| port.direction == PortDirection::Output)
                {
                    let Some(into) = graph.ports_of(to).find(|port| {
                        port.direction == PortDirection::Input && port.channel == out.channel
                    }) else {
                        continue;
                    };
                    let mut props = pipewire::properties::PropertiesBox::new();
                    props.insert("link.output.node", from.to_string());
                    props.insert("link.output.port", out.id.to_string());
                    props.insert("link.input.node", to.to_string());
                    props.insert("link.input.port", into.id.to_string());
                    let link = connected
                        .core()
                        .create_object::<pipewire::link::Link>("link-factory", &props)
                        .expect("the server makes a link");
                    self.links.push(link);
                }
            }
            Ask::Unwire => self.links.clear(),
            Ask::Point { stream, at } => connected.set_target(stream, at),
        }
    }

    fn disconnected(&mut self) {
        self.links.clear();
        let _ = self.seen.send(Seen::Disconnected);
    }

    fn shutting_down(&mut self, _connected: &Connected<'_>) {
        let _ = self.seen.send(Seen::ShuttingDown);
    }
}

/// The extension saw the fixtures' reading before it was sent, links a
/// player into a second sink on its own proxies and lets go of them, and
/// points the player at a sink by name and back at the default.
fn extension_wires_and_points(
    audio: &AudioConnection,
    seen: &mpsc::Receiver<Seen>,
    player: u32,
    speakers: u32,
    hdmi: u32,
) {
    assert!(
        seen.try_iter()
            .any(|seen| seen == Seen::Settled { fixtures: true }),
        "settle runs on each reading before it is sent"
    );
    let ask = |ask: Ask| audio.send(AudioCommand::Extension(Box::new(ask)));
    let into = |graph: &Graph, sink: u32| {
        graph
            .links_out_of(player)
            .any(|link| link.input_node == sink)
    };

    ask(Ask::Wire {
        from: player,
        to: speakers,
    });
    wait_for_graph(audio, "the extension's links", |graph| {
        into(graph, speakers) && into(graph, hdmi)
    });
    ask(Ask::Unwire);
    wait_for_graph(audio, "the extension's links gone", |graph| {
        !into(graph, speakers) && into(graph, hdmi)
    });

    ask(Ask::Point {
        stream: player,
        at: Some("test_speakers"),
    });
    wait_for_graph(audio, "the player on the named sink", |graph| {
        into(graph, speakers) && !into(graph, hdmi)
    });
    ask(Ask::Point {
        stream: player,
        at: None,
    });
    wait_for_graph(audio, "the player back on the default", |graph| {
        !into(graph, speakers) && into(graph, hdmi)
    });
}

/// An extension that moves one player to the speakers as its connection is
/// dropped, and does nothing else.
struct Leaving {
    player: u32,
}

impl GraphExtension for Leaving {
    fn settle(&mut self, _connected: &Connected<'_>) {}

    fn command(&mut self, _connected: &Connected<'_>, _command: Box<dyn std::any::Any + Send>) {}

    fn disconnected(&mut self) {}

    fn shutting_down(&mut self, connected: &Connected<'_>) {
        connected.set_target(self.player, Some("test_speakers"));
    }
}

/// What an extension writes while its owner leaves reaches the server: the
/// connection is not dropped with the write still queued in it.
fn extension_undoes_on_leaving(audio: &AudioConnection, player: u32, speakers: u32, hdmi: u32) {
    let leaving = AudioConnection::spawn_extended(TESTED, move || Leaving { player });
    wait_for_graph(&leaving, "the second connection's reading", |graph| {
        graph.node(player).is_some()
    });
    drop(leaving);
    let into = |graph: &Graph, sink: u32| {
        graph
            .links_out_of(player)
            .any(|link| link.input_node == sink)
    };
    wait_for_graph(audio, "the leaving extension's last write", |graph| {
        into(graph, speakers) && !into(graph, hdmi)
    });
    audio.send(AudioCommand::PlayOn {
        stream: player,
        device: None,
    });
    wait_for_graph(audio, "the player back on the default", |graph| {
        !into(graph, speakers) && into(graph, hdmi)
    });
}

/// A daemon in place of the one just stopped.
///
/// The socket's lock can outlive the outage report by a moment, and a daemon
/// started inside that moment exits at once with "unable to lock lockfile",
/// which left the test waiting for a graph no server would send. So one is
/// started until one stays up.
fn pipewire_again() -> Daemon {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let mut daemon = spawn(&["pipewire"]);
        std::thread::sleep(Duration::from_millis(200));
        match daemon.0.try_wait() {
            Ok(None) => return daemon,
            Ok(Some(status)) => assert!(
                Instant::now() < deadline,
                "pipewire would not start again: {status}"
            ),
            Err(error) => panic!("pipewire's state is unreadable: {error}"),
        }
    }
}

/// The server's version as its core announced it, which `pw-dump` reads from
/// the same core.
fn server_version_read(graph: &Graph) {
    assert_eq!(
        graph.server_version(),
        dumped_object(0)["info"]["version"].as_str()
    );
}

/// The harness's fixtures as the crate reads them: that reading, and the two
/// sinks' ids.
fn fixtures_read(audio: &AudioConnection) -> (Graph, u32, u32) {
    // Including the default and the settings, because metadata answers a
    // roundtrip after the registry does and the first reading is real but
    // incomplete.
    let graph = wait_for_graph(audio, "the fixtures", |graph| {
        named(graph, "test_speakers").is_some()
            && named(graph, "test_mic").is_some()
            && graph.default_sink().is_some()
            && graph.setting(MONO).is_some()
    });

    let speakers = named(&graph, "test_speakers").expect("waited for it");
    assert_eq!(speakers.kind, NodeKind::Sink);
    assert_eq!(
        speakers.label, "Test Speakers",
        "the description is the label"
    );
    assert_eq!(
        named(&graph, "test_hdmi").map(|node| node.kind),
        Some(NodeKind::Sink)
    );
    assert_eq!(
        named(&graph, "test_mic").map(|node| node.kind),
        Some(NodeKind::Source)
    );
    assert!(
        speakers.serial.is_some(),
        "object.serial is the identity that survives id reuse"
    );
    // Nothing is playing, so nothing may claim to be. The fixtures' far ends must
    // not autoconnect, or the graph reads "in use".
    assert!(
        !graph.is_in_use(speakers.id),
        "a sink with no player is not in use"
    );

    // The harness picked the default, and the metadata is where that is said.
    assert_eq!(
        graph.default_sink().map(|node| node.name.as_str()),
        Some("test_speakers")
    );
    // A loopback has no card, so its level lives on the node itself. The route
    // half of the same question needs real hardware and is checked against
    // `wpctl` on a machine that has some.
    let level = graph
        .volume_of(speakers.id)
        .expect("a fresh sink has a level");
    assert!(
        (level.percent() - 100.0).abs() < 0.5,
        "a fixture starts at full, not at {:.1}%",
        level.percent()
    );
    assert!(graph.route_of(speakers.id).is_none(), "no card, no route");
    // The state arrives in an event of its own, after the properties. Without it
    // a card cannot tell "in use" from "playing".
    assert_ne!(
        speakers.state,
        NodeState::Unknown,
        "the sink never said what it was doing"
    );
    let ids = (
        speakers.id,
        named(&graph, "test_hdmi").expect("a second sink").id,
    );
    (graph, ids.0, ids.1)
}

/// Writing a level, and asking somebody else whether it landed; then silence,
/// which must not lose the level it comes back to.
fn level_and_mute_land(audio: &AudioConnection, speakers: u32) {
    audio.send(AudioCommand::SetVolume {
        node: speakers,
        percent: 50.0,
    });
    let graph = wait_for_graph(audio, "the new level", |graph| {
        graph
            .volume_of(speakers)
            .is_some_and(|level| (level.percent() - 50.0).abs() < 1.0)
    });
    let outside = witnessed_percent("test_speakers");
    assert!(
        (outside - 50.0).abs() < 1.5,
        "we say {:.1}% and pactl says {outside:.1}%",
        graph.volume_of(speakers).expect("a level").percent()
    );

    audio.send(AudioCommand::SetMuted {
        node: speakers,
        muted: true,
    });
    let graph = wait_for_graph(audio, "the mute", |graph| {
        graph.volume_of(speakers).is_some_and(|level| level.muted)
    });
    assert_eq!(
        witness(&["pactl", "get-sink-mute", "test_speakers"]),
        "Mute: yes"
    );
    assert!(
        (graph.volume_of(speakers).expect("a level").percent() - 50.0).abs() < 1.0,
        "muting is not turning down"
    );

    // An unmute and a level sent before the server answers either: each
    // write carries its own part, so the level does not mute it again.
    audio.send(AudioCommand::SetMuted {
        node: speakers,
        muted: false,
    });
    audio.send(AudioCommand::SetVolume {
        node: speakers,
        percent: 40.0,
    });
    let graph = wait_for_graph(audio, "the level after the unmute", |graph| {
        graph
            .volume_of(speakers)
            .is_some_and(|level| (level.percent() - 40.0).abs() < 1.0)
    });
    assert_eq!(
        witness(&["pactl", "get-sink-mute", "test_speakers"]),
        "Mute: no"
    );

    // A command read from another connection's graph is dropped: its ids
    // could name other objects now.
    audio.send(AudioCommand::Within {
        generation: graph.generation() + 1,
        command: Box::new(AudioCommand::SetVolume {
            node: speakers,
            percent: 10.0,
        }),
    });
    audio.send(AudioCommand::Roundtrip);
    wait_for(audio, "the roundtrip", |event| {
        matches!(event, AudioEvent::RoundtripDone).then_some(())
    });
    assert!(
        (witnessed_percent("test_speakers") - 40.0).abs() < 1.5,
        "a command of another connection was applied"
    );
}

/// The default output moved to the HDMI sink, and a player that follows it sent
/// to the speakers instead. The player runs until the handle drops.
fn player_pinned(audio: &AudioConnection, speakers: u32, hdmi: u32) -> (Daemon, u32) {
    // The default output, which is a write to the metadata and not to a node.
    audio.send(AudioCommand::SetDefaultSink { node: hdmi });
    wait_for_graph(audio, "the new default", |graph| {
        graph.default_sink().map(|node| node.id) == Some(hdmi)
    });
    assert_eq!(witness(&["pactl", "get-default-sink"]), "test_hdmi");

    // Sending one program somewhere. A player that follows the default is
    // moved to the other sink, and the proof is the link, not our own record of
    // having asked.
    let running = spawn(&[
        "pw-loopback",
        "--playback-props=node.name=test.player media.class=Stream/Output/Audio",
    ]);
    let graph = wait_for_graph(audio, "the player to connect", |graph| {
        named(graph, "test.player")
            .is_some_and(|player| graph.links_out_of(player.id).next().is_some())
    });
    let player = named(&graph, "test.player").expect("waited for it").id;
    assert!(
        graph
            .links_out_of(player)
            .all(|link| link.input_node == hdmi),
        "a new player follows the default output, which is now the HDMI one"
    );

    audio.send(AudioCommand::PlayOn {
        stream: player,
        device: Some(speakers),
    });
    let graph = wait_for_graph(audio, "the player to move", |graph| {
        graph
            .links_out_of(player)
            .next()
            .is_some_and(|link| link.input_node == speakers)
    });
    assert!(
        graph
            .links_out_of(player)
            .all(|link| link.input_node == speakers),
        "moved whole, not one channel at a time"
    );
    // And the witness sees a stream on the sink we named.
    let playing = witness(&["pactl", "list", "short", "sink-inputs"]);
    assert!(!playing.is_empty(), "pactl sees no stream at all");
    assert_eq!(graph.pinned_to(player), Some(speakers));
    target_remembered("test_speakers");
    format_read(audio, speakers);
    (running, player)
}

/// The Profiler's timings while the player plays: cycles with a driver
/// pacing them and the speakers among the followers, by their description,
/// and a stop that ends a long window at once.
fn health_read_and_stopped() {
    let (_, signal) = bigsound_audio::stopper();
    let health = bigsound_audio::watch_health(Duration::from_secs(1), signal)
        .expect("the private server publishes its Profiler");
    assert!(health.cycles > 0, "a playing graph runs cycles");
    assert!(
        health.nodes.iter().any(|node| node.driver)
            && health
                .nodes
                .iter()
                .any(|node| !node.driver && node.name == "Test Speakers"),
        "a driver paces the speakers: {:?}",
        health.nodes
    );
    let (stop, signal) = bigsound_audio::stopper();
    let started = Instant::now();
    let watching =
        std::thread::spawn(move || bigsound_audio::watch_health(Duration::from_secs(60), signal));
    std::thread::sleep(Duration::from_millis(200));
    stop.stop();
    watching
        .join()
        .expect("the watch does not panic")
        .expect("a stopped watch hands back what it saw");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "stopped after {:?}",
        started.elapsed()
    );
}

/// A sink that plays has a format, and it is the one `pw-dump` reads from the
/// same server.
fn format_read(audio: &AudioConnection, speakers: u32) {
    let graph = wait_for_graph(audio, "the speakers' format", |graph| {
        graph
            .node(speakers)
            .is_some_and(|node| node.format.is_some())
    });
    let format = graph
        .node(speakers)
        .and_then(|node| node.format.clone())
        .expect("waited for it");
    let dumped = &dumped_object(speakers)["info"]["params"]["Format"][0];
    assert_eq!(
        (
            Some(format.sample_format.as_str()),
            Some(u64::from(format.channels)),
            format.rate.map(u64::from)
        ),
        (
            dumped["format"].as_str(),
            dumped["channels"].as_u64(),
            dumped["rate"].as_u64()
        ),
        "our format and pw-dump's"
    );
}

/// WirePlumber keeps the choice for the next time the program plays. It
/// resolves the written target by serial; a name is saved as no target.
#[expect(
    clippy::disallowed_methods,
    reason = "WirePlumber's own state file in the harness's directory"
)]
fn target_remembered(sink: &str) {
    let remembered = std::env::var("XDG_STATE_HOME").expect("the harness sets it")
        + "/wireplumber/stream-properties";
    let deadline = Instant::now() + PATIENCE;
    while !std::fs::read_to_string(&remembered).is_ok_and(|saved| saved.contains(sink)) {
        assert!(
            Instant::now() < deadline,
            "WirePlumber never saved the target: {:?}",
            std::fs::read_to_string(&remembered)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Back to following the default output, which is still the HDMI one.
fn player_unpinned(audio: &AudioConnection, player: u32, hdmi: u32) -> Graph {
    audio.send(AudioCommand::PlayOn {
        stream: player,
        device: None,
    });
    let graph = wait_for_graph(audio, "the player to follow the default", |graph| {
        graph
            .links_out_of(player)
            .next()
            .is_some_and(|link| link.input_node == hdmi)
    });
    assert_eq!(graph.pinned_to(player), None);
    graph
}

/// Who is recording, before and after a recorder starts on the fixture
/// microphone. The recorder runs until the handle drops; with it, its node and
/// the microphone's.
fn recorder_named(audio: &AudioConnection, graph: &Graph) -> (Daemon, u32, u32) {
    // The fixtures are loopbacks, so their own capture sides carry a
    // `node.link-group` and must not be counted: that is the same exclusion that
    // stops an echo canceler from claiming to be a recorder.
    assert!(
        graph.recordings(&TESTED).is_empty(),
        "a loopback's own input is the graph being wired, not somebody recording"
    );

    let running = spawn(&["pw-record", "--target=test_mic", "/dev/null"]);
    // Wired, not merely present: a stream appears in the graph a moment before
    // its links do, and in that moment the right answer about it is `Nothing`.
    let graph = wait_for_graph(audio, "the recorder to be wired", |graph| {
        graph
            .recordings(&TESTED)
            .iter()
            .any(|found| found.origin != bigsound_audio::Origin::Nothing)
    });
    let recordings = graph.recordings(&TESTED);
    assert_eq!(
        recordings.len(),
        1,
        "one recorder, not one per hop: {recordings:?}"
    );
    // A fixture source has no card behind it, so the right answer is that it is
    // virtual rather than a microphone; the microphone case needs real hardware
    // and is held by the unit tests, including this machine's own filter chain.
    assert_eq!(
        recordings[0].origin,
        bigsound_audio::Origin::Virtual(String::from("Test Microphone"))
    );
    assert_eq!(
        recordings[0].chain.first().map(String::as_str),
        Some("Test Microphone")
    );
    let microphone = named(&graph, "test_mic").expect("the fixture source").id;
    (running, recordings[0].id, microphone)
}

/// The recorder hears what the speakers play instead: their monitor, which is
/// the sink itself as a capture target. And back to the default input, the only
/// source there is.
fn recorder_moved(audio: &AudioConnection, recorder: u32, speakers: u32, microphone: u32) {
    audio.send(AudioCommand::RecordFrom {
        stream: recorder,
        device: Some(speakers),
    });
    let graph = wait_for_graph(audio, "the recorder to hear the speakers", |graph| {
        graph
            .links_into(recorder)
            .next()
            .is_some_and(|link| link.output_node == speakers)
    });
    assert!(graph.reads_a_monitor(recorder));
    assert!(graph.has_monitor(speakers));
    assert_eq!(graph.pinned_to(recorder), Some(speakers));

    audio.send(AudioCommand::RecordFrom {
        stream: recorder,
        device: None,
    });
    let graph = wait_for_graph(audio, "the recorder to follow the default", |graph| {
        graph
            .links_into(recorder)
            .next()
            .is_some_and(|link| link.output_node == microphone)
    });
    assert_eq!(graph.pinned_to(recorder), None);
}

/// A tone on the right channel of the default output, heard by its meter and
/// loudest in its band of the spectrum: one link, into the FR port alone,
/// gone again by itself. WirePlumber rewrites a stream aimed at the default
/// output into one following the default, the case to hold both to.
fn tone_on_one_channel(audio: &AudioConnection, hdmi: u32) {
    audio.send(AudioCommand::WatchLevels {
        nodes: vec![(hdmi, true)],
    });
    #[cfg(feature = "spectrum")]
    audio.send(AudioCommand::WatchSpectrum { node: Some(hdmi) });
    audio.send(AudioCommand::TestTone {
        device: hdmi,
        position: pipewire::spa::sys::SPA_AUDIO_CHANNEL_FR,
    });
    let graph = wait_for_graph(audio, "the tone to be linked", |graph| {
        named(graph, bigsound_audio::TEST_TONE_NODE)
            .is_some_and(|tone| graph.links_out_of(tone.id).next().is_some())
    });
    let tone = named(&graph, bigsound_audio::TEST_TONE_NODE).expect("waited for it");
    let channels: Vec<Option<&str>> = graph
        .links_out_of(tone.id)
        .map(|link| {
            assert_eq!(link.input_node, hdmi);
            graph
                .port(link.input_port)
                .and_then(|port| port.channel.as_deref())
        })
        .collect();
    assert_eq!(channels, vec![Some("FR")]);
    assert!(tone.is_ours(&TESTED));
    wait_for(audio, "the tone on the default output's meter", |event| {
        matches!(event, AudioEvent::Level { node, peak } if node == hdmi && peak > 0.1)
            .then_some(())
    });
    #[cfg(feature = "spectrum")]
    {
        let tone_band = (0..bigsound_audio::SPECTRUM_BANDS)
            .find(|&band| {
                let (low, high) = bigsound_audio::spectrum_band_hz(band);
                (low..high).contains(&440.0)
            })
            .expect("440 Hz is in the spectrum's range");
        wait_for(
            audio,
            "the tone loudest in its band of the spectrum",
            |event| {
                let AudioEvent::Spectrum { node, bands } = event else {
                    return None;
                };
                let loudest = (0..bands.len()).max_by(|a, b| bands[*a].total_cmp(&bands[*b]))?;
                (node == hdmi && loudest == tone_band && bands[loudest] > -40.0).then_some(())
            },
        );
        audio.send(AudioCommand::WatchSpectrum { node: None });
    }
    wait_for_graph(audio, "the tone to stop by itself", |graph| {
        named(graph, bigsound_audio::TEST_TONE_NODE).is_none()
    });
}

/// An empty list closes every tap, and a meter whose output is unplugged goes
/// with it. Moved to the default output instead, it would report that output's
/// level under the old node.
fn meters_close(audio: &AudioConnection) {
    audio.send(AudioCommand::WatchLevels { nodes: Vec::new() });
    wait_for_graph(audio, "the meter to close", |graph| {
        named(graph, TESTED.meter_name).is_none()
    });

    let unplugged = spawn(&[
        "pw-loopback",
        "--capture-props=media.class=Audio/Sink node.name=test_unplugged",
        "--playback-props=node.passive=true node.autoconnect=false",
    ]);
    let graph = wait_for_graph(audio, "the output to unplug", |graph| {
        named(graph, "test_unplugged").is_some()
    });
    let output = named(&graph, "test_unplugged").expect("waited for it").id;
    audio.send(AudioCommand::WatchLevels {
        nodes: vec![(output, true)],
    });
    wait_for_graph(audio, "its meter to be linked", |graph| {
        named(graph, TESTED.meter_name).is_some_and(|meter| {
            graph
                .links_into(meter.id)
                .any(|link| link.output_node == output)
        })
    });
    drop(unplugged);
    wait_for_graph(audio, "the meter to go with its output", |graph| {
        named(graph, "test_unplugged").is_none() && named(graph, TESTED.meter_name).is_none()
    });
    audio.send(AudioCommand::WatchLevels { nodes: Vec::new() });
}

/// A setting is written where WirePlumber keeps it and read back from where its
/// scripts read it; silencing what an output plays for recording leaves the
/// output playing.
/// WirePlumber's `filters` metadata, which holds nothing at subject 0: a
/// key written there is read by nobody but this test.
const FILTERS: &str = "filters";
const PROBE: &str = "live-session.probe";

/// A named metadata object is read, an entry written lands where
/// `pw-metadata` sees it and comes back in a reading, and a roundtrip ends
/// after the reading that holds what the server said before it.
fn named_metadata_written(audio: &AudioConnection, graph: &Graph) {
    assert!(
        graph.metadata(FILTERS).is_some(),
        "WirePlumber's filters metadata is read"
    );
    assert!(graph.metadata("no-such-metadata").is_none());
    for value in [Some("written"), None] {
        audio.send(AudioCommand::SetMetadata {
            name: FILTERS.to_owned(),
            key: PROBE.to_owned(),
            value: value.map(str::to_owned),
        });
        wait_for_graph(audio, "the entry in a reading", |graph| {
            graph
                .metadata(FILTERS)
                .and_then(|entries| entries.get(PROBE))
                .map(String::as_str)
                == value
        });
        let seen = witness(&["pw-metadata", "-n", FILTERS, "0", PROBE]);
        assert_eq!(seen.contains("value:'written'"), value.is_some(), "{seen}");
        let read =
            bigsound_audio::read_metadata(TESTED, FILTERS, PATIENCE).expect("the graph answers");
        let read = read.expect("the filters metadata is there");
        assert_eq!(read.get(PROBE).map(String::as_str), value, "{read:?}");
    }
    let absent = bigsound_audio::read_metadata(TESTED, "no-such-metadata", PATIENCE);
    assert_eq!(absent, Ok(None));
    audio.send(AudioCommand::Roundtrip);
    wait_for(audio, "the roundtrip", |event| {
        matches!(event, AudioEvent::RoundtripDone).then_some(())
    });
}

fn settings_and_monitor_writes_land(audio: &AudioConnection, graph: &Graph, speakers: u32) {
    let mono = graph.setting(MONO).expect("the fixtures' reading has it");
    for value in [!mono, mono] {
        audio.send(AudioCommand::SetSetting {
            key: MONO.to_owned(),
            value,
        });
        wait_for_graph(audio, "the setting", |graph| {
            graph.setting(MONO) == Some(value)
        });
    }

    audio.send(AudioCommand::SetMonitorMuted {
        node: speakers,
        muted: true,
    });
    let graph = wait_for_graph(audio, "the monitor muted", |graph| {
        graph
            .monitor_volume_of(speakers)
            .is_some_and(|level| level.muted)
    });
    assert!(
        !graph.volume_of(speakers).expect("a level").muted,
        "the output itself keeps playing"
    );
    assert!(
        witness(&["pactl", "get-source-mute", "test_speakers.monitor"]).ends_with("yes"),
        "pactl sees the monitor muted"
    );
    audio.send(AudioCommand::SetMonitorMuted {
        node: speakers,
        muted: false,
    });
    wait_for_graph(audio, "the monitor back", |graph| {
        graph
            .monitor_volume_of(speakers)
            .is_some_and(|level| !level.muted)
    });
}
