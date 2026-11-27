//! "Where the sound goes": the report's page that writes each path in words,
//! from the program to its device with whatever sits between named in the
//! middle. It draws the reading the window already keeps, when shown and on
//! Refresh, so it adds no PipeWire connection and runs nothing while idle.
//!
//! ```text
//! Firefox → Headphones
//! Microphone → Noise reduction → Discord
//! ```

use super::{Verdict, fact, verdict_row};
use crate::audio::Audio;
use crate::tr;
use bigsound_audio::{GlobalId, Graph, NodeKind};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::{Rc, Weak};

/// How far back along the links to walk from a device: a real chain is two
/// or three hops, and a graph with a loop must still end.
const DEEPEST: usize = 10;

/// The sinks (`capture` false) or sources sound leaves or enters by,
/// virtual ones included, by name so the page keeps its order.
fn endpoints(graph: &Graph, capture: bool) -> Vec<GlobalId> {
    let wanted = if capture {
        NodeKind::Source
    } else {
        NodeKind::Sink
    };
    let mut found: Vec<GlobalId> = graph
        .nodes()
        .filter(|node| node.kind == wanted)
        .map(|node| node.id)
        .collect();
    found.sort_by_key(|id| graph.node(*id).map(|node| node.label.clone()));
    found
}

/// Every path that touches `device`, in the order the sound travels, the
/// longest first and each once: a stereo connection is two links.
fn paths_into(graph: &Graph, device: GlobalId, capture: bool) -> Vec<Vec<GlobalId>> {
    let mut paths = Vec::new();
    walk(graph, device, capture, &mut vec![device], &mut paths);
    if !capture {
        for path in &mut paths {
            path.reverse();
        }
    }
    paths.sort_by(|left, right| right.len().cmp(&left.len()).then(left.cmp(right)));
    paths.dedup();
    paths
}

/// Follow the links from `at`: into it for playback, out of it for capture.
/// A path ends at a program, at another device or at [`DEEPEST`].
fn walk(
    graph: &Graph,
    at: GlobalId,
    capture: bool,
    behind: &mut Vec<GlobalId>,
    paths: &mut Vec<Vec<GlobalId>>,
) {
    let next: Vec<GlobalId> = if capture {
        graph.links_out_of(at).map(|link| link.input_node).collect()
    } else {
        graph.links_into(at).map(|link| link.output_node).collect()
    };
    let next: Vec<GlobalId> = next.into_iter().filter(|id| !behind.contains(id)).collect();
    let mut branched = false;
    for id in next {
        let Some(node) = graph.node(id) else {
            continue;
        };
        branched = true;
        behind.push(id);
        if node.kind.is_device() || behind.len() >= DEEPEST {
            paths.push(behind.clone());
        } else {
            walk(graph, id, capture, behind, paths);
        }
        behind.pop();
    }
    if !branched && behind.len() > 1 {
        paths.push(behind.clone());
    }
}

/// One path in words.
fn path_in_words(graph: &Graph, path: &[GlobalId]) -> String {
    path.iter()
        .filter_map(|id| graph.node(*id))
        .map(|node| node.label.as_str())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(" → ")
}

/// A device with each path through it in words.
fn device_row(graph: &Graph, label: &str, paths: &[Vec<GlobalId>]) -> adw::ExpanderRow {
    let count = u32::try_from(paths.len()).unwrap_or(u32::MAX);
    let row = adw::ExpanderRow::builder()
        .title(label)
        .subtitle(
            gettextrs::ngettext(
                "{count} thing is connected to it",
                "{count} things are connected to it",
                count,
            )
            .replace("{count}", &count.to_string()),
        )
        .expanded(true)
        .use_markup(false)
        .build();
    // libadwaita names the header only; a screen reader reaches the row too.
    row.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(label)]);
    for path in paths {
        row.add_row(
            &adw::ActionRow::builder()
                .title(path_in_words(graph, path))
                .title_selectable(true)
                .use_markup(false)
                .build(),
        );
    }
    row
}

/// The page and the window's reading it draws.
pub(super) struct Paths {
    pub(super) page: adw::NavigationPage,
    playback: adw::PreferencesGroup,
    capture: adw::PreferencesGroup,
    identity: adw::PreferencesGroup,
    audio: Weak<Audio>,
}

