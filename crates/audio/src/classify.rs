// SPDX-License-Identifier: GPL-3.0-or-later
//! Who is recording, and what they are recording.
//!
//! **The two are different questions and the second one is the hard one.** That
//! a stream exists is in the graph; what is on the other end of it is a walk,
//! and the walk decides whether the desktop says "Discord is using your
//! microphone" or "OBS is capturing what your speakers are playing". Getting it
//! wrong is not a cosmetic error: one of those sentences is about a person's
//! privacy and the other is not.
//!
//! **Filters are on the path, never at the end of it.** Noise reduction, echo
//! cancellation and equalisers publish a source of their own, so a walk that
//! stopped at the first thing calling itself a source would report "Fonte
//! virtual" on every machine that has one, including this one,, three times
//! over. The walk goes through them and names them in passing, which is how the
//! answer comes out as "Microfone USB → Redução de ruído → Discord".

use crate::graph::{GlobalId, Graph, Node, NodeKind};

/// How far a walk may go before the graph is assumed to be lying. A real chain
/// is two or three hops; ten leaves room for an unusual one and stops a graph
/// with a loop in it.
const DEEPEST: usize = 10;

/// What a recording is OF, once its chain has been walked to the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A real input of this machine. **The only one that is about a person**:
    /// the microphone indicator exists for this and for nothing else.
    Microphone(String),
    /// What something is playing: a sink's monitor, or a stream that asked to
    /// capture a sink. Recording the speakers is not recording the room.
    Monitor(String),
    /// Another program's sound, arriving through the graph rather than through
    /// a device.
    Program(String),
    /// A source with nothing recognisable behind it. Said as what it is rather
    /// than guessed at: the technical page can show the whole path.
    Virtual(String),
    /// Connected to nothing. A stream that has opened and not been wired yet,
    /// which is a normal moment and not an error.
    Nothing,
}

impl Origin {
    /// Whether this is the kind of recording the microphone indicator is for.
    #[must_use]
    pub const fn is_a_microphone(&self) -> bool {
        matches!(self, Self::Microphone(_))
    }

    /// What to call it in one phrase.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Microphone(name) | Self::Monitor(name) | Self::Program(name) => name,
            Self::Virtual(name) => name,
            Self::Nothing => "",
        }
    }
}

/// One program recording something, with the path the sound took to reach it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    /// The capture stream, as this reading numbered it.
    pub id: GlobalId,
    /// Who is recording, named as a person would name them.
    pub who: String,
    /// What they are recording.
    pub origin: Origin,
    /// The whole path in the order the sound travels, filters included, ending
    /// with the recorder: `["Microfone USB", "Redução de ruído", "Discord"]`.
    pub chain: Vec<String>,
    /// The node the sound comes FROM, when the walk ended on one of this
    /// machine's: the microphone itself, past whatever filters sit between.
    ///
    /// **The name was never enough to act on.** A surface asking "is THIS
    /// microphone being recorded?" cannot answer it by comparing labels: two
    /// cards of the same model report the same description. The walk knew the
    /// node all along and threw it away, and a card that had to guess assumed
    /// the default one, so it said "in use" about a microphone nobody was
    /// recording, and opened a tap on it to draw the bar.
    pub from: Option<GlobalId>,
}

impl Graph {
    /// Every program recording right now, each with what it is recording.
    ///
    /// Excluded, and each exclusion is a sentence this desktop would otherwise
    /// say wrongly:
    ///
    /// - **our own meters**, by identity: a level bar somebody opened to look
    ///   at the level must not light the indicator that says they are being
    ///   recorded;
    /// - **nodes with no client**, which are the graph being wired rather than
    ///   a program asking: the filter chains on this machine hold the microphone
    ///   open all session, and counting them lit the indicator forever.
    #[must_use]
    pub fn recordings(&self, our_app_id: &str) -> Vec<Recording> {
        let mut found: Vec<Recording> = self
            .nodes()
            .filter(|node| {
                node.kind == NodeKind::CaptureStream
                    // Everything below reads a property whose ABSENCE decides
                    // something, and a node that has not described itself yet is
                    // absent in every one of them.
                    && node.described
                    && node.client_id.is_some()
                    // A node that belongs to a filter's group is that filter's
                    // input, whatever it calls itself and whatever client
                    // created it. This is the same "the graph is wired this way"
                    // case as having no client at all, and it is the one that
                    // matters on this machine: the echo canceller's input is a
                    // `Stream/Input/Audio` with a client, and counting it lit
                    // the indicator for the whole session.
                    && node.link_group.is_none()
                    && !node.is_ours(our_app_id)
                    && node.media_role.as_deref() != Some("monitor")
            })
            .map(|node| {
                let (origin, mut chain, from) = self.walk_back(node);
                chain.push(recorder_name(node));
                Recording {
                    id: node.id,
                    who: recorder_name(node),
                    origin,
                    chain,
                    from,
                }
            })
            .collect();
        // The graph is a map: without this the same machine answers in a
        // different order every time, and a list that reshuffles is a list
        // nobody can read twice.
        found.sort_by(|left, right| left.who.cmp(&right.who).then(left.id.cmp(&right.id)));
        found
    }

