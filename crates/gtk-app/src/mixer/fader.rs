//! One volume of a strip: the scale with the sound arriving drawn in it,
//! and the typed percentage.
use super::level::Band;
use super::{MAX, decibels, held, muted_text, percent_text, volume_number};
use crate::tr;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One volume: the scale with its level, and the typed percentage.
pub(super) struct Fader {
    pub(super) scale: gtk::Scale,
    pub(super) value: gtk::EditableLabel,
    pub(super) hint: gtk::Revealer,
    pub(super) band: Rc<Band>,
    pub(super) overlay: gtk::Overlay,
    /// What the scale is called, for its accessible names.
    name: RefCell<String>,
    /// The number says "Mute" in place of the percentage.
    muted: Cell<bool>,
}

impl Fader {
    pub(super) fn new() -> Rc<Self> {
        let scale = big_gtk_kit::slider::with_range(gtk::Orientation::Horizontal, 0.0, MAX, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_valign(gtk::Align::Center);
        scale.add_css_class("volume");
        scale.add_mark(100.0, gtk::PositionType::Top, None);
        let hint = gtk::Revealer::new();
        hint.set_halign(gtk::Align::End);
        let band = Band::new(&scale);
        let overlay = gtk::Overlay::builder()
            .child(&scale)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let value = volume_number(&hint, &scale.adjustment(), &overlay);
        value.add_css_class("strip-value");
        overlay.add_overlay(&band.area);
        let fader = Rc::new(Fader {
            scale,
            value,
            hint,
            band,
            overlay,
            name: RefCell::default(),
            muted: Cell::new(false),
        });
        let weak = Rc::downgrade(&fader);
        fader.scale.connect_value_changed(move |_| {
            if let Some(fader) = weak.upgrade() {
                fader.describe();
            }
        });
        // Runs after the typed number has set the scale and written its text.
        let weak = Rc::downgrade(&fader);
        fader.value.connect_editing_notify(move |value| {
            if let Some(fader) = weak.upgrade().filter(|_| !value.is_editing()) {
                fader.describe();
            }
        });
        fader
    }

    /// The number, its tooltip with the dB and the accessible names, for the
    /// scale's value.
    fn describe(&self) {
        let percent = self.scale.value();
        let shown = percent_text(percent);
        let muted = self.muted.get();
        if !self.value.is_editing() {
            if muted {
                self.value.set_text(&muted_text());
            } else {
                self.value.set_text(&shown);
            }
        }
        crate::processing::set_class(&self.value, "warning", muted || percent > 100.0);
        self.value.set_tooltip_text(Some(
            &tr("Click to type · {decibels}").replace("{decibels}", &decibels(percent)),
        ));
        let name = self.name.borrow();
        self.value
            .update_property(&[gtk::accessible::Property::Label(
                &tr("{title}, in {unit}: {value}")
                    .replace("{title}", &name)
                    .replace("{unit}", &tr("percent"))
                    .replace("{value}", &shown),
            )]);
        self.scale
            .update_property(&[gtk::accessible::Property::ValueText(&shown)]);
    }

    pub(super) fn name(&self, name: &str) {
        if *self.name.borrow() == name {
            return;
        }
        name.clone_into(&mut self.name.borrow_mut());
        self.scale
            .update_property(&[gtk::accessible::Property::Label(name)]);
        self.describe();
    }

    /// Say "Mute" in place of the percentage while `muted`.
    pub(super) fn set_muted(&self, muted: bool) {
        if self.muted.replace(muted) != muted {
            self.describe();
        }
    }

    /// Show `percent` unless the person is moving the scale.
    pub(super) fn show(&self, percent: f64) {
        if !held(&self.scale) && (self.scale.value() - percent).abs() >= 0.5 {
            self.scale.set_value(percent.round());
        }
    }
}
