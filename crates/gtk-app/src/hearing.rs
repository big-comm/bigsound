//! "Test the sound": a short tone at a moderate level on an output, then
//! "Did you hear the sound?" with Yes and No. No says why there is no sound
//! when the graph explains it, else what the computer is doing and what to
//! check past it. The cards of Home and Listen and the strip of the
//! output in use in Sound outputs each hold one.
use crate::audio::Audio;
use crate::naming::naming;
use crate::silence::{self, FOCUS_DEVICES, Fix, ProgramName, Said};
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, TEST_TONE_NODE};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Whether a test tone plays on the output `node` now.
pub fn tone_on(graph: &Graph, node: &Node) -> bool {
    graph.nodes().any(|other| {
        other.name == TEST_TONE_NODE
            && node
                .serial
                .is_some_and(|serial| other.target.as_deref() == Some(serial.to_string().as_str()))
    })
}

/// Give `widget`, just shown, the focus once it is laid out, so the page
/// scrolls it into view, and say `text` from it: Orca speaks an
/// announcement only from the widget with the focus.
fn focus_and_say(widget: &gtk::Button, text: &str) {
    let (widget, text) = (widget.downgrade(), text.to_owned());
    glib::idle_add_local_once(move || {
        if let Some(widget) = widget.upgrade() {
            widget.grab_focus();
            crate::announce(&widget, &text);
        }
    });
}

/// The tone lasts a second; past this it did not start, or did not end in
/// the graph read.
const PATIENCE: Duration = Duration::from_secs(3);

/// Where the test is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    /// The tone was asked for; `seen` once the graph shows it.
    Playing {
        seen: bool,
    },
    /// "Did you hear the sound?" waits for Yes or No.
    Asking,
    /// No, or a tone that did not start: the reply shows.
    Replied,
}

/// "Test the sound", the question and the reply.
pub struct Hearing {
    /// "Test the sound", which the owner places.
    pub test: gtk::Button,
    /// The test's word, which a narrow window can hide.
    pub word: gtk::Label,
    /// The question and the reply, which the owner places under the test.
    pub answer: gtk::Box,
    question: adw::WrapBox,
    yes: gtk::Button,
    no: gtk::Button,
    reply: adw::WrapBox,
    reply_text: gtk::Label,
    reply_fix: gtk::Button,
    /// What the reply's button does.
    fix: RefCell<Option<Fix>>,
    stage: Cell<Stage>,
    /// The output a test plays on, as the owner said last.
    target: Cell<Option<GlobalId>>,
    /// The output under test.
    node: Cell<Option<GlobalId>>,
    /// Numbers the tests, so a late timeout of an older one does nothing.
    tests: Cell<u64>,
    audio: Weak<Audio>,
    program_name: ProgramName,
    /// The hearing as its own closures hold it.
    this: Weak<Hearing>,
}

/// "Test the sound" and its word.
fn test_button() -> (gtk::Button, gtk::Label) {
    let word = gtk::Label::new(Some(&tr("Test the sound")));
    let content = gtk::Box::builder().spacing(4).build();
    content.append(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
    content.append(&word);
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .tooltip_text(tr("Plays a short sound, at a moderate volume"))
        .css_classes(["flat", "tool", "test"])
        .build();
    (button, word)
}

/// "Did you hear the sound?" with Yes and No, large; Yes and No go under the
/// question where the line is narrow.
fn question() -> (adw::WrapBox, gtk::Button, gtk::Button) {
    let asked = tr("Did you hear the sound?");
    let line = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(6)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["hearing-question"])
        .visible(false)
        .build();
    line.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&asked)]);
    line.append(
        &gtk::Label::builder()
            .label(&asked)
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    let answer = |label: String, name: String| {
        let button = gtk::Button::builder()
            .label(label)
            .css_classes(["pill"])
            .build();
        // A button names itself after its label by a relation, which outranks
        // a label, so that goes first.
        button.reset_relation(gtk::AccessibleRelation::LabelledBy);
        button.update_property(&[gtk::accessible::Property::Label(&name)]);
        button
    };
    let yes = answer(tr("Yes"), tr("Yes, I heard the sound"));
    let no = answer(tr("No"), tr("No, I did not hear the sound"));
    line.append(&yes);
    line.append(&no);
    (line, yes, no)
}