    /// Follow the sound back from a recorder to where it comes from.
    ///
    /// Returns the origin and the path to it, source first. Depth-bounded and
    /// cycle-safe: a misconfigured filter can wire the graph back on itself, and
    /// a walk that followed it would not come back.
    fn walk_back(&self, recorder: &Node) -> (Origin, Vec<String>, Option<GlobalId>) {
        // A stream that asked for a sink's output has said what it is recording
        // and needs no walk at all: the answer is in the request.
        if recorder.capture_sink {
            let of = self
                .links_into(recorder.id)
                .find_map(|link| self.node(link.output_node))
                .map_or_else(String::new, |node| node.label.clone());
            // A monitor is a recording of something being played, so there is no
            // microphone of ours to name.
            return (Origin::Monitor(of.clone()), vec![of], None);
        }
        let mut visited = vec![recorder.id];
        self.trace_back(recorder.id, &mut visited, DEEPEST)
            .unwrap_or((Origin::Nothing, Vec::new(), None))
    }

    /// Where the sound arriving at `at` comes from, or `None` when nothing feeds it.
    ///
    /// **Every input is followed, and a microphone behind any of them wins.** A
    /// mix has several legs, and this desktop makes mixes: following a recorder
    /// that hears a programme and the microphone down the programme's leg alone
    /// would leave the microphone indicator dark while the microphone is being
    /// recorded. Otherwise the first leg answers, in the
    /// order below. `visited` is shared by every branch, so the walk stays linear
    /// in the size of the graph however it is wired.
    fn trace_back(
        &self,
        at: GlobalId,
        visited: &mut Vec<GlobalId>,
        depth: usize,
    ) -> Option<(Origin, Vec<String>, Option<GlobalId>)> {
        if depth == 0 {
            return None;
        }
        // **A filter's several nodes are one hop.** The sound goes in one
        // node and comes out another with no link between them, so the walk
        // asks the whole group for its inputs and treats them as this one's.
        let family = self.link_family(at);
        visited.extend(family.iter().copied());
        let mut feeding: Vec<&crate::graph::Link> = family
            .iter()
            .flat_map(|node| self.links_into(*node))
            .collect();
        // **A monitor leg is a reference, not the subject.** An echo
        // canceller has two inputs: the microphone it is cleaning, and the
        // monitor of an output so it can subtract what the room is hearing.
        // Node ids say nothing about which is which: the monitor can have the
        // lower id, so a walk ordered by id alone would take it and answer "OBS
        // is recording your speakers" about somebody's microphone, leaving the
        // microphone indicator dark on the default install of this desktop.
        //
        // So the real inputs come first and a monitor only when there is
        // nothing else: a filter fed by both is cleaning a microphone, and
        // an indicator that has to be wrong should be wrong towards saying
        // somebody is being recorded.
        //
        // Then by id, so that two readings of a machine with more than one
        // path of the same kind answer the same way.
        feeding.sort_by_key(|link| {
            let reference = self.port(link.output_port).is_some_and(|port| port.monitor);
            (reference, link.output_node, link.id)
        });
        let mut first = None;
        for link in feeding {
            if visited.contains(&link.output_node) {
                continue;
            }
            let Some(node) = self.node(link.output_node) else {
                continue;
            };
            visited.push(node.id);
            let label = node.label.clone();
            let found = if self.port(link.output_port).is_some_and(|port| port.monitor) {
                // A monitor port is the answer whatever the node on the other
                // side calls itself: this is a recording of something being played.
                (Origin::Monitor(label.clone()), vec![label], None)
            } else {
                match node.kind {
                    // A source with a card behind it is where the walk ends: this
                    // is a real input of this machine.
                    NodeKind::Source if node.device_id.is_some() => (
                        Origin::Microphone(label.clone()),
                        vec![label],
                        Some(node.id),
                    ),
                    // One application receiving another is not a microphone of
                    // ours. A playback stream in a link group is not a programme
                    // but a loopback's far side (each leg of a loopback mix
                    // is one), and the walk goes on through it to what feeds it.
                    NodeKind::PlaybackStream if node.link_group.is_none() => {
                        (Origin::Program(label.clone()), vec![label], None)
                    }
                    // Anything else is on the way: a filter chain's source, a
                    // loopback, a virtual device. Where the walk runs out of
                    // graph, whatever it last saw is the answer, said as
                    // the virtual thing it is rather than dressed up as a device.
                    _ => match self.trace_back(node.id, visited, depth - 1) {
                        Some((origin, mut chain, from)) => {
                            chain.push(label);
                            (origin, chain, from)
                        }
                        None => (Origin::Virtual(label.clone()), vec![label], None),
                    },
                }
            };
            if found.0.is_a_microphone() {
                return Some(found);
            }
            first.get_or_insert(found);
        }
        first
    }
}

impl Graph {
    /// Every node that is part of the same published thing as this one: the
    /// members of its `node.link-group`, or just itself.
    fn link_family(&self, node: GlobalId) -> Vec<GlobalId> {
        let Some(group) = self.node(node).and_then(|node| node.link_group.clone()) else {
            return vec![node];
        };
        let mut family: Vec<GlobalId> = self
            .nodes()
            .filter(|other| other.link_group.as_deref() == Some(group.as_str()))
            .map(|other| other.id)
            .collect();
        family.sort_unstable();
        family
    }
}

