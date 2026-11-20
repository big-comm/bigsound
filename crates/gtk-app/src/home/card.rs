//! A card of Início: the device in use with Trocar, its level, its volume
//! with mute, its enhancement's switch and the actions its owner adds. Ouvir
//! shows the output in use, Falar the microphone in use.
use super::text;
use crate::audio::Audio;
use crate::devices;
use crate::meter::{Meter, Size};
use crate::mixer;
use crate::naming::{naming, show_icon, Naming};
use crate::processing::set_class;
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind, Volume};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The head of a card: its tile, what it is about, the device's name and
/// product, and Trocar with the list it opens.
struct Head {
    root: gtk::Box,
    tile: gtk::Image,
    name: gtk::Label,
    model: gtk::Label,
    change: gtk::MenuButton,
    popover: gtk::Popover,
    choices: gtk::Box,
}

impl Head {
    /// The head of Ouvir when `output`, else of Falar, which `about` names.
    fn new(output: bool, about: &str) -> Self {
        let tile = gtk::Image::builder()
            .pixel_size(22)
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile", "accent-tile"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let overline = text(&["home-overline"]);
        overline.set_text(about);
        let name = text(&["home-device"]);
        let model = text(&["dim-label", "home-model"]);
        let choices = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        let popover = gtk::Popover::builder()
            .child(&choices)
            .has_arrow(false)
            .css_classes(["menu"])
            .build();
        let change = gtk::MenuButton::builder()
            .label(tr("Change"))
            .always_show_arrow(true)
            .popover(&popover)
            .valign(gtk::Align::Center)
            .build();
        change.update_property(&[gtk::accessible::Property::Label(&if output {
            tr("Change where the sound plays")
        } else {
            tr("Change the microphone")
        })]);
        let names = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        names.append(&overline);
        names.append(&name);
        names.append(&model);
        let root = gtk::Box::builder().spacing(12).build();
        root.append(&tile);
        root.append(&names);
        root.append(&change);
        Head {
            root,
            tile,
            name,
            model,
            change,
            popover,
            choices,
        }
    }
}

/// The volume's line: mute, the scale and its number.
fn volume_line() -> (gtk::Box, gtk::ToggleButton, gtk::Scale, gtk::Label) {
    let mute = gtk::ToggleButton::builder()
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    let volume = crate::scale::page_scale(gtk::Orientation::Horizontal, 0.0, mixer::MAX, 1.0);
    volume.set_hexpand(true);
    volume.set_draw_value(false);
    volume.add_css_class("volume");
    let percent = gtk::Label::builder()
        .xalign(1.0)
        .width_chars(4)
        .css_classes(["numeric"])
        .build();
    let line = gtk::Box::builder().spacing(10).build();
    line.append(&mute);
    line.append(&volume);
    line.append(&percent);
    (line, mute, volume, percent)
}

