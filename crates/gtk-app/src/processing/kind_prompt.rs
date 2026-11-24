//! The questions BigSound asks about the device in use, under Ouvir's
//! first card: "Parece um fone?" of a Bluetooth speaker, and "Você usa
//! este dispositivo para gravar ou transmitir?" of a USB device, each with
//! its answer and Dismiss.
use crate::client::{Client, Command, HEADPHONE, RECORDING, send};
use crate::{icon_tile, tr};
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// What BigSound asks.
#[derive(Clone, Copy)]
enum Question {
    /// A Bluetooth device that may be a headphone: Automático takes it for
    /// one.
    Headphones,
    /// A USB device that declares nothing: the person records or streams
    /// with it, and it plays Som original.
    Recording,
}

impl Question {
    /// Whether BigSound asks it of the device in use of `state`.
    fn asked(self, state: &State) -> bool {
        let asked = match self {
            Question::Headphones => state.asks_headphones,
            Question::Recording => state.asks_recording,
        };
        asked && !state.device.is_empty()
    }

    /// The kind `SetDeviceKind` takes as the answer.
    fn kind(self) -> &'static str {
        match self {
            Question::Headphones => HEADPHONE,
            Question::Recording => RECORDING,
        }
    }

    /// The row: the question, why it is asked, the icon, and the answer's
    /// label.
    fn words(self) -> (String, String, &'static str, String) {
        match self {
            Question::Headphones => (
                tr("Looks like headphones?"),
                tr("Recognized as a Bluetooth speaker"),
                "audio-headphones-symbolic",
                tr("Optimize for headphones"),
            ),
            Question::Recording => (
                tr("Do you record or stream with this device?"),
                tr("Recognized as a USB device"),
                "media-record-symbolic",
                tr("Use the original sound"),
            ),
        }
    }

    /// The answer's and Dismiss's names, of `device`.
    fn names(self, device: &str) -> (String, String) {
        let (answer, dismiss) = match self {
            Question::Headphones => (
                tr("Optimize {device} for headphones"),
                tr("Dismiss: {device} is not headphones"),
            ),
            Question::Recording => (
                tr("Use the original sound on {device}"),
                tr("Dismiss: {device} is not for recording or streaming"),
            ),
        };
        (
            answer.replace("{device}", device),
            dismiss.replace("{device}", device),
        )
    }

    /// What a screen reader hears once BigSound took the answer for
    /// `device`, or the title of the error when it did not.
    fn outcome(self, device: &str) -> (String, String) {
        let (done, failed) = match self {
            Question::Headphones => (
                tr("{device}: optimized for headphones"),
                tr("Could not optimize for headphones"),
            ),
            Question::Recording => (
                tr("{device}: plays the original sound"),
                tr("Could not use the original sound"),
            ),
        };
        (done.replace("{device}", device), failed)
    }
}

/// One question's list, hidden until BigSound asks it, and its buttons.
pub(super) struct KindPrompt {
    pub(super) group: gtk::ListBox,
    question: Question,
    answer: gtk::Button,
    dismiss: gtk::Button,
}

impl KindPrompt {
    /// Both questions in `place`, as [`KindPrompt::new`] makes each.
    pub(super) fn both(
        place: &gtk::Box,
        client: &Weak<Client>,
        state: &Rc<RefCell<State>>,
        focus: &gtk::Widget,
    ) -> [Self; 2] {
        let prompts = [Question::Headphones, Question::Recording]
            .map(|question| KindPrompt::new(question, client, state, focus));
        for prompt in &prompts {
            place.append(&prompt.group);
        }
        prompts
    }

    /// The list of `question`, whose buttons answer about the device in
    /// use of `state` through `client` and then give the focus to `focus`.
    fn new(
        question: Question,
        client: &Weak<Client>,
        state: &Rc<RefCell<State>>,
        focus: &gtk::Widget,
    ) -> Self {
        let (title, subtitle, icon, label) = question.words();
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        row.add_prefix(&icon_tile(&gio::ThemedIcon::new(icon)));
        let answer = gtk::Button::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        let dismiss = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        row.add_suffix(&answer);
        row.add_suffix(&dismiss);
        let group = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .visible(false)
            .css_classes(["boxed-list"])
            .build();
        group.append(&row);
        let prompt = KindPrompt {
            group,
            question,
            answer,
            dismiss,
        };
        prompt.connect(client, state, focus);
        prompt
    }

    fn connect(&self, client: &Weak<Client>, state: &Rc<RefCell<State>>, focus: &gtk::Widget) {
        let question = self.question;
        let (weak_client, weak_state, weak_focus) =
            (client.clone(), Rc::downgrade(state), focus.downgrade());
        self.answer.connect_clicked(move |button| {
            let (Some(client), Some(state), Some(focus)) = (
                weak_client.upgrade(),
                weak_state.upgrade(),
                weak_focus.upgrade(),
            ) else {
                return;
            };
            let (device, name) = {
                let state = state.borrow();
                (state.device.clone(), state.device_description.clone())
            };
            let widget = button.clone();
            // The question goes once answered: the focus goes first.
            focus.grab_focus();
            glib::spawn_future_local(async move {
                let (done, failed) = question.outcome(&name);
                match client
                    .call(vec![Command::DeviceKind(device, question.kind())])
                    .await
                {
                    Ok(()) => crate::announce(&focus, &done),
                    Err(error) => crate::show_error(&widget, &failed, &crate::cause(&error)),
                }
            });
        });
        let (client, weak_state, weak_focus) =
            (client.clone(), Rc::downgrade(state), focus.downgrade());
        self.dismiss.connect_clicked(move |button| {
            let (Some(state), Some(focus)) = (weak_state.upgrade(), weak_focus.upgrade()) else {
                return;
            };
            let device = state.borrow().device.clone();
            send(&client, button, Command::DismissKindPrompt(device));
            focus.grab_focus();
        });
    }

    /// Whether the question shows.
    pub(super) fn shown(&self) -> bool {
        self.group.get_visible()
    }

    /// Show the question while BigSound asks it of the device in use of
    /// `state`, its buttons named after the device.
    pub(super) fn show(&self, state: &State) {
        self.group.set_visible(self.question.asked(state));
        let (answer, dismiss) = self.question.names(&state.device_description);
        // A button names itself after its label by a relation, which outranks
        // a label, so that goes first.
        self.answer
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.answer
            .update_property(&[gtk::accessible::Property::Label(&answer)]);
        self.dismiss.set_tooltip_text(Some(&dismiss));
        self.dismiss
            .update_property(&[gtk::accessible::Property::Label(&dismiss)]);
    }
}
