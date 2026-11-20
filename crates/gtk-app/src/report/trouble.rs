//! "Something sounds wrong": the report's page of symptoms in the person's
//! words. The three this window can check say what is true of this
//! computer now, from the reading the window already keeps, and follow it
//! while the page is shown; the rest carry the sentence that saves a search
//! and the page of the window that answers them.

use super::{asking, verdict_row, Verdict};
use crate::audio::{Audio, GraphFollower};
use crate::devices::{self, silent_cards, Cause};
use crate::naming::{card_naming, naming};
use crate::silence::{self, ProgramName, FOCUS_DEVICES, FOCUS_VOLUME};
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, NodeKind, Volume};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Below this share of the card's own level, a microphone is quiet because
/// it was turned down rather than because it is a poor microphone.
const TOO_LOW: f64 = 0.6;
/// Above this much amplification, what is added is hiss and clipping: a
/// tenth over is ordinary headroom, half again is not.
const TOO_HIGH: f64 = 1.25;

/// What a fix does when pressed.
#[derive(Clone, Debug, PartialEq)]
enum Doing {
    /// One of the silence's own fixes: an unmute, or a place in the window.
    Silence(silence::Fix),
    /// Put the node's level at this percentage.
    Level(GlobalId, f64),
    /// Open one of the window's pages by its `app.*-view` action.
    View(&'static str),
}

impl Doing {
    /// Whether it opens a page of the window, which the report then leaves.
    fn leaves(&self) -> bool {
        match self {
            Doing::Silence(fix) => !matches!(fix, silence::Fix::Unmute(_)),
            Doing::Level(..) => false,
            Doing::View(_) => true,
        }
    }
}

/// A fix: its button's label, the button's accessible name and what it does.
#[derive(Clone, Debug, PartialEq)]
struct Fix {
    label: String,
    name: String,
    doing: Doing,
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
struct Finding {
    verdict: Verdict,
    found: String,
    meaning: String,
    fix: Option<Fix>,
}

/// The symptoms whose answer the graph holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Question {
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
fn why_silence(graph: &Graph, program_name: &dyn Fn(&bigsound_audio::Node) -> String) -> Finding {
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
            meaning: tr("Devices exist, but none is chosen, so a program asking for the speakers is given nothing. Choose one in Listen."),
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
        meaning: tr("The output is fine, so the silence is further in: the program's own volume, or its own choice of where to play. Programs has a row for each."),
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
/// Microfones offers the mode that does.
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
fn why_no_microphone(graph: &Graph) -> Finding {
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
            meaning: tr("Programs are given this microphone and hear nothing from it. They are not told it is muted, so they show no error either."),
            fix: Some(Fix {
                label: tr("Unmute"),
                name: tr("Unmute {name}").replace("{name}", &name),
                doing: Doing::Silence(silence::Fix::Unmute(in_use.id)),
            }),
        };
    }
    // The number Falar shows rounds to 0 %.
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
        meaning: tr("The microphone is fine here, so the problem is in the program: many ask for permission the first time, and a browser that was refused once stays refused."),
        fix: None,
    }
}

/// The microphone's level against the card's base level, where its gain
/// stops reducing and starts amplifying: the one point on the scale that
/// is a fact. The fix puts the level there.
fn why_the_gain_is_wrong(graph: &Graph) -> Finding {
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
            meaning: tr("Without it there is no way to tell a quiet setting from a quiet microphone. The level is in Speak if you want to move it by hand."),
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
            meaning: numbers(tr("It is at {now}% where this card expects {base}%, so everything it picks up arrives faint, and the noise filter has less to work with.")),
            fix: put_right,
        };
    }
    if share > TOO_HIGH {
        return Finding {
            verdict: Verdict::Bad,
            found: tr("The microphone is amplified past what the card does cleanly"),
            meaning: numbers(tr("It is at {now}% where this card expects {base}%. Past that point the extra is added afterwards, and what it adds is hiss and crackle rather than voice.")),
            fix: put_right,
        };
    }
    Finding {
        verdict: Verdict::Good,
        found: tr("The microphone's level is where this card wants it"),
        meaning: tr("So a voice that still comes through faint is the microphone itself, how far away it is, or a filter taking volume with the noise."),
        fix: None,
    }
}

/// Where a way out of a symptom leads.
#[derive(Clone, Debug, PartialEq)]
enum Leads {
    /// A place in the window.
    Window(Doing),
    /// The report's own page that watches what was late.
    CutOuts,
}

/// One symptom: its words, the sentence under it, the check that answers it
/// here, and the ways out.
struct Symptom {
    says: String,
    advice: String,
    answered: Option<Question>,
    leads: Vec<(String, Leads)>,
}

