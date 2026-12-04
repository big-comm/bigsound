// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn node(id: GlobalId, kind: NodeKind, name: &str) -> Node {
    Node {
        id,
        serial: Some(u64::from(id) + 1000),
        kind,
        name: name.to_owned(),
        label: name.to_owned(),
        ..Node::default()
    }
}

fn port(id: GlobalId, node_id: GlobalId, direction: PortDirection, monitor: bool) -> Port {
    Port {
        id,
        node_id,
        direction,
        monitor,
        channel: None,
    }
}

/// Firefox → speakers, and a recorder on the speakers' monitor port. The
/// recorder is reading an output; nothing here is a microphone.
fn playback_and_monitor() -> Graph {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::PlaybackStream, "firefox"));
    graph.upsert_node(node(2, NodeKind::Sink, "speakers"));
    graph.upsert_node(node(3, NodeKind::CaptureStream, "obs"));
    graph.upsert_port(port(10, 1, PortDirection::Output, false));
    graph.upsert_port(port(11, 2, PortDirection::Input, false));
    graph.upsert_port(port(12, 2, PortDirection::Output, true));
    graph.upsert_port(port(13, 3, PortDirection::Input, false));
    graph.upsert_link(Link {
        id: 20,
        output_node: 1,
        output_port: 10,
        input_node: 2,
        input_port: 11,
    });
    graph.upsert_link(Link {
        id: 21,
        output_node: 2,
        output_port: 12,
        input_node: 3,
        input_port: 13,
    });
    graph
}

#[test]
fn an_unchanged_level_is_no_change() {
    let mut graph = Graph::default();
    let level = Volume {
        channels: vec![0.5, 0.5],
        ..Volume::default()
    };
    assert!(graph.set_volume(7, level.clone()));
    assert!(!graph.set_volume(7, level.clone()));
    assert!(graph.set_volume(
        7,
        Volume {
            muted: true,
            ..level
        }
    ));
}

#[test]
fn sink_in_use_while_playing() {
    let mut graph = playback_and_monitor();
    assert!(graph.is_in_use(2));
    // The recorder is not use of the speakers; it is use of their output.
    assert!(!graph.is_in_use(3));
    graph.remove(1);
    assert!(!graph.is_in_use(2), "the player left and the sink is idle");
}

/// **The default install of this desktop.** BigLinux ships JamesDSP, so a
/// program's sound reaches the card through a filter chain rather than by a
/// direct link: `vem de jamesdsp_filter ← JamesDSP Sink ← Google Chrome`.
/// Asking for a stream wired straight in would answer "not in use", so the output
/// the person is listening to would show no level, say nothing about playing,
/// and be the first thing folded away when the list grows.
#[test]
fn filtered_sink_is_in_use() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::PlaybackStream, "Google Chrome"));
    graph.upsert_node(node(2, NodeKind::Sink, "JamesDSP Sink"));
    graph.upsert_node(node(3, NodeKind::Other, "jamesdsp_filter"));
    graph.upsert_node(node(4, NodeKind::Sink, "Áudio interno"));
    for (from, to, id) in [(1, 2, 20), (2, 3, 21), (3, 4, 22)] {
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    assert!(graph.is_in_use(2), "the sink the program plays into");
    assert!(
        graph.is_in_use(4),
        "and the card at the far end of the chain, which is what a person hears"
    );

    // With the program gone, both go quiet: the walk must not call a chain
    // in use just for existing.
    graph.remove(1);
    assert!(!graph.is_in_use(2));
    assert!(!graph.is_in_use(4));
}

/// A program `hops` links upstream of sink 1, through filters 2 to `hops`.
fn program_behind(hops: GlobalId) -> Graph {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::Sink, "card"));
    for id in 2..=hops {
        graph.upsert_node(node(id, NodeKind::Other, "filter"));
    }
    graph.upsert_node(node(hops + 1, NodeKind::PlaybackStream, "player"));
    for to in 1..=hops {
        let (from, id) = (to + 1, 100 + to);
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    graph
}

/// The walk ends after ten hops, a chain no real filter setup reaches.
#[test]
fn use_found_within_deepest_hops() {
    let deepest = GlobalId::try_from(DEEPEST).unwrap();
    assert!(program_behind(deepest).is_in_use(1));
    assert!(!program_behind(deepest + 1).is_in_use(1));
}

