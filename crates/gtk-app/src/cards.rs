//! The Dispositivos page: a card for every sound card, in two columns
//! where the window is wide enough, each with the mode that decides which
//! outputs and inputs it offers; a last card that opens the desktop's
//! Bluetooth settings; "Nenhum aparelho de som" while there is no card;
//! and under them the WirePlumber setting that plays every output in mono.
mod card;

use crate::audio::Audio;
use crate::desktop_app;
use crate::home::{empty_card, scrolled_column, text};
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph};
use card::{Card, has_microphone};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const MONO: &str = "node.features.audio.mono";
const BLUETOOTH_MICROPHONE: &str = "bluetooth.autoswitch-to-headset-profile";
/// The desktop entries that open a desktop's Bluetooth settings: Plasma's
/// module, Blueman and GNOME's panel, which starts only in GNOME.
const BLUETOOTH_SETTINGS: [&str; 3] = [
    "kcm_bluetooth.desktop",
    "blueman-manager.desktop",
    "gnome-bluetooth-panel.desktop",
];

/// The installed desktop entry that opens the Bluetooth settings, if any.
fn bluetooth_settings() -> Option<&'static str> {
    BLUETOOTH_SETTINGS
        .into_iter()
        .find(|entry| desktop_app::installed(entry))
}

/// Open the desktop's Bluetooth settings, `entry`, when `button` is
/// clicked.
fn open_bluetooth(button: &gtk::Button, entry: &'static str) {
    button.connect_clicked(move |button| {
        desktop_app::launch(button, entry, &tr("Could not open the Bluetooth settings"));
    });
}

/// "Conectar um fone Bluetooth…", the last card of the grid.
fn connect_card(entry: &'static str) -> gtk::Button {
    let title = text(&["heading"]);
    title.set_text(&tr("Connect Bluetooth headphones…"));
    title.set_justify(gtk::Justification::Center);
    title.set_xalign(0.5);
    let about = text(&["caption", "dim-label"]);
    about.set_text(&tr("Opens the system's Bluetooth"));
    about.set_justify(gtk::Justification::Center);
    about.set_xalign(0.5);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    content.append(
        &gtk::Image::builder()
            .icon_name("bluetooth-symbolic")
            .halign(gtk::Align::Center)
            .css_classes(["icon-tile", "small"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    content.append(&title);
    content.append(&about);
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Start)
        .css_classes(["flat", "connect-card"])
        .build();
    button.update_property(&[
        gtk::accessible::Property::Label(&title.text()),
        gtk::accessible::Property::Description(&about.text()),
    ]);
    open_bluetooth(&button, entry);
    button
}

/// The button of the empty card that opens the Bluetooth settings.
fn connect_button(entry: &'static str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("bluetooth-symbolic")
                .label(tr("Connect Bluetooth headphones…"))
                .build(),
        )
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    open_bluetooth(&button, entry);
    button
}

/// "Todas as saídas em mono", in a list of its own under the cards.
fn mono_row() -> (gtk::ListBox, adw::SwitchRow) {
    let mono = adw::SwitchRow::builder()
        .title(tr("All outputs in mono"))
        .subtitle(tr(
            "Both sides play the same sound; useful for whoever hears with one ear only",
        ))
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&mono);
    (list, mono)
}

pub struct Cards {
    pub page: gtk::ScrolledWindow,
    grid: gtk::Grid,
    cards: RefCell<Vec<Rc<Card>>>,
    /// "Conectar um fone Bluetooth…"; none without a program that opens the
    /// desktop's Bluetooth settings.
    connect: Option<gtk::Button>,
    /// How many columns the grid has: two, or one in a narrow window.
    columns: Cell<i32>,
    /// The card shown while there is no sound card, and its Bluetooth
    /// button.
    empty: gtk::Box,
    empty_title: gtk::Label,
    empty_about: gtk::Label,
    empty_connect: Option<gtk::Button>,
    mono_list: gtk::ListBox,
    mono: adw::SwitchRow,
    audio: Weak<Audio>,
    updating: Cell<bool>,
    /// Open the further settings of a card's output in Saídas de som.
    open_output: Box<dyn Fn(GlobalId)>,
}

impl Cards {
    pub fn new(audio: &Rc<Audio>, open_output: impl Fn(GlobalId) + 'static) -> Rc<Self> {
        // Every card as tall as the tallest, so the grid reads as one set.
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        let settings = bluetooth_settings();
        let (empty, empty_title, empty_about) = empty_card("audio-card-symbolic");
        let empty_connect = settings.map(connect_button);
        if let Some(button) = &empty_connect {
            empty.append(button);
        }
        let (mono_list, mono) = mono_row();
        let page = scrolled_column(
            crate::home::PAGE_TOP,
            &[
                grid.upcast_ref(),
                empty.upcast_ref(),
                mono_list.upcast_ref(),
            ],
        );
        let cards = Rc::new(Cards {
            page,
            grid,
            cards: RefCell::default(),
            connect: settings.map(connect_card),
            columns: Cell::new(2),
            empty,
            empty_title,
            empty_about,
            empty_connect,
            mono_list,
            mono,
            audio: Rc::downgrade(audio),
            updating: Cell::new(false),
            open_output: Box::new(open_output),
        });
        let weak = Rc::downgrade(&cards);
        cards.mono.connect_active_notify(move |row| {
            if let Some(cards) = weak.upgrade()
                && !cards.updating.get()
            {
                cards.write_setting(MONO, row.is_active());
            }
        });
        cards.show(audio.graph().as_ref());
        cards
    }