/// What to call the program doing the recording.
fn recorder_name(node: &Node) -> String {
    node.app_name
        .clone()
        .or_else(|| node.app_binary.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| node.label.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Link, Port, PortDirection};

    const OURS: &str = crate::OUR_APP_ID;

    fn node(id: GlobalId, kind: NodeKind, label: &str) -> Node {
        Node {
            id,
            kind,
            name: String::from(label),
            label: String::from(label),
            client_id: Some(900),
            // Described, as every node is by the time anything asks about it:
            // the untold case has a test of its own below.
            described: true,
            ..Node::default()
        }
    }

    /// Wire `from` into `to`, through a monitor port when asked.
    fn wire(graph: &mut Graph, from: GlobalId, to: GlobalId, monitor: bool) {
        let out = from * 100 + to;
        let into = out + 1;
        graph.upsert_port(Port {
            id: out,
            node_id: from,
            direction: PortDirection::Output,
            monitor,
            channel: None,
        });
        graph.upsert_port(Port {
            id: into,
            node_id: to,
            direction: PortDirection::Input,
            monitor: false,
            channel: None,
        });
        graph.upsert_link(Link {
            id: out + 2,
            output_node: from,
            output_port: out,
            input_node: to,
            input_port: into,
        });
    }

    fn device(id: GlobalId, label: &str) -> Node {
        Node {
            device_id: Some(1),
            ..node(id, NodeKind::Source, label)
        }
    }

    /// Mic → app. The plain case, and the sentence the indicator is for.
    #[test]
    fn direct_microphone_is_a_microphone() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone USB"));
        graph.upsert_node(node(2, NodeKind::CaptureStream, "Discord"));
        wire(&mut graph, 1, 2, false);

        let recordings = graph.recordings(OURS);
        assert_eq!(recordings.len(), 1);
        assert_eq!(
            recordings[0].origin,
            Origin::Microphone(String::from("Microfone USB"))
        );
        assert!(recordings[0].origin.is_a_microphone());
        assert_eq!(recordings[0].chain, vec!["Microfone USB", "Discord"]);
    }

    /// A mix of a programme and the microphone, built from loopbacks for a
    /// recorder: the microphone is being recorded, whichever leg comes first.
    #[test]
    fn mixed_microphone_is_a_microphone() {
        // Each leg and the bus are loopbacks: a capture side and a playback side
        // sharing a group, as `pw-loopback` builds them.
        let looped = |id, kind, label: &str, group: &str| Node {
            link_group: Some(String::from(group)),
            ..node(id, kind, label)
        };
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::PlaybackStream, "Spotify"));
        graph.upsert_node(looped(3, NodeKind::CaptureStream, "send Spotify", "a"));
        graph.upsert_node(looped(30, NodeKind::PlaybackStream, "send Spotify", "a"));
        graph.upsert_node(device(4, "Microfone USB"));
        graph.upsert_node(looped(
            6,
            NodeKind::CaptureStream,
            "send Microfone USB",
            "b",
        ));
        graph.upsert_node(looped(
            60,
            NodeKind::PlaybackStream,
            "send Microfone USB",
            "b",
        ));
        graph.upsert_node(looped(5, NodeKind::CaptureStream, "Áudio para OBS", "c"));
        graph.upsert_node(looped(50, NodeKind::Source, "Áudio para OBS", "c"));
        graph.upsert_node(node(9, NodeKind::CaptureStream, "OBS"));
        wire(&mut graph, 1, 3, false);
        wire(&mut graph, 30, 5, false);
        wire(&mut graph, 4, 6, false);
        wire(&mut graph, 60, 5, false);
        wire(&mut graph, 50, 9, false);

        let recordings = graph.recordings(OURS);
        assert_eq!(recordings.len(), 1, "the mix's own legs are not recorders");
        assert_eq!(
            recordings[0].origin,
            Origin::Microphone(String::from("Microfone USB"))
        );
        assert_eq!(recordings[0].from, Some(4));
        assert_eq!(
            recordings[0].chain,
            vec![
                "Microfone USB",
                "send Microfone USB",
                "Áudio para OBS",
                "OBS"
            ]
        );

        // Without the microphone the programme is the origin, named as itself
        // rather than as the leg that carries it.
        graph.remove(4);
        assert_eq!(
            graph.recordings(OURS)[0].origin,
            Origin::Program(String::from("Spotify"))
        );
    }

    /// EasyEffects → app. A filter on the way is
    /// named in passing; the origin is still the microphone behind it.
    #[test]
    fn filter_is_on_the_path() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone USB"));
        graph.upsert_node(node(2, NodeKind::Source, "Redução de ruído"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "Discord"));
        wire(&mut graph, 1, 2, false);
        wire(&mut graph, 2, 3, false);

        let recordings = graph.recordings(OURS);
        assert_eq!(recordings.len(), 1, "one recorder, not one per hop");
        assert_eq!(
            recordings[0].origin,
            Origin::Microphone(String::from("Microfone USB"))
        );
        assert_eq!(
            recordings[0].chain,
            vec!["Microfone USB", "Redução de ruído", "Discord"]
        );
    }

    /// Nested filters. Two of them is the machine this was written on.
    #[test]
    fn nested_filters_are_named_in_passing() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone interno"));
        graph.upsert_node(node(2, NodeKind::Other, "echo-cancel"));
        graph.upsert_node(node(3, NodeKind::Source, "mic-biglinux"));
        graph.upsert_node(node(4, NodeKind::CaptureStream, "Zoom"));
        wire(&mut graph, 1, 2, false);
        wire(&mut graph, 2, 3, false);
        wire(&mut graph, 3, 4, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(
            found.origin,
            Origin::Microphone(String::from("Microfone interno"))
        );
        assert_eq!(
            found.chain,
            vec!["Microfone interno", "echo-cancel", "mic-biglinux", "Zoom"]
        );
    }

    /// Monitor sink → app. Recording the speakers is not
    /// recording the room, and the indicator must not say it is.
    #[test]
    fn monitor_port_means_the_speakers() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::Sink, "Alto-falantes"));
        graph.upsert_node(node(2, NodeKind::CaptureStream, "OBS Studio"));
        wire(&mut graph, 1, 2, true);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(found.origin, Origin::Monitor(String::from("Alto-falantes")));
        assert!(!found.origin.is_a_microphone());
    }

    /// A stream that asked for a sink's output has said what it is recording,
    /// and the answer needs no walk.
    #[test]
    fn sink_capture_request_needs_no_walk() {
        let mut graph = Graph::default();
        let mut recorder = node(2, NodeKind::CaptureStream, "OBS Studio");
        recorder.capture_sink = true;
        graph.upsert_node(node(1, NodeKind::Sink, "Fones"));
        graph.upsert_node(recorder);
        wire(&mut graph, 1, 2, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(found.origin, Origin::Monitor(String::from("Fones")));
    }

    /// App → mix → OBS. One program receiving another is a recording of a
    /// program, not of a person.
    #[test]
    fn program_upstream_is_named() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::PlaybackStream, "Firefox"));
        graph.upsert_node(node(2, NodeKind::Source, "Mixagem virtual"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "OBS Studio"));
        wire(&mut graph, 1, 2, false);
        wire(&mut graph, 2, 3, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(found.origin, Origin::Program(String::from("Firefox")));
        assert!(!found.origin.is_a_microphone());
    }

    /// A virtual source with nothing behind it is said as what it is.
    #[test]
    fn bare_source_is_virtual() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::Source, "EasyEffects Source"));
        graph.upsert_node(node(2, NodeKind::CaptureStream, "Audacity"));
        wire(&mut graph, 1, 2, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(
            found.origin,
            Origin::Virtual(String::from("EasyEffects Source"))
        );
    }

    /// A recorder wired to nothing yet is a normal moment, not an error.
    #[test]
    fn a_recorder_connected_to_nothing_says_so() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::CaptureStream, "Audacity"));
        let found = &graph.recordings(OURS)[0];
        assert_eq!(found.origin, Origin::Nothing);
        assert_eq!(found.chain, vec!["Audacity"]);
    }

    /// A cycle must end the walk rather than the process.
    #[test]
    fn cycle_walk_terminates() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::Other, "A"));
        graph.upsert_node(node(2, NodeKind::Other, "B"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "Gravador"));
        wire(&mut graph, 1, 2, false);
        wire(&mut graph, 2, 1, false);
        wire(&mut graph, 2, 3, false);

        let found = &graph.recordings(OURS)[0];
        assert!(found.chain.len() <= DEEPEST + 1, "{:?}", found.chain);
    }

    /// The two exclusions, and both were real: our own meter would light the
    /// indicator from the very screen showing the level, and the filter that
    /// holds the microphone open all session would light it forever.
    #[test]
    fn own_meters_and_clientless_are_excluded() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone"));

        let mut ours = node(2, NodeKind::CaptureStream, "Medidor");
        ours.app_id = Some(String::from(OURS));
        graph.upsert_node(ours);
        wire(&mut graph, 1, 2, false);

        let mut filter = node(3, NodeKind::CaptureStream, "mic-biglinux");
        filter.client_id = None;
        graph.upsert_node(filter);
        wire(&mut graph, 1, 3, false);

        let mut marked = node(4, NodeKind::CaptureStream, "Espectro");
        marked.media_role = Some(String::from("monitor"));
        graph.upsert_node(marked);
        wire(&mut graph, 1, 4, false);

        assert!(graph.recordings(OURS).is_empty());
    }

    /// **This machine, as `pw-dump` reports it.** BigLinux ships an echo
    /// canceller: it reads the AKG on one node and publishes "BigLinux
    /// Echo-Cancelled Mic" on another, the two joined by `node.link-group` and
    /// by nothing else: there is no link between them for a walk to follow.
    ///
    /// Both halves of the answer are here. Without the group bridge the walk
    /// stops at the published source and reports a virtual source, so the
    /// indicator goes dark for somebody who IS being recorded; without the group
    /// exclusion the canceller's own input counts as a recorder, so it lights up
    /// for a whole session in which nobody recorded anything. The default
    /// install of this desktop gets both wrong at once.
    #[test]
    fn link_group_bridges_to_microphone() {
        let mut graph = Graph::default();
        graph.upsert_node(device(77, "AKG C44-USB Microphone"));

        let group = String::from("echo-cancel-1967-21");
        let mut reads_the_mic = node(44, NodeKind::CaptureStream, "Echo-Cancel Capture");
        reads_the_mic.link_group = Some(group.clone());
        let mut published = node(45, NodeKind::Source, "BigLinux Echo-Cancelled Mic");
        published.link_group = Some(group);
        graph.upsert_node(reads_the_mic);
        graph.upsert_node(published);
        graph.upsert_node(node(50, NodeKind::CaptureStream, "Discord"));

        wire(&mut graph, 77, 44, false);
        // Nothing joins 44 to 45 in the graph, exactly as measured.
        wire(&mut graph, 45, 50, false);

        let recordings = graph.recordings(OURS);
        assert_eq!(
            recordings.len(),
            1,
            "the canceller is not a second recorder: {:?}",
            recordings
                .iter()
                .map(|found| &found.who)
                .collect::<Vec<_>>()
        );
        assert_eq!(recordings[0].who, "Discord");
        assert_eq!(
            recordings[0].origin,
            Origin::Microphone(String::from("AKG C44-USB Microphone")),
            "the walk crossed the filter by its group"
        );
        // The filter is named once, by the source it publishes, the name the
        // person chose it under. Its internal input node is machinery and the
        // walk passes through it without saying so.
        assert_eq!(
            recordings[0].chain,
            vec![
                "AKG C44-USB Microphone",
                "BigLinux Echo-Cancelled Mic",
                "Discord"
            ]
        );
    }

    /// **The default install of this desktop.**
    ///
    /// BigLinux's echo canceller takes two inputs: the microphone it is cleaning,
    /// on a normal port, and the monitor of an output so it can subtract what the
    /// room is hearing. The monitor can have the lower node id, and a walk ordered
    /// by id alone would reach it first and answer `Monitor`: a program recording
    /// the microphone through the desktop's own default chain would report
    /// "recording your speakers", `is_a_microphone` would be false, and the
    /// microphone indicator would never appear on a stock install.
    #[test]
    fn echo_reference_is_excluded() {
        let mut graph = Graph::default();
        // The sink whose monitor is the reference, on the LOWER id, which is what
        // made the wrong answer win.
        graph.upsert_node(node(60, NodeKind::Sink, "Áudio interno Estéreo"));
        graph.upsert_node(device(77, "AKG C44-USB Microphone"));

        let group = String::from("echo-cancel-1967-21");
        let mut reads_the_mic = node(59, NodeKind::CaptureStream, "Echo-Cancel Capture");
        reads_the_mic.link_group = Some(group.clone());
        let mut reads_the_room = node(153, NodeKind::Sink, "Echo-Cancel Sink");
        reads_the_room.link_group = Some(group.clone());
        let mut published = node(154, NodeKind::Source, "BigLinux Echo-Cancelled Mic");
        published.link_group = Some(group);
        graph.upsert_node(reads_the_mic);
        graph.upsert_node(reads_the_room);
        graph.upsert_node(published);
        graph.upsert_node(node(200, NodeKind::CaptureStream, "pw-record"));

        wire(&mut graph, 60, 153, true);
        wire(&mut graph, 77, 59, false);
        wire(&mut graph, 154, 200, false);

        let recordings = graph.recordings(OURS);
        assert_eq!(recordings.len(), 1, "{recordings:?}");
        assert_eq!(
            recordings[0].origin,
            Origin::Microphone(String::from("AKG C44-USB Microphone")),
            "the monitor leg is the echo reference; the microphone is the subject"
        );
        assert!(
            recordings[0].origin.is_a_microphone(),
            "and this is the boolean the microphone indicator is"
        );
    }

    /// The other half of the same rule: with a monitor leg and nothing else, the
    /// monitor IS the answer. Recording the speakers is not recording the room,
    /// and preferring real inputs must not have made every monitor a microphone.
    #[test]
    fn lone_monitor_leg_is_speakers() {
        let mut graph = Graph::default();
        graph.upsert_node(node(1, NodeKind::Sink, "Alto-falantes"));
        graph.upsert_node(node(2, NodeKind::Other, "filtro"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "OBS Studio"));
        wire(&mut graph, 1, 2, true);
        wire(&mut graph, 2, 3, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(found.origin, Origin::Monitor(String::from("Alto-falantes")));
        assert!(!found.origin.is_a_microphone());
    }

    /// **A node that has not said what it is says nothing about anybody.** The
    /// registry announces a stream a roundtrip before its properties arrive, and
    /// every exclusion here reads a property whose absence would decide the
    /// wrong thing: judged on the first reading, filter chains would count as
    /// recorders and one of them as a microphone, the microphone indicator flashing
    /// on at login for no reason.
    #[test]
    fn undescribed_node_is_skipped() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone"));
        let mut arriving = node(2, NodeKind::CaptureStream, "Discord");
        arriving.described = false;
        graph.upsert_node(arriving);
        wire(&mut graph, 1, 2, false);
        assert!(graph.recordings(OURS).is_empty());

        // And the moment it does describe itself, it is judged.
        let mut told = node(2, NodeKind::CaptureStream, "Discord");
        told.described = true;
        graph.upsert_node(told);
        assert_eq!(graph.recordings(OURS).len(), 1);
    }

    /// Two programs on the same microphone are two recordings, in a stable
    /// order.
    #[test]
    fn recorders_keep_a_stable_order() {
        let mut graph = Graph::default();
        graph.upsert_node(device(1, "Microfone"));
        graph.upsert_node(node(2, NodeKind::CaptureStream, "Zoom"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "Discord"));
        wire(&mut graph, 1, 2, false);
        wire(&mut graph, 1, 3, false);

        let recordings = graph.recordings(OURS);
        let names: Vec<&str> = recordings.iter().map(|found| found.who.as_str()).collect();
        assert_eq!(names, vec!["Discord", "Zoom"]);
    }
}