/// The symptoms, in order.
// shape: declares a view
fn symptoms() -> Vec<Symptom> {
    let listen = || Leads::Window(Doing::View("app.listen-view"));
    let input = || Leads::Window(Doing::View("app.input-view"));
    let programs = || Leads::Window(Doing::View("app.programs-view"));
    let cards = || Leads::Window(Doing::Silence(silence::Fix::Cards));
    let in_output = |focus| Leads::Window(Doing::Silence(silence::Fix::Output(focus)));
    let measure = || (tr("Find out what is interrupting it"), Leads::CutOuts);
    vec![
        Symptom {
            says: tr("I cannot hear any sound"),
            advice: tr("Sound stops at the first thing in its way, so the order matters: the device, then whether it is muted, then the program's own volume."),
            answered: Some(Question::Silence),
            leads: vec![(tr("Where the sound comes out"), listen())],
        },
        Symptom {
            says: tr("The sound comes out of the wrong place"),
            advice: tr("A program remembers where it was last playing, even after that device is gone. Listen sets the usual device; Programs sets the exception."),
            answered: None,
            leads: vec![(tr("What each program is playing to"), programs())],
        },
        Symptom {
            says: tr("One program has no sound"),
            advice: tr("Its own volume and its own mute are separate from this computer's. A program that never asked to play anything is not in the list at all, and that is the program's doing rather than the sound server's."),
            answered: None,
            leads: vec![(tr("A row for each program"), programs())],
        },
        Symptom {
            says: tr("My microphone does not work"),
            advice: tr("Four things in a row: a microphone exists, one of them is in use, it is not muted, and the program was allowed to use it."),
            answered: Some(Question::Microphone),
            leads: vec![(tr("Which microphone, and how loud"), input())],
        },
        Symptom {
            says: tr("My microphone is too quiet, or it distorts"),
            advice: tr("Noise removal takes volume with the noise, and a level pushed well past what the card was built for adds hiss and crackle instead of loudness."),
            answered: Some(Question::Gain),
            leads: vec![(tr("The microphone's level"), input())],
        },
        Symptom {
            says: tr("Bluetooth sound is bad"),
            advice: tr("Headphones send a much poorer sound while their own microphone is in use, because they cannot do both well at once. Using this computer's microphone for the call keeps the music quality."),
            answered: None,
            leads: vec![(tr("The headphones' mode, and whether calls switch it"), cards())],
        },
        Symptom {
            says: tr("The sound cuts out or stutters"),
            advice: tr("A busy computer delivers sound late, and late sound is a gap. Bluetooth adds interference to the same symptom: a crowded 2.4 GHz band drops packets that arrive as clicks."),
            answered: None,
            leads: vec![measure()],
        },
        Symptom {
            says: tr("HDMI or DisplayPort does not appear"),
            advice: tr("A screen offers sound only while it is on and awake, and a card can be in a mode that leaves its digital sockets out. Both make the device vanish from the list rather than fail."),
            answered: None,
            leads: vec![(tr("Each card and the mode it is in"), cards())],
        },
        Symptom {
            says: tr("The volume is too low even at 100%"),
            advice: tr("Some recordings are simply quiet, and some devices are. The volume in Listen goes past 100% for those, at the cost of distortion at the top."),
            answered: None,
            leads: vec![(
                tr("The volume of the device in use"),
                in_output(FOCUS_VOLUME),
            )],
        },
        Symptom {
            says: tr("The sound stopped after suspending"),
            advice: tr("The card comes back before the programs holding it notice, and a program can be left playing into a device that is no longer the same one. Choosing the output again is usually enough."),
            answered: None,
            leads: vec![(tr("Choose the output again"), in_output(FOCUS_DEVICES))],
        },
        Symptom {
            says: tr("The sound takes a moment to start"),
            advice: tr("Devices are allowed to sleep to save power, and waking one costs the beginning of the first sound. Measuring what was late tells whether the device was asleep."),
            answered: None,
            leads: vec![measure()],
        },
    ]
}

/// Carry out `doing` from `widget`, through `audio` for a change of the
/// graph; one that opens a page of the window closes the report so the page
/// shows.
fn carry_out(doing: &Doing, audio: &Weak<Audio>, widget: &gtk::Widget) {
    match doing {
        Doing::Silence(fix) => silence::apply(fix, audio, widget),
        Doing::Level(node, percent) => {
            if let Some(audio) = audio.upgrade() {
                audio.send(AudioCommand::SetVolume {
                    node: *node,
                    percent: *percent,
                });
            }
        }
        Doing::View(action) => {
            let _ = widget.activate_action(action, None);
        }
    }
    if doing.leaves() {
        if let Some(dialog) = widget
            .ancestor(adw::Dialog::static_type())
            .and_downcast::<adw::Dialog>()
        {
            dialog.close();
        }
    }
}

