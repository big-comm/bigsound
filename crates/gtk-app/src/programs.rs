//! Programas: a card for every program playing, in the order they started,
//! with "Avisos do computador" at the end of Tocando, and a card for every
//! program recording under Gravando; "Nada tocando" while there is neither.
//! "Destacar a voz" sends a playing program through the noise filter
//! WirePlumber hosts, whose settings show in a card of their own while a
//! program uses it.
mod card;
mod cover;
mod program;
mod recorder;
mod route;
mod sides;
mod titles;
mod voice_card;

use crate::audio::Audio;
use crate::client::{Client, Command};
use crate::mpris::{Player, Players};
use crate::naming::icon;
use crate::tr;
use crate::voice::VoiceLink;
use crate::volume_line::{Change, VolumeLine};
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind, NodeState, Volume};
use bigsound_core::metadata::{VoiceFilter, DEVICES};
use bigsound_core::microphone_chains::VOXLOCK;
use bigsound_core::state::State;
use bigsound_core::voice::{self, readiness, Readiness};
use card::{show_level, Card};
use cover::Covers;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use program::Program;
use recorder::Recorder;
use route::route_sections;
use sides::Sides;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use titles::{attributed, numbered, program_name, titles};
use voice_card::VoiceCard;

/// Whether the voice can be highlighted at all: not without BigSound's
/// WirePlumber configuration. A choice made while the filter is off or
/// refused waits for it.
fn voice_usable(readiness: &Readiness) -> bool {
    *readiness != Readiness::NotLoaded
}

/// "Destacar a voz" of one playing stream, as its card shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StreamVoice {
    /// The voice can be highlighted (see [`voice_usable`]).
    usable: bool,
    /// What identifies its program (see [`voice::program`]); empty for
    /// none.
    program: String,
    /// It plays through the filter while the filter runs.
    cleaned: bool,
    /// Its program is remembered.
    remembered: bool,
}

/// What Programas shows of the voice filter beside the cards: what it can
/// do, its settings, and the programs whose voice is highlighted.
type VoiceShown = (Readiness, Option<VoiceFilter>, Vec<String>);

/// The noise models, as the microphone app names them, and what they are
/// called here: Leve, Alta qualidade, Só a minha voz.
const MODELS: [&str; 3] = ["dfn3", "dpdfnet", VOXLOCK];

/// How many of [`MODELS`] the Voz filter offers: VoxLock is a
/// microphone's alone.
const VOICE_FILTER_MODELS: usize = 2;

fn send_audio(audio: &Weak<Audio>, command: AudioCommand) {
    if let Some(audio) = audio.upgrade() {
        audio.send(command);
    }
}

/// Whether `node` plays an alert or a notification of the desktop.
fn alert(node: &Node) -> bool {
    node.media_role.as_deref().is_some_and(|role| {
        role.eq_ignore_ascii_case("notification") || role.eq_ignore_ascii_case("event")
    })
}

/// The streams programs play, without the filters and loopbacks that play
/// what others played and BigSound's own nodes.
fn playback_streams(graph: &Graph) -> impl Iterator<Item = &Node> {
    graph.nodes().filter(|node| {
        node.kind == NodeKind::PlaybackStream
            && node.described
            && node.client_id.is_some()
            && node.link_group.is_none()
            && !node.is_ours(&crate::audio::BIGSOUND)
    })
}

/// The programs playing, without the alerts, which "Avisos do computador"
/// stands for. Oldest first.
pub(crate) fn playing(graph: &Graph) -> Vec<&Node> {
    let mut found: Vec<&Node> = playback_streams(graph)
        .filter(|node| !alert(node))
        .collect();
    found.sort_by_key(|node| (node.serial.unwrap_or(u64::MAX), node.id));
    found
}

/// The programs recording, oldest first.
fn recording(graph: &Graph) -> Vec<&Node> {
    let mut found: Vec<&Node> = graph
        .recordings(&crate::audio::BIGSOUND)
        .iter()
        .filter_map(|recording| graph.node(recording.id))
        .collect();
    found.sort_by_key(|node| (node.serial.unwrap_or(u64::MAX), node.id));
    found
}

