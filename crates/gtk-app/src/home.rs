//! Início, the page the window opens on: how the sound is, in one sentence
//! with the action that fixes it, then a card for where the sound plays
//! (Ouvir) and one for the microphone in use (Falar), each with its level,
//! its volume, the switch of its enhancement and its test, and the way to
//! the troubleshooting of the report.
//!
//! The sentence comes from what the other pages already read: whether
//! PipeWire answers, what keeps processing from running
//! ([`Fault`]) and why there is no sound ([`silence`]). Until the graph is
//! read it says it is checking.
mod card;

use crate::audio::{Audio, Departures, BIGSOUND, DEPARTURES_WINDOW};
use crate::client::{send, Client, Command};
use crate::devices::{self, listen_back::ListenBack};
use crate::hearing::Hearing;
use crate::naming::naming;
use crate::processing::set_class;
use crate::report::Fix;
use crate::running::{Fault, Running};
use crate::silence::{self, ProgramName, Said, Silence};
use crate::speak;
use crate::tr;
use bigsound_audio::{GlobalId, Graph, Node, NodeKind};
use bigsound_core::state::State;
use card::Card;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// What the header's button does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Repair {
    /// Restart PipeWire, pipewire-pulse and WirePlumber.
    Restart,
    Fix(Fix),
}

/// How many times WirePlumber leaves within [`DEPARTURES_WINDOW`] before
/// Início says it restarts in a loop: one crash is a crash, three in a
/// minute is a loop systemd keeps feeding.
const LOOP_DEPARTURES: usize = 3;

/// WirePlumber restarting in a loop, from when Início says so until it has
/// run for [`DEPARTURES_WINDOW`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct Restarting {
    /// The most departures within the window it has seen.
    count: usize,
    /// The departures counted when a restart from Início ended.
    restarted: Option<u64>,
}

impl Restarting {
    /// The loop as `departures` show it at `now`, after `before`.
    fn follow(before: Option<Self>, departures: &Departures, now: Instant) -> Option<Self> {
        let recent = departures.recent(now);
        match before {
            None => (recent >= LOOP_DEPARTURES).then_some(Restarting {
                count: recent,
                restarted: None,
            }),
            Some(_)
                if departures
                    .up_for(now)
                    .is_some_and(|up| up >= DEPARTURES_WINDOW) =>
            {
                None
            }
            Some(before) => Some(Restarting {
                count: before.count.max(recent),
                ..before
            }),
        }
    }

    /// Início's situation for it, with `total` departures counted so far.
    fn situation(self, total: u64) -> Situation {
        if self.restarted.is_some_and(|at| total > at) {
            Situation::StillRestarting
        } else {
            Situation::Restarting(self.count)
        }
    }
}

/// How the sound is, the first of these that holds.
#[derive(Clone, Debug, PartialEq)]
enum Situation {
    /// The graph was not read yet, or describes nothing yet.
    Checking,
    /// PipeWire does not answer.
    ServiceStopped,
    /// WirePlumber left this many times within a minute (see
    /// [`Restarting`]).
    Restarting(usize),
    /// It went on leaving after a restart from Início.
    StillRestarting,
    Fault(Fault),
    Silent(Silence),
    Good,
}

impl Situation {
    /// From BigSound's `state` and the reading of the graph, `None` while
    /// PipeWire is away; `heard` once the graph was read or found away;
    /// `looping` while WirePlumber restarts in a loop.
    fn of(state: &State, graph: Option<&Graph>, heard: bool, looping: Option<Self>) -> Self {
        if !heard {
            return Situation::Checking;
        }
        let Some(graph) = graph else {
            return Situation::ServiceStopped;
        };
        if let Some(looping) = looping {
            return looping;
        }
        if !silence::described(graph) {
            return Situation::Checking;
        }
        if let Some(fault) = Fault::of(state) {
            return Situation::Fault(fault);
        }
        silence::silence(graph).map_or(Situation::Good, Situation::Silent)
    }

    /// WirePlumber restarts in a loop: the cards' devices come and go.
    fn unstable(&self) -> bool {
        matches!(self, Situation::Restarting(_) | Situation::StillRestarting)
    }

