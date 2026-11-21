//! One recording program in Programas, as a card: its icon and name, what
//! it listens to ("Ouvindo o Microfone USB", "Gravando o que toca em
//! Alto-falantes"), the red dot with "Gravando", the level of what it
//! reads, "Gravar de" with the menu of where else it can record from, and
//! the volume of the recording with mute.
use super::card::{card_box, level_meter, LEAD_SIZE};
use super::route::{self, RouteMenu, Section};
use super::sides::Sides;
use super::titles::program_icons;
use super::{send_audio, Programs};
use crate::home::text;
use crate::meter::Meter;
use crate::mpris::Player;
use crate::naming::{naming, show_icon};
use crate::tr;
use crate::volume_line::VolumeLine;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind};
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

pub(super) struct Recorder {
    pub(super) root: gtk::Box,
    pub(super) node: Rc<Cell<GlobalId>>,
    icon: gtk::Image,
    name: gtk::Label,
    /// What it listens to, under its name.
    listening: gtk::Label,
    pub(super) meter: Meter,
    /// "Gravar de" and the volume, side by side or stacked.
    choices: gtk::Box,
    from: Rc<RouteMenu>,
    from_word: gtk::Label,
    /// What the volume is for, over it.
    about: gtk::Label,
    pub(super) volume: Rc<VolumeLine>,
    sides: Rc<Sides>,
    /// The device it reads, for its level.
    pub(super) source: Cell<Option<GlobalId>>,
}

/// The red dot and "Gravando", at the end of the card's head.
fn recording_mark() -> gtk::Box {
    let mark = gtk::Box::builder()
        .spacing(10)
        .valign(gtk::Align::Center)
        .build();
    mark.append(
        &gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(["recording-dot"])
            .build(),
    );
    mark.append(
        &gtk::Label::builder()
            .label(tr("Recording"))
            .css_classes(["caption", "recording-word"])
            .build(),
    );
    mark
}

/// The button of "Gravar de" and the word on it, which says where from.
fn from_button() -> (gtk::MenuButton, gtk::Label) {
    let word = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(30)
        .build();
    let content = gtk::Box::builder().spacing(6).build();
    content.append(&word);
    content.append(
        &gtk::Image::builder()
            .icon_name("pan-down-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let button = gtk::MenuButton::builder()
        .child(&content)
        .halign(gtk::Align::Start)
        .build();
    (button, word)
}

/// A caption over `control`, in a column.
fn captioned(caption: &gtk::Label, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .valign(gtk::Align::End)
        .build();
    column.append(caption);
    column.append(control);
    column
}

/// The card's head: the program's icon, its name over what it listens to,
/// and the recording mark.
fn head() -> (gtk::Box, gtk::Image, gtk::Label, gtk::Label) {
    let icon = gtk::Image::builder()
        .pixel_size(LEAD_SIZE)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let name = text(&["heading"]);
    let listening = text(&["caption", "dim-label"]);
    let names = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    names.append(&name);
    names.append(&listening);
    let head = gtk::Box::builder().spacing(12).build();
    head.append(&icon);
    head.append(&names);
    head.append(&recording_mark());
    (head, icon, name, listening)
}

impl Recorder {
    pub(super) fn new(page: &Rc<Programs>) -> Rc<Self> {
        let node = Rc::new(Cell::new(0));
        let (head, icon, name, listening) = head();
        let (button, from_word) = from_button();
        let (audio, stream) = (page.audio.clone(), node.clone());
        let from = RouteMenu::new(button, move |device| {
            route::send(&audio, stream.get(), device, true);
        });
        let from_caption = text(&["caption", "dim-label"]);
        from_caption.set_text(&tr("Record from"));
        let about = text(&["caption", "dim-label"]);
        let volume = VolumeLine::new(true, &page.audio);
        let volume_column = captioned(&about, &volume.root);
        volume_column.set_hexpand(true);
        let choices = gtk::Box::builder().spacing(18).build();
        choices.append(&captioned(&from_caption, &from.button));
        choices.append(&volume_column);
        let (audio, stream) = (page.audio.clone(), node.clone());
        let sides = Sides::new(move |channels| {
            let node = stream.get();
            send_audio(&audio, AudioCommand::SetChannels { node, channels });
        });

        let meter = level_meter();
        let root = card_box();
        root.append(&head);
        root.append(&meter);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&choices);
        root.append(&sides.root);
        let recorder = Rc::new(Recorder {
            root,
            node,
            icon,
            name,
            listening,
            meter,
            choices,
            from,
            from_word,
            about,
            volume,
            sides,
            source: Cell::new(None),
        });
        recorder.set_narrow(page.narrow.get());
        recorder
    }

    /// Show the recording stream `node` of `graph`, of the program `name`
    /// whose media player is `player`, and the `sections` of where it can
    /// record from.
    pub(super) fn show(
        self: &Rc<Self>,
        graph: &Graph,
        node: &Node,
        (name, player): (&str, Option<&Player>),
        sections: &[Section],
    ) {
        self.node.set(node.id);
        let label = tr("recording of {program}").replace("{program}", name);
        self.root
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        if self.name.text() != name {
            self.name.set_text(name);
        }
        show_icon(&self.icon, &program_icons(node, player));
        let volume = graph.volume_of(node.id);
        self.volume.name(&label);
        self.volume.show(Some(node.id), volume);
        self.sides.show(volume, &label);
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}").replace("{device}", &label),
            )]);
        self.show_source(graph, node, name, sections);
    }

    /// What the recording of the program `name` reads, said under the name
    /// and on "Gravar de", and what its volume is for.
    fn show_source(self: &Rc<Self>, graph: &Graph, node: &Node, name: &str, sections: &[Section]) {
        let (place, chosen) = route::place(graph, node, true, false);
        self.source.set(place.as_ref().map(|place| place.device));
        let source = place.as_ref().and_then(|place| graph.node(place.device));
        let monitor = source.is_some_and(|source| source.kind == NodeKind::Sink);
        let listening = source.map_or_else(String::new, |source| {
            let device = naming(graph, source).name;
            if monitor {
                tr("Recording what plays on {device}").replace("{device}", &device)
            } else {
                tr("Listening to {microphone}").replace("{microphone}", &device)
            }
        });
        if self.listening.text() != listening {
            self.listening.set_text(&listening);
        }
        self.root
            .update_property(&[gtk::accessible::Property::Description(&listening)]);
        let about = if monitor {
            tr("Volume of this recording · How much {program} hears of what plays")
        } else {
            tr("Volume of this recording · How much {program} hears of you")
        }
        .replace("{program}", name);
        if self.about.text() != about {
            self.about.set_text(&about);
            self.volume
                .scale
                .update_property(&[gtk::accessible::Property::Description(&about)]);
        }
        let from = place
            .as_ref()
            .map_or_else(|| tr("None"), |place| place.naming.name.clone());
        if self.from_word.text() != from {
            self.from_word.set_text(&from);
        }
        let button = &self.from.button;
        self.from.set_usable(place.is_some());
        let said = tr("Record from: {device}").replace("{device}", &from);
        button.set_tooltip_text(Some(&said));
        button.update_property(&[gtk::accessible::Property::Label(&said)]);
        self.from.show(sections, &chosen);
    }

    /// In a `narrow` page the volume goes under "Gravar de".
    pub(super) fn set_narrow(&self, narrow: bool) {
        self.choices.set_orientation(if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
    }
}
