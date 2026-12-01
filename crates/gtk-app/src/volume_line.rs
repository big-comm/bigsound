//! The volume of one device or program on a card: mute, the scale and its
//! number, which can be typed and says "Mute" while muted. They write to the
//! node they show, or through their owner for a volume that is no node's.
//! Home's cards, Listen and Programs hold them.
use crate::audio::Audio;
use crate::mixer;
use crate::processing::set_class;
use bigsound_audio::{AudioCommand, GlobalId, Volume};
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// What the person changed on the line.
pub enum Change {
    Volume(f64),
    Muted(bool),
}

pub struct VolumeLine {
    pub root: gtk::Box,
    pub mute: gtk::ToggleButton,
    pub scale: gtk::Scale,
    percent: gtk::EditableLabel,
    /// The node shown; `None` without one.
    node: Rc<Cell<Option<GlobalId>>>,
    output: bool,
    muted: Cell<bool>,
    /// Set while the line shows a value, which it then does not write.
    updating: Cell<bool>,
    write: Box<dyn Fn(Change)>,
}

impl VolumeLine {
    /// The volume of an output or a program when `output`, else of an
    /// input; its writes go to the node shown, through `audio`.
    pub fn new(output: bool, audio: &Weak<Audio>) -> Rc<Self> {
        let node = Rc::new(Cell::new(None));
        let (audio, shown) = (audio.clone(), node.clone());
        Self::build(output, node, move |change| {
            if let (Some(audio), Some(node)) = (audio.upgrade(), shown.get()) {
                audio.send(match change {
                    Change::Volume(percent) => AudioCommand::SetVolume { node, percent },
                    Change::Muted(muted) => AudioCommand::SetMuted { node, muted },
                });
            }
        })
    }

    /// A volume that is no node's, which `write` writes.
    pub fn writing(output: bool, write: impl Fn(Change) + 'static) -> Rc<Self> {
        Self::build(output, Rc::default(), write)
    }

    fn build(
        output: bool,
        node: Rc<Cell<Option<GlobalId>>>,
        write: impl Fn(Change) + 'static,
    ) -> Rc<Self> {
        let mute = gtk::ToggleButton::builder()
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let scale =
            big_gtk_kit::slider::with_range(gtk::Orientation::Horizontal, 0.0, mixer::MAX, 1.0);
        scale.set_hexpand(true);
        scale.set_draw_value(false);
        scale.add_css_class("volume");
        let hint = gtk::Revealer::builder().halign(gtk::Align::End).build();
        let percent = mixer::volume_number(&hint, &scale.adjustment(), &scale);
        let line = gtk::Box::builder().spacing(10).build();
        line.append(&mute);
        line.append(&scale);
        line.append(&percent);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        root.append(&line);
        root.append(&hint);
        let line = Rc::new(VolumeLine {
            root,
            mute,
            scale,
            percent,
            node,
            output,
            muted: Cell::new(false),
            updating: Cell::new(false),
            write: Box::new(write),
        });
        line.connect();
        line.mute_icon();
        line.show_number();
        // Named from the start: a line no device reached yet still says
        // what it is.
        line.name(None);
        line
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.scale.connect_value_changed(move |scale| {
            let Some(line) = weak.upgrade() else {
                return;
            };
            line.show_number();
            if !line.updating.get() {
                (line.write)(Change::Volume(scale.value()));
            }
        });
        let weak = Rc::downgrade(self);
        self.mute.connect_toggled(move |mute| {
            let Some(line) = weak.upgrade() else {
                return;
            };
            line.mute_icon();
            line.show_number();
            if !line.updating.get() {
                (line.write)(Change::Muted(mute.is_active()));
            }
        });
        // Runs after the typed number has set the scale and written its text.
        let weak = Rc::downgrade(self);
        self.percent.connect_editing_notify(move |percent| {
            if let Some(line) = weak.upgrade().filter(|_| !percent.is_editing()) {
                line.show_number();
            }
        });
    }

    /// The number: the scale's percentage, or "Mute" in the warning color
    /// while muted; left alone while the person types it.
    fn show_number(&self) {
        let shown = mixer::percent_text(self.scale.value());
        self.scale
            .update_property(&[gtk::accessible::Property::ValueText(&shown)]);
        if self.percent.is_editing() {
            return;
        }
        let muted = self.mute.is_active();
        set_class(&self.percent, "warning", muted);
        self.percent
            .set_text(&if muted { mixer::muted_text() } else { shown });
    }

    fn mute_icon(&self) {
        self.mute
            .set_icon_name(mute_icon_name(self.output, self.mute.is_active()));
    }

    /// The device shown, `None` for none.
    pub fn node(&self) -> Option<GlobalId> {
        self.node.get()
    }

    /// Whether the device shown is muted.
    pub fn muted(&self) -> bool {
        self.muted.get()
    }

    /// Name the mute and the scale after what they change, `name`, or
    /// plainly while there is nothing to change.
    pub fn name(&self, name: Option<&str>) {
        let labels = match name {
            Some(name) => [
                crate::tr("Mute {name}"),
                crate::tr("Volume of {name}"),
                crate::tr("Volume of {name}, in percent"),
            ]
            .map(|label| label.replace("{name}", name)),
            None => [
                crate::tr("Mute"),
                crate::tr("Volume"),
                crate::tr("Volume, in percent"),
            ],
        };
        let widgets: [&gtk::Widget; 3] = [
            self.mute.upcast_ref(),
            self.scale.upcast_ref(),
            self.percent.upcast_ref(),
        ];
        for (widget, label) in widgets.into_iter().zip(labels) {
            widget.update_property(&[gtk::accessible::Property::Label(&label)]);
        }
    }

    /// Show `volume`, of `node` when it is a node's, unless the person holds
    /// the scale. No node rests the line at 0, unmuted; a node whose level
    /// has not arrived keeps the value shown.
    pub fn show(&self, node: Option<GlobalId>, volume: Option<&Volume>) {
        self.updating.set(true);
        // A number typed for another device is not this one's.
        if self.node.replace(node) != node && self.percent.is_editing() {
            self.percent.stop_editing(false);
        }
        self.updating.set(false);
        self.mute.set_sensitive(volume.is_some());
        self.scale.set_sensitive(volume.is_some());
        self.muted.set(volume.is_some_and(|volume| volume.muted));
        self.updating.set(true);
        if let Some(volume) = volume {
            let percent = volume.percent();
            if !mixer::held(&self.scale) && (self.scale.value() - percent).abs() >= 0.5 {
                self.scale.set_value(percent.round());
            }
            self.mute.set_active(volume.muted);
        } else if node.is_none() && !mixer::held(&self.scale) {
            self.scale.set_value(0.0);
            self.mute.set_active(false);
        }
        self.mute_icon();
        self.show_number();
        self.updating.set(false);
    }
}

/// The icon of a mute button: a speaker for an output, a microphone for an
/// input, struck out while `muted`.
pub(crate) fn mute_icon_name(output: bool, muted: bool) -> &'static str {
    match (output, muted) {
        (true, false) => "audio-volume-high-symbolic",
        (true, true) => "audio-volume-muted-symbolic",
        (false, false) => "audio-input-microphone-symbolic",
        (false, true) => "microphone-disabled-symbolic",
    }
}