/// The distinction the microphone indicator lives on: this is a recording of an
/// output, so no microphone glyph.
#[test]
fn monitor_recording_spares_the_microphone() {
    let graph = playback_and_monitor();
    assert!(graph.reads_a_monitor(3));

    let mut with_mic = Graph::default();
    with_mic.upsert_node(node(1, NodeKind::Source, "usb mic"));
    with_mic.upsert_node(node(2, NodeKind::CaptureStream, "discord"));
    with_mic.upsert_port(port(10, 1, PortDirection::Output, false));
    with_mic.upsert_port(port(11, 2, PortDirection::Input, false));
    with_mic.upsert_link(Link {
        id: 20,
        output_node: 1,
        output_port: 10,
        input_node: 2,
        input_port: 11,
    });
    assert!(!with_mic.reads_a_monitor(2));
}

/// A filter between the microphone and the program must not end the walk:
/// the answer is "USB mic through noise reduction", not "virtual source".
#[test]
fn walk_passes_filters_to_source() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::Source, "usb mic"));
    graph.upsert_node(node(2, NodeKind::Other, "mic-biglinux"));
    graph.upsert_node(node(3, NodeKind::CaptureStream, "discord"));
    for (id, from, to) in [(20, 1, 2), (21, 2, 3)] {
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    assert_eq!(graph.upstream(3), vec![2, 1]);
}