/// One thing that makes sound, and everywhere it ends up.
///
/// The screen that answers "did that go into the recording?", which is the
/// question the whole capture surface exists around and the one a list of sessions
/// cannot answer, because a session says what it receives and a person asks about
/// what they are playing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Journey {
    /// The node the sound comes from, as this reading numbered it.
    pub id: GlobalId,
    /// What to call it: "Firefox", "Microfone USB".
    pub name: String,
    /// Where the person hears it themselves. `None` for a microphone, which is
    /// not something anybody is listening to on this machine, and saying
    /// "nowhere" about one would read as a fault.
    pub heard_on: Option<String>,
    /// Which recorders are getting it, by name. **Empty is an answer** and the
    /// surface says it in words: "nobody is recording it" is what somebody
    /// checking before a call needs to read.
    pub also_to: Vec<String>,
}

impl Graph {
    /// Everything making sound, and where each of them ends up.
    ///
    /// Programmes first and then real inputs, each in a stable order, because this
    /// is a page somebody reads twice: once before a call and once during it.
    #[must_use]
    pub fn audio_map(&self, our_app_id: &str) -> Vec<Journey> {
        // Who is recording each source, which is the other half of the page: a
        // microphone is not "heard" anywhere, it is RECEIVED by somebody.
        let recordings = self.recordings(our_app_id);

        let mut found: Vec<Journey> = Vec::new();
        for node in self.nodes() {
            let programme = node.kind == NodeKind::PlaybackStream
                && node.described
                && node.client_id.is_some()
                && !node.is_ours(our_app_id);
            let microphone = node.kind == NodeKind::Source && node.device_id.is_some();
            if !programme && !microphone {
                continue;
            }
            // A source reaches a recorder through whatever chain the machine
            // has, so the classifier's answer is the right one here rather than
            // the links out of this node.
            let origin = if microphone {
                Origin::Microphone(node.label.clone())
            } else {
                Origin::Program(node.label.clone())
            };
            let mut also_to: Vec<String> = recordings
                .iter()
                .filter(|found| found.origin == origin)
                .map(|found| found.who.clone())
                .collect();
            also_to.sort();
            also_to.dedup();
            found.push(Journey {
                id: node.id,
                name: node.label.clone(),
                heard_on: programme.then(|| self.plays_on(node.id)).flatten(),
                also_to,
            });
        }
        found.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
        found
    }

