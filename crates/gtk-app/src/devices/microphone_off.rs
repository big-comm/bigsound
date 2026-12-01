//! The microphones of Bluetooth headphones playing music, which keep their
//! microphone off so the music plays better: a row each in Microphones'
//! Record from, under the inputs, with the button that turns it on. Turning
//! it on puts the headphones in their conversation profile.
use super::device::send;
use super::silent::{Cause, cause_text, silent_cards};
use crate::audio::Audio;
use crate::naming::show_icon;
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, NodeKind};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const ICONS: &[&str] = &["audio-headset-symbolic", "audio-input-microphone-symbolic"];

/// One headphone's microphone: the card, the profile that turns the
/// microphone on, the row and its button.
struct Microphone {
    card: Cell<GlobalId>,
    profile: Cell<Option<i32>>,
    row: adw::ActionRow,
    turn_on: gtk::Button,
}

impl Microphone {
    fn new(audio: &Weak<Audio>) -> Rc<Self> {
        let tile = gtk::Image::builder()
            .pixel_size(20)
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        show_icon(&tile, ICONS);
        let row = adw::ActionRow::builder()
            .activatable(false)
            .use_markup(false)
            .build();
        row.add_prefix(&tile);
        let turn_on = gtk::Button::builder()
            .label(tr("Use this microphone"))
            .valign(gtk::Align::Center)
            .build();
        // Named after the headphones in `show`: a button names itself after
        // its label by a relation, which outranks a label.
        turn_on.reset_relation(gtk::AccessibleRelation::LabelledBy);
        row.add_suffix(&turn_on);
        let microphone = Rc::new(Microphone {
            card: Cell::new(0),
            profile: Cell::new(None),
            row,
            turn_on,
        });
        let (weak, audio) = (Rc::downgrade(&microphone), audio.clone());
        microphone.turn_on.connect_clicked(move |_| {
            let Some(microphone) = weak.upgrade() else {
                return;
            };
            if let Some(profile) = microphone.profile.get() {
                let card = microphone.card.get();
                send(&audio, AudioCommand::ChooseProfile { card, profile });
            }
        });
        microphone
    }
}

/// The rows of every headphone microphone kept off, in card order.
pub(super) struct MicrophonesOff {
    rows: RefCell<Vec<Rc<Microphone>>>,
    audio: Weak<Audio>,
}

impl MicrophonesOff {
    pub(super) fn new(audio: &Weak<Audio>) -> Self {
        MicrophonesOff {
            rows: RefCell::default(),
            audio: audio.clone(),
        }
    }

    /// Show the microphones `graph` keeps off at the end of `list`; `moved`
    /// says the rows above were put in again, so these go after them.
    pub(super) fn show(&self, list: &gtk::ListBox, graph: Option<&Graph>, moved: bool) {
        let off: Vec<_> = graph
            .map(|graph| silent_cards(graph, NodeKind::Source))
            .unwrap_or_default()
            .into_iter()
            .filter(|silent| silent.cause == Cause::MicrophoneOff)
            .collect();
        let wanted: Vec<GlobalId> = off.iter().map(|silent| silent.card).collect();
        let shown: Vec<GlobalId> = self
            .rows
            .borrow()
            .iter()
            .map(|row| row.card.get())
            .collect();
        if moved || shown != wanted {
            let mut old: Vec<Rc<Microphone>> = self.rows.borrow_mut().drain(..).collect();
            for microphone in &old {
                list.remove(&microphone.row);
            }
            for card in &wanted {
                let microphone = match old.iter().position(|each| each.card.get() == *card) {
                    Some(index) => old.remove(index),
                    None => Microphone::new(&self.audio),
                };
                microphone.card.set(*card);
                list.append(&microphone.row);
                self.rows.borrow_mut().push(microphone);
            }
        }
        let Some(graph) = graph else {
            return;
        };
        for (microphone, silent) in self.rows.borrow().iter().zip(&off) {
            let Some(card) = graph.card(silent.card) else {
                continue;
            };
            let title = tr("Microphone of {device}").replace("{device}", &card.description);
            microphone.row.set_title(&title);
            microphone.row.set_subtitle(&cause_text(silent, false));
            microphone
                .profile
                .set(silent.fix.as_ref().map(|(index, _)| *index));
            microphone
                .turn_on
                .update_property(&[gtk::accessible::Property::Label(
                    &tr("Use the microphone of {device}").replace("{device}", &card.description),
                )]);
        }
    }

    /// The card whose button has the keyboard focus.
    pub(super) fn focused_card(&self) -> Option<GlobalId> {
        self.rows
            .borrow()
            .iter()
            .find(|microphone| microphone.turn_on.has_focus())
            .map(|microphone| microphone.card.get())
    }

    /// Whether a row for `card` is shown.
    pub(super) fn shows(&self, card: GlobalId) -> bool {
        self.rows
            .borrow()
            .iter()
            .any(|microphone| microphone.card.get() == card)
    }
}
