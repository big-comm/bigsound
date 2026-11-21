//! The Placas de som page: each sound card with the profile that decides
//! which outputs and inputs it offers, a Bluetooth card's codec, and the two
//! WirePlumber settings that apply to every device.
use crate::audio::Audio;
use crate::choices::{dropdown, name_dropdown, replace_strings, Choice};
use crate::naming::{card_naming, icon, over_a_screen, profile_naming};
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, NodeKind};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const MONO: &str = "node.features.audio.mono";
const BLUETOOTH_MICROPHONE: &str = "bluetooth.autoswitch-to-headset-profile";

/// One card: its row with the profile, and a line under it for a Bluetooth
/// card's codec or the way to a screen's formats in Saídas de som.
struct Card {
    id: Cell<GlobalId>,
    /// One row per card, named after it, so a screen reader reads the card
    /// and the line under it as one item.
    row: gtk::ListBoxRow,
    title: gtk::Label,
    subtitle: gtk::Label,
    tile: gtk::Image,
    profile: gtk::DropDown,
    profiles: gtk::StringList,
    /// Each listed profile's index, whether it is available and its
    /// technical name.
    profile_indices: RefCell<Vec<i32>>,
    profile_choices: Rc<RefCell<Vec<Choice>>>,
    /// The codec, or the way to a screen's formats in Saídas de som.
    line: gtk::Box,
    codec_line: gtk::Box,
    codec: gtk::DropDown,
    codecs: gtk::StringList,
    codec_ids: RefCell<Vec<u32>>,
    link: gtk::Button,
    updating: Cell<bool>,
}