/// A graph wired back on itself returns instead of running forever.
#[test]
fn a_cycle_ends_the_walk() {
    let mut graph = Graph::default();
    for id in 1..=3 {
        graph.upsert_node(node(id, NodeKind::Other, "loop"));
    }
    for (id, from, to) in [(20, 1, 2), (21, 2, 3), (22, 3, 1)] {
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    let walked = graph.upstream(1);
    assert_eq!(walked.len(), 2, "each node once, and no third visit");
}

/// Ids are reused by the server. The serial is what tells two objects apart,
/// and removing an id must not leave links pointing at the ghost.
#[test]
fn removed_node_drops_ports_and_links() {
    let mut graph = playback_and_monitor();
    graph.remove(2);
    assert!(graph.port(11).is_none() && graph.port(12).is_none());
    assert_eq!(graph.links_into(3).count(), 0);
    assert!(graph.upstream(3).is_empty());
}

/// A program that connects and leaves (`pw-dump` once a second, say) is a
/// client global the reading never held: its removal changes nothing. The
/// `route-settings` metadata is held without a node, and its removal does.
#[test]
fn removing_unheld_id_changes_nothing() {
    let mut graph = playback_and_monitor();
    assert!(!graph.remove(111));
    assert!(graph.remove(2));
    assert!(!graph.remove(2));
    graph.set_route_settings(Some(30));
    assert!(graph.remove(30));
    assert!(graph.system_sounds().is_none());
    // WirePlumber leaving takes its `sm-settings` with it, which is news.
    graph.set_session_manager(31);
    assert!(graph.session_manager_running());
    assert!(graph.remove(31));
    assert!(!graph.session_manager_running());
}

/// **The metadata decides where a stream was told to play.** A client sets
/// `target.object` once, in its properties; everything that moves a stream
/// afterwards writes metadata against the node id and the property stays as
/// it was.
#[test]
fn metadata_target_wins() {
    let mut graph = Graph::default();
    let mut stream = node(1, NodeKind::PlaybackStream, "pw-play");
    stream.target = Some("test_speakers".to_owned());
    graph.upsert_node(stream);
    assert_eq!(graph.target_of(1), Some("test_speakers"));

    graph.set_target(1, Some("-1".to_owned()));
    assert_eq!(
        graph.target_of(1),
        Some("-1"),
        "handed back to the main output"
    );

    // A re-described node must not lose it: the server replaces the whole
    // node whenever it says anything about it.
    let mut again = node(1, NodeKind::PlaybackStream, "pw-play");
    again.target = Some("test_speakers".to_owned());
    graph.upsert_node(again);
    assert_eq!(graph.target_of(1), Some("-1"));

    graph.set_target(1, None);
    assert_eq!(
        graph.target_of(1),
        Some("test_speakers"),
        "override cleared"
    );

    // And it goes with the stream, or it would answer for whatever node the
    // server numbers next with this id.
    graph.set_target(1, Some("-1".to_owned()));
    graph.remove(1);
    assert_eq!(graph.target_of(1), None);
}

/// A target is a serial when a mixer wrote it and a name when the program
/// chose it itself; both pin, and `-1` or a device that is gone follows the
/// default.
#[test]
fn pinned_device_by_serial_or_name() {
    let mut graph = Graph::default();
    graph.upsert_node(node(10, NodeKind::Sink, "test_speakers"));
    graph.upsert_node(node(11, NodeKind::Source, "test_mic"));
    let mut recorder = node(1, NodeKind::CaptureStream, "pw-record");
    recorder.target = Some("test_mic".to_owned());
    graph.upsert_node(recorder);
    assert_eq!(graph.pinned_to(1), Some(11), "the program's own choice");

    // The speakers' serial, as `node` numbers it: a recording of what they play.
    graph.set_target(1, Some("1010".to_owned()));
    assert_eq!(graph.pinned_to(1), Some(10));

    graph.set_target(1, Some("-1".to_owned()));
    assert_eq!(graph.pinned_to(1), None);

    graph.set_target(1, Some("9999".to_owned()));
    assert_eq!(graph.pinned_to(1), None, "unplugged plays on the default");
}

/// Each program on the crate knows its own taps and tones by the identity it
/// connected with, and no other program's: the shell must not hide BigSound's
/// meters from its recording indicator, nor BigSound the shell's. The names
/// are the ones each program's taps carry, not ones invented here.
#[test]
fn only_our_own_nodes_are_ours() {
    const BIGSOUND: crate::Identity = crate::Identity {
        app_id: "com.bigcommunity.BigSound",
        app_name: "BigSound",
        meter_name: "bigsound.meter",
    };
    const SHELL: crate::Identity = crate::Identity {
        app_id: "br.com.biglinux.bigshell",
        app_name: "BigShell",
        meter_name: "bigshell.meter",
    };
    let cases = [
        ("bigsound.meter", None, &BIGSOUND, true),
        ("bigsound.meter", Some(BIGSOUND.app_id), &BIGSOUND, true),
        ("obs", Some(BIGSOUND.app_id), &BIGSOUND, true),
        ("obs", None, &BIGSOUND, false),
        (crate::TEST_TONE_NODE, None, &BIGSOUND, true),
        ("bigshell.meter.3", None, &SHELL, true),
        ("bigsound.meter", None, &SHELL, false),
        ("bigsound.meter", Some(BIGSOUND.app_id), &SHELL, false),
        (crate::TEST_TONE_NODE, Some(BIGSOUND.app_id), &SHELL, false),
        (
            "bigshell.meter",
            Some("org.example.Recorder"),
            &SHELL,
            false,
        ),
    ];
    for (name, app_id, ours, expected) in cases {
        let mut found = node(1, NodeKind::CaptureStream, name);
        found.app_id = app_id.map(str::to_owned);
        assert_eq!(
            found.is_ours(ours),
            expected,
            "{name} of {app_id:?} for {}",
            ours.app_name
        );
    }
}

/// The two cards of this machine, as `pw-dump` reports them. Both are the
/// point: one has a sink with two sockets behind it, and the other has three
/// sockets and no sink at all.
mod outputs {
    use super::*;
    use crate::profile::Profile;
    use crate::route::Availability;

    /// The list a card would enumerate, fed in one at a time the way the
    /// server actually sends it.
    fn set_profiles(graph: &mut Graph, card: GlobalId, profiles: Vec<Profile>) {
        for profile in profiles {
            graph.upsert_profile(card, profile);
        }
    }

    fn profile(index: i32, description: &str, available: Availability) -> Profile {
        Profile {
            index,
            name: format!("profile-{index}"),
            description: String::from(description),
            available,
            ..Profile::default()
        }
    }

    fn socket(
        index: i32,
        description: &str,
        available: Availability,
        profiles: Vec<i32>,
        devices: Vec<i32>,
    ) -> Route {
        Route {
            index,
            device: devices.first().copied().unwrap_or_default(),
            direction: PortDirection::Output,
            name: format!("socket-{index}"),
            description: String::from(description),
            volume: Volume::default(),
            available,
            priority: 9000 - index,
            profiles,
            devices,
            base_volume: 1.0,
            latency_offset_ns: 0,
            codecs: None,
        }
    }

    /// The internal card: profile 1 is selected, the line out is the socket
    /// it is on, and the headphone jack is one write away.
    fn internal(headphones: Availability) -> Graph {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 52,
            description: String::from("Áudio interno"),
            ..Device::default()
        });
        set_profiles(
            &mut graph,
            52,
            vec![
                profile(0, "Desligado", Availability::Yes),
                profile(1, "Saída Estéreo + Entrada Estéreo", Availability::Yes),
                profile(2, "Saída Estéreo", Availability::Yes),
            ],
        );
        graph.set_active_profile(52, 1);
        let lineout = socket(3, "Saída de linha", Availability::Yes, vec![2, 1], vec![4]);
        graph.upsert_offered_route(52, lineout.clone());
        graph.upsert_offered_route(
            52,
            socket(4, "Fones de ouvido", headphones, vec![2, 1], vec![4]),
        );
        // The card is on the line out, and the sink that carries it.
        graph.upsert_route(52, lineout);
        graph.upsert_node(Node {
            id: 89,
            kind: NodeKind::Sink,
            name: String::from("alsa_output.pci-0000_00_1f.3"),
            label: String::from("Áudio interno"),
            device_id: Some(52),
            card_profile_device: Some(4),
            ..Node::default()
        });
        graph
    }

    /// **The socket that was invisible.** The internal card has one sink and
    /// two jacks; anything listing sinks draws one row where the person can
    /// see two holes in the back of the machine.
    #[test]
    fn two_sockets_are_two_outputs() {
        let graph = internal(Availability::Yes);
        let found = graph.outputs();
        assert_eq!(
            found
                .iter()
                .map(|output| output.description.as_str())
                .collect::<Vec<_>>(),
            vec!["Saída de linha", "Fones de ouvido"],
            "the card's own priority orders them"
        );
        let lineout = &found[0];
        assert_eq!(lineout.node, Some(89), "the socket the card is using");
        assert!(lineout.needs.is_none());
        let headphones = &found[1];
        assert_eq!(
            headphones.node, None,
            "a socket with no node is exactly what the sink list cannot show"
        );
        assert!(
            headphones.needs.is_none(),
            "same profile, so one write and no consequence to explain"
        );
    }

    /// A socket on the second of its devices: the profile in use opens that
    /// one, and the row finds the sink there.
    #[test]
    fn socket_node_found_on_profile_device() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 60,
            description: String::from("HDMI"),
            ..Device::default()
        });
        let opening = |index, devices: Vec<i32>| Profile {
            devices,
            ..profile(index, "HDMI", Availability::Yes)
        };
        set_profiles(
            &mut graph,
            60,
            vec![
                opening(1, vec![4]),
                opening(4, vec![5]),
                opening(5, vec![6]),
            ],
        );
        graph.set_active_profile(60, 4);
        let hdmi = socket(2, "HDMI 2", Availability::Yes, vec![1, 4, 5], vec![4, 5, 6]);
        graph.upsert_offered_route(60, hdmi.clone());
        graph.upsert_route(60, Route { device: 5, ..hdmi });
        graph.upsert_node(Node {
            id: 91,
            kind: NodeKind::Sink,
            name: String::from("alsa_output.hdmi-stereo-extra1"),
            device_id: Some(60),
            card_profile_device: Some(5),
            ..Node::default()
        });
        assert_eq!(graph.outputs()[0].node, Some(91));
    }

    /// An empty jack is not a place the sound can come out of, and a row
    /// saying "Available" over one would be the desktop inventing hardware.
    #[test]
    fn empty_jack_is_hidden() {
        let graph = internal(Availability::No);
        let found = graph.outputs();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].description, "Saída de linha");
    }

    /// **Where the sound can come out, as this machine reports it.** The graphics
    /// card is on `off`, so it publishes no node; its three HDMI outputs are
    /// reachable only by selecting a profile first, and that is what the
    /// output has to say.
    #[test]
    fn off_card_offers_sockets() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 51,
            description: String::from("TU116 High Definition Audio"),
            ..Device::default()
        });
        set_profiles(
            &mut graph,
            51,
            vec![
                profile(0, "Desligado", Availability::Yes),
                profile(1, "Saída Digital Stereo (HDMI 2)", Availability::Yes),
            ],
        );
        graph.set_active_profile(51, 0);
        graph.upsert_offered_route(
            51,
            socket(
                0,
                "HDMI / DisplayPort 2",
                Availability::Yes,
                vec![1, 4, 5],
                vec![4, 5, 6],
            ),
        );

        let found = graph.outputs();
        assert_eq!(found.len(), 1, "a card with no node still has a socket");
        let hdmi = &found[0];
        assert_eq!(hdmi.node, None);
        let needs = hdmi.needs.as_ref().expect("reaching it changes the card");
        assert_eq!(needs.index, 1);
        assert_eq!(needs.description, "Saída Digital Stereo (HDMI 2)");
        assert!(
            needs.loses.is_empty(),
            "the card was doing nothing, so nothing is lost"
        );
    }

    /// A profile nobody can select is not an answer. Offering the socket
    /// anyway would be a row that cannot do what it says.
    #[test]
    fn unavailable_profile_hides_socket() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 51,
            ..Device::default()
        });
        set_profiles(
            &mut graph,
            51,
            vec![
                profile(0, "Desligado", Availability::Yes),
                profile(1, "HDMI 2", Availability::No),
            ],
        );
        graph.set_active_profile(51, 0);
        graph.upsert_offered_route(
            51,
            socket(
                0,
                "HDMI / DisplayPort 2",
                Availability::Yes,
                vec![1],
                vec![4],
            ),
        );
        assert!(graph.outputs().is_empty());
    }

    /// A card on profile 1 with its speakers in the profiles `speakers_in` and
    /// an HDMI socket in `hdmi_in`, and what reaching the HDMI socket takes.
    fn hdmi_switch(
        profiles: Vec<Profile>,
        speakers_in: Vec<i32>,
        hdmi_in: Vec<i32>,
    ) -> ProfileSwitch {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 60,
            ..Device::default()
        });
        set_profiles(&mut graph, 60, profiles);
        graph.set_active_profile(60, 1);
        graph.upsert_offered_route(
            60,
            socket(0, "Alto-falantes", Availability::Yes, speakers_in, vec![0]),
        );
        graph.upsert_offered_route(60, socket(1, "HDMI", Availability::Yes, hdmi_in, vec![1]));
        graph
            .outputs()
            .into_iter()
            .find(|output| output.description == "HDMI")
            .expect("the HDMI socket is offered")
            .needs
            .expect("it is in another profile")
    }

    /// **The consequence, before it happens.** A card that can do HDMI
    /// or analogue but not both is a choice with a price, and the price is the
    /// socket somebody is listening on right now.
    #[test]
    fn profile_change_names_lost_socket() {
        let needs = hdmi_switch(
            vec![
                profile(1, "Analógico", Availability::Yes),
                profile(2, "HDMI", Availability::Yes),
                // Reaches HDMI and keeps the analogue socket: cheaper, so
                // this is the one that must be chosen.
                profile(3, "Analógico + HDMI", Availability::Yes),
            ],
            vec![1, 3],
            vec![2, 3],
        );
        assert_eq!(
            needs.index, 3,
            "the profile that loses nothing beats the one that does"
        );
        assert!(needs.loses.is_empty());

        // A card that cannot do both: the only way to HDMI costs the socket
        // somebody is listening on, and the row has to name it.
        let needs = hdmi_switch(
            vec![
                profile(1, "Analógico", Availability::Yes),
                profile(2, "HDMI", Availability::Yes),
            ],
            vec![1],
            vec![2],
        );
        assert_eq!(needs.index, 2);
        assert_eq!(
            needs.loses,
            vec![String::from("Alto-falantes")],
            "the price is the socket in use, and it is named"
        );
    }

    /// **A card re-sending its description must not empty its profile list.**
    /// The properties and the params arrive in separate events and the card
    /// re-sends the properties whenever anything about it moves, so a profile
    /// list kept on the card would be wiped by the next form-factor update,
    /// and every socket behind a profile change would vanish mid-session.
    /// That is why they live in the graph beside the routes.
    #[test]
    fn redescribed_card_keeps_profiles() {
        let mut graph = internal(Availability::Yes);
        assert_eq!(graph.outputs().len(), 2);
        graph.upsert_device(Device {
            id: 52,
            description: String::from("Áudio interno"),
            form_factor: Some(String::from("internal")),
            bus: Some(String::from("pci")),
            mixer_name: None,
        });
        assert_eq!(
            graph.outputs().len(),
            2,
            "the profiles survived the properties arriving again"
        );
        assert_eq!(graph.active_profile(52), Some(1));
        assert_eq!(graph.profiles_of(52).count(), 3);
    }

    /// An input socket is not an output, however available it is.
    #[test]
    fn outputs_exclude_input_sockets() {
        let mut graph = internal(Availability::Yes);
        graph.upsert_offered_route(
            52,
            Route {
                direction: PortDirection::Input,
                ..socket(0, "Microfone frontal", Availability::Yes, vec![1], vec![0])
            },
        );
        assert_eq!(graph.outputs().len(), 2);
    }

    /// **The USB microphone of this machine, as `pw-dump` reports it.** Its
    /// own headphone socket is only reachable through an output-only profile,
    /// which takes the microphone away, and counting only output sockets
    /// reported "nothing is lost" for a change that silences the person.
    #[test]
    fn losing_a_microphone_is_a_consequence_too() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 75,
            description: String::from("AKG C44-USB Microphone"),
            ..Device::default()
        });
        set_profiles(
            &mut graph,
            75,
            vec![
                profile(1, "Saída Estéreo analógico", Availability::Unknown),
                profile(4, "Entrada Estéreo digital (IEC958)", Availability::Unknown),
            ],
        );
        graph.set_active_profile(75, 4);
        graph.upsert_offered_route(
            75,
            Route {
                direction: PortDirection::Input,
                ..socket(
                    1,
                    "Entrada digital (S/PDIF)",
                    Availability::Unknown,
                    vec![4],
                    vec![3],
                )
            },
        );
        graph.upsert_offered_route(
            75,
            socket(
                2,
                "Fones de ouvido",
                Availability::Unknown,
                vec![1],
                vec![4],
            ),
        );

        let headphones = graph
            .outputs()
            .into_iter()
            .find(|output| output.description == "Fones de ouvido")
            .expect("the socket the sink list could not show");
        let needs = headphones.needs.expect("it is in another profile");
        assert_eq!(needs.index, 1);
        assert_eq!(
            needs.loses,
            vec![String::from("Entrada digital (S/PDIF)")],
            "the microphone it takes away has to be named before it happens"
        );
    }

    /// A card that goes away takes its sockets with it.
    #[test]
    fn unplugging_a_card_removes_its_sockets() {
        let mut graph = internal(Availability::Yes);
        graph.remove(52);
        assert!(graph.outputs().is_empty());
    }
}

