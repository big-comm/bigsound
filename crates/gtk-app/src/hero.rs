//! Ouvir's first card: where the sound plays with Trocar, the spectrum of
//! what plays over its level meter, "Detalhes" with the analyzer, why there
//! is no sound with its fix, the advice when it is too loud, and the volume
//! with mute and "Testar o som". While the sound plays on several outputs
//! it shows a volume for each and "Acertar a sincronia".
use crate::analyzer::Analyzer;
use crate::audio::Audio;
use crate::client::{self, Client, Command};
use crate::device_head::DeviceHead;
use crate::devices;
use crate::hearing::Hearing;
use crate::home::text;
use crate::meter::{Meter, Size};
use crate::naming::{naming, show_icon};
use crate::running::Running;
use crate::silence::{self, ProgramName, Said};
use crate::spectrum::Spectrum;
use crate::tr;
use crate::volume_line::VolumeLine;
use bigsound_audio::{GlobalId, Graph, NodeKind, SPECTRUM_BANDS};
use bigsound_core::adjustments::SYNC_MS;
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// One of several outputs the sound plays on: its line and its volume.
struct Place {
    node: GlobalId,
    root: gtk::Box,
    tile: gtk::Image,
    name: gtk::Label,
    volume: Rc<VolumeLine>,
}

