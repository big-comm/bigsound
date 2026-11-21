//! A card of Dispositivos: a sound card's icon, name and model, its mode
//! (the profile that decides which outputs and inputs it offers) with what
//! the mode costs, the warning of a mode that cannot be used now, the way
//! to a screen's formats in Saídas de som, and under a separator a
//! Bluetooth card's codec and the switch of its microphone.
use super::{Cards, BLUETOOTH_MICROPHONE};
use crate::choices::{dropdown, name_dropdown, replace_strings, Choice};
use crate::home::{advice, feature_line, text};
use crate::naming::{
    card_naming, over_a_screen, plays_and_records, profile_naming, show_icon, Naming,
};
use crate::tr;
use bigsound_audio::{AudioCommand, Device, GlobalId, Graph, NodeKind, Profile};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(super) struct Card {
    pub(super) id: Cell<GlobalId>,
    pub(super) root: gtk::Box,
    tile: gtk::Image,
    title: gtk::Label,
    model: gtk::Label,
    profile: gtk::DropDown,
    profiles: gtk::StringList,
    /// The index of each listed profile.
    profile_indices: RefCell<Vec<i32>>,
    /// Whether each listed profile is available, and its technical name.
    profile_choices: Rc<RefCell<Vec<Choice>>>,
    /// What the mode in use costs.
    consequence: gtk::Label,
    /// The mode in use cannot be used now, and what to check.
    warning: gtk::Box,
    warned: gtk::Label,
    /// The way to a screen's formats and speaker test in Saídas de som.
    link: gtk::Button,
    /// What only a Bluetooth card shows.
    bluetooth: gtk::Box,
    codec_line: gtk::Box,
    codec: gtk::DropDown,
    codecs: gtk::StringList,
    codec_ids: RefCell<Vec<u32>>,
    microphone_line: gtk::Box,
    microphone: gtk::Switch,
    microphone_note: gtk::Label,
    updating: Cell<bool>,
}

/// The tile, and the name over the model.
fn head() -> (gtk::Box, gtk::Image, gtk::Label, gtk::Label) {
    let tile = gtk::Image::builder()
        .pixel_size(22)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile", "accent-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let title = text(&["home-device"]);
    let model = text(&["home-model", "dim-label"]);
    let names = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    names.append(&title);
    names.append(&model);
    let head = gtk::Box::builder().spacing(12).build();
    head.append(&tile);
    head.append(&names);
    (head, tile, title, model)
}

/// "Modo · Perfil da placa" over the mode's dropdown and what the mode
/// costs.
fn mode_column(profile: &gtk::DropDown, consequence: &gtk::Label) -> gtk::Box {
    let caption = text(&["caption", "dim-label"]);
    caption.set_text(&tr("Mode · Card profile"));
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    column.append(&caption);
    column.append(profile);
    column.append(consequence);
    column
}

/// `parts` one under the other, with the gap between the parts of a card;
/// a screen reader reads the column as `role`.
fn column(role: gtk::AccessibleRole, parts: &[&gtk::Widget]) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .accessible_role(role)
        .build();
    for part in parts {
        column.append(*part);
    }
    column
}

/// The way to a screen's formats and speaker test in Saídas de som, its
/// words on as many lines as the card needs.
fn formats_link() -> gtk::Button {
    let link = gtk::Button::builder()
        .label(tr("Receiver formats and speaker test, in Sound outputs"))
        .halign(gtk::Align::Start)
        .css_classes(["link", "card-link"])
        .build();
    if let Some(words) = link.child().and_downcast::<gtk::Label>() {
        words.set_wrap(true);
        words.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        words.set_xalign(0.0);
    }
    link
}

/// "Codec do Bluetooth" with its choice, `codec`, at the end of the line.
fn codec_line(codec: &gtk::DropDown) -> gtk::Box {
    codec.add_css_class("flat");
    let name = text(&[]);
    name.set_text(&tr("Bluetooth codec"));
    name.set_hexpand(true);
    let line = gtk::Box::builder().spacing(10).build();
    line.append(&name);
    line.append(codec);
    line
}

/// What to check when the mode in use of `card` cannot be used now.
fn unavailable_advice(graph: &Graph, card: &Device) -> String {
    if over_a_screen(graph, card.id) {
        tr("This mode is not available now. Turn on the TV or the receiver and check the HDMI cable.")
    } else if card.bus.as_deref() == Some("bluetooth") {
        tr("This mode is not available now. Connect the headphones again, or choose another mode.")
    } else {
        tr("This mode is not available now. Check that the cable is plugged in, or choose another mode.")
    }
}

