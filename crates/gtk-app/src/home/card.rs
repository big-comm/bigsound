//! A card of Home: the device in use with its device menu, its level, its volume
//! with mute, its enhancement's switch and the actions its owner adds. Listen
//! shows the output in use, Speak the microphone in use.
use super::feature_line;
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
    /// The card of `kind`, Sink for Listen and Source for Speak, with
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

    /// The outputs BigSound's `state` plays on together, which the device menu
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
        let device = node.map(|node| naming(graph, node).name);
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}")
                    .replace("{device}", device.as_deref().unwrap_or_default()),
            )]);
        self.volume.name(device.as_deref());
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

    /// Keep the volume, the enhancement and the actions out of reach while
    /// `held`: the device may be gone the next moment. The device menu stays.
    pub(super) fn hold(&self, held: bool) {
        for part in [&self.volume.root, &self.feature, &self.actions] {
            part.set_sensitive(!held);
        }
    }

    /// Outline the card in `tone`, "tone-warning" or "tone-error", when its
    /// part is the cause.
    pub(super) fn outline(&self, tone: Option<&str>) {
        for each in ["tone-warning", "tone-error"] {
            set_class(&self.root, each, tone == Some(each));
        }
    }
}