    /// The CSS class of its tone.
    fn tone(&self) -> &'static str {
        match self {
            Situation::Checking => "tone-checking",
            Situation::Good => "tone-good",
            Situation::Silent(_) => "tone-warning",
            Situation::ServiceStopped
            | Situation::Restarting(_)
            | Situation::StillRestarting
            | Situation::Fault(_) => "tone-error",
        }
    }

    /// What repairs it from the header, with the button's label.
    fn repair(&self) -> Option<(Repair, String)> {
        let restart = || (Repair::Restart, tr("Restart the sound service"));
        match self {
            Situation::ServiceStopped
            | Situation::Restarting(_)
            | Situation::Fault(Fault::NotLoaded) => Some(restart()),
            Situation::StillRestarting => Some((Repair::Restart, tr("Restart again"))),
            Situation::Fault(fault) => Some((Repair::Fix(fault.fix()), fault.fix().label())),
            _ => None,
        }
    }

    /// The sidebar's subtitle of Início.
    fn summary(&self) -> String {
        match self {
            Situation::Checking => tr("Checking…"),
            Situation::ServiceStopped => tr("Sound service stopped"),
            Situation::Restarting(_) | Situation::StillRestarting => tr("Sound service unstable"),
            Situation::Fault(Fault::NotLoaded) => tr("Enhancements not loaded"),
            Situation::Fault(Fault::Microphone(_)) => tr("Voice enhancements stopped"),
            Situation::Fault(_) => tr("Enhancements stopped"),
            Situation::Silent(Silence::Muted(_)) => tr("No sound: muted"),
            Situation::Silent(_) => tr("No sound"),
            Situation::Good => tr("All good"),
        }
    }
}

/// What the header says when all is good: where the sound plays, and which
/// program records which microphone.
fn all_good(graph: &Graph, program_name: &dyn Fn(&Node) -> String) -> String {
    let Some(output) = graph.default_sink() else {
        return String::new();
    };
    let device = naming(graph, output).name;
    let playing = !crate::programs::playing(graph).is_empty();
    let recording = graph
        .recordings(&BIGSOUND)
        .into_iter()
        .find_map(|recording| {
            let source = graph.node(recording.from?)?;
            let program = graph.node(recording.id).map_or(recording.who, program_name);
            Some((program, naming(graph, source).name))
        });
    let sentence = match (playing, &recording) {
        (true, Some(_)) => tr("Playing on {device}; {program} hears {microphone}"),
        (false, Some(_)) => tr("Ready to play on {device}; {program} hears {microphone}"),
        (true, None) => tr("Playing on {device}"),
        (false, None) => tr("Ready to play on {device}"),
    };
    let (program, microphone) = recording.unwrap_or_default();
    sentence
        .replace("{device}", &device)
        .replace("{program}", &program)
        .replace("{microphone}", &microphone)
}

/// What "Melhorar o som" says under it: off, stopped, or what it is tuned
/// for.
fn improvement(state: &State) -> String {
    match Running::of(state) {
        Running::Off => gettextrs::pgettext("processing", "Off"),
        Running::NotLoaded | Running::Faulted => tr("Stopped"),
        _ => crate::processing::kind_note(state),
    }
}

/// A label of `classes`, wrapped, at the start of its line.
pub(crate) fn text(classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(classes)
        .build()
}

/// A card's line of an enhancement: its title over its `note`, and its
/// switch.
pub(crate) fn feature_line(feature: &str, note: &str) -> (gtk::Box, gtk::Switch, gtk::Label) {
    let switch = gtk::Switch::builder().valign(gtk::Align::Start).build();
    switch.update_property(&[
        gtk::accessible::Property::Label(feature),
        gtk::accessible::Property::Description(note),
    ]);
    let title = text(&["heading"]);
    title.set_text(feature);
    let note_label = text(&["dim-label", "caption"]);
    note_label.set_text(note);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    words.append(&title);
    words.append(&note_label);
    let line = gtk::Box::builder().spacing(12).build();
    line.append(&words);
    line.append(&switch);
    (line, switch, note_label)
}