    /// The output a programme's sound actually reaches, named for a person.
    fn plays_on(&self, node: GlobalId) -> Option<String> {
        self.links_out_of(node)
            .filter_map(|link| self.node(link.input_node))
            .find(|sink| sink.kind == NodeKind::Sink)
            .map(|sink| sink.label.clone())
    }
}

#[cfg(test)]
mod map_tests {
    use super::*;
    use crate::graph::{Link, Node};

    const OURS: &str = crate::OUR_APP_ID;

    /// **The question the whole surface is for**: this programme's sound
    /// is going to the meeting and that one is not. A list of sessions cannot
    /// answer it: a session says what it receives, and the person is asking about
    /// what they are playing.
    #[test]
    fn map_shows_where_sound_goes() {
        let mut graph = Graph::default();
        // The output the person is listening on.
        graph.upsert_node(Node {
            id: 10,
            kind: NodeKind::Sink,
            name: String::from("alsa_output.internal"),
            label: String::from("Alto-falantes"),
            ..Node::default()
        });
        let playing = |id: GlobalId, name: &str| Node {
            id,
            kind: NodeKind::PlaybackStream,
            described: true,
            client_id: Some(7),
            app_name: Some(String::from(name)),
            label: String::from(name),
            name: format!("stream.{id}"),
            ..Node::default()
        };
        graph.upsert_node(playing(70, "Firefox"));
        graph.upsert_node(playing(71, "Telegram"));
        for (index, stream) in [70, 71].into_iter().enumerate() {
            graph.upsert_link(Link {
                id: 600 + index as u32,
                output_node: stream,
                output_port: 0,
                input_node: 10,
                input_port: 0,
            });
        }
        // OBS records Firefox's own stream, and not Telegram's.
        graph.upsert_node(Node {
            id: 80,
            kind: NodeKind::CaptureStream,
            described: true,
            client_id: Some(8),
            app_name: Some(String::from("OBS Studio")),
            label: String::from("OBS Studio"),
            ..Node::default()
        });
        graph.upsert_link(Link {
            id: 610,
            output_node: 70,
            output_port: 0,
            input_node: 80,
            input_port: 0,
        });

        let map = graph.audio_map(OURS);
        let firefox = map
            .iter()
            .find(|found| found.name == "Firefox")
            .expect("it");
        assert_eq!(firefox.heard_on.as_deref(), Some("Alto-falantes"));
        assert_eq!(firefox.also_to, vec![String::from("OBS Studio")]);

        let telegram = map
            .iter()
            .find(|found| found.name == "Telegram")
            .expect("it");
        assert_eq!(telegram.heard_on.as_deref(), Some("Alto-falantes"));
        assert!(
            telegram.also_to.is_empty(),
            "nothing is receiving it, and the page says so"
        );
    }

