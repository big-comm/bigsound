//! "What is happening?": the symptoms in the person's words, each
//! opening its answer. The three this window can check say what is true of
//! this computer now, from the reading the window already keeps, and follow
//! it while the dialog is open; every one carries the rows that lead to the
//! page that answers it, or the button that acts here. What BigSound sees
//! by itself is on Home, so this is for what only the person notices.

use super::findings::{
    Doing, Finding, Fix, Question, why_no_microphone, why_silence, why_the_gain_is_wrong,
};
use super::stutter::Stutter;
use super::{Verdict, asking, icon_button, leading_row, verdict_row};
use crate::audio::{Audio, GraphFollower};
use crate::client::Client;
use crate::devices::calibration;
use crate::devices::listen_back::ListenBack;
use crate::naming::naming;
use crate::silence::{self, FOCUS_VOLUME, ProgramName};
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_audio::{AudioCommand, GlobalId, Graph};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// A part of a symptom's answer, in the order shown.
#[derive(Clone, Debug, PartialEq)]
enum Answer {
    /// The sentence that saves a search.
    Advice(String),
    /// A row that leads to a place in the window: its words, what is there,
    /// and the place.
    Leads(String, String, Doing),
    /// "Test the sound" on the output in use.
    TestSound,
    /// "Hear my voice".
    ListenBack,
    /// "Adjust volume for my voice".
    AdjustVolume,
    /// "Measure 5 seconds" and the corrections it offers.
    Measure,
    /// "Restart the sound service".
    Restart,
}

/// One symptom: its words, the check that answers it here, and its answer.
struct Symptom {
    says: String,
    answered: Option<Question>,
    answers: Vec<Answer>,
}

