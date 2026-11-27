//! What is true of this computer for the three symptoms the window can
//! check: no sound, a microphone that does not work, and one that is too
//! quiet or distorts. Each reading of the graph gives a finding, with the
//! fix when something can be done.

use super::Verdict;
use crate::devices::{self, Cause, silent_cards};
use crate::naming::{card_naming, naming};
use crate::silence::{self, FOCUS_DEVICES};
use crate::tr;
use bigsound_audio::{GlobalId, Graph, NodeKind, Volume};

/// Below this share of the card's own level, a microphone is quiet because
/// it was turned down rather than because it is a poor microphone.
const TOO_LOW: f64 = 0.6;
/// Above this much amplification, what is added is hiss and clipping: a
/// tenth over is ordinary headroom, half again is not.
const TOO_HIGH: f64 = 1.25;

/// What a fix does when pressed.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Doing {
    /// One of the silence's own fixes: an unmute, or a place in the window.
    Silence(silence::Fix),
    /// Put the node's level at this percentage.
    Level(GlobalId, f64),
    /// Open one of the window's pages by its `app.*-view` action.
    View(&'static str),
}

impl Doing {
    /// Whether it opens a page of the window, which the report then leaves.
    pub(super) fn leaves(&self) -> bool {
        match self {
            Doing::Silence(fix) => !matches!(fix, silence::Fix::Unmute(_)),
            Doing::Level(..) => false,
            Doing::View(_) => true,
        }
    }
}

/// A fix: its button's label, the button's accessible name and what it does.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fix {
    pub(super) label: String,
    pub(super) name: String,
    pub(super) doing: Doing,
}

/// A fix whose label is also its accessible name.
fn fix(label: String, doing: Doing) -> Option<Fix> {
    Some(Fix {
        name: label.clone(),
        label,
        doing,
    })
}

/// What is true, what it means, and the fix when something can be done.
#[derive(Debug, PartialEq)]
pub(super) struct Finding {
    pub(super) verdict: Verdict,
    pub(super) found: String,
    pub(super) meaning: String,
    pub(super) fix: Option<Fix>,
}

/// The symptoms whose answer the graph holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Question {
    Silence,
    Microphone,
    /// The microphone's level is there, and it is the wrong amount of it.
    Gain,
}

/// A device's name as the pages say it, or its node's label.
fn device_name(graph: &Graph, node: GlobalId) -> String {
    graph
        .node(node)
        .map_or_else(String::new, |node| naming(graph, node).name)
}

/// Why there may be no sound: the silence the status card reads first,
/// then what lies beyond it.
pub(super) fn why_silence(
    graph: &Graph,
    program_name: &dyn Fn(&bigsound_audio::Node) -> String,
) -> Finding {
    if let Some(silence) = silence::silence(graph) {
        let said = silence.say(graph, program_name);
        return Finding {
            verdict: Verdict::Bad,
            found: said.sentence,
            meaning: String::new(),
            fix: Some(Fix {
                label: said.action,
                name: said.action_name,
                doing: Doing::Silence(said.fix),
            }),
        };
    }
    let Some(in_use) = graph.default_sink() else {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("No output is in use"),
            meaning: tr(
                "Devices exist, but none is chosen, so a program asking for the speakers is given nothing. Choose one in Listen.",
            ),
            fix: fix(
                tr("Choose an output"),
                Doing::Silence(silence::Fix::Output(FOCUS_DEVICES)),
            ),
        };
    };
    let name = device_name(graph, in_use.id);
    if !devices::devices(graph, NodeKind::Sink)
        .iter()
        .any(|output| output.id == in_use.id)
    {
        return Finding {
            verdict: Verdict::Note,
            found: tr("The sound goes to {name}, which is not a sound card").replace("{name}", &name),
            meaning: tr("Whether it plays from there is up to {name}. Where the sound goes shows the whole path.")
                .replace("{name}", &name),
            fix: None,
        };
    }
    Finding {
        verdict: Verdict::Good,
        found: tr("{name} is playing and turned up").replace("{name}", &name),
        meaning: tr(
            "The output is fine, so the silence is further in: the program's own volume, or its own choice of where to play. Programs has a row for each.",
        ),
        fix: None,
    }
}

/// A card that could record and whose mode does not: off, only playing, or
/// Bluetooth headphones keeping their microphone off for the music.
fn card_that_could_record(graph: &Graph) -> Option<String> {
    let silent = silent_cards(graph, NodeKind::Source)
        .into_iter()
        .find(|silent| {
            matches!(
                silent.cause,
                Cause::Off | Cause::OtherDirection | Cause::MicrophoneOff
            )
        })?;
    graph
        .card(silent.card)
        .map(|card| card_naming(graph, card).name)
}

fn open_speak() -> Option<Fix> {
    fix(tr("Open Speak"), Doing::View("app.input-view"))
}