    /// Write WirePlumber's setting `key`.
    fn write_setting(&self, key: &str, value: bool) {
        if let Some(audio) = self.audio.upgrade() {
            audio.send(AudioCommand::SetSetting {
                key: key.to_owned(),
                value,
            });
        }
    }

    /// The cards side by side in two columns, or one under the other when
    /// `narrow`.
    pub fn set_narrow(&self, narrow: bool) {
        let columns = if narrow { 1 } else { 2 };
        if self.columns.replace(columns) != columns {
            self.place();
        }
    }

    /// Put the cards in the grid, "Conectar um fone Bluetooth…" last, each
    /// in a cell as tall as its row: Tab orders the grid's children by
    /// their middles, which cards of different heights would take out of
    /// the reading order.
    fn place(&self) {
        while let Some(cell) = self.grid.first_child() {
            if let Some(cell) = cell.downcast_ref::<adw::Bin>() {
                cell.set_child(gtk::Widget::NONE);
            }
            self.grid.remove(&cell);
        }
        let cards = self.cards.borrow();
        let placed = cards
            .iter()
            .map(|card| card.root.upcast_ref::<gtk::Widget>())
            .chain(self.connect.iter().map(|button| button.upcast_ref()));
        let columns = self.columns.get();
        let (mut column, mut row) = (0, 0);
        for widget in placed {
            let cell = adw::Bin::builder().child(widget).build();
            self.grid.attach(&cell, column, row, 1, 1);
            column += 1;
            if column == columns {
                (column, row) = (0, row + 1);
            }
        }
    }

    /// Show the empty card in place of the grid: without a `graph` the
    /// sound service stopped, with one there is no sound card.
    fn show_empty(&self, heard: bool) {
        let (title, about) = if heard {
            (
                tr("No sound device"),
                tr(
                    "The computer found no sound card, speaker or headphones. Connect speakers, headphones or Bluetooth headphones.",
                ),
            )
        } else {
            (
                tr("The sound service stopped"),
                tr("The sound service is not answering. BigSound tries again on its own."),
            )
        };
        if self.empty_title.text() != title {
            self.empty_title.set_text(&title);
            self.empty_about.set_text(&about);
        }
        if let Some(button) = &self.empty_connect {
            button.set_visible(heard);
        }
    }

    pub fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        let mut found: Vec<&bigsound_audio::Device> = graph
            .map(|graph| graph.cards().collect())
            .unwrap_or_default();
        found.sort_by_key(|card| card.id);
        let ids: Vec<GlobalId> = found.iter().map(|card| card.id).collect();
        let shown: Vec<GlobalId> = self
            .cards
            .borrow()
            .iter()
            .map(|card| card.id.get())
            .collect();
        if shown != ids {
            let mut old: Vec<Rc<Card>> = self.cards.borrow_mut().drain(..).collect();
            for id in &ids {
                let card = match old.iter().position(|card| card.id.get() == *id) {
                    Some(index) => old.remove(index),
                    None => Card::new(self),
                };
                self.cards.borrow_mut().push(card);
            }
            self.place();
        }
        self.grid.set_visible(!found.is_empty());
        self.empty.set_visible(found.is_empty());
        self.show_empty(graph.is_some());
        let Some(graph) = graph else {
            self.mono_list.set_visible(false);
            return;
        };
        let headsets = found
            .iter()
            .filter(|card| has_microphone(graph, card))
            .count();
        for (card, device) in self.cards.borrow().iter().zip(&found) {
            card.show(graph, device, headsets);
        }
        self.updating.set(true);
        let mono = graph.setting(MONO);
        self.mono_list.set_visible(mono.is_some());
        if let Some(on) = mono.filter(|on| self.mono.is_active() != *on) {
            self.mono.set_active(on);
        }
        self.updating.set(false);
    }

    /// Put the focus on "Todas as saídas em mono".
    pub fn focus_mono(&self) {
        self.mono.grab_focus();
    }

    /// "3 conectados", for the sidebar.
    pub fn summary(graph: &Graph) -> String {
        let count = graph.cards().count();
        if count == 0 {
            return tr("None connected");
        }
        gettextrs::ngettext(
            "{count} connected",
            "{count} connected",
            u32::try_from(count).unwrap_or(u32::MAX),
        )
        .replace("{count}", &count.to_string())
    }
}