/// The symptoms, in order: the nine a person most often has, then two more
/// with the sentence that saves a search.
fn symptoms() -> Vec<Symptom> {
    let cards = || Doing::Silence(silence::Fix::Cards);
    let volume = || Doing::Silence(silence::Fix::Output(FOCUS_VOLUME));
    let symptom = |says, answered, answers| Symptom {
        says,
        answered,
        answers,
    };
    vec![
        symptom(
            tr("I cannot hear any sound"),
            Some(Question::Silence),
            vec![
                Answer::Leads(
                    tr("See where the sound plays and the volume"),
                    tr("Opens Listen: the place, the volume and the mute"),
                    volume(),
                ),
                Answer::TestSound,
            ],
        ),
        symptom(
            tr("My microphone does not work"),
            Some(Question::Microphone),
            vec![
                Answer::Leads(
                    tr("See the microphone in Speak"),
                    tr("Which microphone is in use, the volume and the mute"),
                    Doing::View("app.input-view"),
                ),
                Answer::ListenBack,
            ],
        ),
        symptom(
            tr("My microphone is too quiet, or it distorts"),
            Some(Question::Gain),
            vec![Answer::AdjustVolume],
        ),
        symptom(
            tr("The sound stutters or takes a moment to start"),
            None,
            vec![Answer::Measure],
        ),
        symptom(
            tr("I hear from one side only"),
            None,
            vec![Answer::Leads(
                tr("Play the same sound on both sides"),
                tr("Opens Devices at that setting"),
                Doing::View("win.mono-view"),
            )],
        ),
        symptom(
            tr("One program has no sound"),
            None,
            vec![Answer::Leads(
                tr("See the program in Programs"),
                tr("Opens its row, with the volume and where it plays"),
                Doing::View("app.programs-view"),
            )],
        ),
        symptom(
            tr("The Bluetooth headphones sound bad"),
            None,
            vec![Answer::Leads(
                tr("See the headphones' mode in Devices"),
                tr("Listening only has the best sound"),
                cards(),
            )],
        ),
        symptom(
            tr("The TV or the monitor (HDMI) does not appear"),
            None,
            vec![Answer::Leads(
                tr("See the card's mode in Devices"),
                tr("The TV needs a mode with HDMI"),
                cards(),
            )],
        ),
        symptom(
            tr("The sound stopped after suspending the computer"),
            None,
            vec![Answer::Restart],
        ),
        symptom(
            tr("The sound comes out of the wrong place"),
            None,
            vec![
                Answer::Advice(tr(
                    "A program remembers where it was last playing, even after that device is gone. Listen sets the usual device; Programs sets the exception.",
                )),
                Answer::Leads(
                    tr("What each program is playing to"),
                    String::new(),
                    Doing::View("app.programs-view"),
                ),
            ],
        ),
        symptom(
            tr("The volume is too low even at 100%"),
            None,
            vec![
                Answer::Advice(tr(
                    "Some recordings are simply quiet, and some devices are. The volume in Listen goes past 100% for those, at the cost of distortion at the top.",
                )),
                Answer::Leads(
                    tr("The volume of the device in use"),
                    String::new(),
                    volume(),
                ),
            ],
        ),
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
    if doing.leaves()
        && let Some(dialog) = widget
            .ancestor(adw::Dialog::static_type())
            .and_downcast::<adw::Dialog>()
    {
        dialog.close();
    }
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

/// Name `button` for a screen reader where its label says less: a button
/// names itself after its label by a relation, which outranks a label.
fn name_button(button: &impl IsA<gtk::Accessible>, name: &str) {
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// A row that acts here: what it does, a word about it, and its `button`.
fn action_row(title: &str, subtitle: &str, button: &impl IsA<gtk::Widget>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .title_lines(0)
        .subtitle_lines(0)
        .activatable(false)
        .build();
    row.add_suffix(button);
    row
}

/// A row out of a symptom, `title` over `subtitle`, that opens the place
/// `doing` names, through `audio`.
fn lead_row(title: &str, subtitle: &str, doing: Doing, audio: &Weak<Audio>) -> adw::ActionRow {
    let row = leading_row(title, subtitle);
    let audio = audio.clone();
    row.connect_activated(move |row| carry_out(&doing, &audio, row.upcast_ref()));
    row
}

/// "Restart the sound service", through `client`; a failure shows over
/// the button.
fn restart_row(client: &Weak<Client>) -> adw::ActionRow {
    let title = tr("Restart the sound service");
    let button = gtk::Button::builder()
        .label(tr("Restart"))
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    name_button(&button, &title);
    let client = client.clone();
    button.connect_clicked(move |button| {
        let (Some(client), button) = (client.upgrade(), button.clone()) else {
            return;
        };
        button.set_sensitive(false);
        glib::spawn_future_local(async move {
            let restarted = client.restart_sound_service().await;
            button.set_sensitive(true);
            match restarted {
                Ok(()) => {
                    button.set_label(&tr("Restarted"));
                    crate::announce(&button, &tr("The sound service restarted"));
                }
                Err(error) => crate::show_error(
                    &button,
                    &tr("Could not restart the sound service"),
                    &crate::cause(&error),
                ),
            }
        });
    });
    action_row(&title, &tr("Programs stop playing for a moment"), &button)
}

/// The rows that act on the output or the microphone in use, which each
/// reading names again.
struct InUse {
    test_row: adw::ActionRow,
    test: gtk::Button,
    adjust_row: adw::ActionRow,
    adjust: gtk::Button,
    /// "Hear my voice" and the line that says why it stopped.
    listen_rows: Vec<gtk::Widget>,
    listen: Rc<ListenBack>,
    /// The output a test plays on and its name.
    output: RefCell<Option<(GlobalId, String)>>,
    /// The microphone in use: its `node.name` and its name.
    microphone: RefCell<Option<(String, String)>>,
}

/// "Hear my voice" with `listen`'s button, then the line that
/// says why it stopped, a row only while it says something.
fn listen_rows(listen: &ListenBack) -> Vec<gtk::Widget> {
    let Some((button, said)) = listen.button_parts() else {
        return Vec::new();
    };
    button.set_valign(gtk::Align::Center);
    said.set_margin_top(8);
    said.set_margin_bottom(8);
    said.set_margin_start(12);
    said.set_margin_end(12);
    let stopped = gtk::ListBoxRow::builder()
        .child(said)
        .activatable(false)
        .focusable(false)
        .build();
    said.bind_property("visible", &stopped, "visible")
        .sync_create()
        .build();
    // GTK names no row after its content.
    let row = stopped.downgrade();
    said.connect_label_notify(move |said| {
        if let Some(row) = row.upgrade() {
            row.update_property(&[gtk::accessible::Property::Label(&said.label())]);
        }
    });
    let row = action_row(&tr("Hear my voice"), &tr("Use headphones"), button);
    vec![row.upcast(), stopped.upcast()]
}

impl InUse {
    fn new(audio: &Weak<Audio>, client: &Weak<Client>) -> Rc<Self> {
        let (test, _) = icon_button("media-playback-start-symbolic", &tr("Test"));
        let adjust = gtk::Button::builder()
            .label(tr("Adjust"))
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        let adjust_title = tr("Adjust volume for my voice");
        name_button(&adjust, &adjust_title);
        let listen = ListenBack::short_button();
        let in_use = Rc::new(InUse {
            test_row: action_row(&tr("Test the sound"), "", &test),
            test,
            adjust_row: action_row(
                &adjust_title,
                &tr("BigSound listens to you and sets the microphone's volume"),
                &adjust,
            ),
            adjust,
            listen_rows: listen_rows(&listen),
            listen,
            output: RefCell::default(),
            microphone: RefCell::default(),
        });
        let (weak, audio) = (Rc::downgrade(&in_use), audio.clone());
        in_use.test.connect_clicked(move |test| {
            let output = weak
                .upgrade()
                .and_then(|in_use| in_use.output.borrow().clone());
            if let (Some((device, name)), Some(audio)) = (output, audio.upgrade()) {
                audio.send(AudioCommand::TestDevice { device });
                let playing = tr("Playing a short sound on {device}").replace("{device}", &name);
                crate::announce(test, &playing);
            }
        });
        let (weak, client) = (Rc::downgrade(&in_use), client.clone());
        in_use.adjust.connect_clicked(move |adjust| {
            let microphone = weak
                .upgrade()
                .and_then(|in_use| in_use.microphone.borrow().clone());
            if let Some((name, device)) = microphone {
                calibration::open(adjust, &name, &device, &client);
            }
        });
        in_use
    }

    /// Name the output and the microphone in use in `graph`; a row whose
    /// device is missing cannot be pressed.
    fn show(&self, graph: Option<&Graph>) {
        let named = |node: &bigsound_audio::Node| graph.map(|graph| naming(graph, node).name);
        let output = graph
            .and_then(Graph::default_sink)
            .and_then(|node| Some((node.id, named(node)?)));
        if *self.output.borrow() != output {
            let (subtitle, name) = match &output {
                Some((_, device)) => (
                    tr("Plays a short sound on {device}").replace("{device}", device),
                    tr("Test the sound on {device}").replace("{device}", device),
                ),
                None => (tr("No output is in use"), tr("Test the sound")),
            };
            self.test_row.set_subtitle(&subtitle);
            name_button(&self.test, &name);
            self.output.replace(output);
        }
        self.test.set_sensitive(self.output.borrow().is_some());
        let microphone = graph
            .and_then(Graph::default_source)
            .and_then(|node| Some((node.name.clone(), named(node)?)));
        if let Some((name, device)) = &microphone {
            self.listen.show(name, device);
        }
        self.adjust.set_sensitive(microphone.is_some());
        if let Some((listen, _)) = self.listen.button_parts() {
            listen.set_sensitive(microphone.is_some());
        }
        self.microphone.replace(microphone);
    }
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

/// The dialog's content, and the window's reading it follows while open.
struct Trouble {
    content: adw::ToolbarView,
    checked: Vec<Rc<Checked>>,
    in_use: Rc<InUse>,
    /// The measurement of "The sound stutters or takes a moment to start".
    measured: Option<Rc<Stutter>>,
    audio: Weak<Audio>,
    program_name: ProgramName,
    /// Held while the dialog is open: the window's readings reach it.
    following: RefCell<Option<Rc<GraphFollower>>>,
}

/// Keep one of `expanders` open at a time, and in `open` the symptom it
/// asks about.
fn one_open(expanders: &[adw::ExpanderRow], open: &Rc<RefCell<Option<String>>>) {
    let all: Rc<[glib::WeakRef<adw::ExpanderRow>]> =
        expanders.iter().map(ObjectExt::downgrade).collect();
    for expander in expanders {
        let (all, open) = (all.clone(), open.clone());
        expander.connect_expanded_notify(move |expander| {
            let says = expander.title();
            if !expander.is_expanded() {
                let was_open = open.borrow().as_deref() == Some(says.as_str());
                if was_open {
                    open.replace(None);
                }
                return;
            }
            open.replace(Some(says.into()));
            for other in all.iter().filter_map(glib::WeakRef::upgrade) {
                if other != *expander {
                    other.set_expanded(false);
                }
            }
        });
    }
}

/// "None of this solved it?" with "Ask an AI for help", which carries the
/// symptom `open`.
fn footer(audio: &Weak<Audio>, open: &Rc<RefCell<Option<String>>>) -> gtk::Box {
    let question = gtk::Label::builder()
        .label(tr("None of this solved it?"))
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .css_classes(["dimmed"])
        .build();
    let ask = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("edit-copy-symbolic")
                .label(tr("Ask an AI for help"))
                .build(),
        )
        .build();
    let (audio, open) = (audio.clone(), open.clone());
    ask.connect_clicked(move |ask| {
        let symptom = open.borrow().clone();
        crate::assistant::open(ask, &audio, symptom.as_deref());
    });
    let footer = gtk::Box::builder().spacing(10).build();
    footer.append(&question);
    footer.append(&ask);
    footer
}

/// The intro, the symptoms in a list that scrolls, and the footer, under
/// the dialog's header.
fn content(symptoms: &adw::PreferencesGroup, footer: &gtk::Box) -> adw::ToolbarView {
    let intro = gtk::Label::builder()
        .label(tr(
            "Pick what you notice. What BigSound detects by itself already shows on Home.",
        ))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dimmed"])
        .build();
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_bottom(14)
        .margin_start(18)
        .margin_end(18)
        .build();
    column.append(&intro);
    column.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(symptoms)
            .build(),
    );
    column.append(footer);
    let content = adw::ToolbarView::new();
    content.add_top_bar(&big_gtk_kit::window_handle::header_bar(
        adw::HeaderBar::builder(),
    ));
    content.set_content(Some(&column));
    content
}

impl Trouble {
    /// The dialog's content over `audio`'s reading; its buttons act through
    /// `client`.
    fn new(client: &Weak<Client>, audio: &Weak<Audio>, program_name: &ProgramName) -> Rc<Self> {
        let in_use = InUse::new(audio, client);
        let group = adw::PreferencesGroup::new();
        let (mut checked, mut measured, mut expanders) = (Vec::new(), None, Vec::new());
        for symptom in symptoms() {
            let expander = adw::ExpanderRow::builder()
                .title(&symptom.says)
                .use_markup(false)
                .title_lines(0)
                .build();
            // libadwaita names the header only; a screen reader reaches the row too.
            expander
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Label(&symptom.says)]);
            if let Some(question) = symptom.answered {
                checked.push(Checked::new(question, &expander));
            }
            for answer in symptom.answers {
                match answer {
                    Answer::Advice(words) => expander.add_row(&advice_row(&words)),
                    Answer::Leads(title, subtitle, doing) => {
                        expander.add_row(&lead_row(&title, &subtitle, doing, audio));
                    }
                    Answer::TestSound => expander.add_row(&in_use.test_row),
                    Answer::ListenBack => in_use
                        .listen_rows
                        .iter()
                        .for_each(|row| expander.add_row(row)),
                    Answer::AdjustVolume => expander.add_row(&in_use.adjust_row),
                    Answer::Measure => measured = Some(Stutter::new(&expander, client, audio)),
                    Answer::Restart => expander.add_row(&restart_row(client)),
                }
            }
            group.add(&expander);
            expanders.push(expander);
        }
        let open = Rc::new(RefCell::new(None));
        one_open(&expanders, &open);
        Rc::new(Trouble {
            content: content(&group, &footer(audio, &open)),
            checked,
            in_use,
            measured,
            audio: audio.clone(),
            program_name: program_name.clone(),
            following: RefCell::default(),
        })
    }

    /// Stop following the window's readings, and a measurement still
    /// running.
    fn stop(&self) {
        self.following.replace(None);
        if let Some(measured) = &self.measured {
            measured.stop();
        }
    }

    /// Show the window's reading now and each one after, until stopped.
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
        self.in_use.show(graph);
        for checked in &self.checked {
            let finding = match graph {
                None => Finding {
                    verdict: Verdict::Bad,
                    found: tr("The sound service did not answer"),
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

/// Open "What is happening?" over `parent`: its findings follow
/// `audio`'s reading, naming a program as `program_name` does, and its
/// buttons act through `client`. Closing it stops a measurement or a
/// playback it started.
pub fn open(
    parent: &impl IsA<gtk::Widget>,
    client: &Weak<Client>,
    audio: &Weak<Audio>,
    program_name: &ProgramName,
) {
    let trouble = Trouble::new(client, audio, program_name);
    let dialog = Dialog::builder(Some(parent))
        .title(tr("What is happening?"))
        .content_width(500)
        .content_height(600)
        .child(&trouble.content)
        .build();
    trouble.follow();
    dialog.connect_closed(move |_| trouble.stop());
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nine symptoms of the approved design come first, in its order,
    /// then the two kept from the report this dialog replaces; each has an
    /// answer, and one measures.
    #[test]
    fn symptoms_in_order_with_answers() {
        let all = symptoms();
        let says: Vec<&str> = all.iter().map(|symptom| symptom.says.as_str()).collect();
        assert_eq!(
            says,
            [
                "I cannot hear any sound",
                "My microphone does not work",
                "My microphone is too quiet, or it distorts",
                "The sound stutters or takes a moment to start",
                "I hear from one side only",
                "One program has no sound",
                "The Bluetooth headphones sound bad",
                "The TV or the monitor (HDMI) does not appear",
                "The sound stopped after suspending the computer",
                "The sound comes out of the wrong place",
                "The volume is too low even at 100%",
            ]
        );
        assert!(all.iter().all(|symptom| !symptom.answers.is_empty()));
        let every: Vec<&Answer> = all.iter().flat_map(|symptom| &symptom.answers).collect();
        for once in [Answer::Measure, Answer::Restart, Answer::TestSound] {
            let count = every.iter().filter(|answer| ***answer == once).count();
            assert_eq!(count, 1, "{once:?}");
        }
    }
}