impl Card {
    // shape: declares a view
    pub(super) fn new(page: &Rc<Cards>) -> Rc<Self> {
        let (head, tile, title, model) = head();
        let profiles = gtk::StringList::new(&[]);
        let profile_choices: Rc<RefCell<Vec<Choice>>> = Rc::default();
        let profile = dropdown(&profiles, &profile_choices);
        profile.set_tooltip_text(Some(&tr(
            "The mode decides which outputs and inputs the card offers",
        )));
        let consequence = text(&["caption", "dim-label"]);
        let (warning, warned) = advice();
        warning.add_css_class("caution");
        let link = formats_link();
        let codecs = gtk::StringList::new(&[]);
        let codec = dropdown(&codecs, &Rc::default());
        let codec_line = codec_line(&codec);
        let (microphone_line, microphone, microphone_note) =
            feature_line(&tr("Turn on the headset's microphone by itself"), "");
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        let bluetooth = column(
            gtk::AccessibleRole::Generic,
            &[
                separator.upcast_ref(),
                codec_line.upcast_ref(),
                microphone_line.upcast_ref(),
            ],
        );
        let root = column(
            gtk::AccessibleRole::Group,
            &[
                head.upcast_ref(),
                mode_column(&profile, &consequence).upcast_ref(),
                warning.upcast_ref(),
                link.upcast_ref(),
                bluetooth.upcast_ref(),
            ],
        );
        root.set_valign(gtk::Align::Start);
        root.add_css_class("card");
        root.add_css_class("home-card");
        let card = Rc::new(Card {
            id: Cell::new(0),
            root,
            tile,
            title,
            model,
            profile,
            profiles,
            profile_indices: RefCell::default(),
            profile_choices,
            consequence,
            warning,
            warned,
            link,
            bluetooth,
            codec_line,
            codec,
            codecs,
            codec_ids: RefCell::default(),
            microphone_line,
            microphone,
            microphone_note,
            updating: Cell::new(false),
        });
        card.connect(page);
        card
    }

    /// Call `chosen` with the card and the position the person picks in
    /// `dropdown`, and not when the card itself shows a value there.
    fn on_choice(
        self: &Rc<Self>,
        dropdown: &gtk::DropDown,
        chosen: impl Fn(&Card, usize) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        dropdown.connect_selected_notify(move |dropdown| {
            if let Some(card) = weak.upgrade().filter(|card| !card.updating.get()) {
                chosen(&card, dropdown.selected() as usize);
            }
        });
    }

    fn connect(self: &Rc<Self>, page: &Rc<Cards>) {
        let audio = page.audio.clone();
        self.on_choice(&self.profile, move |card, position| {
            let index = card.profile_indices.borrow().get(position).copied();
            if let (Some(profile), Some(audio)) = (index, audio.upgrade()) {
                audio.send(AudioCommand::ChooseProfile {
                    card: card.id.get(),
                    profile,
                });
            }
        });
        let audio = page.audio.clone();
        self.on_choice(&self.codec, move |card, position| {
            let id = card.codec_ids.borrow().get(position).copied();
            if let (Some(codec), Some(audio)) = (id, audio.upgrade()) {
                audio.send(AudioCommand::SetBluetoothCodec {
                    card: card.id.get(),
                    codec,
                });
            }
        });
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        self.microphone.connect_active_notify(move |switch| {
            let (Some(card), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                return;
            };
            if !card.updating.get() {
                page.write_setting(BLUETOOTH_MICROPHONE, switch.is_active());
            }
        });
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        self.link.connect_clicked(move |_| {
            if let (Some(card), Some(page)) = (weak.upgrade(), page_weak.upgrade()) {
                (page.open_output)(card.id.get());
            }
        });
    }

    /// Show `card` as `graph` has it; `headsets` is how many cards show the
    /// switch of the Bluetooth microphone, which one setting moves on all.
    pub(super) fn show(&self, graph: &Graph, card: &Device, headsets: usize) {
        self.updating.set(true);
        self.id.set(card.id);
        let naming = card_naming(graph, card);
        self.show_names(&naming);
        self.show_profiles(graph, card, &naming.name);
        // The way to a screen's formats and speaker test, while it has an output.
        self.link.set_visible(
            over_a_screen(graph, card.id)
                && graph
                    .nodes()
                    .any(|node| node.device_id == Some(card.id) && node.kind == NodeKind::Sink),
        );
        let codecs = self.show_codecs(graph, card, &naming.name);
        let microphone = self.show_microphone(graph, card, headsets);
        self.bluetooth.set_visible(codecs || microphone);
        self.updating.set(false);
    }

