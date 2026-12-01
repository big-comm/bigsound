//! The volume rows of a microphone's ⌄ on Microphones: whether the microphone
//! app adjusted the microphone's volume for somebody's voice, with Adjust
//! volume (see [`super::calibration`]), and Follow my voice, the range its
//! level daemon moves that volume inside while it follows the voice, once
//! a pass adjusted it. The daemon follows the microphone in use. The app
//! keeps both by the microphone's `node.name` (see
//! [`bigsound_core::microphone_leveling`]).
use super::calibration;
use crate::client::{Client, Command, send};
use crate::controls::switch_row;
use crate::tr;
use bigsound_core::microphone_leveling::Leveling as Kept;
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The highest volume the level daemon sets, in percent: its
/// `agc::control::MAX_VOL_DB`, 60 log10(3) dB of cubic volume.
const MAX_PERCENT: f64 = 300.0;

/// How far around the volume in use the limits start, in percent.
const AROUND: f64 = 20.0;

pub(super) struct Leveling {
    /// The rows of a microphone's ⌄, in order.
    pub(super) rows: Vec<gtk::Widget>,
    adjusted: adw::ActionRow,
    adjust: gtk::Button,
    follow_row: adw::ActionRow,
    follow: gtk::Switch,
    low_row: adw::ActionRow,
    low: gtk::SpinButton,
    high_row: adw::ActionRow,
    high: gtk::SpinButton,
    apply_row: gtk::ListBoxRow,
    apply: gtk::Button,
    /// The microphone's `node.name` and the name it shows.
    microphone: RefCell<(String, String)>,
    /// The microphone and its leveling the limits were last set from.
    shown: RefCell<Option<(String, Kept)>>,
    updating: Cell<bool>,
    client: Weak<Client>,
}

/// A row of a volume limit in percent, from `lower` to `upper`, and its
/// spin button, named after it.
fn limit_row(title: &str, lower: f64, upper: f64) -> (adw::ActionRow, gtk::SpinButton) {
    let spin = gtk::SpinButton::with_range(lower, upper, 1.0);
    spin.set_valign(gtk::Align::Center);
    spin.update_property(&[gtk::accessible::Property::Label(title)]);
    let row = adw::ActionRow::builder()
        .title(title)
        .visible(false)
        .build();
    row.add_suffix(&spin);
    row.set_activatable_widget(Some(&spin));
    (row, spin)
}

/// The row of Apply volume limits.
fn apply_row() -> (gtk::ListBoxRow, gtk::Button) {
    let apply = gtk::Button::builder()
        .label(tr("Apply volume limits"))
        .halign(gtk::Align::End)
        .margin_top(6)
        .margin_bottom(6)
        .margin_end(12)
        .css_classes(["suggested-action"])
        .build();
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .visible(false)
        .child(&apply)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(
        &apply.label().unwrap_or_default(),
    )]);
    (row, apply)
}