#[test]
fn portless_card_node_is_reopened() {
    let mut graph = Graph::default();
    for (index, name) in [(0, "off"), (1, "output:analog-stereo")] {
        graph.upsert_profile(
            52,
            crate::profile::Profile {
                index,
                name: name.to_owned(),
                ..crate::profile::Profile::default()
            },
        );
    }
    graph.set_active_profile(52, 1);
    assert_eq!(graph.card_to_reopen(52, 4, NodeKind::Sink), Some((0, 1)));

    graph.upsert_node(Node {
        device_id: Some(52),
        card_profile_device: Some(4),
        ..node(61, NodeKind::Sink, "alsa_output.pci")
    });
    assert_eq!(graph.card_to_reopen(52, 4, NodeKind::Sink), Some((0, 1)));

    graph.upsert_port(port(70, 61, PortDirection::Input, false));
    assert_eq!(graph.card_to_reopen(52, 4, NodeKind::Sink), None);
}

/// A sink with monitor ports can be recorded from; one without cannot, and a
/// recording pointed at it would fall back to the default input.
#[test]
fn monitor_ports_make_a_recording_source() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::Sink, "speakers"));
    graph.upsert_port(port(10, 1, PortDirection::Input, false));
    assert!(!graph.has_monitor(1));
    graph.upsert_port(port(11, 1, PortDirection::Output, true));
    assert!(graph.has_monitor(1));
}