impl Paths {
    pub(super) fn new(audio: &Weak<Audio>) -> Rc<Self> {
        let playback = adw::PreferencesGroup::builder()
            .title(tr("What you hear"))
            .description(tr(
                "Sound travels left to right. Anything between the two ends is on the way.",
            ))
            .build();
        let capture = adw::PreferencesGroup::builder()
            .title(tr("What is heard from you"))
            .build();
        let identity = adw::PreferencesGroup::builder()
            .title(tr("The names the sound service uses"))
            .build();
        let refresh = gtk::Button::builder()
            .label(tr("Refresh"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        playback.set_header_suffix(Some(&refresh));
        let column = super::column();
        column.append(&playback);
        column.append(&capture);
        column.append(&identity);
        let paths = Rc::new(Paths {
            page: super::subpage(&tr("Where the sound goes"), &column),
            playback,
            capture,
            identity,
            audio: audio.clone(),
        });
        let weak = Rc::downgrade(&paths);
        paths.page.connect_shown(move |_| {
            if let Some(paths) = weak.upgrade() {
                paths.fill();
            }
        });
        let weak = Rc::downgrade(&paths);
        refresh.connect_clicked(move |_| {
            if let Some(paths) = weak.upgrade() {
                paths.fill();
            }
        });
        paths
    }

    /// Draw the window's current reading in place of the last one.
    fn fill(&self) {
        for group in [&self.playback, &self.capture, &self.identity] {
            super::clear(group);
        }
        let audio = self.audio.upgrade();
        let reading = audio.as_ref().map(|audio| audio.graph());
        let Some(graph) = reading.as_ref().and_then(|graph| graph.as_ref()) else {
            self.playback.add(&verdict_row(
                Verdict::Bad,
                &tr("The sound service did not answer"),
                &tr("There is nothing to draw until it does."),
            ));
            self.capture.set_visible(false);
            self.identity.set_visible(false);
            return;
        };
        for (group, capturing) in [(&self.playback, false), (&self.capture, true)] {
            let mut drawn = false;
            for device in endpoints(graph, capturing) {
                let paths = paths_into(graph, device, capturing);
                let Some(node) = graph.node(device).filter(|_| !paths.is_empty()) else {
                    continue;
                };
                drawn = true;
                group.add(&device_row(graph, &node.label, &paths));
            }
            if !drawn {
                let found = if capturing {
                    tr("Nothing is listening")
                } else {
                    tr("Nothing is playing")
                };
                group.add(&verdict_row(
                    Verdict::Good,
                    &found,
                    &tr("Paths appear here while something is using the sound."),
                ));
            }
            group.set_visible(true);
        }
        // The identifiers a bug report needs and the sentences above leave out.
        let mut named: Vec<&bigsound_audio::Node> = graph.nodes().collect();
        named.sort_by_key(|node| node.id);
        for node in named {
            self.identity.add(&fact(
                &node.label,
                node.media_class.as_deref().unwrap_or_default(),
                &node.id.to_string(),
            ));
        }
        self.identity.set_visible(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_audio::{Link, Node};

    /// Every link gets the same made-up pair of ports: this page walks nodes.
    fn graph_of(nodes: &[(GlobalId, NodeKind, &str)], links: &[(GlobalId, GlobalId)]) -> Graph {
        let mut graph = Graph::default();
        for (id, kind, label) in nodes {
            graph.upsert_node(Node {
                id: *id,
                kind: *kind,
                name: String::from(*label),
                label: String::from(*label),
                ..Node::default()
            });
        }
        for (index, (from, to)) in links.iter().enumerate() {
            graph.upsert_link(Link {
                id: 1000 + GlobalId::try_from(index).unwrap(),
                output_node: *from,
                output_port: 0,
                input_node: *to,
                input_port: 0,
            });
        }
        graph
    }

    fn words(graph: &Graph, device: GlobalId, capture: bool) -> Vec<String> {
        paths_into(graph, device, capture)
            .iter()
            .map(|path| path_in_words(graph, path))
            .collect()
    }

    /// Each program is its own line into the device, in the direction the
    /// sound travels, a stereo connection once and a filter named in the
    /// middle. Oracle: the Sound Center's paths of the same graphs.
    #[test]
    fn paths_in_words() {
        let fan_in = graph_of(
            &[
                (1, NodeKind::Sink, "Fones"),
                (2, NodeKind::PlaybackStream, "Firefox"),
                (3, NodeKind::PlaybackStream, "Spotify"),
            ],
            &[(2, 1), (2, 1), (3, 1)],
        );
        assert_eq!(
            words(&fan_in, 1, false),
            ["Firefox → Fones", "Spotify → Fones"]
        );
        let filtered = graph_of(
            &[
                (1, NodeKind::Source, "Microfone"),
                (2, NodeKind::CaptureStream, "Redução de ruído"),
            ],
            &[(1, 2)],
        );
        assert_eq!(words(&filtered, 1, true), ["Microfone → Redução de ruído"]);
        let classless = graph_of(
            &[
                (1, NodeKind::Sink, "Áudio interno"),
                (2, NodeKind::Other, "jamesdsp_filter"),
                (3, NodeKind::Sink, "JamesDSP Sink"),
            ],
            &[(2, 1), (3, 2)],
        );
        assert_eq!(
            words(&classless, 1, false),
            ["JamesDSP Sink → jamesdsp_filter → Áudio interno"]
        );
    }

    /// A loop a misconfigured filter builds still ends, and the devices keep
    /// their order by name.
    #[test]
    fn loops_end_devices_ordered() {
        let looped = graph_of(
            &[
                (1, NodeKind::Sink, "Saída"),
                (2, NodeKind::PlaybackStream, "A"),
                (3, NodeKind::PlaybackStream, "B"),
            ],
            &[(2, 1), (3, 2), (2, 3)],
        );
        let paths = paths_into(&looped, 1, false);
        assert!(!paths.is_empty() && paths.iter().all(|path| path.len() <= DEEPEST));
        let devices_graph = graph_of(
            &[
                (9, NodeKind::Sink, "Zebra"),
                (2, NodeKind::Sink, "Alpha"),
                (5, NodeKind::Source, "Microfone"),
            ],
            &[],
        );
        assert_eq!(endpoints(&devices_graph, false), vec![2, 9]);
        assert_eq!(endpoints(&devices_graph, true), vec![5]);
    }
}