/// The page's width, in logical pixels, under which a card's volume takes
/// a line of its own.
const NARROW: &str = "max-width: 710sp";

/// A card of one of the page's lists: the stream it shows and its widget.
trait Listed {
    fn node(&self) -> &Cell<GlobalId>;
    fn root(&self) -> &gtk::Box;
}

impl Listed for Program {
    fn node(&self) -> &Cell<GlobalId> {
        &self.node
    }

    fn root(&self) -> &gtk::Box {
        &self.card.root
    }
}

impl Listed for Recorder {
    fn node(&self) -> &Cell<GlobalId> {
        &self.node
    }

    fn root(&self) -> &gtk::Box {
        &self.root
    }
}

/// Cards at the top of `list` for `nodes`, in that order, reusing those
/// still there; `new` makes one.
fn rebuild<T: Listed>(
    cards: &RefCell<Vec<Rc<T>>>,
    list: &gtk::Box,
    nodes: &[&Node],
    new: impl Fn() -> Rc<T>,
) {
    let ids: Vec<GlobalId> = nodes.iter().map(|node| node.id).collect();
    let shown: Vec<GlobalId> = cards.borrow().iter().map(|c| c.node().get()).collect();
    if shown == ids {
        return;
    }
    let mut old: Vec<Rc<T>> = cards.borrow_mut().drain(..).collect();
    for card in &old {
        list.remove(card.root());
    }
    let mut last: Option<gtk::Box> = None;
    for id in ids {
        let card = match old.iter().position(|card| card.node().get() == id) {
            Some(index) => old.remove(index),
            None => {
                let card = new();
                card.node().set(id);
                card
            }
        };
        list.insert_child_after(card.root(), last.as_ref());
        last = Some(card.root().clone());
        cards.borrow_mut().push(card);
    }
}

/// The name of a section over its cards.
fn section_head(name: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .visible(false)
        .css_classes(["heading", "program-section"])
        .build()
}

/// The cards of a section, one under the other.
fn card_list() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build()
}