/// The sentence at the top: its badge, the phrase, what it means and the
/// action that repairs it.
struct Header {
    root: gtk::Box,
    icon: gtk::Image,
    spinner: adw::Spinner,
    phrase: gtk::Label,
    meaning: gtk::Label,
    repair: gtk::Button,
    /// "Pedir ajuda a uma IA", once restarting did not help.
    ask: gtk::Button,
}

impl Header {
    fn new() -> Self {
        let icon = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let spinner = adw::Spinner::new();
        let badge = gtk::Box::builder()
            .valign(gtk::Align::Start)
            .halign(gtk::Align::Center)
            .css_classes(["home-badge"])
            .build();
        badge.append(&icon);
        badge.append(&spinner);
        let phrase = text(&["home-phrase"]);
        phrase.set_selectable(true);
        let meaning = text(&["dim-label"]);
        meaning.set_selectable(true);
        let repair = gtk::Button::builder()
            .halign(gtk::Align::Start)
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("view-refresh-symbolic")
                    .build(),
            )
            .css_classes(["suggested-action"])
            .build();
        let ask = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("edit-copy-symbolic")
                    .label(tr("Ask an AI for help"))
                    .build(),
            )
            .action_name("win.ask-assistant")
            .visible(false)
            .build();
        let actions = gtk::Box::builder()
            .spacing(8)
            .css_classes(["home-repair"])
            .build();
        actions.append(&repair);
        actions.append(&ask);
        let lines = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        lines.append(&phrase);
        lines.append(&meaning);
        lines.append(&actions);
        let root = gtk::Box::builder()
            .spacing(14)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["home-status"])
            .build();
        root.append(&badge);
        root.append(&lines);
        Header {
            root,
            icon,
            spinner,
            phrase,
            meaning,
            repair,
            ask,
        }
    }

    /// Say `situation` in `phrase` and `meaning`; while `restarting` the
    /// sound service, its button says so and waits.
    fn show(&self, situation: &Situation, (phrase, meaning): (&str, &str), restarting: bool) {
        for tone in ["tone-checking", "tone-good", "tone-warning", "tone-error"] {
            set_class(&self.root, tone, situation.tone() == tone);
        }
        let checking = *situation == Situation::Checking;
        self.spinner.set_visible(checking);
        self.icon.set_visible(!checking);
        self.icon.set_icon_name(Some(match situation.tone() {
            "tone-warning" => "dialog-warning-symbolic",
            "tone-error" => "dialog-error-symbolic",
            _ => "object-select-symbolic",
        }));
        self.phrase.set_text(phrase);
        self.meaning.set_text(meaning);
        self.meaning.set_visible(!meaning.is_empty());
        self.ask
            .set_visible(*situation == Situation::StillRestarting);
        let repair = situation.repair();
        self.repair.set_visible(repair.is_some());
        if let Some((repair, label)) = repair {
            let waiting = restarting && repair == Repair::Restart;
            let label = if waiting {
                tr("Restarting the sound service…")
            } else {
                label
            };
            if let Some(content) = self.repair.child().and_downcast::<adw::ButtonContent>() {
                content.set_label(&label);
            }
            self.repair.set_sensitive(!waiting);
        }
        self.root.update_property(&[
            gtk::accessible::Property::Label(phrase),
            gtk::accessible::Property::Description(meaning),
        ]);
    }
}

pub struct Home {
    pub page: gtk::ScrolledWindow,
    /// The two cards side by side, one over the other in a narrow window.
    pub cards: gtk::Box,
    header: Header,
    output: Rc<Card>,
    input: Rc<Card>,
    hearing: Rc<Hearing>,
    /// The fix of a silence, in place of the sound test.
    fix: gtk::Button,
    listen: Rc<ListenBack>,
    /// "Reiniciar o serviço de som" runs.
    restarting: Cell<bool>,
    /// WirePlumber restarting in a loop, while Início says so.
    looping: Cell<Option<Restarting>>,
    /// Ends the loop's state once WirePlumber has run for a minute; armed
    /// only while that state shows and WirePlumber runs.
    calm: RefCell<Option<glib::SourceId>>,
    situation: RefCell<Situation>,
    said: RefCell<Option<Said>>,
    /// The nodes the window meters while Início shows.
    metered: RefCell<Vec<GlobalId>>,
    audio: Weak<Audio>,
    client: Weak<Client>,
    program_name: ProgramName,
    /// The state the window shows.
    state: Rc<RefCell<State>>,
}

