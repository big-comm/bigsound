//! The volume of one device on a card: mute, the scale and its number, which
//! write to the device they show. Início's cards and Ouvir hold them.
use crate::audio::Audio;
use crate::mixer;
use bigsound_audio::{AudioCommand, GlobalId, Volume};
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub struct VolumeLine {
    pub root: gtk::Box,
    pub mute: gtk::ToggleButton,
    pub scale: gtk::Scale,
    percent: gtk::Label,
    /// The device shown; `None` without one.
    node: Cell<Option<GlobalId>>,
    output: bool,
    muted: Cell<bool>,
    /// Set while the line shows a value, which it then does not write.
    updating: Cell<bool>,
    audio: Weak<Audio>,
}

impl VolumeLine {
    /// The volume of an output when `output`, else of an input; its writes
    /// go to `audio`.
    pub fn new(output: bool, audio: &Weak<Audio>) -> Rc<Self> {
        let mute = gtk::ToggleButton::builder()
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let scale = crate::scale::page_scale(gtk::Orientation::Horizontal, 0.0, mixer::MAX, 1.0);
        scale.set_hexpand(true);
        scale.set_draw_value(false);
        scale.add_css_class("volume");
        let percent = gtk::Label::builder()
            .xalign(1.0)
            .width_chars(4)
            .css_classes(["numeric"])
            .build();
        let root = gtk::Box::builder().spacing(10).hexpand(true).build();
        root.append(&mute);
        root.append(&scale);
        root.append(&percent);
        let line = Rc::new(VolumeLine {
            root,
            mute,
            scale,
            percent,
            node: Cell::new(None),
            output,
            muted: Cell::new(false),
            updating: Cell::new(false),
            audio: audio.clone(),
        });
        line.connect();
        line.mute_icon();
        line
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.scale.connect_value_changed(move |scale| {
            let Some(line) = weak.upgrade() else {
                return;
            };
            let shown = mixer::percent_text(scale.value());
            line.percent.set_text(&shown);
            scale.update_property(&[gtk::accessible::Property::ValueText(&shown)]);
            if !line.updating.get() {
                line.write(|node| AudioCommand::SetVolume {
                    node,
                    percent: scale.value(),
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.mute.connect_toggled(move |mute| {
            let Some(line) = weak.upgrade() else {
                return;
            };
            line.mute_icon();
            if !line.updating.get() {
                line.write(|node| AudioCommand::SetMuted {
                    node,
                    muted: mute.is_active(),
                });
            }
        });
    }

    fn write(&self, command: impl FnOnce(GlobalId) -> AudioCommand) {
        if let (Some(audio), Some(node)) = (self.audio.upgrade(), self.node.get()) {
            audio.send(command(node));
        }
    }

    fn mute_icon(&self) {
        self.mute
            .set_icon_name(match (self.output, self.mute.is_active()) {
                (true, false) => "audio-volume-high-symbolic",
                (true, true) => "audio-volume-muted-symbolic",
                (false, false) => "audio-input-microphone-symbolic",
                (false, true) => "microphone-disabled-symbolic",
            });
    }

    /// The device shown, `None` for none.
    pub fn node(&self) -> Option<GlobalId> {
        self.node.get()
    }

    /// Whether the device shown is muted.
    pub fn muted(&self) -> bool {
        self.muted.get()
    }

    /// Name the mute and the scale after the device, `name`.
    pub fn name(&self, name: &str) {
        let names = [
            (
                self.mute.upcast_ref::<gtk::Widget>(),
                crate::tr("Mute {name}"),
            ),
            (self.scale.upcast_ref(), crate::tr("Volume of {name}")),
        ];
        for (widget, label) in names {
            widget.update_property(&[gtk::accessible::Property::Label(
                &label.replace("{name}", name),
            )]);
        }
    }

    /// Show device `node` with `volume`, unless the person holds the scale.
    pub fn show(&self, node: Option<GlobalId>, volume: Option<&Volume>) {
        self.node.set(node);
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
        }
        self.mute_icon();
        self.percent
            .set_text(&mixer::percent_text(self.scale.value()));
        self.updating.set(false);
    }
}
