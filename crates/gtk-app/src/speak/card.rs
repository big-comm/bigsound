//! Speak's first card: the microphone in use with its device menu, its level with
//! the word at the right, "Details" with the analyzer, its volume with
//! mute, "Adjust volume for my voice" and "Hear my voice".
use crate::analyzer::Details;
use crate::audio::Audio;
use crate::client::Client;
use crate::device_head::DeviceHead;
use crate::devices::{self, calibration, listen_back::ListenBack};
use crate::meter::{Meter, Size};
use crate::naming::naming;
use crate::tr;
use crate::volume_line::VolumeLine;
use bigsound_audio::{GlobalId, Graph, NodeKind, SPECTRUM_BANDS};
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub(super) struct MicrophoneCard {
    pub(super) root: gtk::Box,
    head: Rc<DeviceHead>,
    meter: Meter,
    pub(super) details: Details,
    volume: Rc<VolumeLine>,
    adjust: gtk::Button,
    listen: Rc<ListenBack>,
    /// The microphone in use: its `node.name` and its name.
    microphone: RefCell<(String, String)>,
    /// The microphone metered now; `None` while nothing records it.
    metered: Cell<Option<GlobalId>>,
    /// The meter at rest says there is no sound service.
    stopped: Cell<bool>,
}

/// "Adjust volume for my voice".
fn adjust_button() -> gtk::Button {
    gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("audio-volume-high-symbolic")
                .label(tr("Adjust volume for my voice"))
                .build(),
        )
        .build()
}

impl MicrophoneCard {
    pub(super) fn new(audio: &Weak<Audio>, client: &Weak<Client>) -> Rc<Self> {
        let head = DeviceHead::new(NodeKind::Source, None, (audio, client));
        let meter = Meter::new(Size::Page, &tr("Microphone not in use now"));
        let details = Details::new(&tr("Analyzer of the microphone's sound"));
        let volume = VolumeLine::new(false, audio);
        let adjust = adjust_button();
        let listen = ListenBack::button();
        let actions = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(6)
            .build();
        actions.append(&adjust);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::Group)
            .css_classes(["card", "home-card", "listen-hero"])
            .build();
        root.update_property(&[gtk::accessible::Property::Label(&tr("Microphone in use"))]);
        root.append(&head.root);
        root.append(&details.beside(&meter));
        root.append(&details.revealer);
        root.append(&volume.root);
        root.append(&actions);
        if let Some((button, said)) = listen.button_parts() {
            actions.append(button);
            root.append(said);
        }
        let card = Rc::new(MicrophoneCard {
            root,
            head,
            meter,
            details,
            volume,
            adjust,
            listen,
            microphone: RefCell::default(),
            metered: Cell::new(None),
            stopped: Cell::new(false),
        });
        let (weak, client) = (Rc::downgrade(&card), client.clone());
        card.adjust.connect_clicked(move |button| {
            if let Some(card) = weak.upgrade() {
                let (name, device) = card.microphone.borrow().clone();
                calibration::open(button, &name, &device, &client);
            }
        });
        card
    }

    /// The outputs BigSound's `state` plays on together, which the device menu
    /// keeps for Home's and Listen's heads.
    pub(super) fn sync(&self, state: &State) {
        self.head.sync(state);
    }

    /// The microphone in use in `graph`, or that PipeWire is away.
    pub(super) fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        self.stopped.set(graph.is_none());
        if let Some(graph) = graph {
            self.head.show(graph);
        }
        let in_use = graph.and_then(|graph| graph.default_source().map(|node| (graph, node)));
        let (name, device) = in_use
            .map(|(graph, node)| (node.name.clone(), naming(graph, node).name))
            .unwrap_or_default();
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}").replace("{device}", &device),
            )]);
        self.volume
            .name(in_use.is_some().then_some(device.as_str()));
        self.volume.show(
            in_use.map(|(_, node)| node.id),
            in_use.and_then(|(graph, node)| graph.volume_of(node.id)),
        );
        if in_use.is_some() {
            self.listen.show(&name, &device);
        }
        self.adjust
            .set_sensitive(in_use.is_some() && !self.volume.muted());
        self.adjust.set_tooltip_text(
            self.volume
                .muted()
                .then(|| tr("Unmute the microphone to adjust its volume"))
                .as_deref(),
        );
        self.microphone.replace((name, device));
        if self.metered.get().is_none() {
            self.meter(None);
        }
    }

    /// The microphone worth metering: the one in use while a program
    /// records it, not muted.
    pub(super) fn metered(&self, graph: &Graph) -> Option<GlobalId> {
        self.volume
            .node()
            .filter(|node| devices::recorded(graph, *node) && !self.volume.muted())
    }

    /// The meter and the analyzer rest unless `node` is metered, saying
    /// why.
    pub(super) fn meter(&self, node: Option<GlobalId>) {
        self.metered.set(node);
        if node.is_some() {
            return;
        }
        let word = if self.stopped.get() {
            tr("No sound service")
        } else if self.volume.node().is_none() {
            tr("No input")
        } else if self.volume.muted() {
            tr("Muted")
        } else {
            tr("Microphone not in use now")
        };
        self.meter.rest(&word);
        self.details.analyzer.rest();
    }

    /// A reading of the sound arriving at `node`.
    pub(super) fn level(&self, node: GlobalId, peak: f32) {
        if self.metered.get() != Some(node) {
            return;
        }
        self.meter.take(peak);
        if self.details.open() {
            self.details.analyzer.take_level(peak);
        }
    }

    /// A reading of the spectrum of `node`.
    pub(super) fn spectrum(&self, node: GlobalId, bands: &[f32; SPECTRUM_BANDS]) {
        if self.metered.get() == Some(node) && self.details.open() {
            self.details.analyzer.take_bands(bands);
        }
    }
}
