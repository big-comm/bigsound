//! Listen's "Improve the sound": the switch that turns processing on and off,
//! what it does now under its title, the command that brings it back when
//! WirePlumber did not load it, and "Type of sound", which opens the targets.
use crate::home::text;
use crate::tr;
use gtk::prelude::*;

pub(super) struct EnhanceCard {
    pub(super) root: gtk::Box,
    pub(super) switch: gtk::Switch,
    /// What processing does now, under the title.
    pub(super) note: gtk::Label,
    /// What keeps processing from running, as text to copy: the command
    /// that restarts WirePlumber.
    pub(super) detail: gtk::Label,
    /// "Type of sound", which opens the targets, and what it plays.
    pub(super) kind: gtk::Button,
    pub(super) kind_note: gtk::Label,
}

/// The line of "Type of sound": its title over what it plays, and the arrow.
fn kind_line() -> (gtk::Button, gtk::Label) {
    let title = text(&[]);
    title.set_text(&tr("Type of sound"));
    let note = text(&["dim-label", "caption"]);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    words.append(&title);
    words.append(&note);
    let line = gtk::Box::builder().spacing(12).build();
    line.append(&words);
    line.append(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let kind = gtk::Button::builder()
        .child(&line)
        .action_name("navigation.push")
        .action_target(&"kind".to_variant())
        .tooltip_text(tr("Choose the type: speakers, headphones, TV…"))
        .css_classes(["flat", "listen-line"])
        .build();
    kind.update_property(&[gtk::accessible::Property::Label(&tr("Type of sound"))]);
    (kind, note)
}

impl EnhanceCard {
    pub(super) fn new() -> Self {
        let title = text(&["heading"]);
        title.set_text(&tr("Improve the sound"));
        let note = text(&["dim-label", "caption"]);
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        words.append(&title);
        words.append(&note);
        let switch = gtk::Switch::builder().valign(gtk::Align::Start).build();
        switch.update_property(&[gtk::accessible::Property::Label(&tr("Improve the sound"))]);
        let head = gtk::Box::builder().spacing(12).build();
        head.append(&words);
        head.append(&switch);
        let detail = text(&["monospace"]);
        detail.set_selectable(true);
        detail.set_visible(false);
        let (kind, kind_note) = kind_line();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .css_classes(["card", "listen-block"])
            .build();
        root.append(&head);
        root.append(&detail);
        root.append(&kind);
        EnhanceCard {
            root,
            switch,
            note,
            detail,
            kind,
            kind_note,
        }
    }

    /// Say `note` under the title and to a screen reader on the switch.
    pub(super) fn say(&self, note: &str) {
        if self.note.text() != note {
            self.note.set_text(note);
            self.switch
                .update_property(&[gtk::accessible::Property::Description(note)]);
        }
    }
}