impl Hearing {
    /// A test through `audio`; a reply names a program as `program_name`
    /// does.
    pub fn new(audio: &Weak<Audio>, program_name: &ProgramName) -> Rc<Self> {
        let (test, word) = test_button();
        let (question, yes, no) = question();
        let hearing = Rc::new_cyclic(|this| Hearing {
            test,
            word,
            answer: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .css_classes(["hearing"])
                .visible(false)
                .build(),
            question,
            yes,
            no,
            reply: adw::WrapBox::builder()
                .child_spacing(6)
                .line_spacing(4)
                .visible(false)
                .build(),
            reply_text: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .focusable(false)
                .build(),
            reply_fix: silence::fix_button(),
            fix: RefCell::default(),
            stage: Cell::new(Stage::Idle),
            target: Cell::new(None),
            node: Cell::new(None),
            tests: Cell::new(0),
            audio: audio.clone(),
            program_name: program_name.clone(),
            this: this.clone(),
        });
        hearing.reply.append(&hearing.reply_text);
        hearing.reply.append(&hearing.reply_fix);
        hearing.answer.append(&hearing.question);
        hearing.answer.append(&hearing.reply);
        hearing.connect();
        hearing
    }

    fn connect(&self) {
        let weak = self.this.clone();
        self.test.connect_clicked(move |_| {
            if let Some(hearing) = weak.upgrade() {
                hearing.play();
            }
        });
        let weak = self.this.clone();
        self.yes.connect_clicked(move |_| {
            if let Some(hearing) = weak.upgrade() {
                hearing.reset();
                hearing.test.grab_focus();
            }
        });
        let weak = self.this.clone();
        self.no.connect_clicked(move |_| {
            if let Some(hearing) = weak.upgrade() {
                hearing.not_heard();
            }
        });
        let weak = self.this.clone();
        self.reply_fix.connect_clicked(move |button| {
            let Some(hearing) = weak.upgrade() else {
                return;
            };
            let fix = hearing.fix.borrow().clone();
            if let Some(fix) = fix {
                hearing.reset();
                hearing.test.grab_focus();
                silence::apply(&fix, &hearing.audio, button);
            }
        });
    }

    /// Follow the output the test would play on, `node`, in a reading of
    /// the graph: whether the tone started and ended. Another output, or
    /// none, puts the test back at rest.
    pub fn show(&self, graph: &Graph, node: Option<&Node>) {
        self.test.set_sensitive(node.is_some());
        let target = node.map(|node| node.id);
        self.target.set(target);
        if self.stage.get() != Stage::Idle && target != self.node.get() {
            self.reset();
            return;
        }
        let Stage::Playing { seen } = self.stage.get() else {
            return;
        };
        let playing = node.is_some_and(|node| tone_on(graph, node));
        if playing && !seen {
            self.stage.set(Stage::Playing { seen: true });
        } else if !playing && seen {
            self.ask();
        }
    }

    /// Play the tone on the output the owner said last.
    fn play(&self) {
        let (Some(audio), Some(node)) = (self.audio.upgrade(), self.target.get()) else {
            return;
        };
        let graph = audio.graph();
        let name = graph
            .as_ref()
            .and_then(|graph| graph.node(node).map(|found| naming(graph, found).name))
            .unwrap_or_default();
        drop(graph);
        self.reset();
        self.node.set(Some(node));
        self.stage.set(Stage::Playing { seen: false });
        self.word.set_text(&tr("Playing…"));
        audio.send(AudioCommand::TestDevice { device: node });
        crate::announce(
            &self.test,
            &tr("Playing a short sound on {device}").replace("{device}", &name),
        );
        let test = self.tests.get() + 1;
        self.tests.set(test);
        let weak = self.this.clone();
        glib::timeout_add_local_once(PATIENCE, move || {
            let Some(hearing) = weak.upgrade() else {
                return;
            };
            if hearing.tests.get() != test {
                return;
            }
            match hearing.stage.get() {
                Stage::Playing { seen: true } => hearing.ask(),
                Stage::Playing { seen: false } => hearing.not_started(&name),
                _ => {}
            }
        });
    }

