//! A card of Início: the device in use with Trocar, its level, its volume
//! with mute, its enhancement's switch and the actions its owner adds. Ouvir
//! shows the output in use, Falar the microphone in use.
use super::text;
use crate::audio::Audio;
use crate::client::Client;
use crate::device_head::DeviceHead;
use crate::meter::{Meter, Size};
use crate::naming::naming;
use crate::processing::set_class;
use crate::tr;
use crate::volume_line::VolumeLine;
use bigsound_audio::{GlobalId, Graph, Node, NodeKind};
use bigsound_core::state::State;
use gtk::prelude::*;
use std::rc::{Rc, Weak};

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

pub(super) struct Card {
    pub(super) root: gtk::Box,
    kind: NodeKind,
    head: Rc<DeviceHead>,
    pub(super) meter: Meter,
    volume: Rc<VolumeLine>,
    /// The enhancement's line, its switch and the note under its title.
    pub(super) feature: gtk::Box,
    pub(super) switch: gtk::Switch,
    pub(super) note: gtk::Label,
    /// Where the owner puts the card's actions.
    pub(super) actions: gtk::Box,
    /// Set while the card shows a value, which it then does not write.
    pub(super) updating: std::cell::Cell<bool>,
}

impl Card {
    /// The card of `kind`, Sink for Ouvir and Source for Falar, with
    /// `feature` and its `note`; its writes go to `audio` and `client`.
    pub(super) fn new(
        kind: NodeKind,
        (feature, note): (&str, &str),
        (audio, client): (&Weak<Audio>, &Weak<Client>),
    ) -> Rc<Self> {
        let output = kind == NodeKind::Sink;
        let about = if output { tr("Listen") } else { tr("Speak") };
        let head = DeviceHead::new(kind, Some(&about), (audio, client));
        let rest = if output {
            tr("Nothing playing")
        } else {
            tr("Microphone not in use now")
        };
        let meter = Meter::new(Size::Card, &rest);
        let volume = VolumeLine::new(output, audio);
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
        root.append(&volume.root);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&feature);
        root.append(&actions);
        Rc::new(Card {
            root,
            kind,
            head,
            meter,
            volume,
            feature,
            switch,
            note,
            actions,
            updating: std::cell::Cell::new(false),
        })
    }

    /// The device in use; `None` without one.
    pub(super) fn node(&self) -> Option<GlobalId> {
        self.volume.node()
    }

    /// Whether the device in use is muted.
    pub(super) fn muted(&self) -> bool {
        self.volume.muted()
    }

    /// The outputs BigSound's `state` plays on together, which Trocar
    /// offers.
    pub(super) fn sync(&self, state: &State) {
        self.head.sync(state);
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
    pub(super) fn show(&self, graph: &Graph) {
        let node = self.in_use(graph);
        self.head.show(graph);
        let device = node
            .map(|node| naming(graph, node).name)
            .unwrap_or_default();
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}").replace("{device}", &device),
            )]);
        self.volume.name(&device);
        self.volume.show(
            node.map(|node| node.id),
            node.and_then(|node| graph.volume_of(node.id)),
        );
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