/// No microphone at all: a card whose mode does not record is named, and
/// Microphones offers the mode that does.
fn no_microphone(graph: &Graph) -> Finding {
    let card = card_that_could_record(graph);
    Finding {
        verdict: Verdict::Bad,
        found: tr("This computer has no microphone"),
        meaning: card.as_ref().map_or_else(
            || tr("Nothing is offering to record. A headset microphone needs the headset connected and its card in a mode that records."),
            |card| tr("{card} can record, and the mode it is in does not. Microphones offers the mode that does.").replace("{card}", card),
        ),
        fix: card.and(fix(tr("Open Microphones"), Doing::View("app.microphones-view"))),
    }
}

/// The same walk for recording: no microphone, none in use, muted, at zero.
pub(super) fn why_no_microphone(graph: &Graph) -> Finding {
    if devices::devices(graph, NodeKind::Source).is_empty() {
        return no_microphone(graph);
    }
    let Some(in_use) = graph.default_source() else {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("No microphone is in use"),
            meaning: tr("Microphones exist, but none is chosen. Choose one in Speak."),
            fix: open_speak(),
        };
    };
    let name = device_name(graph, in_use.id);
    let volume = graph.volume_of(in_use.id);
    if volume.is_some_and(|volume| volume.muted) {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("{name} is muted").replace("{name}", &name),
            meaning: tr(
                "Programs are given this microphone and hear nothing from it. They are not told it is muted, so they show no error either.",
            ),
            fix: Some(Fix {
                label: tr("Unmute"),
                name: tr("Unmute {name}").replace("{name}", &name),
                doing: Doing::Silence(silence::Fix::Unmute(in_use.id)),
            }),
        };
    }
    // The number Speak shows rounds to 0 %.
    if volume.is_some_and(|volume| volume.percent() < 0.5) {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("The level of {name} is at 0%").replace("{name}", &name),
            meaning: tr("Not muted, but turned all the way down. Its slider is in Speak."),
            fix: open_speak(),
        };
    }
    if let Some(card) = card_that_could_record(graph) {
        return Finding {
            verdict: Verdict::Good,
            found: tr("{name} is listening").replace("{name}", &name),
            meaning: tr("If you meant {card}, it is in a mode with no microphone.")
                .replace("{card}", &card),
            fix: open_speak(),
        };
    }
    Finding {
        verdict: Verdict::Good,
        found: tr("{name} is listening").replace("{name}", &name),
        meaning: tr(
            "The microphone is fine here, so the problem is in the program: many ask for permission the first time, and a browser that was refused once stays refused.",
        ),
        fix: None,
    }
}