/// The default output is a sink and the default input a source: a name that
/// reaches something else is none.
#[test]
fn default_names_only_devices() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::Other, "auto_null"));
    graph.upsert_node(node(2, NodeKind::Other, "echo-cancel-source"));
    graph.set_default_sink(Some(String::from("auto_null")));
    graph.set_default_source(Some(String::from("echo-cancel-source")));
    assert_eq!(graph.default_sink(), None);
    assert_eq!(graph.default_source(), None);
    graph.upsert_node(node(3, NodeKind::Sink, "speakers"));
    graph.set_default_sink(Some(String::from("speakers")));
    assert_eq!(graph.default_sink().map(|sink| sink.id), Some(3));
}

/// Two programs into the speakers, one through a filter and over a stereo
/// pair of links, and a microphone into a call.
#[test]
fn paths_read_source_to_device() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::PlaybackStream, "firefox"));
    graph.upsert_node(node(2, NodeKind::Other, "equalizer"));
    graph.upsert_node(node(3, NodeKind::Sink, "speakers"));
    graph.upsert_node(node(4, NodeKind::PlaybackStream, "spotify"));
    graph.upsert_node(node(5, NodeKind::Source, "microphone"));
    graph.upsert_node(node(6, NodeKind::CaptureStream, "discord"));
    graph.upsert_node(node(7, NodeKind::Sink, "headphones"));
    for (id, from, to) in [(20, 1, 2), (21, 1, 2), (22, 2, 3), (23, 4, 3), (24, 5, 6)] {
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    assert_eq!(
        graph.paths_through(3, false),
        vec![vec![1, 2, 3], vec![4, 3]]
    );
    assert_eq!(graph.paths_through(5, true), vec![vec![5, 6]]);
    assert!(graph.paths_through(7, false).is_empty());
    assert_eq!(
        graph.path_in_words(&[1, 2, 3], " → "),
        "firefox → equalizer → speakers"
    );
    assert_eq!(graph.endpoints(false), vec![7, 3], "sinks by label");
    assert_eq!(graph.endpoints(true), vec![5]);
}

