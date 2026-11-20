//! The volume rows of a microphone's ⌄ on Entrada: whether the microphone
//! app adjusted the microphone's volume for somebody's voice, with Ajustar
//! volume (see [`super::calibration`]). The app keeps it by the
//! microphone's `node.name` (see [`bigsound_core::microphone_leveling`]).
use super::calibration;
use crate::client::Client;
use crate::tr;
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub(super) struct Leveling {
    /// The rows of a microphone's ⌄, in order.
    pub(super) rows: Vec<gtk::Widget>,
    adjusted: adw::ActionRow,
    adjust: gtk::Button,
    /// The microphone's `node.name` and the name it shows.
    microphone: RefCell<(String, String)>,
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
        let leveling = Rc::new(Leveling {
            rows: vec![adjusted.clone().upcast()],
            adjusted,
            adjust,
            microphone: RefCell::default(),
        });
        let (weak, client) = (Rc::downgrade(&leveling), client.clone());
        leveling.adjust.connect_clicked(move |button| {
            if let Some(leveling) = weak.upgrade() {
                let (name, device) = leveling.microphone.borrow().clone();
                calibration::open(button, &name, &device, &client);
            }
        });
        leveling
    }

    /// Show how the app levels the microphone `name`, called `device` and
    /// `muted` or not, as `state` tells.
    pub(super) fn show(&self, name: &str, device: &str, muted: bool, state: &State) {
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
    }
}