/// The microphone's level against the card's base level, where its gain
/// stops reducing and starts amplifying: the one point on the scale that
/// is a fact. The fix puts the level there.
pub(super) fn why_the_gain_is_wrong(graph: &Graph) -> Finding {
    let Some(in_use) = graph.default_source() else {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("No microphone is in use"),
            meaning: tr("There is no level to be wrong until one is chosen."),
            fix: None,
        };
    };
    let (Some(route), Some(volume)) = (graph.route_of(in_use.id), graph.volume_of(in_use.id))
    else {
        return Finding {
            verdict: Verdict::Note,
            found: tr("This microphone does not say what its own level should be"),
            meaning: tr(
                "Without it there is no way to tell a quiet setting from a quiet microphone. The level is in Speak if you want to move it by hand.",
            ),
            fix: None,
        };
    };
    let base = Volume::percent_of_level(route.base_volume);
    let now = volume.percent();
    let numbers = |sentence: String| {
        sentence
            .replace("{now}", &now.round().to_string())
            .replace("{base}", &base.round().to_string())
    };
    let put_right = fix(
        tr("Set it to what the card was built for"),
        Doing::Level(in_use.id, base),
    );
    let share = now / base;
    if share < TOO_LOW {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("The microphone's own level is turned well down"),
            meaning: numbers(tr(
                "It is at {now}% where this card expects {base}%, so everything it picks up arrives faint, and the noise filter has less to work with.",
            )),
            fix: put_right,
        };
    }
    if share > TOO_HIGH {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("The microphone is amplified past what the card does cleanly"),
            meaning: numbers(tr(
                "It is at {now}% where this card expects {base}%. Past that point the extra is added afterwards, and what it adds is hiss and crackle rather than voice.",
            )),
            fix: put_right,
        };
    }
    Finding {
        verdict: Verdict::Good,
        found: tr("The microphone's level is where this card wants it"),
        meaning: tr(
            "So a voice that still comes through faint is the microphone itself, how far away it is, or a filter taking volume with the noise.",
        ),
        fix: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_audio::{Availability, Device, Node, Profile, Route};

    const CARD: GlobalId = 40;
    const MICROPHONE: GlobalId = 50;
    const SPEAKERS: GlobalId = 51;

    fn node(id: GlobalId, kind: NodeKind, name: &str) -> Node {
        Node {
            id,
            kind,
            name: name.into(),
            label: name.into(),
            described: true,
            ..Node::default()
        }
    }

    /// A stereo level at `percent`, muted or not.
    fn level(percent: f64, muted: bool) -> Volume {
        Volume {
            channels: vec![Volume::level_of_percent(percent); 2],
            muted,
            ..Volume::default()
        }
    }

    /// A card with speakers in use, and a microphone in use at `percent`
    /// whose card says its base level is `base` percent.
    fn with_microphone(percent: f64, base: f64, muted: bool) -> Graph {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: CARD,
            description: "Internal".into(),
            ..Device::default()
        });
        graph.upsert_node(node(SPEAKERS, NodeKind::Sink, "alsa_output.speakers"));
        let mut microphone = node(MICROPHONE, NodeKind::Source, "alsa_input.microphone");
        microphone.device_id = Some(CARD);
        microphone.card_profile_device = Some(1);
        graph.upsert_node(microphone);
        graph.upsert_route(
            CARD,
            Route {
                index: 1,
                device: 1,
                direction: bigsound_audio::PortDirection::Input,
                name: "analog-input-mic".into(),
                description: "Microphone".into(),
                volume: level(percent, muted),
                available: Availability::Yes,
                priority: 0,
                profiles: Vec::new(),
                devices: vec![1],
                base_volume: Volume::level_of_percent(base),
                latency_offset_ns: 0,
                codecs: None,
            },
        );
        graph.set_default_sink(Some("alsa_output.speakers".into()));
        graph.set_default_source(Some("alsa_input.microphone".into()));
        graph
    }

    /// The level judged against the card's base level, the fix putting it
    /// there. Oracle: the Sound Center's thresholds, 60% and 125% of the
    /// base.
    #[test]
    fn microphone_level_judged() {
        let judged = |percent| why_the_gain_is_wrong(&with_microphone(percent, 80.0, false));
        let low = judged(40.0);
        assert_eq!(low.verdict, Verdict::Bad);
        assert!(
            low.meaning.contains("40%") && low.meaning.contains("80%"),
            "{}",
            low.meaning
        );
        let Some(Doing::Level(node, percent)) = low.fix.map(|fix| fix.doing) else {
            panic!("no level to put right");
        };
        assert!(
            node == MICROPHONE && (percent - 80.0).abs() < 1e-3,
            "{percent}"
        );
        assert_eq!(judged(120.0).verdict, Verdict::Bad);
        let right = judged(80.0);
        assert_eq!((right.verdict, right.fix), (Verdict::Good, None));
    }

    /// A muted microphone in use is unmuted by its node; one at zero opens
    /// Input; one that is fine has no fix.
    #[test]
    fn microphone_walk() {
        let muted = why_no_microphone(&with_microphone(70.0, 100.0, true));
        assert_eq!(muted.verdict, Verdict::Bad);
        assert_eq!(
            muted.fix.map(|fix| fix.doing),
            Some(Doing::Silence(silence::Fix::Unmute(MICROPHONE)))
        );
        let zero = why_no_microphone(&with_microphone(0.0, 100.0, false));
        assert_eq!(
            zero.fix.map(|fix| fix.doing),
            Some(Doing::View("app.input-view"))
        );
        let fine = why_no_microphone(&with_microphone(70.0, 100.0, false));
        assert_eq!((fine.verdict, fine.fix), (Verdict::Good, None));
    }

    /// No microphone at all: a card in a mode that only plays is named, and
    /// Microphones offers its mode; without one there is nothing to press.
    #[test]
    fn no_microphone_names_card() {
        let mut graph = Graph::default();
        graph.upsert_device(Device {
            id: CARD,
            description: "USB interface".into(),
            bus: Some("usb".into()),
            ..Device::default()
        });
        let bare = why_no_microphone(&graph);
        assert_eq!((bare.verdict, bare.fix), (Verdict::Bad, None));
        for (index, sinks, sources) in [(1, 1, 0), (2, 1, 1)] {
            graph.upsert_profile(
                CARD,
                Profile {
                    index,
                    name: format!("profile-{index}"),
                    description: format!("Profile {index}"),
                    available: Availability::Yes,
                    sinks,
                    sources,
                    ..Profile::default()
                },
            );
        }
        graph.set_active_profile(CARD, 1);
        let found = why_no_microphone(&graph);
        assert_eq!(
            found.fix.map(|fix| fix.doing),
            Some(Doing::View("app.microphones-view"))
        );
        assert!(!found.meaning.contains('{'), "{}", found.meaning);
    }

    /// The silence the status card reads comes first, with its own fix; a
    /// sound card in use and playing has none.
    #[test]
    fn silence_walk() {
        let program_name = |node: &Node| node.label.clone();
        let mut graph = with_microphone(70.0, 100.0, false);
        let fine = why_silence(&graph, &program_name);
        assert_eq!((fine.verdict, fine.fix), (Verdict::Good, None));
        graph.set_volume(SPEAKERS, level(50.0, true));
        let muted = why_silence(&graph, &program_name);
        assert_eq!(muted.verdict, Verdict::Bad);
        assert_eq!(
            muted.fix.map(|fix| fix.doing),
            Some(Doing::Silence(silence::Fix::Unmute(SPEAKERS)))
        );
    }
}