/// "Avisos do computador": the card of the desktop's alerts and
/// notifications, whose volume WirePlumber gives each of them.
fn system_card(audio: &Rc<Audio>) -> Rc<Card> {
    let writes = Rc::downgrade(audio);
    let volume = VolumeLine::writing(true, move |change| {
        send_audio(
            &writes,
            match change {
                Change::Volume(percent) => AudioCommand::SetSystemSoundsVolume { percent },
                Change::Muted(muted) => AudioCommand::SetSystemSoundsMuted { muted },
            },
        );
    });
    let writes = Rc::downgrade(audio);
    let sides = Sides::new(move |channels| {
        send_audio(&writes, AudioCommand::SetSystemSoundsChannels { channels });
    });
    let card = Card::new(volume, sides);
    card.lead.append(
        &gtk::Image::builder()
            .gicon(&icon(&["preferences-system-notifications-symbolic"]))
            .pixel_size(20)
            .halign(gtk::Align::Center)
            .css_classes(["icon-tile", "small"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let name = tr("Computer alerts");
    card.titles(&name, &tr("Alerts and notifications"), &name);
    card
}

/// Each noise model, the quality it reads as and what that quality does.
fn qualities() -> [(&'static str, String, String); 3] {
    [
        (MODELS[0], tr("Light"), tr("Uses less processing")),
        (MODELS[1], tr("High quality"), tr("Cleans the voice better")),
        (
            MODELS[2],
            tr("Only my voice"),
            tr("Experimental: keeps only your voice"),
        ),
    ]
}

/// The quality filter model `model` reads as, `None` for a model this
/// window does not know.
pub(crate) fn quality_name(model: &str) -> Option<String> {
    qualities()
        .into_iter()
        .find(|(word, ..)| *word == model)
        .map(|(_, name, _)| name)
}

/// The first `count` of [`MODELS`], each toggle named by its model, the
/// group by `name` for a screen reader; VoxLock's carries its experimental
/// tag when `tagged`, and says it in its tooltip either way.
fn quality_toggles(name: &str, count: usize, tagged: bool) -> adw::ToggleGroup {
    let quality = adw::ToggleGroup::builder()
        .css_classes(["small"])
        .valign(gtk::Align::Center)
        .build();
    for (model, label, tip) in qualities().into_iter().take(count) {
        let toggle = adw::Toggle::builder()
            .name(model)
            .label(&label)
            .tooltip(tip)
            .build();
        if model == VOXLOCK && tagged {
            toggle.set_child(Some(&experimental(&label)));
        }
        quality.add(toggle);
    }
    quality
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(name)]);
    quality
}

/// `label` with a small "experimental" tag after it.
fn experimental(label: &str) -> gtk::Box {
    let line = gtk::Box::builder().spacing(8).build();
    line.append(&gtk::Label::new(Some(label)));
    line.append(
        &gtk::Label::builder()
            .label(tr("experimental"))
            .valign(gtk::Align::Center)
            .css_classes(["experimental-tag", "caption"])
            .build(),
    );
    line
}

/// Leve or Alta qualidade, as the Voz filter offers them, the group named
/// `name`.
pub(crate) fn quality_group(name: &str) -> adw::ToggleGroup {
    quality_toggles(name, VOICE_FILTER_MODELS, false)
}

/// Leve, Alta qualidade or Só a minha voz, as a microphone offers them,
/// the group named `name`; Só a minha voz with its experimental tag when
/// `tagged`.
pub(crate) fn microphone_quality_group(name: &str, tagged: bool) -> adw::ToggleGroup {
    let quality = quality_toggles(name, MODELS.len(), tagged);
    quality.add_css_class("noise-choice");
    quality
}

pub struct Programs {
    pub page: adw::BreakpointBin,
    /// Why the voice cannot be highlighted, when it cannot.
    pub banner: adw::Banner,
    /// "Nada tocando", its title and what it says under it.
    empty: gtk::Box,
    empty_title: gtk::Label,
    empty_about: gtk::Label,
    /// Tocando: its name, the programs' cards and "Avisos do computador".
    playing_head: gtk::Label,
    playing: gtk::Box,
    programs: RefCell<Vec<Rc<Program>>>,
    system: Rc<Card>,
    /// The alerts playing, whose level "Avisos do computador" shows.
    alerts: RefCell<Vec<GlobalId>>,
    /// Gravando: its name and the recording programs' cards.
    recording_head: gtk::Label,
    recording: gtk::Box,
    recorders: RefCell<Vec<Rc<Recorder>>>,
    voice_card: Rc<VoiceCard>,
    /// BigSound's state as last shown: what recorders of each output hear.
    state: RefCell<State>,
    /// The voice filter as shown last beside the cards.
    voice_shown: RefCell<Option<VoiceShown>>,
    players: Rc<Players>,
    covers: Rc<Covers>,
    audio: Weak<Audio>,
    /// BigSound's state, whose fault marks Try again resets.
    client: Weak<Client>,
    voice: Weak<VoiceLink>,
    /// Whether the page is too narrow for a card's volume beside its name.
    narrow: Cell<bool>,
}

impl Programs {
    pub fn new(audio: &Rc<Audio>, (client, link): (&Weak<Client>, &Weak<VoiceLink>)) -> Rc<Self> {
        let (empty, empty_title, empty_about) = crate::home::empty_card("view-app-grid-symbolic");
        let system = system_card(audio);
        let playing_head = section_head(&tr("Playing"));
        let playing = card_list();
        playing.append(&system.root);
        let voice_card = VoiceCard::new(link);
        let recording_head = section_head(&tr("Recording"));
        let recording = card_list();
        let scrolled = crate::home::scrolled_column(
            crate::home::PAGE_TOP,
            &[
                empty.upcast_ref(),
                playing_head.upcast_ref(),
                playing.upcast_ref(),
                voice_card.root.upcast_ref(),
                recording_head.upcast_ref(),
                recording.upcast_ref(),
            ],
        );
        let programs = Rc::new(Programs {
            page: adw::BreakpointBin::builder()
                .width_request(360)
                .height_request(200)
                .child(&scrolled)
                .build(),
            banner: adw::Banner::new(""),
            empty,
            empty_title,
            empty_about,
            playing_head,
            playing,
            programs: RefCell::default(),
            system,
            alerts: RefCell::default(),
            recording_head,
            recording,
            recorders: RefCell::default(),
            voice_card,
            state: RefCell::default(),
            voice_shown: RefCell::default(),
            players: Players::new(),
            covers: Covers::new(),
            audio: Rc::downgrade(audio),
            client: client.clone(),
            voice: link.clone(),
            narrow: Cell::new(false),
        });
        programs.connect();
        programs.show(audio.graph().as_ref());
        programs
    }

    fn connect(self: &Rc<Self>) {
        let breakpoint = adw::Breakpoint::new(
            adw::BreakpointCondition::parse(NARROW).expect("a literal condition parses"),
        );
        let narrow = |narrow: bool| {
            let weak = Rc::downgrade(self);
            move |_: &adw::Breakpoint| {
                if let Some(page) = weak.upgrade() {
                    page.set_narrow(narrow);
                }
            }
        };
        breakpoint.connect_apply(narrow(true));
        breakpoint.connect_unapply(narrow(false));
        big_gtk_kit::breakpoint::add(&self.page, breakpoint);
        self.connect_banner();
        let weak = Rc::downgrade(self);
        self.players.connect_changed(move || {
            if let Some(page) = weak.upgrade() {
                if let Some(audio) = page.audio.upgrade() {
                    page.show(audio.graph().as_ref());
                }
            }
        });
    }

    /// The banner's button: reset the fault marks, or restart WirePlumber.
    fn connect_banner(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.banner.connect_button_clicked(move |banner| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let readiness = page
                .voice_shown
                .borrow()
                .as_ref()
                .map(|(r, _, _)| r.clone());
            match readiness {
                Some(Readiness::Fault(_)) => {
                    crate::client::send(&page.client, banner, Command::ResetFaults);
                }
                Some(Readiness::NotLoaded | Readiness::Failed) => {
                    crate::client::restart_wireplumber(banner);
                }
                _ => {}
            }
        });
    }

    /// The cards' volumes beside their names, or under them in a `narrow`
    /// page.
    fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        for program in self.programs.borrow().iter() {
            program.card.set_narrow(narrow);
        }
        self.system.set_narrow(narrow);
        for recorder in self.recorders.borrow().iter() {
            recorder.set_narrow(narrow);
        }
    }

    /// Show a reading of the graph, or that there is none.
    pub fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        let state = self.state.borrow().clone();
        let (playing, recording) = match graph {
            Some(graph) => (playing(graph), recording(graph)),
            None => (Vec::new(), Vec::new()),
        };
        rebuild(&self.programs, &self.playing, &playing, || {
            Program::new(self)
        });
        rebuild(&self.recorders, &self.recording, &recording, || {
            Recorder::new(self)
        });
        self.show_sections(graph.is_some(), playing.is_empty(), recording.is_empty());
        let Some(graph) = graph else {
            self.show_system(None);
            return;
        };
        let link = self.voice.upgrade();
        if let Some(link) = &link {
            link.follow(&self.page, graph);
        }
        let runtime = link.as_ref().and_then(|link| link.runtime(graph));
        let devices = graph.metadata(DEVICES);
        let mut cleaned: Vec<String> = Vec::new();
        for node in &playing {
            let name = program_name(node, self.player_of(node).as_ref());
            if voice::cleaned(node, runtime.as_ref(), devices) && !cleaned.contains(&name) {
                cleaned.push(name);
            }
        }
        let readiness = readiness(graph, !cleaned.is_empty());
        let usable = voice_usable(&readiness);
        let stream_voice = |node: &Node| {
            let program = voice::program(node).unwrap_or_default().to_owned();
            StreamVoice {
                usable,
                cleaned: voice::cleaned(node, runtime.as_ref(), devices),
                remembered: !program.is_empty()
                    && devices.is_some_and(|devices| {
                        devices
                            .get(&voice::program_key(&program))
                            .map(String::as_str)
                            == Some(voice::CHOSEN)
                    }),
                program,
            }
        };
        let settings = devices.and_then(VoiceFilter::told);
        self.show_filter((readiness, settings, cleaned));

        let players = attributed(
            &playing,
            playing.iter().map(|node| self.player_of(node)).collect(),
        );
        let named = numbered(
            playing
                .iter()
                .zip(&players)
                .map(|(node, player)| titles(node, player.as_ref()))
                .collect(),
        );
        let sections = route_sections(graph, &state, false);
        for (((program, node), player), titles) in self
            .programs
            .borrow()
            .iter()
            .zip(&playing)
            .zip(players)
            .zip(&named)
        {
            program.show(
                graph,
                node,
                (&stream_voice(node), player),
                titles,
                &sections,
            );
        }
        self.show_recorders(graph, &state, &recording);
        self.show_system(graph.system_sounds().as_ref());
    }

    /// The cards of the programs `recording`, each named after its program:
    /// a recording's own title is often the file it writes.
    fn show_recorders(self: &Rc<Self>, graph: &Graph, state: &State, recording: &[&Node]) {
        let players: Vec<_> = recording.iter().map(|node| self.player_of(node)).collect();
        let named = numbered(
            recording
                .iter()
                .zip(&players)
                .map(|(node, player)| (program_name(node, player.as_ref()), String::new()))
                .collect(),
        );
        let sections = route_sections(graph, state, true);
        for (((recorder, node), player), (name, _)) in self
            .recorders
            .borrow()
            .iter()
            .zip(recording)
            .zip(&players)
            .zip(&named)
        {
            recorder.show(graph, node, (name, player.as_ref()), &sections);
        }
    }

    /// The sections' names while a program plays or records, else "Nada
    /// tocando", or that the sound service stopped while not `heard`.
    fn show_sections(&self, heard: bool, none_playing: bool, none_recording: bool) {
        let nothing = none_playing && none_recording;
        self.empty.set_visible(nothing);
        self.playing_head.set_visible(!nothing);
        self.recording_head.set_visible(!none_recording);
        self.recording.set_visible(!none_recording);
        let (title, about) = if heard {
            (
                tr("Nothing playing"),
                tr("Programs show here when they play or record sound, each with its volume and where it plays."),
            )
        } else {
            (tr("The sound service stopped"), String::new())
        };
        if self.empty_title.text() != title {
            self.empty_title.set_text(&title);
            self.empty_about.set_text(&about);
            self.empty_about.set_visible(!about.is_empty());
        }
    }

    /// The volume WirePlumber gives every alert; `None` while it keeps
    /// none.
    fn show_system(&self, volume: Option<&Volume>) {
        self.system.volume.show(None, volume);
        self.system.sides.show(volume, &tr("Computer alerts"));
        self.system
            .set_openable(volume.is_some_and(|volume| volume.channels.len() > 1));
    }

    /// BigSound's state: what recorders of each output hear.
    pub fn sync(self: &Rc<Self>, state: &State) {
        if *self.state.borrow() == *state {
            return;
        }
        self.state.replace(state.clone());
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// The voice filter beside the cards, when it differs from what is
    /// shown: why it cannot act, and its settings while a program playing
    /// has its voice highlighted.
    fn show_filter(&self, shown: VoiceShown) {
        if self.voice_shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        let (readiness, settings, cleaned) = &shown;
        self.show_voice_banner(readiness);
        self.voice_card.show(
            voice_usable(readiness) && !cleaned.is_empty() && settings.is_some(),
            (*readiness == Readiness::Starting, cleaned),
            settings.as_ref(),
        );
        self.voice_shown.replace(Some(shown));
    }

    /// Why the voice cannot be highlighted, with the action that fixes it.
    fn show_voice_banner(&self, readiness: &Readiness) {
        let (message, action) = match readiness {
            Readiness::NotLoaded => (
                tr("WirePlumber has not loaded BigSound's configuration, so the voice cannot be highlighted."),
                Some(tr("Restart WirePlumber")),
            ),
            Readiness::Fault(_) => (
                tr("The voice filter failed, so the voice cannot be highlighted."),
                Some(tr("Try again")),
            ),
            Readiness::Failed => (
                tr("The voice filter did not start, so the voice cannot be highlighted."),
                Some(tr("Restart WirePlumber")),
            ),
            Readiness::Running | Readiness::Starting | Readiness::Idle => (String::new(), None),
        };
        // A banner's title is markup.
        self.banner.set_title(&glib::markup_escape_text(&message));
        self.banner.set_button_label(action.as_deref());
        self.banner.set_revealed(!message.is_empty());
    }

    /// The media player of the program playing `node`, if one matches.
    fn player_of(&self, node: &Node) -> Option<Player> {
        let pid = node.process_id?;
        self.players
            .of_process(pid, node.media_name.as_deref().unwrap_or_default())
    }

    /// What the program playing `node` is called, as its card names it.
    pub fn name_of(&self, node: &Node) -> String {
        program_name(node, self.player_of(node).as_ref())
    }

    /// Follow the media players while the page is in view, and forget
    /// their covers when it hides.
    pub fn follow_players(&self, on: bool) {
        self.players.follow(on);
        if !on {
            self.covers.clear();
        }
    }

    /// The nodes worth metering while this page shows: the programs and
    /// the alerts playing now, and the devices the recordings read.
    pub fn metered(&self, graph: &Graph) -> Vec<(GlobalId, bool)> {
        let running = |node: GlobalId| {
            graph
                .node(node)
                .is_some_and(|node| node.state == NodeState::Running)
        };
        let alerts: Vec<GlobalId> = playback_streams(graph)
            .filter(|node| alert(node) && node.state == NodeState::Running)
            .map(|node| node.id)
            .collect();
        let mut nodes: Vec<(GlobalId, bool)> = self
            .programs
            .borrow()
            .iter()
            .map(|program| program.node.get())
            .filter(|node| running(*node))
            .chain(alerts.iter().copied())
            .map(|node| (node, false))
            .collect();
        self.alerts.replace(alerts);
        for recorder in self.recorders.borrow().iter() {
            let Some(source) = recorder.source.get() else {
                continue;
            };
            let sink = graph
                .node(source)
                .is_some_and(|node| node.kind == NodeKind::Sink);
            if !nodes.contains(&(source, sink)) {
                nodes.push((source, sink));
            }
        }
        nodes
    }

    /// A reading of the sound arriving at `node`.
    pub fn level(&self, node: GlobalId, peak: f32) {
        for program in self.programs.borrow().iter() {
            if program.node.get() == node {
                show_level(&program.card.meter, &program.card.volume, Some(peak));
            }
        }
        if self.alerts.borrow().contains(&node) {
            show_level(&self.system.meter, &self.system.volume, Some(peak));
        }
        for recorder in self.recorders.borrow().iter() {
            if recorder.source.get() == Some(node) {
                show_level(&recorder.meter, &recorder.volume, Some(peak));
            }
        }
    }

    /// Rest the meters of the cards not in `metered`.
    pub fn silence_except(&self, metered: &[(GlobalId, bool)]) {
        let is_metered = |node: GlobalId| metered.iter().any(|(each, _)| *each == node);
        for program in self.programs.borrow().iter() {
            if !is_metered(program.node.get()) {
                show_level(&program.card.meter, &program.card.volume, None);
            }
        }
        if !self.alerts.borrow().iter().copied().any(is_metered) {
            show_level(&self.system.meter, &self.system.volume, None);
        }
        for recorder in self.recorders.borrow().iter() {
            if !recorder.source.get().is_some_and(is_metered) {
                show_level(&recorder.meter, &recorder.volume, None);
            }
        }
    }

    /// What the sidebar says: "2 tocando · 1 gravando", or "Nada tocando".
    pub fn summary(graph: &Graph) -> String {
        let counted = |count: usize, one: &str, many: &str| {
            let forms = u32::try_from(count).unwrap_or(u32::MAX);
            gettextrs::ngettext(one, many, forms).replace("{count}", &count.to_string())
        };
        let mut parts = Vec::new();
        let playing = playing(graph).len();
        if playing > 0 {
            parts.push(counted(playing, "{count} playing", "{count} playing"));
        }
        let recording = recording(graph).len();
        if recording > 0 {
            parts.push(counted(recording, "{count} recording", "{count} recording"));
        }
        if parts.is_empty() {
            tr("Nothing playing")
        } else {
            parts.join(" · ")
        }
    }
}