/// The enhancement's line: its title over its `note`, and its switch.
fn feature_line(feature: &str, note: &str) -> (gtk::Box, gtk::Switch, gtk::Label) {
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

/// What a device of the list shows: its icon, its name over its product,
/// and a tick when `chosen`.
fn choice_content((name, detail): (&str, &str), icons: &[&str], chosen: bool) -> gtk::Box {
    let image = gtk::Image::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    show_icon(&image, icons);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .build();
    words.append(&gtk::Label::builder().label(name).xalign(0.0).build());
    if !detail.is_empty() {
        words.append(
            &gtk::Label::builder()
                .label(detail)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    let tick = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .opacity(if chosen { 1.0 } else { 0.0 })
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let content = gtk::Box::builder().spacing(10).build();
    content.append(&image);
    content.append(&words);
    content.append(&tick);
    content
}

pub(super) struct Card {
    pub(super) root: gtk::Box,
    kind: NodeKind,
    head: Head,
    /// The choices shown: each device, its name and whether it is in use.
    listed: RefCell<Vec<(GlobalId, String, String, bool)>>,
    pub(super) meter: Meter,
    mute: gtk::ToggleButton,
    volume: gtk::Scale,
    percent: gtk::Label,
    /// The enhancement's line, its switch and the note under its title.
    pub(super) feature: gtk::Box,
    pub(super) switch: gtk::Switch,
    pub(super) note: gtk::Label,
    /// Where the owner puts the card's actions.
    pub(super) actions: gtk::Box,
    /// The device in use; `None` without one.
    pub(super) node: Cell<Option<GlobalId>>,
    pub(super) muted: Cell<bool>,
    /// Set while the card shows a value, which it then does not write.
    pub(super) updating: Cell<bool>,
    audio: Weak<Audio>,
}

impl Card {
    /// The card of `kind`, Sink for Ouvir and Source for Falar, with
    /// `feature` and its `note`; its writes go to `audio`.
    pub(super) fn new(
        kind: NodeKind,
        (feature, note): (&str, &str),
        audio: &Weak<Audio>,
    ) -> Rc<Self> {
        let output = kind == NodeKind::Sink;
        let about = if output { tr("Listen") } else { tr("Speak") };
        let head = Head::new(output, &about);
        let rest = if output {
            tr("Nothing playing")
        } else {
            tr("Microphone not in use now")
        };
        let meter = Meter::new(Size::Card, &rest);
        let (line, mute, volume, percent) = volume_line();
        let (feature, switch, note) = feature_line(feature, note);
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .accessible_role(gtk::AccessibleRole::Group)
            .css_classes(["card", "home-card"])
            .build();
        root.update_property(&[gtk::accessible::Property::Label(&about)]);
        root.append(&head.root);
        root.append(&meter);
        root.append(&line);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&feature);
        root.append(&actions);
        let card = Rc::new(Card {
            root,
            kind,
            head,
            listed: RefCell::default(),
            meter,
            mute,
            volume,
            percent,
            feature,
            switch,
            note,
            actions,
            node: Cell::new(None),
            muted: Cell::new(false),
            updating: Cell::new(false),
            audio: audio.clone(),
        });
        card.connect();
        card
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.volume.connect_value_changed(move |volume| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            let shown = mixer::percent_text(volume.value());
            card.percent.set_text(&shown);
            volume.update_property(&[gtk::accessible::Property::ValueText(&shown)]);
            if !card.updating.get() {
                card.write(|node| AudioCommand::SetVolume {
                    node,
                    percent: volume.value(),
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.mute.connect_toggled(move |mute| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            card.mute_icon();
            if !card.updating.get() {
                card.write(|node| AudioCommand::SetMuted {
                    node,
                    muted: mute.is_active(),
                });
            }
        });
    }

    /// Send what `command` makes of the device in use.
    fn write(&self, command: impl FnOnce(GlobalId) -> AudioCommand) {
        if let (Some(audio), Some(node)) = (self.audio.upgrade(), self.node.get()) {
            audio.send(command(node));
        }
    }

    fn mute_icon(&self) {
        let muted = self.mute.is_active();
        self.mute
            .set_icon_name(match (self.kind == NodeKind::Sink, muted) {
                (true, false) => "audio-volume-high-symbolic",
                (true, true) => "audio-volume-muted-symbolic",
                (false, false) => "audio-input-microphone-symbolic",
                (false, true) => "microphone-disabled-symbolic",
            });
    }

    /// The device in use in `graph`, or none.
    pub(super) fn in_use<'a>(&self, graph: &'a Graph) -> Option<&'a Node> {
        if self.kind == NodeKind::Sink {
            graph.default_sink()
        } else {
            graph.default_source()
        }
    }

    /// Show the device in use in `graph`, its volume and the choices.
    pub(super) fn show(self: &Rc<Self>, graph: &Graph) {
        let node = self.in_use(graph);
        self.node.set(node.map(|node| node.id));
        self.show_device(node.map(|node| naming(graph, node)).as_ref());
        self.show_volume(node.and_then(|node| graph.volume_of(node.id)));
        self.list(graph);
    }

    /// The device's name, product and icon, and the names of the controls
    /// that act on it.
    fn show_device(&self, named: Option<&Naming>) {
        let output = self.kind == NodeKind::Sink;
        let head = &self.head;
        match named {
            Some(named) => {
                head.name.set_text(&named.name);
                head.model.set_text(&named.detail);
                show_icon(&head.tile, named.icons);
            }
            None => {
                head.name.set_text(&if output {
                    tr("No output")
                } else {
                    tr("No input")
                });
                head.model.set_text("");
                head.tile.set_icon_name(Some(if output {
                    "audio-speakers-symbolic"
                } else {
                    "audio-input-microphone-symbolic"
                }));
            }
        }
        head.model.set_visible(!head.model.text().is_empty());
        let device = named.map(|named| named.name.as_str()).unwrap_or_default();
        let names = [
            (
                self.meter.upcast_ref::<gtk::Widget>(),
                tr("Sound level of {device}"),
            ),
            (self.mute.upcast_ref(), tr("Mute {name}")),
            (self.volume.upcast_ref(), tr("Volume of {name}")),
        ];
        for (widget, name) in names {
            let name = name.replace("{device}", device).replace("{name}", device);
            widget.update_property(&[gtk::accessible::Property::Label(&name)]);
        }
    }

    /// The volume and mute of the device, unless the person holds the scale.
    fn show_volume(&self, volume: Option<&Volume>) {
        self.mute.set_sensitive(volume.is_some());
        self.volume.set_sensitive(volume.is_some());
        self.muted.set(volume.is_some_and(|volume| volume.muted));
        self.updating.set(true);
        if let Some(volume) = volume {
            let percent = volume.percent();
            if !mixer::held(&self.volume) && (self.volume.value() - percent).abs() >= 0.5 {
                self.volume.set_value(percent.round());
            }
            self.mute.set_active(volume.muted);
        }
        self.mute_icon();
        self.percent
            .set_text(&mixer::percent_text(self.volume.value()));
        self.updating.set(false);
    }

    /// The devices to change to, each named with its product, the one in
    /// use ticked; built again only when they change.
    fn list(self: &Rc<Self>, graph: &Graph) {
        let in_use = self.node.get();
        let listed: Vec<(GlobalId, String, String, bool)> = devices::devices(graph, self.kind)
            .into_iter()
            .map(|node| {
                let named = naming(graph, node);
                (node.id, named.name, named.detail, Some(node.id) == in_use)
            })
            .collect();
        let choices = &self.head.choices;
        self.head.change.set_sensitive(!listed.is_empty());
        if *self.listed.borrow() == listed {
            return;
        }
        while let Some(child) = choices.first_child() {
            choices.remove(&child);
        }
        choices.append(
            &gtk::Label::builder()
                .label(if self.kind == NodeKind::Sink {
                    tr("Play on")
                } else {
                    tr("Speak through")
                })
                .xalign(0.0)
                .css_classes(["menu-heading", "caption-heading", "dim-label"])
                .build(),
        );
        for (node, name, detail, chosen) in &listed {
            let icons = graph
                .node(*node)
                .map(|found| naming(graph, found).icons)
                .unwrap_or_default();
            choices.append(&self.choice(*node, (name, detail), icons, *chosen));
        }
        self.listed.replace(listed);
    }

    /// A device of the list, a radio item to a screen reader, that makes
    /// `node` the device in use.
    fn choice(
        self: &Rc<Self>,
        node: GlobalId,
        (name, detail): (&str, &str),
        icons: &[&str],
        chosen: bool,
    ) -> gtk::Button {
        let button = gtk::Button::builder()
            .accessible_role(gtk::AccessibleRole::MenuItemRadio)
            .child(&choice_content((name, detail), icons, chosen))
            .css_classes(["flat", "menu-item", "home-choice"])
            .build();
        button.update_property(&[
            gtk::accessible::Property::Label(name),
            gtk::accessible::Property::Description(detail),
        ]);
        button.update_state(&[gtk::accessible::State::Checked(if chosen {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        })]);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            card.head.popover.popdown();
            if let Some(audio) = card.audio.upgrade() {
                audio.send(if card.kind == NodeKind::Sink {
                    AudioCommand::SetDefaultSink { node }
                } else {
                    AudioCommand::SetDefaultSource { node }
                });
            }
        });
        button
    }

    /// Put the switch at `active` without writing it.
    pub(super) fn set_switch(&self, active: bool) {
        self.updating.set(true);
        big_gtk_kit::switch::set_active(&self.switch, active);
        self.updating.set(false);
    }

    /// Outline the card in `tone`, "tone-warning" or "tone-error", when its
    /// part is the cause.
    pub(super) fn outline(&self, tone: Option<&str>) {
        for each in ["tone-warning", "tone-error"] {
            set_class(&self.root, each, tone == Some(each));
        }
    }
}
