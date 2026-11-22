//! The card of something that plays in Programas: its icon or cover, its
//! name and what it plays over its level, its volume with mute, and the
//! arrow that opens what its owner puts under them, the volume of each side
//! last. A program's card and "Notificações do computador" are built on it.
use super::sides::Sides;
use crate::meter::{Meter, Size, FLOOR_DB};
use crate::tr;
use crate::volume_line::VolumeLine;
use bigsound_audio::peak_dbfs;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// The side of a card's icon or cover, in logical pixels.
pub(super) const LEAD_SIZE: i32 = 40;
/// The room the volume takes beside the name, the same on every card.
const VOLUME_WIDTH: i32 = 260;
/// Between the lines of a card.
const GAP: i32 = 10;

/// A program's level meter, which rests saying "Em silêncio".
pub(super) fn level_meter() -> Meter {
    Meter::new(Size::Row, &tr("Silent"))
}

/// Show the reading `peak` on `meter`, or rest it while `volume` is muted
/// and without a sound to show, saying which.
pub(super) fn show_level(meter: &Meter, volume: &VolumeLine, peak: Option<f32>) {
    let heard = peak.filter(|peak| f64::from(peak_dbfs(*peak)) > FLOOR_DB);
    match heard {
        _ if volume.muted() => meter.rest(&tr("Muted")),
        Some(peak) => meter.take(peak),
        None => meter.rest(&tr("Silent")),
    }
}

/// A card of Programas, a group to a screen reader.
pub(super) fn card_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(GAP)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["card", "program-card"])
        .build()
}

pub(super) struct Card {
    pub(super) root: gtk::Box,
    /// The icon or cover, which its owner puts in.
    pub(super) lead: gtk::Box,
    row: gtk::Box,
    /// The name and, dimmed after a dot, what plays: one label, so what
    /// plays is cut before the name is.
    title: gtk::Label,
    pub(super) meter: Meter,
    /// What its owner shows between the name and the volume.
    pub(super) tools: gtk::Box,
    pub(super) volume: Rc<VolumeLine>,
    arrow: gtk::Button,
    revealer: gtk::Revealer,
    pub(super) sides: Rc<Sides>,
    /// Whose card it is, in the arrow's name.
    label: RefCell<String>,
}

/// The title over the meter, which take the room the row has left.
fn name_column(title: &gtk::Label, meter: &Meter) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    column.append(title);
    column.append(meter);
    column
}

/// What the arrow opens, closed: the volume of each side, `sides`.
fn open_part(sides: &Sides) -> gtk::Revealer {
    let open = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(GAP)
        .build();
    open.append(&sides.root);
    gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .child(&open)
        .build()
}

impl Card {
    /// A card with `volume` and the volumes of each side, `sides`.
    pub(super) fn new(volume: Rc<VolumeLine>, sides: Rc<Sides>) -> Rc<Self> {
        let lead = gtk::Box::builder()
            .width_request(LEAD_SIZE)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let meter = level_meter();
        let tools = gtk::Box::builder().visible(false).build();
        let arrow = gtk::Button::builder()
            .icon_name("pan-down-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let row = gtk::Box::builder().spacing(12).build();
        row.append(&lead);
        row.append(&name_column(&title, &meter));
        row.append(&tools);
        row.append(&volume.root);
        row.append(&arrow);
        let revealer = open_part(&sides);
        let root = card_box();
        // A closed card ends at its row: the open part brings its own gap.
        root.set_spacing(0);
        root.append(&row);
        root.append(&revealer);
        let card = Rc::new(Card {
            root,
            lead,
            row,
            title,
            meter,
            tools,
            volume,
            arrow,
            revealer,
            sides,
            label: RefCell::default(),
        });
        let weak = Rc::downgrade(&card);
        card.arrow.connect_clicked(move |_| {
            if let Some(card) = weak.upgrade() {
                card.set_open(!card.revealer.reveals_child());
            }
        });
        card.set_open(false);
        card.place_volume(false);
        card
    }

    /// Name the card: `name`, what it plays as `detail`, and `label` for
    /// the accessible names of its controls.
    pub(super) fn titles(&self, name: &str, detail: &str, label: &str) {
        let bold = format!("<b>{}</b>", glib::markup_escape_text(name));
        let (markup, whole) = if detail.is_empty() {
            (bold, name.to_owned())
        } else {
            (
                format!(
                    "{bold} <span alpha=\"55%\">· {}</span>",
                    glib::markup_escape_text(detail)
                ),
                format!("{name} · {detail}"),
            )
        };
        // A label given its own text again lays the line out again.
        if self.title.label() != markup {
            self.title.set_markup(&markup);
            self.title.set_tooltip_text(Some(&whole));
            self.root
                .update_property(&[gtk::accessible::Property::Description(detail)]);
        }
        if *self.label.borrow() == label {
            return;
        }
        label.clone_into(&mut self.label.borrow_mut());
        self.root
            .update_property(&[gtk::accessible::Property::Label(label)]);
        self.meter
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sound level of {device}").replace("{device}", label),
            )]);
        self.volume.name(label);
        self.set_open(self.revealer.reveals_child());
    }

    /// Put `line` under the card's row, after the lines put before it and
    /// over what the arrow opens.
    pub(super) fn add_line(&self, line: &impl IsA<gtk::Widget>) {
        self.root
            .insert_child_after(line, self.revealer.prev_sibling().as_ref());
    }

    /// Open or close the card, the arrow saying which it does next.
    pub(super) fn set_open(&self, open: bool) {
        self.revealer.set_reveal_child(open);
        self.arrow.set_icon_name(if open {
            "pan-up-symbolic"
        } else {
            "pan-down-symbolic"
        });
        let does = if open {
            tr("Collapse: {name}")
        } else {
            tr("Open: {name}")
        };
        let does = does.replace("{name}", &self.label.borrow());
        self.arrow.set_tooltip_text(Some(&does));
        self.arrow
            .update_property(&[gtk::accessible::Property::Label(&does)]);
        self.arrow
            .update_state(&[gtk::accessible::State::Expanded(Some(open))]);
    }

    /// Whether the card has something to open: without it the arrow goes,
    /// its room kept so the volumes of every card line up.
    pub(super) fn set_openable(&self, openable: bool) {
        if self.arrow.is_child_visible() == openable {
            return;
        }
        self.arrow.set_child_visible(openable);
        if !openable {
            self.set_open(false);
        }
    }

    /// In a `narrow` page the volume takes a line of its own under the
    /// name.
    pub(super) fn set_narrow(&self, narrow: bool) {
        let line = &self.volume.root;
        let below = line.parent().is_some_and(|parent| parent == self.root);
        if below == narrow {
            return;
        }
        if narrow {
            self.row.remove(line);
            self.root.insert_child_after(line, Some(&self.row));
        } else {
            self.root.remove(line);
            self.row.insert_child_after(line, Some(&self.tools));
        }
        self.place_volume(narrow);
    }

    /// The volume as wide as its line when it is `below` the name, else of
    /// one width beside it.
    fn place_volume(&self, below: bool) {
        let line = &self.volume.root;
        line.set_hexpand(below);
        line.set_width_request(if below { -1 } else { VOLUME_WIDTH });
        line.set_margin_top(if below { GAP } else { 0 });
    }
}