/// A chain ends at another device even when the node between has no class,
/// and a loop a misconfigured filter builds still ends.
#[test]
fn paths_end_at_devices_and_loops() {
    let mut graph = Graph::default();
    graph.upsert_node(node(1, NodeKind::Sink, "internal audio"));
    graph.upsert_node(node(2, NodeKind::Other, "jamesdsp_filter"));
    graph.upsert_node(node(3, NodeKind::Sink, "JamesDSP Sink"));
    graph.upsert_node(node(4, NodeKind::Sink, "loop out"));
    graph.upsert_node(node(5, NodeKind::PlaybackStream, "a"));
    graph.upsert_node(node(6, NodeKind::PlaybackStream, "b"));
    for (id, from, to) in [(20, 2, 1), (21, 3, 2), (22, 5, 4), (23, 6, 5), (24, 5, 6)] {
        graph.upsert_port(port(id * 10, from, PortDirection::Output, false));
        graph.upsert_port(port(id * 10 + 1, to, PortDirection::Input, false));
        graph.upsert_link(Link {
            id,
            output_node: from,
            output_port: id * 10,
            input_node: to,
            input_port: id * 10 + 1,
        });
    }
    assert_eq!(graph.paths_through(1, false), vec![vec![3, 2, 1]]);
    assert_eq!(graph.paths_through(4, false), vec![vec![6, 5, 4]]);
}

/// A video card's audio offers HDMI or DisplayPort profiles and nothing
/// analog; a motherboard card with HDMI beside its analog jacks is no screen.
#[test]
fn screen_audio_by_profiles() {
    let mut graph = Graph::default();
    for (card, names) in [
        (
            1,
            &["off", "output:hdmi-stereo", "output:hdmi-stereo-extra1"][..],
        ),
        (
            2,
            &["off", "output:analog-stereo", "output:hdmi-stereo"][..],
        ),
        (3, &["off", "pro-audio"][..]),
        (4, &["off", "output:displayport-stereo"][..]),
    ] {
        for (index, name) in (0..).zip(names) {
            graph.upsert_profile(
                card,
                Profile {
                    index,
                    name: (*name).to_owned(),
                    ..Profile::default()
                },
            );
        }
    }
    assert!(graph.over_a_screen(1));
    assert!(!graph.over_a_screen(2));
    assert!(!graph.over_a_screen(3));
    assert!(graph.over_a_screen(4));
    assert!(!graph.over_a_screen(9), "a card the graph does not hold");
}