    /// A microphone is not "heard" anywhere on this machine; saying "nowhere"
    /// about one would read as a fault. It is RECEIVED, and by whom is the answer.
    #[test]
    fn microphone_is_received_by_someone() {
        let mut graph = Graph::default();
        graph.upsert_node(Node {
            id: 1,
            kind: NodeKind::Source,
            device_id: Some(9),
            label: String::from("Microfone USB"),
            name: String::from("alsa_input.usb"),
            ..Node::default()
        });
        graph.upsert_node(Node {
            id: 2,
            kind: NodeKind::CaptureStream,
            described: true,
            client_id: Some(7),
            app_name: Some(String::from("Zoom")),
            label: String::from("Zoom"),
            ..Node::default()
        });
        graph.upsert_port(crate::graph::Port {
            id: 20,
            node_id: 1,
            direction: crate::graph::PortDirection::Output,
            monitor: false,
            channel: None,
        });
        graph.upsert_port(crate::graph::Port {
            id: 21,
            node_id: 2,
            direction: crate::graph::PortDirection::Input,
            monitor: false,
            channel: None,
        });
        graph.upsert_link(Link {
            id: 22,
            output_node: 1,
            output_port: 20,
            input_node: 2,
            input_port: 21,
        });

        let map = graph.audio_map(OURS);
        let mic = map
            .iter()
            .find(|found| found.name == "Microfone USB")
            .expect("the microphone is on the map");
        assert_eq!(mic.heard_on, None);
        assert_eq!(mic.also_to, vec![String::from("Zoom")]);
    }
}