/// A row out of a symptom, `words`, that goes where `leads`: a place in the
/// window through `audio`, or `cut_outs` pushed on `root`.
fn lead_row(
    words: &str,
    leads: Leads,
    audio: &Weak<Audio>,
    (root, cut_outs): (&adw::NavigationView, &adw::NavigationPage),
) -> adw::ActionRow {
    let subtitle = if leads == Leads::CutOuts {
        tr("Watches the sound for five seconds and says what was late")
    } else {
        String::new()
    };
    let row = super::leading_row(words, &subtitle);
    let (root, cut_outs, audio) = (root.downgrade(), cut_outs.downgrade(), audio.clone());
    row.connect_activated(move |row| match &leads {
        Leads::Window(doing) => carry_out(doing, &audio, row.upcast_ref()),
        Leads::CutOuts => {
            if let (Some(root), Some(page)) = (root.upgrade(), cut_outs.upgrade()) {
                root.push(&page);
            }
        }
    });
    row
}

/// The sentence under a symptom.
fn advice_row(words: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::builder()
        .label(words)
        .wrap(true)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["dimmed"])
        .margin_top(9)
        .margin_bottom(9)
        .margin_start(12)
        .margin_end(12)
        .build();
    let row = gtk::ListBoxRow::builder()
        .child(&label)
        .activatable(false)
        .build();
    // GTK names no row after its content.
    row.update_property(&[gtk::accessible::Property::Label(words)]);
    row
}

/// A checked symptom's finding, the slot it is shown in and its fix.
struct Checked {
    question: Question,
    /// The group-like row the finding is put in, replaced on each reading.
    expander: adw::ExpanderRow,
    finding: RefCell<adw::ActionRow>,
    /// The fix the finding shown offers.
    fix: RefCell<Option<Fix>>,
}

impl Checked {
    /// `question` under `expander`, still looking.
    fn new(question: Question, expander: &adw::ExpanderRow) -> Rc<Self> {
        let finding = asking(&tr("Looking at this computer…"), "");
        expander.add_row(&finding);
        Rc::new(Checked {
            question,
            expander: expander.clone(),
            finding: RefCell::new(finding),
            fix: RefCell::default(),
        })
    }
}

/// The page, and the window's reading it follows while shown.
pub(super) struct Trouble {
    pub(super) page: adw::NavigationPage,
    checked: Vec<Rc<Checked>>,
    audio: Weak<Audio>,
    program_name: ProgramName,
    /// Held while the page is shown: the window's readings reach it.
    following: RefCell<Option<Rc<GraphFollower>>>,
}