    /// The tone ended: ask.
    fn ask(&self) {
        self.stage.set(Stage::Asking);
        self.word.set_text(&tr("Test the sound"));
        self.reply.set_visible(false);
        self.question.set_visible(true);
        self.answer.set_visible(true);
        focus_and_say(&self.yes, &tr("Did you hear the sound?"));
    }

    /// No: why there is no sound, or what the computer does and what to
    /// check past it.
    fn not_heard(&self) {
        let Some(audio) = self.audio.upgrade() else {
            return;
        };
        let graph = audio.graph();
        let Some(graph) = graph.as_ref() else {
            return;
        };
        let said = silence::silence(graph)
            .map(|silence| silence.say(graph, &*self.program_name))
            .unwrap_or_else(|| self.computer_plays(graph));
        self.show_reply(Some(said));
    }

    /// Nothing in the graph explains the silence: the computer plays, on
    /// the device under test at its volume, and what is past it may not.
    fn computer_plays(&self, graph: &Graph) -> Said {
        let node = self.node.get().and_then(|node| graph.node(node));
        let device = node.map_or_else(String::new, |node| naming(graph, node).name);
        let percent = node
            .and_then(|node| graph.volume_of(node.id))
            .map_or(0.0, |volume| volume.percent().round());
        Said {
            sentence: tr("The computer is playing on {device} at {percent}%. Check that the TV, the speaker or the headphones are on and their volume is up.")
                .replace("{device}", &device)
                .replace("{percent}", &format!("{percent:.0}")),
            action: tr("Try another device"),
            action_name: tr("Try another device"),
            fix: Fix::Output(FOCUS_DEVICES),
        }
    }

    /// The tone did not start: say so, with no question to answer.
    fn not_started(&self, device: &str) {
        self.word.set_text(&tr("Test the sound"));
        self.show_reply(None);
        self.reply_text
            .set_text(&tr("The test sound did not play on {device}.").replace("{device}", device));
        crate::announce(&self.test, &self.reply_text.text());
    }

    /// The reply: `said`, with its action and the focus on it, or none for
    /// a sentence the caller sets.
    fn show_reply(&self, said: Option<Said>) {
        self.stage.set(Stage::Replied);
        self.question.set_visible(false);
        self.reply.set_visible(true);
        self.answer.set_visible(true);
        self.reply_fix.set_visible(said.is_some());
        let Some(said) = said else {
            self.fix.replace(None);
            return;
        };
        self.reply_text.set_text(&said.sentence);
        silence::label_fix(&self.reply_fix, &said);
        self.fix.replace(Some(said.fix));
        focus_and_say(&self.reply_fix, &said.sentence);
    }

    /// "Test the sound" as a card shows it: a button of its own, at the start
    /// of its line, rather than a tool of a strip.
    pub fn on_card(&self) {
        self.test.remove_css_class("flat");
        self.test.remove_css_class("tool");
        self.test.set_halign(gtk::Align::Start);
    }

    /// Back at rest: the question and the reply gone.
    pub fn reset(&self) {
        self.stage.set(Stage::Idle);
        self.tests.set(self.tests.get() + 1);
        self.word.set_text(&tr("Test the sound"));
        self.question.set_visible(false);
        self.reply.set_visible(false);
        self.answer.set_visible(false);
        self.fix.replace(None);
    }
}
