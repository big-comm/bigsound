//! The status card at the top of Qualidade do som: what processing
//! does now, the device in use, why there is no sound with its fix, what
//! keeps processing from running, the note while the settings are the
//! person's own, Som original, what Bluetooth does, and the switch.
use crate::hearing::Hearing;
use crate::silence;
use crate::tr;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

pub(super) struct StatusCard {
    /// The group of the page that holds the card.
    pub(super) group: adw::PreferencesGroup,
    pub(super) list: gtk::ListBox,
    /// The card's one row, which a screen reader reads with the state word
    /// and the device as its description.
    pub(super) row: gtk::ListBoxRow,
    pub(super) tile: gtk::Image,
    /// The state word, which works the switch when clicked.
    pub(super) word: gtk::Label,
    pub(super) device: gtk::Label,
    /// What keeps processing from running, as text to copy: PipeWire's
    /// error, or the command that restarts WirePlumber.
    pub(super) detail: gtk::Label,
    /// Why there is no sound, and the action that fixes it.
    pub(super) problem: adw::WrapBox,
    pub(super) problem_text: gtk::Label,
    pub(super) problem_fix: gtk::Button,
    /// "You changed these settings.", with Back to default and Save as preset.
    pub(super) adjusted: adw::WrapBox,
    pub(super) restore: gtk::Button,
    pub(super) save: gtk::Button,
    /// "No adjustments on this device, by your choice.", for Som original.
    pub(super) original: gtk::Box,
    /// What Bluetooth does to the sound: the volume limit and the delay.
    pub(super) held: gtk::Box,
    pub(super) power: gtk::Switch,
    /// "Testar o som" while the card says why there is no sound.
    pub(super) hearing: Rc<Hearing>,
}

/// A line of the card: an icon and a short text.
fn note(icon: &str, text: &str) -> gtk::Box {
    let line = gtk::Box::builder()
        .spacing(6)
        .css_classes(["status-note"])
        .build();
    line.append(
        &gtk::Image::builder()
            .icon_name(icon)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    line.append(
        &gtk::Label::builder()
            .label(text)
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    line
}

/// A button of `icon` and `label` for the line "You changed these settings.".
fn action(icon: &str, label: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name(icon)
                .label(label)
                .build(),
        )
        .build()
}

/// A line of a note and its buttons, hidden: a narrow window puts the
/// buttons under the note.
fn wrap_line() -> adw::WrapBox {
    adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(4)
        .visible(false)
        .build()
}

/// A note of `text` shown only in some states.
fn hidden_note(text: &str) -> gtk::Box {
    let line = note("dialog-information-symbolic", text);
    line.set_visible(false);
    line
}

/// The switch that turns processing on and off.
fn power_switch() -> gtk::Switch {
    let power = gtk::Switch::builder().valign(gtk::Align::Start).build();
    power.set_tooltip_text(Some(&tr(
        "Process the audio: applies the chosen optimization to all the sound of this device",
    )));
    power.update_property(&[gtk::accessible::Property::Label(&tr("Process the audio"))]);
    power
}

impl StatusCard {
    pub(super) fn new(hearing: Rc<Hearing>) -> Self {
        let card = StatusCard {
            group: adw::PreferencesGroup::new(),
            list: gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list", "status-card"])
                .build(),
            row: gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .build(),
            tile: gtk::Image::builder()
                .pixel_size(22)
                .valign(gtk::Align::Start)
                .css_classes(["icon-tile", "status-tile"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
            word: gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["status-word"])
                .build(),
            device: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label"])
                .build(),
            detail: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .visible(false)
                .build(),
            problem: wrap_line(),
            problem_text: gtk::Label::builder().xalign(0.0).wrap(true).build(),
            problem_fix: silence::fix_button(),
            adjusted: wrap_line(),
            restore: action("edit-undo-symbolic", &tr("Back to default")),
            save: action("document-save-symbolic", &tr("Save as preset…")),
            original: hidden_note(&tr("No adjustments on this device, by your choice.")),
            held: hidden_note(&tr("Bluetooth: the maximum volume is limited and the sound arrives a little late. To play or record live, use a cable.")),
            power: power_switch(),
            hearing,
        };
        card.assemble();
        card
    }

    /// The tile, the lines and the switch in one row.
    fn assemble(&self) {
        self.word.set_cursor_from_name(Some("pointer"));
        let adjusted_note = note("document-edit-symbolic", &tr("You changed these settings."));
        adjusted_note.set_valign(gtk::Align::Center);
        self.adjusted.append(&adjusted_note);
        let linked = gtk::Box::builder()
            .css_classes(["linked", "status-actions"])
            .valign(gtk::Align::Center)
            .build();
        linked.append(&self.restore);
        linked.append(&self.save);
        self.adjusted.append(&linked);
        let warning = gtk::Box::builder()
            .spacing(6)
            .valign(gtk::Align::Center)
            .css_classes(["status-note", "problem-note"])
            .build();
        warning.append(
            &gtk::Image::builder()
                .icon_name("dialog-warning-symbolic")
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        warning.append(&self.problem_text);
        self.problem.append(&warning);
        self.problem.append(&self.problem_fix);
        self.problem.append(&self.hearing.test);
        let lines = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        lines.append(&self.word);
        lines.append(&self.device);
        lines.append(&self.problem);
        lines.append(&self.hearing.answer);
        lines.append(&self.detail);
        lines.append(&self.original);
        lines.append(&self.adjusted);
        lines.append(&self.held);
        let body = gtk::Box::builder()
            .spacing(12)
            .css_classes(["status-body"])
            .build();
        body.append(&self.tile);
        body.append(&lines);
        body.append(&self.power);
        self.list
            .update_property(&[gtk::accessible::Property::Label(&tr("Sound quality"))]);
        self.row.set_child(Some(&body));
        self.row
            .update_property(&[gtk::accessible::Property::Label(&tr("Processing status"))]);
        self.list.append(&self.row);
        self.group.add(&self.list);
    }

    /// The row's description: the state word, the device and why there
    /// is no sound, as shown.
    pub(super) fn describe(&self) {
        let description = if self.problem.is_visible() {
            tr("{state}: {device}. {problem}").replace("{problem}", &self.problem_text.text())
        } else {
            tr("{state}: {device}")
        };
        let description = description
            .replace("{state}", &self.word.text())
            .replace("{device}", &self.device.text());
        self.row
            .update_property(&[gtk::accessible::Property::Description(&description)]);
    }
}