impl Card {
    fn new(page: &Rc<Cards>) -> Rc<Self> {
        let profiles = gtk::StringList::new(&[]);
        let profile_choices: Rc<RefCell<Vec<Choice>>> = Rc::default();
        let codecs = gtk::StringList::new(&[]);
        let card = Rc::new(Card {
            id: Cell::new(0),
            row: gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .build(),
            title: gtk::Label::builder().xalign(0.0).wrap(true).build(),
            subtitle: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption", "dim-label"])
                .build(),
            tile: gtk::Image::builder()
                .pixel_size(22)
                .valign(gtk::Align::Center)
                .css_classes(["icon-tile"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
            profile: dropdown(&profiles, &profile_choices),
            profiles,
            profile_indices: RefCell::default(),
            profile_choices,
            line: gtk::Box::builder().css_classes(["card-extra"]).build(),
            codec_line: gtk::Box::builder().spacing(12).build(),
            codec: dropdown(&codecs, &Rc::default()),
            codecs,
            codec_ids: RefCell::default(),
            link: gtk::Button::builder()
                .label(tr("Receiver formats and speaker test, in Sound outputs"))
                .halign(gtk::Align::Start)
                .css_classes(["link"])
                .build(),
            updating: Cell::new(false),
        });
        // The link's words wrap, so the page fits the window's minimum width.
        if let Some(words) = card.link.child().and_downcast::<gtk::Label>() {
            words.set_wrap(true);
            words.set_xalign(0.0);
        }
        card.assemble();
        card.connect(page);
        card
    }

    /// Put the parts in the row: the head with the profile, then the codec
    /// or the link under it.
    fn assemble(&self) {
        let titles = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        titles.append(&self.title);
        titles.append(&self.subtitle);
        let head = gtk::Box::builder().spacing(12).build();
        head.append(&self.tile);
        head.append(&titles);
        head.append(&self.profile);
        self.codec_line.append(
            &gtk::Label::builder()
                .label(tr("Codec"))
                .css_classes(["caption-heading"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        self.codec_line.append(&self.codec);
        self.line.append(&self.codec_line);
        self.line.append(&self.link);
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["card-row"])
            .build();
        body.append(&head);
        body.append(&self.line);
        self.row.set_child(Some(&body));
    }

    fn connect(self: &Rc<Self>, page: &Rc<Cards>) {
        let (weak, audio) = (Rc::downgrade(self), page.audio.clone());
        self.profile.connect_selected_notify(move |dropdown| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            if card.updating.get() {
                return;
            }
            let index = card
                .profile_indices
                .borrow()
                .get(dropdown.selected() as usize)
                .copied();
            if let (Some(profile), Some(audio)) = (index, audio.upgrade()) {
                audio.send(AudioCommand::ChooseProfile {
                    card: card.id.get(),
                    profile,
                });
            }
        });
        let (weak, audio) = (Rc::downgrade(self), page.audio.clone());
        self.codec.connect_selected_notify(move |dropdown| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            if card.updating.get() {
                return;
            }
            let id = card
                .codec_ids
                .borrow()
                .get(dropdown.selected() as usize)
                .copied();
            if let (Some(codec), Some(audio)) = (id, audio.upgrade()) {
                audio.send(AudioCommand::SetBluetoothCodec {
                    card: card.id.get(),
                    codec,
                });
            }
        });
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        self.link.connect_clicked(move |_| {
            if let (Some(card), Some(page)) = (weak.upgrade(), page_weak.upgrade()) {
                (page.open_output)(card.id.get());
            }
        });
    }

    fn show(&self, graph: &Graph, card: &bigsound_audio::Device) {
        self.updating.set(true);
        self.id.set(card.id);
        let naming = card_naming(graph, card);
        self.title.set_text(&naming.name);
        self.subtitle.set_text(&naming.detail);
        self.subtitle.set_visible(!naming.detail.is_empty());
        self.row
            .update_property(&[gtk::accessible::Property::Label(&naming.name)]);
        self.tile.set_from_gicon(&icon(naming.icons));
        self.show_profiles(graph, card, &naming.name);
        let codecs = self.show_codecs(graph, card, &naming.name);
        // The way to a screen's formats and speaker test, while it has an output.
        let screen = over_a_screen(graph, card.id)
            && graph
                .nodes()
                .any(|node| node.device_id == Some(card.id) && node.kind == NodeKind::Sink);
        self.link.set_visible(screen);
        self.line.set_visible(codecs || screen);
        self.updating.set(false);
    }

    /// The profiles of `card`, named `name`, the active one chosen.
    fn show_profiles(&self, graph: &Graph, card: &bigsound_audio::Device, name: &str) {
        let mut profiles: Vec<_> = graph.profiles_of(card.id).collect();
        profiles.sort_by_key(|profile| profile.index);
        let mut texts = Vec::new();
        let mut choices = Vec::new();
        for profile in &profiles {
            let (usage, technical) = profile_naming(card, profile);
            let available = profile.available.worth_offering();
            texts.push(if available {
                usage
            } else {
                tr("{profile} (unavailable)").replace("{profile}", &usage)
            });
            choices.push(Choice {
                available,
                detail: technical,
            });
        }
        let indices: Vec<i32> = profiles.iter().map(|profile| profile.index).collect();
        // The details first: replacing the strings rebinds an open list.
        self.profile_choices.replace(choices);
        replace_strings(&self.profiles, &texts);
        self.profile_indices.replace(indices.clone());
        if let Some(position) = graph
            .active_profile(card.id)
            .and_then(|active| indices.iter().position(|index| *index == active))
        {
            self.profile.set_selected(position as u32);
        }
        self.profile.set_visible(!profiles.is_empty());
        name_dropdown(
            &self.profile,
            &tr("Profile of {card}").replace("{card}", name),
        );
    }

    /// The Bluetooth codecs of `card`, named `name`, the one in use chosen;
    /// whether there is a choice to show.
    fn show_codecs(&self, graph: &Graph, card: &bigsound_audio::Device, name: &str) -> bool {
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
}

pub struct Cards {
    pub page: adw::PreferencesPage,
    list: gtk::ListBox,
    placeholder: gtk::Label,
    cards: RefCell<Vec<Rc<Card>>>,
    everything: adw::PreferencesGroup,
    mono: adw::SwitchRow,
    bluetooth_microphone: adw::SwitchRow,
    audio: Weak<Audio>,
    updating: Cell<bool>,
    /// Open the further settings of a card's output in Saídas de som.
    open_output: Box<dyn Fn(GlobalId)>,
}

impl Cards {
    pub fn new(audio: &Rc<Audio>, open_output: impl Fn(GlobalId) + 'static) -> Rc<Self> {
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder().title(tr("Cards")).build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list", "cards"])
            .build();
        list.update_property(&[gtk::accessible::Property::Description(&tr(
            "The profile decides which outputs and inputs each card offers",
        ))]);
        let placeholder = gtk::Label::builder()
            .wrap(true)
            .css_classes(["dim-label", "placeholder"])
            .build();
        list.set_placeholder(Some(&placeholder));
        group.add(&list);
        page.add(&group);

        let cards = Rc::new(Cards {
            page,
            list,
            placeholder,
            cards: RefCell::default(),
            everything: adw::PreferencesGroup::builder()
                .title(tr("All devices"))
                .build(),
            mono: adw::SwitchRow::builder()
                .title(tr("All outputs in mono"))
                .subtitle(tr(
                    "Both sides play the same sound; useful for whoever hears with one ear only",
                ))
                .build(),
            bluetooth_microphone: adw::SwitchRow::builder()
                .title(tr("Turn on the Bluetooth microphone by itself"))
                .subtitle(tr("Sound quality drops while it records"))
                .tooltip_text(tr(
                    "When a program records, the headphones switch to the call profile",
                ))
                .build(),
            audio: Rc::downgrade(audio),
            updating: Cell::new(false),
            open_output: Box::new(open_output),
        });
        cards.everything.add(&cards.mono);
        cards.everything.add(&cards.bluetooth_microphone);
        cards.page.add(&cards.everything);
        cards.connect_settings();
        cards.show(audio.graph().as_ref());
        cards
    }

    /// The switches of All devices write their WirePlumber settings.
    fn connect_settings(self: &Rc<Self>) {
        for (row, key) in [
            (&self.mono, MONO),
            (&self.bluetooth_microphone, BLUETOOTH_MICROPHONE),
        ] {
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |row| {
                let Some(cards) = weak.upgrade() else {
                    return;
                };
                if let (false, Some(audio)) = (cards.updating.get(), cards.audio.upgrade()) {
                    audio.send(AudioCommand::SetSetting {
                        key: key.to_owned(),
                        value: row.is_active(),
                    });
                }
            });
        }
    }

    pub fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        let Some(graph) = graph else {
            self.placeholder.set_text(&tr(
                "The sound server is not answering. BigSound tries again on its own.",
            ));
            for card in self.cards.borrow_mut().drain(..) {
                self.list.remove(&card.row);
            }
            self.everything.set_visible(false);
            return;
        };
        self.placeholder.set_text(&tr("No sound card"));
        let mut found: Vec<&bigsound_audio::Device> = graph.cards().collect();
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
            for card in &old {
                self.list.remove(&card.row);
            }
            for id in &ids {
                let card = match old.iter().position(|card| card.id.get() == *id) {
                    Some(index) => old.remove(index),
                    None => Card::new(self),
                };
                self.list.append(&card.row);
                self.cards.borrow_mut().push(card);
            }
        }
        for (card, device) in self.cards.borrow().iter().zip(&found) {
            card.show(graph, device);
        }

        self.updating.set(true);
        for (row, key) in [
            (&self.mono, MONO),
            (&self.bluetooth_microphone, BLUETOOTH_MICROPHONE),
        ] {
            let setting = graph.setting(key);
            row.set_visible(setting.is_some());
            if let Some(on) = setting {
                if row.is_active() != on {
                    row.set_active(on);
                }
            }
        }
        self.everything
            .set_visible(self.mono.get_visible() || self.bluetooth_microphone.get_visible());
        self.updating.set(false);
    }

    /// "4 placas", for the sidebar.
    pub fn summary(graph: &Graph) -> String {
        let count = graph.cards().count();
        gettextrs::ngettext("{count} card", "{count} cards", count as u32)
            .replace("{count}", &count.to_string())
    }
}