/// Something the graph shows that a person would want told.
///
/// **Facts and not sentences.** The words belong to the surface, which is where
/// the translations and the tone live; what this crate can say is what it can
/// prove from the graph. Each of these is a real arrangement that looks like
/// success from every screen the desktop has, which is why it has to be
/// pointed at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// A receiver is recording one output while a programme plays on another.
    /// The meeting hears silence where the person hears a video, and
    /// nothing on either side of it looks wrong.
    RecordingAnotherOutput {
        /// Who is recording.
        receiver: String,
        /// The output they are recording the sound of.
        recorded: String,
        /// The programme they are therefore missing.
        programme: String,
        /// Its stream, so the surface can offer to add it.
        stream: GlobalId,
        /// Where that programme is actually playing.
        playing_on: String,
    },
    /// A Bluetooth headset has dropped to its call profile because something is
    /// using its microphone.
    ///
    /// WirePlumber's own policy does this and it is right to: the person asked
    /// for the headset's microphone. What is missing is anybody saying so, and
    /// the reason music suddenly sounds worse is not guessable.
    HeadsetInCallMode {
        /// What the headset calls itself.
        device: String,
        /// Its card, so the surface can offer another profile.
        card: GlobalId,
        /// Who is using the microphone, when the graph says.
        using: String,
    },
}

impl Graph {
    /// Everything worth telling somebody about the way sound is arranged.
    ///
    /// Ordered so that two readings of one machine say the same things in the same
    /// order: a warning that moves is a warning somebody dismisses.
    #[must_use]
    pub fn findings(&self, our_app_id: &str) -> Vec<Finding> {
        let mut found = Vec::new();
        found.extend(self.recording_another_output(our_app_id));
        found.extend(self.headset_in_call_mode(our_app_id));
        found
    }

    /// Somebody is recording the speakers while the sound is elsewhere.
    ///
    /// Only programmes that are actually making sound, and only ones the receiver
    /// is not already getting some other way: a warning about a paused player, or
    /// about a programme already in the receiver's mix, is a warning that teaches
    /// people to ignore the next one.
    fn recording_another_output(&self, our_app_id: &str) -> Vec<Finding> {
        let mut found = Vec::new();
        for recording in self.recordings(our_app_id) {
            let Origin::Monitor(recorded) = &recording.origin else {
                continue;
            };
            for journey in self.audio_map(our_app_id) {
                let Some(playing_on) = &journey.heard_on else {
                    continue;
                };
                // A programme the receiver already gets by another route is
                // not one it is missing.
                if playing_on == recorded
                    || journey.also_to.contains(&recording.who)
                    || self.node(journey.id).is_none_or(|node| {
                        node.state != crate::NodeState::Running
                            || node.kind != NodeKind::PlaybackStream
                    })
                {
                    continue;
                }
                found.push(Finding::RecordingAnotherOutput {
                    receiver: recording.who.clone(),
                    recorded: recorded.clone(),
                    programme: journey.name.clone(),
                    stream: journey.id,
                    playing_on: playing_on.clone(),
                });
            }
        }
        found.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
        found.dedup();
        found
    }

    /// A Bluetooth headset in its call profile, and why.
    ///
    /// The profile's own name is the observable: BlueZ calls the call profiles
    /// `headset-head-unit`, with `-msbc` and `-cvsd` variants, and the high
    /// quality one `a2dp-sink`. Matched on the shared part, so a variant nobody
    /// has met yet still reads as a call profile rather than as nothing.
    fn headset_in_call_mode(&self, our_app_id: &str) -> Vec<Finding> {
        let mut found = Vec::new();
        for card in self.cards() {
            let Some(profile) = self
                .active_profile(card.id)
                .and_then(|index| self.profiles_of(card.id).find(|known| known.index == index))
            else {
                continue;
            };
            if !profile.name.contains("headset-head-unit") {
                continue;
            }
            // Who is holding the microphone, when the graph says. A headset in
            // call mode with nobody recording is the policy having not caught up
            // yet, and naming nobody is better than naming the wrong programme.
            let using = self
                .recordings(our_app_id)
                .into_iter()
                .find(|recording| {
                    matches!(&recording.origin, Origin::Microphone(name)
                    if self.nodes().any(|node| {
                        &node.label == name && node.device_id == Some(card.id)
                    }))
                })
                .map(|recording| recording.who)
                .unwrap_or_default();
            found.push(Finding::HeadsetInCallMode {
                device: card.description.clone(),
                card: card.id,
                using,
            });
        }
        found.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
        found
    }
}

#[cfg(test)]
mod finding_tests {
    use super::*;
    use crate::graph::{Device, Link, Node, NodeState, Port, PortDirection};
    use crate::route::{Availability, Profile};

    const OURS: &str = crate::OUR_APP_ID;

    fn wire(graph: &mut Graph, from: GlobalId, to: GlobalId, monitor: bool) {
        let out = from * 1000 + to;
        graph.upsert_port(Port {
            id: out,
            node_id: from,
            direction: PortDirection::Output,
            monitor,
            channel: None,
        });
        graph.upsert_port(Port {
            id: out + 1,
            node_id: to,
            direction: PortDirection::Input,
            monitor: false,
            channel: None,
        });
        graph.upsert_link(Link {
            id: out + 2,
            output_node: from,
            output_port: out,
            input_node: to,
            input_port: out + 1,
        });
    }