impl Leveling {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        let adjusted = adw::ActionRow::builder()
            .title(tr("Volume for your voice"))
            .activatable(false)
            .build();
        adjusted.set_subtitle_lines(2);
        let adjust = gtk::Button::builder()
            .label(tr("Adjust volume"))
            .valign(gtk::Align::Center)
            .build();
        adjusted.add_suffix(&adjust);
        let follow = gtk::Switch::new();
        let follow_row = switch_row(&follow, &tr("Follow my voice"), "");
        let (low_row, low) = limit_row(&tr("Minimum volume (%)"), 0.0, MAX_PERCENT - 1.0);
        let (high_row, high) = limit_row(&tr("Maximum volume (%)"), 1.0, MAX_PERCENT);
        let (apply_row, apply) = apply_row();
        let rows = vec![
            adjusted.clone().upcast(),
            follow_row.clone().upcast(),
            low_row.clone().upcast(),
            high_row.clone().upcast(),
            apply_row.clone().upcast(),
        ];
        let leveling = Rc::new(Leveling {
            rows,
            adjusted,
            adjust,
            follow_row,
            follow,
            low_row,
            low,
            high_row,
            high,
            apply_row,
            apply,
            microphone: RefCell::default(),
            shown: RefCell::default(),
            updating: Cell::new(false),
            client: client.clone(),
        });
        leveling.connect();
        leveling
    }

    /// What Adjust volume, Follow my voice, the limits and Apply volume limits do.
    fn connect(self: &Rc<Self>) {
        let (weak, client) = (Rc::downgrade(self), self.client.clone());
        self.adjust.connect_clicked(move |button| {
            if let Some(leveling) = weak.upgrade() {
                let (name, device) = leveling.microphone.borrow().clone();
                calibration::open(button, &name, &device, &client);
            }
        });
        let weak = Rc::downgrade(self);
        self.follow.connect_active_notify(move |follow| {
            let Some(leveling) = weak.upgrade() else {
                return;
            };
            leveling.show_limits();
            if leveling.updating.get() {
                return;
            }
            let range = follow.is_active().then(|| leveling.limits());
            leveling.write(follow, range);
        });
        for limit in [&self.low, &self.high] {
            let weak = Rc::downgrade(self);
            limit.connect_value_changed(move |_| {
                if let Some(leveling) = weak.upgrade() {
                    leveling.show_limits();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.apply.connect_clicked(move |apply| {
            if let Some(leveling) = weak.upgrade() {
                leveling.write(apply, Some(leveling.limits()));
            }
        });
    }

    /// The limits the rows hold, in percent.
    fn limits(&self) -> (u32, u32) {
        let percent = |spin: &gtk::SpinButton| spin.value().round().clamp(0.0, MAX_PERCENT) as u32;
        (percent(&self.low), percent(&self.high))
    }

    /// The limits show while the daemon follows the voice, Apply volume limits while
    /// they make a range.
    fn show_limits(&self) {
        let following = self.follow.is_active();
        for row in [&self.low_row, &self.high_row] {
            row.set_visible(following);
        }
        self.apply_row.set_visible(following);
        let (low, high) = self.limits();
        self.apply.set_sensitive(low < high);
    }

    /// Have the daemon follow the voice inside `range`, or keep the volume
    /// still for `None`.
    fn write(&self, widget: &impl IsA<gtk::Widget>, range: Option<(u32, u32)>) {
        let microphone = self.microphone.borrow().0.clone();
        send(&self.client, widget, Command::LevelRange(microphone, range));
    }

    /// Show how the app levels the microphone `name`, called `device`, at
    /// `percent` and `muted` or not, `in_use` or not, as `state` tells.
    pub(super) fn show(
        &self,
        name: &str,
        device: &str,
        (percent, muted): (f64, bool),
        in_use: bool,
        state: &State,
    ) {
        self.microphone
            .replace((name.to_owned(), device.to_owned()));
        // GTK names a button after its label by a relation that outranks
        // the button's own name.
        self.adjust
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.adjust
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Adjust the volume of {device}").replace("{device}", device),
            )]);
        let leveling = state.levels.get(name).copied().unwrap_or_default();
        let subtitle = match &state.levels_error {
            Some(error) => tr("Could not read the settings: {error}").replace("{error}", error),
            None if muted => tr("Unmute the microphone to adjust its volume"),
            None if leveling.calibrated => tr("Adjusted for your voice"),
            None => tr("Not adjusted yet: measure once for this microphone"),
        };
        self.adjusted.set_subtitle(&subtitle);
        self.adjust.set_sensitive(!muted);
        self.show_follow(name, percent, in_use, leveling);
    }

    /// Follow my voice of the microphone `name` at `percent`, `in_use` or
    /// not, as the app levels it.
    fn show_follow(&self, name: &str, percent: f64, in_use: bool, leveling: Kept) {
        let fresh = self
            .shown
            .borrow()
            .as_ref()
            .is_none_or(|(shown, kept)| shown != name || *kept != leveling);
        self.updating.set(true);
        if fresh {
            // Around the volume in use until a range is kept.
            let (low, high) = leveling.range.map_or(
                (
                    (percent - AROUND).clamp(0.0, MAX_PERCENT - 1.0),
                    (percent + AROUND).clamp(1.0, MAX_PERCENT),
                ),
                |(low, high)| (f64::from(low), f64::from(high)),
            );
            self.low.set_value(low.round());
            self.high.set_value(high.round());
            self.shown.replace(Some((name.to_owned(), leveling)));
        }
        big_gtk_kit::switch::set_active(&self.follow, leveling.range.is_some());
        self.updating.set(false);
        self.show_limits();
        let usable = leveling.calibrated || leveling.range.is_some();
        self.follow_row.set_sensitive(usable);
        self.follow.set_sensitive(usable);
        self.follow_row.set_subtitle(&match leveling.range {
            Some(range) => follows(range, in_use),
            None if leveling.calibrated => {
                tr("Moves the volume with your voice, between two limits")
            }
            None => tr("Adjust the volume first"),
        });
    }
}

/// What the level daemon does with a microphone kept to `(low, high)`,
/// `in_use` or not: it follows only the microphone in use.
pub(super) fn follows((low, high): (u32, u32), in_use: bool) -> String {
    let said = if in_use {
        tr("Follows your voice between {low}% and {high}%")
    } else {
        tr("Follows your voice between {low}% and {high}% while in use")
    };
    said.replace("{low}", &low.to_string())
        .replace("{high}", &high.to_string())
}