/// "Detalhes", which opens the analyzer.
fn details_button() -> gtk::ToggleButton {
    let content = gtk::Box::builder().spacing(4).build();
    content.append(&gtk::Label::new(Some(&tr("Details"))));
    content.append(
        &gtk::Image::builder()
            .icon_name("pan-down-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let details = gtk::ToggleButton::builder()
        .child(&content)
        .halign(gtk::Align::End)
        .css_classes(["flat", "listen-details"])
        .build();
    details.update_property(&[gtk::accessible::Property::Label(&tr(
        "Show the analyzer's details: dB, ruler and frequencies",
    ))]);
    details.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    details
}

/// "Alto demais: pode distorcer.", with what to do about it.
fn advice() -> gtk::Box {
    let line = gtk::Box::builder()
        .spacing(8)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Status)
        .css_classes(["listen-advice"])
        .build();
    line.append(
        &gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .valign(gtk::Align::Start)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let said = text(&[]);
    said.set_markup(&format!(
        "<b>{}</b> {}",
        glib::markup_escape_text(&tr("Too loud: it may distort.")),
        glib::markup_escape_text(&tr(
            "Turn it down here and up on the receiver or the speaker."
        )),
    ));
    line.append(&said);
    line
}

/// Why there is no sound, and the button that fixes it.
fn problem_line() -> (adw::WrapBox, gtk::Label, gtk::Button) {
    let line = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(6)
        .visible(false)
        .build();
    let warning = gtk::Box::builder()
        .spacing(6)
        .valign(gtk::Align::Center)
        .css_classes(["status-note", "problem-note"])
        .build();
    warning.append(
        &gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let said = text(&[]);
    warning.append(&said);
    line.append(&warning);
    let fix = silence::fix_button();
    line.append(&fix);
    (line, said, fix)
}

/// The value "Acertar a sincronia" shows, as `+20 ms`.
fn sync_text(ms: i32) -> String {
    tr("{ms} ms").replace("{ms}", &format!("{ms:+}"))
}

/// "Acertar a sincronia": its line, its slider and the value it shows.
fn sync_line() -> (gtk::Box, gtk::Scale, gtk::Label) {
    let scale = crate::scale::page_scale(
        gtk::Orientation::Horizontal,
        f64::from(*SYNC_MS.start()),
        f64::from(*SYNC_MS.end()),
        10.0,
    );
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.add_mark(0.0, gtk::PositionType::Bottom, None);
    let about = tr("Positive plays the other places later; negative plays the output in use later");
    scale.update_property(&[
        gtk::accessible::Property::Label(&tr("Fix the sync")),
        gtk::accessible::Property::Description(&about),
    ]);
    let value = gtk::Label::builder()
        .width_chars(7)
        .xalign(1.0)
        .css_classes(["numeric"])
        .build();
    let title = text(&[]);
    title.set_text(&tr("Fix the sync"));
    title.set_hexpand(false);
    let slider = gtk::Box::builder().spacing(10).build();
    slider.append(&title);
    slider.append(&scale);
    slider.append(&value);
    let note = text(&["dim-label", "caption"]);
    note.set_text(&about);
    let line = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    line.append(&slider);
    line.append(&note);
    (line, scale, value)
}

/// What a person calls `places`: "Alto-falantes e TV".
fn joined(places: &[String]) -> String {
    match places {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => tr("{list} and {last}")
            .replace("{list}", &rest.join(", "))
            .replace("{last}", last),
    }
}

/// The volume of each place and "Acertar a sincronia", hidden until the
/// sound plays on several: the part, the box of the places, the sync's
/// slider and its value.
fn several_places() -> (gtk::Box, gtk::Box, gtk::Scale, gtk::Label) {
    let places = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    let (sync, scale, value) = sync_line();
    let caption = text(&["dim-label", "caption"]);
    caption.set_text(&tr(
        "The sound may be a little out of sync between them; adjust it in Fix the sync",
    ));
    let several = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .visible(false)
        .build();
    several.append(&places);
    several.append(&caption);
    several.append(&sync);
    (several, places, scale, value)
}

/// The card holding `parts`, one under the other.
fn card(parts: &[&gtk::Widget]) -> gtk::Box {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["card", "home-card", "listen-hero"])
        .build();
    root.update_property(&[gtk::accessible::Property::Label(&tr(
        "Where the sound plays",
    ))]);
    for part in parts {
        root.append(*part);
    }
    root
}

pub struct Hero {
    pub root: gtk::Box,
    head: Rc<DeviceHead>,
    spectrum: Spectrum,
    meter: Meter,
    details: gtk::ToggleButton,
    revealer: gtk::Revealer,
    analyzer: Analyzer,
    advice: gtk::Box,
    problem: adw::WrapBox,
    problem_text: gtk::Label,
    fix: gtk::Button,
    /// The volume of the output in use, with "Testar o som".
    single: gtk::Box,
    volume: Rc<VolumeLine>,
    hearing: Rc<Hearing>,
    /// The volume of each place while the sound plays on several.
    several: gtk::Box,
    places_box: gtk::Box,
    places: RefCell<Vec<Place>>,
    sync_scale: gtk::Scale,
    sync_value: gtk::Label,
    /// What Bluetooth does to the sound.
    held: gtk::Label,
    said: RefCell<Option<Said>>,
    /// The output metered now; `None` while nothing plays into it.
    metered: Cell<Option<GlobalId>>,
    /// The outputs the sound plays on besides the one in use, as
    /// BigSound's state says.
    together: RefCell<Vec<String>>,
    /// How many places the sound plays on, as shown last.
    places_count: Cell<usize>,
    /// The words of the meter at rest when there is no sound service.
    stopped: Cell<bool>,
    updating: Cell<bool>,
    audio: Weak<Audio>,
    client: Weak<Client>,
    program_name: ProgramName,
}

impl Hero {
    // shape: maps fields
    pub fn new(audio: &Rc<Audio>, client: &Weak<Client>, program_name: &ProgramName) -> Rc<Self> {
        let weak_audio = Rc::downgrade(audio);
        let head = DeviceHead::new(NodeKind::Sink, None, (&weak_audio, client));
        let spectrum = Spectrum::new(&tr("Spectrum of the sound that plays"));
        let meter = Meter::new(Size::Page, &tr("Nothing playing"));
        let details = details_button();
        let analyzer = Analyzer::default();
        let revealer = gtk::Revealer::builder().child(&analyzer).build();
        let (problem, problem_text, fix) = problem_line();
        let volume = VolumeLine::new(true, &weak_audio);
        let hearing = Hearing::new(&weak_audio, program_name);
        hearing.on_card();
        let single = gtk::Box::builder().spacing(12).build();
        single.append(&volume.root);
        single.append(&hearing.test);
        let (several, places_box, sync_scale, sync_value) = several_places();
        let held = text(&["dim-label", "caption"]);
        held.set_text(&tr("Bluetooth: the maximum volume is limited and the sound arrives a little late. To play or record live, use a cable."));
        held.set_visible(false);
        let advice = advice();
        let root = card(&[
            head.root.upcast_ref::<gtk::Widget>(),
            spectrum.upcast_ref(),
            meter.upcast_ref(),
            details.upcast_ref(),
            revealer.upcast_ref(),
            problem.upcast_ref(),
            advice.upcast_ref(),
            single.upcast_ref(),
            hearing.answer.upcast_ref(),
            several.upcast_ref(),
            held.upcast_ref(),
        ]);
        let hero = Rc::new(Hero {
            root,
            head,
            spectrum,
            meter,
            details,
            revealer,
            analyzer,
            advice,
            problem,
            problem_text,
            fix,
            single,
            volume,
            hearing,
            several,
            places_box,
            places: RefCell::default(),
            sync_scale,
            sync_value,
            held,
            said: RefCell::default(),
            metered: Cell::new(None),
            together: RefCell::default(),
            places_count: Cell::new(1),
            stopped: Cell::new(false),
            updating: Cell::new(false),
            audio: weak_audio,
            client: client.clone(),
            program_name: program_name.clone(),
        });
        hero.connect();
        hero.show(audio.graph().as_ref());
        hero
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.details.connect_toggled(move |details| {
            if let Some(hero) = weak.upgrade() {
                hero.show_details(details.is_active());
            }
        });
        let weak = Rc::downgrade(self);
        self.fix.connect_clicked(move |button| {
            let Some(hero) = weak.upgrade() else {
                return;
            };
            let fix = hero.said.borrow().as_ref().map(|said| said.fix.clone());
            if let Some(fix) = fix {
                // An unmute takes the line away: the focus stays on the card.
                hero.volume.scale.grab_focus();
                silence::apply(&fix, &hero.audio, button);
            }
        });
        let weak = Rc::downgrade(self);
        self.sync_scale.connect_value_changed(move |scale| {
            let Some(hero) = weak.upgrade() else {
                return;
            };
            // Whole steps of the scale: f64 to i32 within SYNC_MS.
            #[expect(clippy::cast_possible_truncation, reason = "a value within SYNC_MS")]
            let ms = scale.value().round() as i32;
            hero.sync_value.set_text(&sync_text(ms));
            scale.update_property(&[gtk::accessible::Property::ValueText(&sync_text(ms))]);
            if !hero.updating.get() {
                client::send(&hero.client, scale, Command::Sync(ms));
            }
        });
    }

    /// Open or close the analyzer under "Detalhes".
    fn show_details(&self, open: bool) {
        self.revealer.set_reveal_child(open);
        if !open {
            self.analyzer.rest();
        }
        if let Some(icon) = self
            .details
            .child()
            .and_then(|content| content.last_child())
            .and_downcast::<gtk::Image>()
        {
            icon.set_icon_name(Some(if open {
                "pan-up-symbolic"
            } else {
                "pan-down-symbolic"
            }));
        }
        self.details
            .update_property(&[gtk::accessible::Property::Label(&if open {
                tr("Hide the analyzer's details")
            } else {
                tr("Show the analyzer's details: dB, ruler and frequencies")
            })]);
        self.details
            .update_state(&[gtk::accessible::State::Expanded(Some(open))]);
    }

    /// The outputs BigSound's `state` plays on together, its sync, and what
    /// Bluetooth does to the sound of the output in use.
    pub fn sync(&self, state: &State) {
        self.head.sync(state);
        self.together.replace(state.multi_output.outputs.clone());
        let ms = state.multi_output.sync_ms;
        self.updating.set(true);
        if (self.sync_scale.value() - f64::from(ms)).abs() >= 0.5 {
            self.sync_scale.set_value(f64::from(ms));
        }
        self.sync_value.set_text(&sync_text(ms));
        self.updating.set(false);
        self.held.set_visible(
            matches!(
                Running::of(state),
                Running::Live | Running::Waiting | Running::Original
            ) && state.device_bluetooth,
        );
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// A reading of the graph, or that PipeWire is away.
    pub fn show(&self, graph: Option<&Graph>) {
        self.stopped.set(graph.is_none());
        let Some(graph) = graph else {
            self.hearing.reset();
            self.said.replace(None);
            self.show_problem();
            return;
        };
        self.head.show(graph);
        let outputs = devices::devices(graph, NodeKind::Sink);
        let in_use = graph
            .default_sink()
            .filter(|sink| outputs.iter().any(|output| output.id == sink.id));
        let name = in_use
            .map(|node| naming(graph, node).name)
            .unwrap_or_default();
        self.volume.name(&name);
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}").replace("{device}", &name),
            )]);
        let sink = graph.default_sink();
        self.volume.show(
            sink.map(|node| node.id),
            sink.and_then(|node| graph.volume_of(node.id)),
        );
        self.hearing.show(graph, in_use);
        self.show_places(graph);
        let said = silence::described(graph)
            .then(|| silence::silence(graph))
            .flatten()
            .map(|silence| silence.say(graph, &*self.program_name));
        self.said.replace(said);
        self.show_problem();
    }

    /// Why there is no sound, with its fix.
    fn show_problem(&self) {
        let said = self.said.borrow();
        self.problem.set_visible(said.is_some());
        if let Some(said) = said.as_ref() {
            self.problem_text.set_text(&said.sentence);
            silence::label_fix(&self.fix, said);
        }
    }

    /// The places the sound plays on: a volume for each when they are two
    /// or more, the head saying how many.
    fn show_places(&self, graph: &Graph) {
        let together = self.together.borrow();
        let in_use = graph.default_sink().map(|node| node.id);
        let playing: Vec<_> = devices::devices(graph, NodeKind::Sink)
            .into_iter()
            .filter(|node| Some(node.id) == in_use || together.contains(&node.name))
            .collect();
        let several = playing.len() >= 2 && !together.is_empty();
        drop(together);
        self.places_count
            .set(if several { playing.len() } else { 1 });
        self.single.set_visible(!several);
        self.several.set_visible(several);
        if !several {
            self.head.show_title(None);
            return;
        }
        let names: Vec<String> = playing
            .iter()
            .map(|node| naming(graph, node).name)
            .collect();
        let count = u32::try_from(names.len()).unwrap_or(u32::MAX);
        let title = gettextrs::ngettext(
            "Playing on {count} place",
            "Playing on {count} places",
            count,
        )
        .replace("{count}", &names.len().to_string());
        let detail = tr("{places}, at the same time").replace("{places}", &joined(&names));
        self.head
            .show_title(Some((&title, &detail, &["view-app-grid-symbolic"])));
        let ids: Vec<GlobalId> = playing.iter().map(|node| node.id).collect();
        let mut places = self.places.borrow_mut();
        if places
            .iter()
            .map(|place| place.node)
            .ne(ids.iter().copied())
        {
            for place in places.drain(..) {
                self.places_box.remove(&place.root);
            }
            for node in &ids {
                let place = self.place(*node);
                self.places_box.append(&place.root);
                places.push(place);
            }
        }
        for (place, node) in places.iter().zip(&playing) {
            let named = naming(graph, node);
            place.name.set_text(&named.name);
            show_icon(&place.tile, named.icons);
            place.volume.name(&named.name);
            place.volume.show(Some(node.id), graph.volume_of(node.id));
        }
    }

    /// The line of one of several places.
    fn place(&self, node: GlobalId) -> Place {
        let tile = gtk::Image::builder()
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile", "small"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let name = gtk::Label::builder()
            .xalign(0.0)
            .width_chars(10)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let volume = VolumeLine::new(true, &self.audio);
        let root = gtk::Box::builder().spacing(10).build();
        root.append(&tile);
        root.append(&name);
        root.append(&volume.root);
        Place {
            node,
            root,
            tile,
            name,
            volume,
        }
    }

    /// How many places the sound plays on: 1, or each of several.
    pub fn places(&self) -> usize {
        self.places_count.get()
    }

    /// The output worth metering while Ouvir shows: the one in use while
    /// something plays into it, not muted.
    pub fn metered(&self, graph: &Graph) -> Option<GlobalId> {
        self.volume
            .node()
            .filter(|node| graph.is_in_use(*node) && !self.volume.muted())
    }

    /// The meter, the spectrum and the analyzer rest unless `node` is
    /// metered, saying why.
    pub fn meter(&self, node: Option<GlobalId>) {
        self.metered.set(node);
        if node.is_some() {
            return;
        }
        let word = if self.stopped.get() {
            tr("No sound service")
        } else if self.volume.muted() {
            tr("Muted")
        } else {
            tr("Nothing playing")
        };
        self.meter.rest(&word);
        self.spectrum.rest();
        self.analyzer.rest();
        self.advice.set_visible(false);
    }

    /// A reading of the sound arriving at `node`.
    pub fn level(&self, node: GlobalId, peak: f32) {
        if self.metered.get() != Some(node) {
            return;
        }
        self.meter.take(peak);
        if self.revealer.reveals_child() {
            self.analyzer.take_level(peak);
        }
        let loud = self.meter.too_loud();
        if self.advice.get_visible() != loud {
            self.advice.set_visible(loud);
        }
    }

    /// A reading of the spectrum of `node`.
    pub fn spectrum(&self, node: GlobalId, bands: &[f32; SPECTRUM_BANDS]) {
        if self.metered.get() != Some(node) {
            return;
        }
        self.spectrum.take(bands);
        if self.revealer.reveals_child() {
            self.analyzer.take_bands(bands);
        }
    }

    /// Put the focus on the volume of the output in use, or of the first
    /// place while the sound plays on several.
    pub fn focus_volume(&self) {
        let places = self.places.borrow();
        match places.first().filter(|_| self.several.get_visible()) {
            Some(place) => place.volume.scale.grab_focus(),
            None => self.volume.scale.grab_focus(),
        };
    }

    /// Open Trocar, to try another output.
    pub fn open_picker(&self) {
        self.head.change.grab_focus();
        self.head.change.popup();
    }
}
