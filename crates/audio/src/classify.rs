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
//! cancellation and equalizers publish a source of their own, so a walk that
//! stopped at the first thing calling itself a source would report "Fonte
//! virtual" on every machine that has one, including this one,, three times
//! over. The walk goes through them and names them in passing, which is how the
//! answer comes out as "USB microphone → Noise reduction → Discord".

use crate::graph::{GlobalId, Graph, Node, NodeKind};

/// How far a walk may go before the graph is assumed to be lying. A real chain
/// is two or three hops; ten leaves room for an unusual one and stops a graph
/// with a loop in it.
const DEEPEST: usize = 10;

/// What a recording is OF, once its chain has been walked to the end.
///
/// Non-exhaustive: a kind of source this crate learns to name later is a new
/// variant, and a reader that does not know it shows the recording plainly.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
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
    /// A source with nothing recognizable behind it. Said as what it is rather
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
    /// with the recorder: `["USB microphone", "Noise reduction", "Discord"]`.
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
    /// - **the meters of `ours`**, by identity: a level bar somebody opened to look
    ///   at the level must not light the indicator that says they are being
    ///   recorded;
    /// - **nodes with no client**, which are the graph being wired rather than
    ///   a program asking: the filter chains on this machine hold the microphone
    ///   open all session, and counting them lit the indicator forever.
    #[must_use]
    pub fn recordings(&self, ours: &crate::Identity) -> Vec<Recording> {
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
                    // matters on this machine: the echo canceler's input is a
                    // `Stream/Input/Audio` with a client, and counting it lit
                    // the indicator for the whole session.
                    && node.link_group.is_none()
                    && !node.is_ours(ours)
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
        let mut entered = Vec::new();
        self.trace_back(recorder.id, &mut entered, DEEPEST)
            .unwrap_or((Origin::Nothing, Vec::new(), None))
    }

    /// Where the sound arriving at `at` comes from, or `None` when nothing feeds it.
    ///
    /// **Every input is followed, and a microphone behind any of them wins.** A
    /// mix has several legs, and this desktop makes mixes: following a recorder
    /// that hears a program and the microphone down the program's leg alone
    /// would leave the microphone indicator dark while the microphone is being
    /// recorded. Otherwise the first leg answers, in the
    /// order below. `entered` holds, for each node the walk went through, the
    /// most depth it had left there: a node is entered again only with more,
    /// so a branch that reaches a shared filter after a longer one still looks
    /// behind it, and no node is entered more than [`DEEPEST`] times.
    fn trace_back(
        &self,
        at: GlobalId,
        entered: &mut Vec<(GlobalId, usize)>,
        depth: usize,
    ) -> Option<(Origin, Vec<String>, Option<GlobalId>)> {
        if depth == 0 {
            return None;
        }
        // **A filter's several nodes are one hop.** The sound goes in one
        // node and comes out another with no link between them, so the walk
        // asks the whole group for its inputs and treats them as this one's.
        let family = self.link_family(at);
        for &member in &family {
            enter(entered, member, depth);
        }
        let mut first = None;
        for link in self.feeding(&family) {
            let Some(node) = self.node(link.output_node) else {
                continue;
            };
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
                    // ours. A playback stream in a link group is not a program
                    // but a loopback's far side (each leg of a loopback mix
                    // is one), and the walk goes on through it to what feeds it.
                    NodeKind::PlaybackStream if node.link_group.is_none() => {
                        (Origin::Program(label.clone()), vec![label], None)
                    }
                    // Anything else is on the way: a filter chain's source, a
                    // loopback, a virtual device. Where the walk runs out of
                    // graph, whatever it last saw is the answer, said as
                    // the virtual thing it is rather than dressed up as a device.
                    // A node already entered with as much depth left has
                    // nothing more to show, and a cycle ends there.
                    _ if !enter(entered, node.id, depth - 1) => continue,
                    _ => match self.trace_back(node.id, entered, depth - 1) {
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

    /// The links into any node of `family`, in the order the walk tries them.
    ///
    /// **A monitor leg is a reference, not the subject.** An echo canceler has
    /// two inputs: the microphone it is cleaning, and the monitor of an output so
    /// it can subtract what the room is hearing. Node ids say nothing about which
    /// is which: the monitor can have the lower id, so a walk ordered by id alone
    /// would take it and answer "OBS is recording your speakers" about somebody's
    /// microphone, leaving the microphone indicator dark on the default install
    /// of this desktop.
    ///
    /// So the real inputs come first and a monitor only when there is nothing
    /// else: a filter fed by both is cleaning a microphone, and an indicator that
    /// has to be wrong should be wrong towards saying somebody is being recorded.
    ///
    /// Then by id, so that two readings of a machine with more than one path of
    /// the same kind answer the same way.
    fn feeding(&self, family: &[GlobalId]) -> Vec<&crate::graph::Link> {
        let mut feeding: Vec<&crate::graph::Link> = family
            .iter()
            .flat_map(|node| self.links_into(*node))
            .collect();
        feeding.sort_by_key(|link| {
            let reference = self.port(link.output_port).is_some_and(|port| port.monitor);
            (reference, link.output_node, link.id)
        });
        feeding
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

/// Record that the walk enters `node` with `depth` left; false when it was
/// already entered with as much.
fn enter(entered: &mut Vec<(GlobalId, usize)>, node: GlobalId, depth: usize) -> bool {
    match entered.iter_mut().find(|(id, _)| *id == node) {
        Some((_, most)) if *most >= depth => false,
        Some((_, most)) => {
            *most = depth;
            true
        }
        None => {
            entered.push((node, depth));
            true
        }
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

    const OURS: &crate::Identity = &crate::TEST_PROGRAM;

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

    /// A mix of a program and the microphone, built from loopbacks for a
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

        // Without the microphone the program is the origin, named as itself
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

    /// A source heard both directly and through a filter on its monitor
    /// port: the direct link still names the microphone.
    #[test]
    fn monitor_leg_keeps_direct_microphone() {
        let mut graph = Graph::default();
        graph.upsert_node(device(10, "Microfone USB"));
        graph.upsert_node(node(2, NodeKind::Other, "Filtro"));
        graph.upsert_node(node(3, NodeKind::CaptureStream, "OBS"));
        wire(&mut graph, 10, 2, true);
        wire(&mut graph, 2, 3, false);
        wire(&mut graph, 10, 3, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(
            found.origin,
            Origin::Microphone(String::from("Microfone USB"))
        );
    }

    /// A filter first reached at the end of a long branch is entered again
    /// from a short one, where the microphone behind it is within reach.
    #[test]
    fn shared_filter_reached_again_closer() {
        let mut graph = Graph::default();
        let recorder = 100;
        let shared = 50;
        graph.upsert_node(device(60, "Microfone USB"));
        graph.upsert_node(node(shared, NodeKind::Other, "Filtro"));
        graph.upsert_node(node(recorder, NodeKind::CaptureStream, "Gravador"));
        wire(&mut graph, 60, shared, false);
        // The long branch takes every hop but the last before it reaches the
        // filter, and has the lower ids, so the walk tries it first.
        let long = GlobalId::try_from(DEEPEST - 1).unwrap();
        for hop in 1..=long {
            graph.upsert_node(node(hop, NodeKind::Other, "Mixagem"));
            let into = if hop == 1 { recorder } else { hop - 1 };
            wire(&mut graph, hop, into, false);
        }
        wire(&mut graph, shared, long, false);
        wire(&mut graph, shared, recorder, false);

        let found = &graph.recordings(OURS)[0];
        assert_eq!(
            found.origin,
            Origin::Microphone(String::from("Microfone USB"))
        );
        assert_eq!(found.chain, vec!["Microfone USB", "Filtro", "Gravador"]);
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
        ours.app_id = Some(String::from(OURS.app_id));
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
    /// canceler: it reads the AKG on one node and publishes "BigLinux
    /// Echo-Cancelled Mic" on another, the two joined by `node.link-group` and
    /// by nothing else: there is no link between them for a walk to follow.
    ///
    /// Both halves of the answer are here. Without the group bridge the walk
    /// stops at the published source and reports a virtual source, so the
    /// indicator goes dark for somebody who IS being recorded; without the group
    /// exclusion the canceler's own input counts as a recorder, so it lights up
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
            "the canceler is not a second recorder: {:?}",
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
    /// BigLinux's echo canceler takes two inputs: the microphone it is cleaning,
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
