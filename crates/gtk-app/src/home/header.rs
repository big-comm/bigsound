//! Início's sentence while something is wrong with the sound.
use super::{set_class, text, Repair, Situation};
use crate::tr;
use gtk::prelude::*;
use libadwaita as adw;

/// The sentence at the top while something is wrong: its badge, the
/// phrase, what it means and the action that repairs it. All good, or
/// still checking, it takes no room: the cards say the rest.
pub(super) struct Header {
    pub(super) root: gtk::Box,
    icon: gtk::Image,
    phrase: gtk::Label,
    meaning: gtk::Label,
    pub(super) repair: gtk::Button,
    /// "Pedir ajuda a uma IA", once restarting did not help.
    ask: gtk::Button,
}

impl Header {
    pub(super) fn new() -> Self {
        let icon = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let badge = gtk::Box::builder()
            .valign(gtk::Align::Start)
            .halign(gtk::Align::Center)
            .css_classes(["home-badge"])
            .build();
        badge.append(&icon);
        let phrase = text(&["home-phrase"]);
        phrase.set_selectable(true);
        let meaning = text(&["dim-label"]);
        meaning.set_selectable(true);
        let repair = gtk::Button::builder()
            .halign(gtk::Align::Start)
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("view-refresh-symbolic")
                    .build(),
            )
            .css_classes(["suggested-action"])
            .build();
        let ask = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("edit-copy-symbolic")
                    .label(tr("Ask an AI for help"))
                    .build(),
            )
            .action_name("win.ask-assistant")
            .visible(false)
            .build();
        let actions = gtk::Box::builder()
            .spacing(8)
            .css_classes(["home-repair"])
            .build();
        actions.append(&repair);
        actions.append(&ask);
        let lines = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        lines.append(&phrase);
        lines.append(&meaning);
        lines.append(&actions);
        let root = gtk::Box::builder()
            .spacing(14)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["home-status"])
            .visible(false)
            .build();
        root.append(&badge);
        root.append(&lines);
        Header {
            root,
            icon,
            phrase,
            meaning,
            repair,
            ask,
        }
    }

    /// Say `situation` in `phrase` and `meaning`, or hide while there is
    /// nothing to say; while `restarting` the sound service, its button
    /// says so and waits.
    pub(super) fn show(
        &self,
        situation: &Situation,
        words: Option<(&str, &str)>,
        restarting: bool,
    ) {
        self.root.set_visible(words.is_some());
        let Some((phrase, meaning)) = words else {
            return;
        };
        let warning = situation.tone() == "tone-warning";
        set_class(&self.root, "tone-warning", warning);
        set_class(&self.root, "tone-error", !warning);
        self.icon.set_icon_name(Some(if warning {
            "dialog-warning-symbolic"
        } else {
            "dialog-error-symbolic"
        }));
        self.phrase.set_text(phrase);
        self.meaning.set_text(meaning);
        self.meaning.set_visible(!meaning.is_empty());
        self.ask
            .set_visible(*situation == Situation::StillRestarting);
        let repair = situation.repair();
        self.repair.set_visible(repair.is_some());
        if let Some((repair, label)) = repair {
            let waiting = restarting && repair == Repair::Restart;
            let label = if waiting {
                tr("Restarting the sound service…")
            } else {
                label
            };
            if let Some(content) = self.repair.child().and_downcast::<adw::ButtonContent>() {
                content.set_label(&label);
            }
            self.repair.set_sensitive(!waiting);
        }
        self.root.update_property(&[
            gtk::accessible::Property::Label(phrase),
            gtk::accessible::Property::Description(meaning),
        ]);
    }
}