    /// **It looks like success from every screen.** OBS is recording
    /// the speakers; the video is playing on the headphones. Nobody in the meeting
    /// hears it, the person hears it perfectly, and no other surface this desktop
    /// has would say a word.
    #[test]
    fn wrong_output_recording_is_reported() {
        let mut graph = Graph::default();
        let sink = |id: GlobalId, name: &str| Node {
            id,
            kind: NodeKind::Sink,
            name: format!("sink.{id}"),
            label: String::from(name),
            ..Node::default()
        };
        graph.upsert_node(sink(10, "Alto-falantes"));
        graph.upsert_node(sink(11, "Fones Bluetooth"));
        graph.upsert_node(Node {
            id: 70,
            kind: NodeKind::PlaybackStream,
            described: true,
            client_id: Some(7),
            state: NodeState::Running,
            app_name: Some(String::from("Firefox")),
            label: String::from("Firefox"),
            name: String::from("stream.70"),
            ..Node::default()
        });
        // Playing on the headphones.
        wire(&mut graph, 70, 11, false);
        // OBS records the speakers' monitor.
        graph.upsert_node(Node {
            id: 80,
            kind: NodeKind::CaptureStream,
            described: true,
            client_id: Some(8),
            app_name: Some(String::from("OBS Studio")),
            label: String::from("OBS Studio"),
            ..Node::default()
        });
        wire(&mut graph, 10, 80, true);

        let findings = graph.findings(OURS);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(
            findings[0],
            Finding::RecordingAnotherOutput {
                receiver: String::from("OBS Studio"),
                recorded: String::from("Alto-falantes"),
                programme: String::from("Firefox"),
                stream: 70,
                playing_on: String::from("Fones Bluetooth"),
            }
        );

        // And it goes quiet once the programme is where the recorder is looking:
        // a warning that stays after the cause has gone is a warning nobody reads.
        let mut fixed = graph.clone();
        fixed.remove(70);
        fixed.upsert_node(Node {
            id: 70,
            kind: NodeKind::PlaybackStream,
            described: true,
            client_id: Some(7),
            state: NodeState::Running,
            app_name: Some(String::from("Firefox")),
            label: String::from("Firefox"),
            name: String::from("stream.70"),
            ..Node::default()
        });
        wire(&mut fixed, 70, 10, false);
        assert!(fixed.findings(OURS).is_empty());
    }

    /// A paused programme is not worth a warning: it is silent, so nobody is
    /// missing anything, and a warning about it teaches people to ignore the next.
    #[test]
    fn silent_programme_is_unreported() {
        let mut graph = Graph::default();
        graph.upsert_node(Node {
            id: 10,
            kind: NodeKind::Sink,
            name: String::from("sink.10"),
            label: String::from("Alto-falantes"),
            ..Node::default()
        });
        graph.upsert_node(Node {
            id: 11,
            kind: NodeKind::Sink,
            name: String::from("sink.11"),
            label: String::from("Fones"),
            ..Node::default()
        });
        graph.upsert_node(Node {
            id: 70,
            kind: NodeKind::PlaybackStream,
            described: true,
            client_id: Some(7),
            state: NodeState::Idle,
            app_name: Some(String::from("Spotify")),
            label: String::from("Spotify"),
            name: String::from("stream.70"),
            ..Node::default()
        });
        wire(&mut graph, 70, 11, false);
        graph.upsert_node(Node {
            id: 80,
            kind: NodeKind::CaptureStream,
            described: true,
            client_id: Some(8),
            app_name: Some(String::from("OBS Studio")),
            label: String::from("OBS Studio"),
            ..Node::default()
        });
        wire(&mut graph, 10, 80, true);
        assert!(graph.findings(OURS).is_empty());
    }

    /// **Why the music suddenly sounds worse.** WirePlumber moves a
    /// headset to its call profile when something wants its microphone, which is
    /// right: the person asked for the microphone. What was missing is anybody
    /// saying so, and the cause is not guessable from the sound.
    #[test]
    fn call_mode_names_who_asked() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: 50,
            description: String::from("Sony WH-1000XM5"),
            form_factor: Some(String::from("headset")),
            bus: Some(String::from("bluetooth")),
            mixer_name: None,
        });
        graph.upsert_profile(
            50,
            Profile {
                index: 1,
                name: String::from("a2dp-sink"),
                description: String::from("Alta fidelidade"),
                available: Availability::Yes,
                // High fidelity is one output and no microphone, which is the
                // warning about a headset in call mode.
                sinks: 1,
                sources: 0,
            },
        );
        graph.upsert_profile(
            50,
            Profile {
                index: 2,
                name: String::from("headset-head-unit-msbc"),
                description: String::from("Chamada"),
                available: Availability::Yes,
                sinks: 1,
                sources: 1,
            },
        );
        graph.set_active_profile(50, 2);
        graph.upsert_node(Node {
            id: 60,
            kind: NodeKind::Source,
            device_id: Some(50),
            label: String::from("Sony WH-1000XM5"),
            name: String::from("bluez_input.sony"),
            ..Node::default()
        });
        graph.upsert_node(Node {
            id: 61,
            kind: NodeKind::CaptureStream,
            described: true,
            client_id: Some(7),
            app_name: Some(String::from("Firefox")),
            label: String::from("Firefox"),
            ..Node::default()
        });
        wire(&mut graph, 60, 61, false);

        let findings = graph.findings(OURS);
        assert_eq!(
            findings,
            vec![Finding::HeadsetInCallMode {
                device: String::from("Sony WH-1000XM5"),
                card: 50,
                using: String::from("Firefox"),
            }]
        );

        // Back on the high quality profile there is nothing to say.
        graph.set_active_profile(50, 1);
        assert!(graph.findings(OURS).is_empty());
    }
}