    fn show_names(&self, naming: &Naming) {
        if self.title.text() != naming.name {
            self.title.set_text(&naming.name);
        }
        if self.model.text() != naming.detail {
            self.model.set_text(&naming.detail);
            self.model.set_visible(!naming.detail.is_empty());
        }
        self.root.update_property(&[
            gtk::accessible::Property::Label(&naming.name),
            gtk::accessible::Property::Description(&naming.detail),
        ]);
        show_icon(&self.tile, naming.icons);
    }

    /// The profiles of `card`, named `name`, the active one chosen, with
    /// what it costs and the warning when it cannot be used now.
    fn show_profiles(&self, graph: &Graph, card: &Device, name: &str) {
        let mut profiles: Vec<&Profile> = graph.profiles_of(card.id).collect();
        profiles.sort_by_key(|profile| profile.index);
        let mut texts = Vec::new();
        let mut choices = Vec::new();
        for profile in &profiles {
            let naming = profile_naming(card, profile);
            let available = profile.available.worth_offering();
            texts.push(if available {
                naming.usage
            } else {
                tr("{profile} (unavailable)").replace("{profile}", &naming.usage)
            });
            choices.push(Choice {
                available,
                detail: naming.technical,
            });
        }
        let indices: Vec<i32> = profiles.iter().map(|profile| profile.index).collect();
        let active = graph
            .active_profile(card.id)
            .and_then(|active| profiles.iter().find(|profile| profile.index == active));
        let unavailable = active.is_some_and(|active| !active.available.worth_offering());
        // The details first: replacing the strings rebinds an open list.
        self.profile_choices.replace(choices);
        replace_strings(&self.profiles, &texts);
        if let Some(position) =
            active.and_then(|active| indices.iter().position(|index| *index == active.index))
        {
            self.profile.set_selected(position as u32);
        }
        self.profile_indices.replace(indices);
        self.profile.set_visible(!profiles.is_empty());
        name_dropdown(&self.profile, &tr("Mode of {card}").replace("{card}", name));
        let consequence = active
            .map(|active| profile_naming(card, active).consequence)
            .unwrap_or_default();
        if self.consequence.text() != consequence {
            self.consequence.set_text(&consequence);
        }
        self.consequence.set_visible(!consequence.is_empty());
        if unavailable {
            let advice = unavailable_advice(graph, card);
            if self.warned.text() != advice {
                self.warned.set_text(&advice);
            }
        }
        self.warning.set_visible(unavailable);
    }

    /// The Bluetooth codecs of `card`, named `name`, the one in use chosen;
    /// whether there is a choice to show.
    fn show_codecs(&self, graph: &Graph, card: &Device, name: &str) -> bool {
        let codecs = graph.bluetooth_codecs(card.id);
        let names: Vec<String> = codecs
            .iter()
            .map(|codec| codec.description.clone())
            .collect();
        replace_strings(&self.codecs, &names);
        self.codec_ids
            .replace(codecs.iter().map(|codec| codec.id).collect());
        if let Some(position) = graph
            .bluetooth_codec(card.id)
            .and_then(|used| codecs.iter().position(|codec| codec.id == used))
        {
            self.codec.set_selected(position as u32);
        }
        name_dropdown(&self.codec, &tr("Codec of {card}").replace("{card}", name));
        let choice = codecs.len() > 1;
        self.codec_line.set_visible(choice);
        choice
    }

    /// The switch of the Bluetooth microphone, on a card that has one;
    /// whether it shows.
    fn show_microphone(&self, graph: &Graph, card: &Device, headsets: usize) -> bool {
        let setting = graph
            .setting(BLUETOOTH_MICROPHONE)
            .filter(|_| has_microphone(graph, card));
        self.microphone_line.set_visible(setting.is_some());
        let Some(on) = setting else {
            return false;
        };
        if self.microphone.is_active() != on {
            big_gtk_kit::switch::set_active(&self.microphone, on);
        }
        let note = if headsets > 1 {
            tr("When a program asks for it, on every Bluetooth headset. Music loses quality while it records")
        } else {
            tr("When a program asks for it. Music loses quality while it records")
        };
        if self.microphone_note.text() != note {
            self.microphone_note.set_text(&note);
            self.microphone
                .update_property(&[gtk::accessible::Property::Description(&note)]);
        }
        true
    }
}

/// Whether `card` is a Bluetooth card with a mode that plays and records,
/// the one WirePlumber switches to when a program records.
pub(super) fn has_microphone(graph: &Graph, card: &Device) -> bool {
    card.bus.as_deref() == Some("bluetooth") && graph.profiles_of(card.id).any(plays_and_records)
}