impl Home {
    pub fn new(
        audio: &Rc<Audio>,
        (client, state): (&Weak<Client>, &Rc<RefCell<State>>),
        program_name: &ProgramName,
    ) -> Rc<Self> {
        let weak_audio = Rc::downgrade(audio);
        let output = Card::new(
            NodeKind::Sink,
            (&tr("Improve the sound"), ""),
            (&weak_audio, client),
        );
        let input = Card::new(
            NodeKind::Source,
            (
                &tr("Remove background noise"),
                &tr("Removes fan, keyboard and other noises."),
            ),
            (&weak_audio, client),
        );
        let (hearing, fix) = sound_test(&weak_audio, program_name, &output.actions);
        let listen = ListenBack::button();
        if let Some((button, said)) = listen.button_parts() {
            input.actions.append(button);
            input.actions.append(said);
        }
        let cards = gtk::Box::builder().spacing(12).homogeneous(true).build();
        cards.append(&output.root);
        cards.append(&input.root);
        let header = Header::new();
        let home = Rc::new(Home {
            // Início has no title in its header bar, so its status starts close under it.
            page: scrolled_column(
                4,
                &[header.root.upcast_ref(), cards.upcast_ref(), &trouble_row()],
            ),
            cards,
            header,
            output,
            input,
            hearing,
            fix,
            listen,
            restarting: Cell::new(false),
            looping: Cell::new(None),
            calm: RefCell::default(),
            situation: RefCell::new(Situation::Checking),
            said: RefCell::default(),
            metered: RefCell::default(),
            audio: weak_audio,
            client: client.clone(),
            program_name: program_name.clone(),
            state: state.clone(),
        });
        home.connect();
        home.show(audio.graph().as_ref());
        home
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.output.switch.connect_active_notify(move |switch| {
            if let Some(home) = weak.upgrade().filter(|home| !home.output.updating.get()) {
                send(&home.client, switch, Command::Enabled(switch.is_active()));
            }
        });
        let weak = Rc::downgrade(self);
        self.input.switch.connect_active_notify(move |switch| {
            if let Some(home) = weak.upgrade().filter(|home| !home.input.updating.get()) {
                home.write_noise(switch);
            }
        });
        let weak = Rc::downgrade(self);
        self.header.repair.connect_clicked(move |button| {
            if let Some(home) = weak.upgrade() {
                home.repair(button);
            }
        });
        let weak = Rc::downgrade(self);
        self.fix.connect_clicked(move |button| {
            let Some(home) = weak.upgrade() else {
                return;
            };
            let fix = home.said.borrow().as_ref().map(|said| said.fix.clone());
            if let Some(fix) = fix {
                silence::apply(&fix, &home.audio, button);
            }
        });
    }

    /// Turn the noise filter of the microphone in use on or off.
    fn write_noise(&self, switch: &gtk::Switch) {
        let Some(name) = self.input_name() else {
            return;
        };
        let chain = speak::MicrophoneChain::of(&self.state.borrow(), &name);
        if let Some(chain) = chain {
            chain.write_noise(&self.client, switch, switch.is_active());
        }
    }

    /// The microphone in use's `node.name`.
    fn input_name(&self) -> Option<String> {
        let audio = self.audio.upgrade()?;
        let graph = audio.graph();
        let node = graph.as_ref()?.node(self.input.node()?)?;
        Some(node.name.clone())
    }

    /// The header's action: restart the sound service, or the fault's fix;
    /// a failure shows over `button`.
    fn repair(self: &Rc<Self>, button: &gtk::Button) {
        let (Some((repair, _)), Some(client)) =
            (self.situation.borrow().repair(), self.client.upgrade())
        else {
            return;
        };
        let enabled = self.state.borrow().enabled;
        let (button, home) = (button.clone(), Rc::downgrade(self));
        if repair == Repair::Restart {
            self.restarting.set(true);
            self.show_again();
        }
        glib::spawn_future_local(async move {
            let (title, done) = match repair {
                Repair::Restart => (
                    tr("Could not restart the sound service"),
                    client.restart_sound_service().await,
                ),
                Repair::Fix(fix) => (
                    tr("Could not apply the change"),
                    fix.apply(&client, enabled).await,
                ),
            };
            if let Some(home) = home.upgrade().filter(|_| repair == Repair::Restart) {
                home.restarting.set(false);
                if done.is_ok() {
                    home.restarted();
                }
                home.show_again();
            }
            if let Err(error) = done {
                crate::show_error(&button, &title, &crate::cause(&error));
            }
        });
    }