impl Trouble {
    /// The page over `audio`'s reading; its way to what was late pushes
    /// `cut_outs` on `root`.
    pub(super) fn new(
        audio: &Weak<Audio>,
        program_name: &ProgramName,
        (root, cut_outs): (&adw::NavigationView, &adw::NavigationPage),
    ) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(tr("What is happening?"))
            .description(tr(
                "Pick what you are living with. The answer appears right below it.",
            ))
            .build();
        let mut checked = Vec::new();
        for symptom in symptoms() {
            let expander = adw::ExpanderRow::builder()
                .title(&symptom.says)
                .use_markup(false)
                .build();
            // libadwaita names the header only; a screen reader reaches the row too.
            expander
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Label(&symptom.says)]);
            if let Some(question) = symptom.answered {
                checked.push(Checked::new(question, &expander));
            }
            expander.add_row(&advice_row(&symptom.advice));
            for (words, leads) in symptom.leads {
                expander.add_row(&lead_row(&words, leads, audio, (root, cut_outs)));
            }
            group.add(&expander);
        }
        let column = super::column();
        column.append(&group);
        let trouble = Rc::new(Trouble {
            page: super::subpage(&tr("Something sounds wrong"), &column),
            checked,
            audio: audio.clone(),
            program_name: program_name.clone(),
            following: RefCell::default(),
        });
        let weak = Rc::downgrade(&trouble);
        trouble.page.connect_shown(move |_| {
            if let Some(trouble) = weak.upgrade() {
                trouble.follow();
            }
        });
        let weak = Rc::downgrade(&trouble);
        trouble.page.connect_hidden(move |_| {
            if let Some(trouble) = weak.upgrade() {
                trouble.stop();
            }
        });
        trouble
    }

    /// Stop following the window's readings.
    pub(super) fn stop(&self) {
        self.following.replace(None);
    }

    /// Show the window's reading now and each one after, until hidden.
    fn follow(self: &Rc<Self>) {
        let Some(audio) = self.audio.upgrade() else {
            self.look(None);
            return;
        };
        let weak = Rc::downgrade(self);
        let follower: Rc<GraphFollower> = Rc::new(move |graph| {
            if let Some(trouble) = weak.upgrade() {
                trouble.look(graph);
            }
        });
        audio.follow(&follower);
        self.following.replace(Some(follower));
        self.look(audio.graph().as_ref());
    }

    /// Fill every finding from one reading, so two cannot describe two
    /// moments. A reading still arriving changes nothing.
    fn look(self: &Rc<Self>, graph: Option<&Graph>) {
        if graph.is_some_and(|graph| !silence::described(graph)) {
            return;
        }
        for checked in &self.checked {
            let finding = match graph {
                None => Finding {
                    verdict: Verdict::Bad,
                    found: tr("The sound server did not answer"),
                    meaning: tr(
                        "Nothing about this computer's sound can be checked until it does.",
                    ),
                    fix: None,
                },
                Some(graph) => match checked.question {
                    Question::Silence => why_silence(graph, &*self.program_name),
                    Question::Microphone => why_no_microphone(graph),
                    Question::Gain => why_the_gain_is_wrong(graph),
                },
            };
            self.show(checked, finding);
        }
    }

    /// Put `finding` in place of the one `checked` shows; the same finding
    /// stays as it is, so the focus and a screen reader stay on it.
    fn show(self: &Rc<Self>, checked: &Rc<Checked>, finding: Finding) {
        let shown = checked.finding.borrow().clone();
        if shown.title() == finding.found
            && shown.subtitle().unwrap_or_default() == finding.meaning
            && *checked.fix.borrow() == finding.fix
        {
            return;
        }
        let row = verdict_row(finding.verdict, &finding.found, &finding.meaning);
        if let Some(fix) = &finding.fix {
            row.add_suffix(&self.fix_button(checked, fix));
        }
        let had_focus = shown.has_focus() || shown.focus_child().is_some();
        insert_after(&checked.expander, &row, &shown);
        checked.expander.remove(&shown);
        if had_focus {
            row.grab_focus();
        }
        checked.finding.replace(row);
        checked.fix.replace(finding.fix);
    }

    /// The button that carries out `fix`: what changes in the window is said
    /// by the next reading, on the finding, which keeps the focus.
    fn fix_button(self: &Rc<Self>, checked: &Rc<Checked>, fix: &Fix) -> gtk::Button {
        let button = silence::fix_button();
        button.set_label(&fix.label);
        // A button names itself after its label by a relation, which
        // outranks a label.
        button.reset_relation(gtk::AccessibleRelation::LabelledBy);
        button.update_property(&[gtk::accessible::Property::Label(&fix.name)]);
        let (weak, checked, doing) = (
            Rc::downgrade(self),
            Rc::downgrade(checked),
            fix.doing.clone(),
        );
        button.connect_clicked(move |button| {
            let (Some(trouble), Some(checked)) = (weak.upgrade(), checked.upgrade()) else {
                return;
            };
            carry_out(&doing, &trouble.audio, button.upcast_ref());
            if doing.leaves() {
                return;
            }
            let finding = checked.finding.borrow().clone();
            finding.grab_focus();
            button.set_visible(false);
        });
        button
    }
}

/// Put `row` right after `sibling` in `expander`, where libadwaita's API
/// only appends.
fn insert_after(expander: &adw::ExpanderRow, row: &adw::ActionRow, sibling: &adw::ActionRow) {
    let list = sibling.parent().and_downcast::<gtk::ListBox>();
    match list {
        Some(list) => list.insert(row, sibling.index() + 1),
        None => expander.add_row(row),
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
    /// there. Oracle: the Sound Centre's thresholds, 60% and 125% of the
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
    /// Microfones offers its mode; without one there is nothing to press.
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

    /// Every symptom leads somewhere, and the two the timings answer lead
    /// to the page that measures them. Oracle: the Sound Centre's list.
    #[test]
    fn symptoms_lead_somewhere() {
        let all = symptoms();
        assert_eq!(all.len(), 11);
        assert!(all.iter().all(|symptom| !symptom.leads.is_empty()));
        let measured = all
            .iter()
            .filter(|symptom| {
                symptom
                    .leads
                    .iter()
                    .any(|(_, leads)| *leads == Leads::CutOuts)
            })
            .count();
        assert_eq!(measured, 2);
    }
}