    /// A restart from Início ended: a WirePlumber that leaves from now on
    /// was not fixed by it.
    fn restarted(&self) {
        let Some(audio) = self.audio.upgrade() else {
            return;
        };
        let total = audio.departures().total();
        self.looping
            .set(self.looping.get().map(|looping| Restarting {
                restarted: Some(total),
                ..looping
            }));
    }

    /// The loop WirePlumber restarts in now, as Início's situation; the
    /// timeout that ends it armed while WirePlumber runs.
    fn follow_loop(&self) -> Option<Situation> {
        let audio = self.audio.upgrade()?;
        let departures = audio.departures();
        let now = Instant::now();
        let looping = Restarting::follow(self.looping.get(), &departures, now);
        self.looping.set(looping);
        if let Some(source) = self.calm.take() {
            big_gtk_kit::source::remove(source);
        }
        if let (Some(_), Some(up)) = (looping, departures.up_for(now)) {
            // A little past the minute, so the reading it asks for finds it over.
            let left = DEPARTURES_WINDOW.saturating_sub(up) + Duration::from_millis(50);
            let audio = Rc::downgrade(&audio);
            let source = glib::timeout_add_local_once(left, move || {
                if let Some(audio) = audio.upgrade() {
                    audio.repeat();
                }
            });
            self.calm.replace(Some(source));
        }
        looping.map(|looping| looping.situation(departures.total()))
    }

    /// WirePlumber restarts in a loop, which the sidebar says of Falar too.
    pub fn unstable(&self) -> bool {
        self.situation.borrow().unstable()
    }

    /// Show the last reading again.
    fn show_again(&self) {
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// A reading of the graph, or that PipeWire is away.
    pub fn show_graph(&self, graph: Option<&Graph>) {
        self.show(graph);
    }

    /// BigSound's state changed: the window's `shown` holds it.
    pub fn sync(&self) {
        for card in [&self.output, &self.input] {
            card.sync(&self.state.borrow());
        }
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    fn show(&self, graph: Option<&Graph>) {
        let heard = self.audio.upgrade().is_some_and(|audio| audio.heard());
        let looping = self.follow_loop();
        let situation = Situation::of(&self.state.borrow(), graph, heard, looping);
        let said = match (&situation, graph) {
            (Situation::Silent(silence), Some(graph)) => {
                Some(silence.say(graph, &*self.program_name))
            }
            _ => None,
        };
        if let Some(graph) = graph {
            self.output.show(graph);
            self.input.show(graph);
            let in_use = self.output.in_use(graph).filter(|node| {
                devices::devices(graph, NodeKind::Sink)
                    .iter()
                    .any(|output| output.id == node.id)
            });
            self.hearing.show(graph, in_use);
            if let Some(node) = self.input.in_use(graph) {
                self.listen.show(&node.name, &naming(graph, node).name);
            }
        } else {
            self.hearing.reset();
        }
        let (phrase, meaning) = self.words(&situation, said.as_ref(), graph);
        self.header
            .show(&situation, (&phrase, &meaning), self.restarting.get());
        self.show_cards(&situation, said.as_ref());
        self.situation.replace(situation);
        self.said.replace(said);
        self.rest_meters();
    }

    /// The header's phrase and what it means.
    fn words(
        &self,
        situation: &Situation,
        said: Option<&Said>,
        graph: Option<&Graph>,
    ) -> (String, String) {
        match situation {
            Situation::Checking => (tr("Checking the sound…"), String::new()),
            Situation::ServiceStopped => (
                tr("The sound service stopped"),
                tr("PipeWire, which carries the sound from programs to the speakers and headphones, is not running. Nothing plays or records now."),
            ),
            Situation::Restarting(count) => (
                tr("The sound service keeps restarting"),
                gettextrs::ngettext(
                    "WirePlumber, which chooses where the sound plays, went down {count} time in the last minute. The sound may cut out or disappear.",
                    "WirePlumber, which chooses where the sound plays, went down {count} times in the last minute. The sound may cut out or disappear.",
                    u32::try_from(*count).unwrap_or(u32::MAX),
                )
                .replace("{count}", &count.to_string()),
            ),
            Situation::StillRestarting => (
                tr("Restarting did not help"),
                tr("WirePlumber keeps going down after restarting. Ask for help: BigSound prepares a summary without personal data."),
            ),
            Situation::Fault(Fault::NotLoaded) => (
                tr("The enhancements were not loaded"),
                tr("WirePlumber started without BigSound's configuration. The sound plays without enhancements and voices cannot be highlighted."),
            ),
            Situation::Fault(Fault::Microphone(_)) => (
                tr("The voice enhancements stopped"),
                tr("Your microphone keeps working without them"),
            ),
            Situation::Fault(_) => (
                tr("The sound enhancements stopped"),
                tr("The sound goes on without them"),
            ),
            Situation::Silent(_) => {
                let playing = graph.and_then(|graph| {
                    crate::programs::playing(graph)
                        .first()
                        .map(|program| (self.program_name)(program))
                });
                let meaning = playing.map_or_else(String::new, |program| {
                    tr("{program} is playing, but nothing comes out").replace("{program}", &program)
                });
                (said.map(|said| said.sentence.clone()).unwrap_or_default(), meaning)
            }
            Situation::Good => (
                tr("All good with the sound"),
                graph.map_or_else(String::new, |graph| all_good(graph, &*self.program_name)),
            ),
        }
    }

    /// The cards: dimmed without a sound service, the part at fault
    /// outlined, the switches as the state has them, and the fix of a
    /// silence in place of the sound test.
    fn show_cards(&self, situation: &Situation, said: Option<&Said>) {
        self.cards.set_sensitive(!matches!(
            situation,
            Situation::ServiceStopped | Situation::Checking
        ));
        for card in [&self.output, &self.input] {
            card.hold(situation.unstable());
        }
        let state = self.state.borrow();
        let fault = match situation {
            Situation::Fault(fault) => Some(fault),
            _ => None,
        };
        self.output.outline(match (situation, fault) {
            (Situation::Silent(_), _) => Some("tone-warning"),
            (_, Some(Fault::Device(_) | Fault::Modules(_))) => Some("tone-error"),
            _ => None,
        });
        self.input
            .outline(matches!(fault, Some(Fault::Microphone(_))).then_some("tone-error"));
        self.output.set_switch(state.enabled);
        let note = improvement(&state);
        self.output.note.set_text(&note);
        self.output
            .switch
            .update_property(&[gtk::accessible::Property::Description(&note)]);
        set_class(
            &self.output.feature,
            "dimmed",
            Running::of(&state).blocked(),
        );
        let noise = self
            .input_name()
            .and_then(|name| speak::MicrophoneChain::of(&state, &name));
        self.input.switch.set_sensitive(noise.is_some());
        self.input
            .set_switch(noise.is_some_and(|chain| chain.noise_on()));
        self.fix.set_visible(said.is_some());
        self.hearing.test.set_visible(said.is_none());
        if let Some(said) = said {
            silence::label_fix(&self.fix, said);
        }
    }

    /// The sidebar's subtitle of Início, and whether its icon shows an
    /// error: not for the enhancements not loaded, which the sound plays
    /// on without.
    pub fn summary(&self) -> (String, bool) {
        let situation = self.situation.borrow();
        let error = situation.tone() == "tone-error"
            && !situation.unstable()
            && *situation != Situation::Fault(Fault::NotLoaded);
        (situation.summary(), error)
    }

    /// The nodes worth metering while Início shows: the output in use while
    /// something plays into it, and the microphone in use while a program
    /// records it, neither muted.
    pub fn metered(&self, graph: &Graph) -> Vec<(GlobalId, bool)> {
        if self.situation.borrow().unstable() {
            return Vec::new();
        }
        let output = self
            .output
            .node()
            .filter(|node| graph.is_in_use(*node) && !self.output.muted())
            .map(|node| (node, true));
        let input = self
            .input
            .node()
            .filter(|node| devices::recorded(graph, *node) && !self.input.muted())
            .map(|node| (node, false));
        output.into_iter().chain(input).collect()
    }

    /// The meters of the nodes not in `metered` rest, saying why.
    pub fn silence_except(&self, metered: &[(GlobalId, bool)]) {
        self.metered
            .replace(metered.iter().map(|(node, _)| *node).collect());
        self.rest_meters();
    }

    fn rest_meters(&self) {
        let situation = self.situation.borrow();
        let metered = self.metered.borrow();
        for (card, idle) in [
            (&self.output, tr("Nothing playing")),
            (&self.input, tr("Microphone not in use now")),
        ] {
            let word = if *situation == Situation::ServiceStopped {
                tr("No sound service")
            } else if situation.unstable() {
                tr("Unstable")
            } else if card.muted() && card.node().is_some() {
                tr("Muted")
            } else if card.node().is_some_and(|node| metered.contains(&node)) {
                continue;
            } else {
                idle
            };
            card.meter.rest(&word);
        }
    }

    /// A reading of the sound arriving at `node`.
    pub fn level(&self, node: GlobalId, peak: f32) {
        for card in [&self.output, &self.input] {
            if card.node() == Some(node) && self.metered.borrow().contains(&node) {
                card.meter.take(peak);
            }
        }
    }
}

/// Ouvir's actions in `actions`: Testar o som with its question, and the
/// fix of a silence that takes its place, hidden until there is one.
fn sound_test(
    audio: &Weak<Audio>,
    program_name: &ProgramName,
    actions: &gtk::Box,
) -> (Rc<Hearing>, gtk::Button) {
    let hearing = Hearing::new(audio, program_name);
    hearing.on_card();
    let fix = gtk::Button::builder()
        .halign(gtk::Align::Start)
        .visible(false)
        .css_classes(["suggested-action"])
        .build();
    actions.append(&hearing.test);
    actions.append(&fix);
    actions.append(&hearing.answer);
    (hearing, fix)
}

/// A tinted block of advice inside a card, hidden until it applies: the
/// block, read as a status, and its words.
pub(crate) fn advice() -> (gtk::Box, gtk::Label) {
    let line = gtk::Box::builder()
        .spacing(8)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Status)
        .css_classes(["advice"])
        .build();
    line.append(
        &gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .valign(gtk::Align::Start)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let said = text(&[]);
    line.append(&said);
    (line, said)
}

/// The card a page shows in place of its cards while it has none: the tile
/// of `icon`, its title and what it says under it.
pub(crate) fn empty_card(icon: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let tile = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(32)
        .halign(gtk::Align::Center)
        .css_classes(["icon-tile", "accent-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let title = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["title-2"])
        .build();
    let about = gtk::Label::builder()
        .wrap(true)
        .max_width_chars(48)
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .css_classes(["dim-label"])
        .build();
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["card", "empty-card"])
        .build();
    card.append(&tile);
    card.append(&title);
    card.append(&about);
    (card, title, about)
}

/// How far under the header bar a page's content starts.
pub(crate) const PAGE_TOP: i32 = 22;

/// The page: `parts` one under the other, at most 880 px wide, scrolled,
/// `top` pixels under the header bar.
pub(crate) fn scrolled_column(top: i32, parts: &[&gtk::Widget]) -> gtk::ScrolledWindow {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(top)
        .margin_bottom(28)
        .margin_start(24)
        .margin_end(24)
        .build();
    for part in parts {
        column.append(*part);
    }
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(
            &adw::Clamp::builder()
                .maximum_size(880)
                .tightening_threshold(880)
                .child(&column)
                .build(),
        )
        .build()
}

/// "Algo errado com o som?", which opens the report on what sounds wrong.
fn trouble_row() -> gtk::Widget {
    let row = adw::ActionRow::builder()
        .title(tr("Something wrong with the sound?"))
        .subtitle(tr("Say what happens and see what to do"))
        .use_markup(false)
        .activatable(true)
        .build();
    row.add_prefix(
        &gtk::Image::builder()
            .icon_name("help-browser-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile", "small"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row.connect_activated(|row| {
        let _ = row.activate_action("win.troubleshoot", None);
    });
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "home-trouble"])
        .build();
    list.append(&row);
    list.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Processing on, WirePlumber running BigSound's configuration.
    fn loaded() -> State {
        State {
            enabled: true,
            configuration_loaded: true,
            device: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
            live: true,
            ..State::default()
        }
    }

    /// The order the owner's states come in: checking until the graph is
    /// heard, the service before what BigSound's state says.
    #[test]
    fn situation_order() {
        let graph = Graph::default();
        let not_loaded = State {
            configuration_loaded: false,
            ..loaded()
        };
        assert_eq!(
            Situation::of(&loaded(), None, false, None),
            Situation::Checking
        );
        assert_eq!(
            Situation::of(&not_loaded, None, true, None),
            Situation::ServiceStopped
        );
        // A reading with no node described is one still arriving.
        assert_eq!(
            Situation::of(&not_loaded, Some(&graph), true, None),
            Situation::Checking
        );
        let looping = Some(Situation::Restarting(3));
        assert_eq!(
            Situation::of(&not_loaded, None, true, looping.clone()),
            Situation::ServiceStopped
        );
        assert_eq!(
            Situation::of(&not_loaded, Some(&graph), true, looping),
            Situation::Restarting(3)
        );
        let microphone = State {
            failed_modules: vec!["bigeq".into()],
            ..loaded()
        };
        assert_eq!(
            Fault::of(&microphone),
            Some(Fault::Modules(vec!["bigeq".into()]))
        );
        assert_eq!(Fault::of(&not_loaded), Some(Fault::NotLoaded));
        assert_eq!(Fault::of(&loaded()), None);
    }

    #[test]
    fn repairs_by_cause() {
        let restart = Some(Repair::Restart);
        let fix = |situation: Situation| situation.repair().map(|(fix, _)| fix);
        assert_eq!(fix(Situation::ServiceStopped), restart);
        assert_eq!(fix(Situation::Restarting(3)), restart);
        assert_eq!(fix(Situation::StillRestarting), restart);
        assert_eq!(fix(Situation::Fault(Fault::NotLoaded)), restart);
        assert_eq!(
            fix(Situation::Fault(Fault::Device("big_loud".into()))),
            Some(Repair::Fix(Fix::TryAgain))
        );
        assert_eq!(
            fix(Situation::Fault(Fault::Modules(vec!["bigeq".into()]))),
            Some(Repair::Fix(Fix::Reload))
        );
        assert_eq!(fix(Situation::Good), None);
        assert_eq!(fix(Situation::Checking), None);
    }

    /// The brief's rule: three departures within a minute start the loop,
    /// which ends once WirePlumber has run for a minute, and turns into
    /// "Reiniciar não resolveu" when it leaves after a restart.
    #[test]
    fn loop_starts_and_ends() {
        let start = Instant::now();
        let mut departures = Departures::default();
        let mut step = |looping: Option<Restarting>, running: bool, second: u64| {
            let now = start + Duration::from_secs(second);
            departures.see(Some(running), now);
            (
                Restarting::follow(looping, &departures, now),
                departures.total(),
            )
        };
        let mut looping = step(None, true, 0).0;
        for second in [10, 20] {
            looping = step(looping, false, second).0;
            assert_eq!(looping, None);
            looping = step(looping, true, second + 1).0;
        }
        let (seen, total) = step(looping, false, 30);
        assert_eq!(
            seen.map(|seen| seen.situation(total)),
            Some(Situation::Restarting(3))
        );
        let (up, total) = step(seen, true, 31);
        let restarted = up.map(|up| Restarting {
            restarted: Some(total),
            ..up
        });
        assert_eq!(
            restarted.map(|looping| looping.situation(total)),
            Some(Situation::Restarting(3))
        );
        let (still, total) = step(restarted, false, 40);
        assert_eq!(
            still.map(|still| still.situation(total)),
            Some(Situation::StillRestarting)
        );
        let (up, _) = step(still, true, 41);
        let (almost, _) = step(up, true, 100);
        assert!(almost.is_some(), "59 s up");
        assert_eq!(step(almost, true, 101).0, None);
    }
}
