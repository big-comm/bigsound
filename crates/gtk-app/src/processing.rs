//! What Listen changes of BigSound's processing: "Improve the sound" and the
//! type of sound it plays, Enveloping sound, the questions about the device in
//! use, the banner of what keeps processing from running, and "Adjust to
//! my taste" with the quick adjustments, the settings changed and the way
//! to the advanced settings, the equalizer and each output.
mod card;
mod kind_prompt;
mod target_tiles;

use card::EnhanceCard;
use kind_prompt::KindPrompt;
use target_tiles::{Targets, Tile, tile};

use crate::client::{Client, Command, send};
use crate::controls::{Controls, Spec, quick_row};
use crate::mixer;
use crate::presets::Presets;
use crate::report::Fix;
use crate::running::{Fault, Running};
use crate::targets;
use crate::{icon_tile, n, tr};
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The names and descriptions of the depth values 0 to 3.
fn depths() -> [(String, String); 4] {
    [
        (
            gettextrs::pgettext("depth", "Off"),
            tr("Sound as it was recorded"),
        ),
        (tr("Soft"), tr("Like two speakers in front of you")),
        (
            tr("Natural"),
            tr("Fuller sound from the front, each side in its place"),
        ),
        (
            tr("Intense"),
            tr("The sound seems to come from the front, more open"),
        ),
    ]
}

/// The icon of the device in use: the kind Automatic takes it for. Sound
/// original says nothing of the kind.
fn device_icon(state: &State) -> gio::ThemedIcon {
    match targets::of_profile(&state.auto_profile)
        .filter(|target| target.profile != targets::ORIGINAL)
    {
        Some(target) => target.icon(),
        None if state.device_bluetooth => {
            gio::ThemedIcon::from_names(&["bluetooth-symbolic", "bluetooth-active-symbolic"])
        }
        None => gio::ThemedIcon::new("audio-speakers-symbolic"),
    }
}

/// What "Improve the sound" says under its title while processing is
/// `running`.
fn enhance_note(running: Running) -> String {
    match running {
        Running::Off => gettextrs::pgettext("processing", "Off"),
        Running::Live | Running::Waiting => tr("More bass, clear voices and steady volume"),
        Running::NoDevice => tr(
            "The system output is not a sound card or Bluetooth device. Choose one in the system sound menu.",
        ),
        Running::Original => tr("No enhancements on this device, by your choice."),
        Running::NotLoaded | Running::Faulted | Running::Stopped => tr("Stopped"),
    }
}

/// What "Type of sound" plays: the type chosen, or what Automatic picks.
pub(crate) fn kind_note(state: &State) -> String {
    if state.chosen {
        return targets::title(&state.profile);
    }
    targets::of_profile(&state.auto_profile).map_or_else(
        || targets::title(&state.profile),
        targets::Target::automatic,
    )
}

pub struct Processing {
    pub banner: adw::Banner,
    /// What the banner's button does, for the problem it shows.
    banner_fix: Cell<Option<Fix>>,
    /// The banner's button, which waits while its fix runs.
    fix_action: gio::SimpleAction,
    /// Improve the sound and Enveloping sound, side by side.
    pub cards: gtk::Box,
    enhance: EnhanceCard,
    /// Enveloping sound's card.
    surround: gtk::Box,
    depth: adw::ToggleGroup,
    depth_hint: gtk::Label,
    /// "Looks like headphones?" and "Do you record or stream with this
    /// device?", which Listen shows under its first card.
    pub prompts: gtk::Box,
    questions: [KindPrompt; 2],
    /// Type of sound: the targets and the saved presets.
    pub kind_page: adw::PreferencesPage,
    /// Adjust to my taste.
    pub taste_page: adw::PreferencesPage,
    /// The row of Listen that opens Adjust to my taste.
    pub taste_row: gtk::ListBox,
    /// The notes that the settings wait for processing to be on, and that
    /// the device in use plays Original sound, on each subpage.
    off_notes: [adw::PreferencesGroup; 2],
    original_notes: [gtk::Box; 2],
    /// "You changed these settings.", with Back to default and Save as preset.
    adjusted: adw::PreferencesGroup,
    restore: gtk::Button,
    save: gtk::Button,
    targets: Targets,
    presets: RefCell<Vec<Tile>>,
    quick: adw::PreferencesGroup,
    /// The sliders of the page: "You changed these settings." waits for their handle
    /// to be let go.
    scales: Vec<gtk::Scale>,
    /// The rows into Advanced settings and the equalizer, unavailable while
    /// Original sound plays.
    advanced: [adw::ActionRow; 2],
    /// Whether the settings differ from the optimization's.
    modified: Cell<bool>,
    /// The person picked Choose and has not chosen a tile yet: the
    /// device still plays Automatic's pick.
    choosing: Cell<bool>,
    /// A preset just imported, whose tile takes the focus once it shows.
    revealing: RefCell<Option<String>>,
    /// The device in use as the graph names it, with its product; the
    /// state's description until a reading has it.
    device_line: RefCell<Option<String>>,
    state: Rc<RefCell<State>>,
    presets_dialogs: Rc<Presets>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

/// A note of `text` over settings that wait for something.
pub fn info_note(text: &str) -> gtk::Box {
    let note = gtk::Box::builder()
        .spacing(8)
        .css_classes(["off-note"])
        .build();
    note.append(
        &gtk::Image::builder()
            .icon_name("dialog-information-symbolic")
            .css_classes(["accent"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    note.append(
        &gtk::Label::builder()
            .label(text)
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    note
}

/// The note that the settings wait for processing to be on.
fn off_note() -> adw::PreferencesGroup {
    let note = info_note(&tr(
        "Turn on Improve the sound to choose the optimization and the other settings.",
    ));
    // A hidden group keeps no room between its neighbors.
    let group = adw::PreferencesGroup::builder().visible(false).build();
    group.add(&note);
    group
}

/// Why the settings of a device playing Original sound are unavailable: the
/// state refuses to change them.
pub fn original_note() -> gtk::Box {
    let note = info_note(&tr("This device plays the original sound."));
    note.set_visible(false);
    note
}

/// Enveloping sound: its card, the four values and the line that describes
/// the one chosen. Amount is in Advanced settings, with the angles.
fn surround_card() -> (gtk::Box, adw::ToggleGroup, gtk::Label) {
    let title = tr("Enveloping sound");
    let depth = adw::ToggleGroup::new();
    for (index, (name, about)) in depths().iter().enumerate() {
        depth.add(
            adw::Toggle::builder()
                .name(index.to_string())
                .label(name)
                .tooltip(about)
                .build(),
        );
    }
    depth
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&title)]);
    let hint = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", "dim-label"])
        .build();
    let heading = crate::home::text(&["heading"]);
    heading.set_text(&title);
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .css_classes(["card", "listen-block"])
        .build();
    card.append(&heading);
    card.append(&depth);
    card.append(&hint);
    // The toggles are read with the line that describes the value chosen.
    let described = depth.downgrade();
    hint.connect_label_notify(move |hint| {
        if let Some(depth) = described.upgrade() {
            depth
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(&hint.label())]);
        }
    });
    (card, depth, hint)
}

/// Quick adjustments: Bass, Clarity and Even volume, and their sliders.
fn quick_group(controls: &Controls) -> (adw::PreferencesGroup, Vec<gtk::Scale>) {
    let quick = adw::PreferencesGroup::builder()
        .title(tr("Quick adjustments"))
        .build();
    let mut scales = Vec::new();
    for (spec, tooltip) in [
        (
            Spec::amount("bigbass:mix", n("Bass"), n("Fuller bass on small speakers")),
            None,
        ),
        (
            Spec::amount(
                "bigclarity:mix",
                n("Clarity"),
                n("Clearer voices and details"),
            ),
            None,
        ),
        // The word compressor only in the tooltip, for whoever knows it.
        (
            Spec::amount(
                "bigloud:amount",
                n("Even volume"),
                n("Brings quiet speech and loud scenes to a similar volume"),
            ),
            Some(tr("A compressor: keeps ads and loud scenes from shouting")),
        ),
    ] {
        let slider = controls.slider(spec, gtk::Orientation::Horizontal, true);
        quick.add(&quick_row(&slider, tooltip.as_deref()));
        scales.push(slider.scale.clone());
    }
    (quick, scales)
}

/// The banner of what keeps processing from running, with its fix.
pub(crate) fn fault_banner() -> adw::Banner {
    let banner = adw::Banner::builder().css_classes(["error"]).build();
    banner.set_button_style(adw::BannerButtonStyle::Suggested);
    banner
}

/// A row that pushes subpage `tag`, with `icon`, `title` and `subtitle`.
pub(crate) fn way_row(
    tag: &str,
    icon: Option<&gio::ThemedIcon>,
    title: &str,
    subtitle: &str,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .action_name("navigation.push")
        .action_target(&tag.to_variant())
        .build();
    if let Some(icon) = icon {
        row.add_prefix(&icon_tile(icon));
    }
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row
}

/// The rows of a page into its subpages, `rows`, in a list of their own.
pub(crate) fn way_list(rows: &[&adw::ActionRow]) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "listen-taste"])
        .build();
    for row in rows {
        list.append(*row);
    }
    list
}

/// The row of Listen into Adjust to my taste.
fn taste_row() -> gtk::ListBox {
    way_list(&[&way_row(
        "taste",
        None,
        &tr("Adjust to my taste"),
        &tr("Bass, clarity, equalizer, profiles and more options"),
    )])
}

/// "You changed these settings.", with Back to default and Save as preset.
fn adjusted_group() -> (adw::PreferencesGroup, gtk::Button, gtk::Button) {
    let action = |icon: &str, label: &str| {
        gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name(icon)
                    .label(label)
                    .build(),
            )
            .build()
    };
    let restore = action("edit-undo-symbolic", &tr("Back to default"));
    let save = action("document-save-symbolic", &tr("Save as profile…"));
    let line = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(6)
        .build();
    let note = info_note(&tr("You changed these settings."));
    note.set_valign(gtk::Align::Center);
    line.append(&note);
    let linked = gtk::Box::builder()
        .css_classes(["linked"])
        .valign(gtk::Align::Center)
        .build();
    linked.append(&restore);
    linked.append(&save);
    line.append(&linked);
    let group = adw::PreferencesGroup::builder().visible(false).build();
    group.add(&line);
    (group, restore, save)
}

/// The rows of Adjust to my taste into the equalizer, Advanced settings
/// and each output.
fn more_group() -> (adw::PreferencesGroup, [adw::ActionRow; 2]) {
    let equalizer = way_row(
        "equalizer",
        Some(&targets::equalizer_icon()),
        &tr("Equalizer"),
        &tr("Six points, from 100 Hz to 12 kHz"),
    );
    let advanced = way_row(
        "advanced",
        Some(&gio::ThemedIcon::new("emblem-system-symbolic")),
        &tr("Advanced settings"),
        &tr("Bass boost, clarity, stereo, depth and protection"),
    );
    let outputs = way_row(
        "outputs",
        Some(&gio::ThemedIcon::new("audio-speakers-symbolic")),
        &tr("Sound outputs"),
        &tr(
            "Each side's volume, connector, sync with the picture, formats, and the corrections of headphones and hearing",
        ),
    );
    let more = adw::PreferencesGroup::builder()
        .title(tr("More options"))
        .build();
    for row in [&equalizer, &advanced, &outputs] {
        more.add(row);
    }
    (more, [equalizer, advanced])
}

impl Processing {
    pub fn new(
        controls: &Controls,
        presets: &Rc<Presets>,
        state: &Rc<RefCell<State>>,
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Rc<Self> {
        let enhance = EnhanceCard::new();
        let (surround, depth, depth_hint) = surround_card();
        let cards = gtk::Box::builder().spacing(12).homogeneous(true).build();
        cards.append(&enhance.root);
        cards.append(&surround);
        let prompts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        // An answer gives the focus to the switch, as the question goes.
        let questions = KindPrompt::both(&prompts, client, state, enhance.switch.upcast_ref());
        let kind_page = adw::PreferencesPage::new();
        let off_notes = [off_note(), off_note()];
        let original_notes = [original_note(), original_note()];
        kind_page.add(&off_notes[0]);
        let targets = Targets::new();
        let original_group = adw::PreferencesGroup::new();
        original_group.add(&original_notes[0]);
        kind_page.add(&original_group);
        kind_page.add(&targets.group);
        let taste_page = adw::PreferencesPage::new();
        let (adjusted, restore, save) = adjusted_group();
        taste_page.add(&adjusted);
        taste_page.add(&off_notes[1]);
        let original_group = adw::PreferencesGroup::new();
        original_group.add(&original_notes[1]);
        taste_page.add(&original_group);
        let (quick, scales) = quick_group(controls);
        taste_page.add(&quick);
        let (more, advanced) = more_group();
        taste_page.add(&more);
        let banner = fault_banner();
        let fix_action = gio::SimpleAction::new("fix", None);
        let banner_actions = gio::SimpleActionGroup::new();
        banner_actions.add_action(&fix_action);
        banner.insert_action_group("banner", Some(&banner_actions));
        banner.set_action_name(Some("banner.fix"));
        let processing = Rc::new(Processing {
            banner,
            banner_fix: Cell::new(None),
            fix_action,
            cards,
            enhance,
            surround,
            depth,
            depth_hint,
            prompts,
            questions,
            kind_page,
            taste_page,
            taste_row: taste_row(),
            off_notes,
            original_notes,
            adjusted,
            restore,
            save,
            targets,
            presets: RefCell::new(Vec::new()),
            quick,
            scales,
            advanced,
            modified: Cell::new(false),
            choosing: Cell::new(false),
            revealing: RefCell::default(),
            device_line: RefCell::default(),
            state: state.clone(),
            presets_dialogs: presets.clone(),
            client: client.clone(),
            updating: updating.clone(),
        });
        processing.connect();
        processing
    }

    fn connect(self: &Rc<Self>) {
        for scale in &self.scales {
            let weak = Rc::downgrade(self);
            mixer::on_release(scale, move || {
                if let Some(page) = weak.upgrade() {
                    page.show_adjusted();
                }
            });
        }
        self.connect_enhance();
        self.connect_banner();
        self.connect_choices();
    }

    /// The switch, Back to default and Save as preset.
    fn connect_enhance(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.enhance.switch.connect_active_notify(move |switch| {
            if let Some(page) = weak.upgrade()
                && !page.updating.get()
            {
                send(&page.client, switch, Command::Enabled(switch.is_active()));
            }
        });
        let weak = Rc::downgrade(self);
        self.restore.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                let state = page.state.borrow();
                let command = if !state.chosen {
                    Command::Automatic
                } else {
                    Command::Profile(state.profile.clone())
                };
                drop(state);
                send(&page.client, button, command);
                if let Some(first) = page.scales.first() {
                    first.grab_focus();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.save.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                page.presets_dialogs.save(button.upcast_ref());
            }
        });
    }

    /// The banner's button: restart WirePlumber, reset the plugins' fault
    /// marks, or turn processing off and on again, which loads every graph
    /// anew.
    fn connect_banner(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.fix_action.connect_activate(move |_, _| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let banner = &page.banner;
            match page.banner_fix.get() {
                Some(Fix::RestartWirePlumber) => crate::client::restart_wireplumber(banner),
                Some(Fix::RestartSoundService) => {
                    crate::client::restart_sound_service(&page.client, banner);
                }
                Some(Fix::TryAgain) => send(&page.client, banner, Command::ResetFaults),
                Some(Fix::Reload) => {
                    let enabled = page.state.borrow().enabled;
                    send(&page.client, banner, Command::Enabled(false));
                    if enabled {
                        send(&page.client, banner, Command::Enabled(true));
                    }
                }
                None => {}
            }
        });
    }

    /// Automatic or Choose, the depth, and the tiles.
    fn connect_choices(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.targets.mode.connect_active_name_notify(move |mode| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if page.updating.get() {
                return;
            }
            let choose = mode.active_name().as_deref() == Some("escolher");
            page.choosing.set(choose);
            page.targets
                .stack
                .set_visible_child_name(if choose { "escolher" } else { "auto" });
            if !choose && page.state.borrow().chosen {
                send(&page.client, mode, Command::Automatic);
            }
        });

        let weak = Rc::downgrade(self);
        self.depth.connect_active_name_notify(move |depth| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let index = depth.active() as usize;
            if let Some((_, about)) = depths().get(index) {
                page.depth_hint.set_text(about);
            }
            if !page.updating.get() && index < depths().len() {
                send(&page.client, depth, Command::Set("depth", index as f64));
            }
        });

        for list in [&self.targets.list, &self.targets.presets_box] {
            let weak = Rc::downgrade(self);
            list.connect_selected_children_changed(move |list| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                    && let Some(child) = list.selected_children().first()
                {
                    page.choose(child, false);
                }
            });
            let weak = Rc::downgrade(self);
            list.connect_child_activated(move |_, child| {
                if let Some(page) = weak.upgrade() {
                    page.choose(child, true);
                }
            });
        }
    }

    /// Apply the profile of tile `child`. An activation also applies the
    /// profile in use, which Automatic was playing, as the person's choice.
    fn choose(&self, child: &gtk::FlowBoxChild, activated: bool) {
        let tiles = self.presets.borrow();
        let Some(tile) = self
            .targets
            .tiles
            .iter()
            .chain(tiles.iter())
            .find(|tile| &tile.child == child)
        else {
            return;
        };
        let state = self.state.borrow();
        let in_use = tile.profile == state.profile;
        if in_use && (!activated || state.chosen) {
            return;
        }
        if !in_use && activated {
            // The selection that came with the click applied it.
            return;
        }
        send(&self.client, child, Command::Profile(tile.profile.clone()));
    }

    /// The tiles of the saved presets, each with its menu; whether the
    /// focus was in a tile that went.
    fn sync_presets(&self, names: &[String]) -> bool {
        let mut presets = self.presets.borrow_mut();
        if presets.iter().map(|tile| &tile.profile).eq(names.iter()) {
            return false;
        }
        let focused = self.targets.presets_box.focus_child().is_some();
        for tile in presets.drain(..) {
            self.targets.presets_box.remove(&tile.child);
        }
        for name in names {
            let options = tr("Options of {preset}").replace("{preset}", name);
            let menu = gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .popover(&crate::presets::tile_menu())
                .css_classes(["flat", "circular"])
                .build();
            big_gtk_kit::tooltip::name_control(&menu, &options);
            let tile = tile(
                name,
                &gio::ThemedIcon::new(targets::PRESET_ICON),
                name,
                &tr("Profile saved by you"),
                Some(menu.upcast_ref()),
            );
            tile.child.insert_action_group(
                "tile",
                Some(&self.presets_dialogs.tile_actions(name, &menu)),
            );
            // A right click opens the same menu.
            let click = gtk::GestureClick::builder().button(3).build();
            let weak = menu.downgrade();
            click.connect_pressed(move |_, _, _, _| {
                if let Some(menu) = weak.upgrade() {
                    menu.popup();
                }
            });
            tile.child.add_controller(click);
            self.targets.presets_box.append(&tile.child);
            presets.push(tile);
        }
        focused
    }

    /// "You changed these settings." while the settings differ from the
    /// optimization's. The line is above the sliders: it changes once their
    /// handle is let go, so a dragged slider stays under the pointer.
    fn show_adjusted(&self) {
        if !self.scales.iter().any(mixer::held) {
            self.adjusted.set_visible(self.modified.get());
        }
    }

    /// Name the device in use as the graph does: "Laptop speakers ·
    /// Realtek ALC257".
    pub fn set_device_line(&self, line: Option<String>) {
        self.device_line.replace(line);
    }

    /// The device in use of `state` as the person calls it, the one name
    /// every page shows it by: the graph's "Alto-falantes · Realtek
    /// ALC257", else the state's description until a reading has it.
    pub fn device_name(&self, state: &State) -> String {
        self.device_line
            .borrow()
            .clone()
            .unwrap_or_else(|| state.device_description.clone())
    }

    /// Show `state`, naming its device by `device_line`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, device_line: Option<String>) {
        let device_known = !state.device.is_empty();
        self.device_line.replace(device_line);
        self.show_enhance(state);
        for question in &self.questions {
            question.show(state);
        }
        // An empty box would still take the column's spacing twice.
        self.prompts
            .set_visible(self.questions.iter().any(KindPrompt::shown));
        for note in &self.off_notes {
            note.set_visible(!state.enabled);
        }
        let settings = state.enabled && device_known;
        self.enhance.kind.set_sensitive(settings);
        self.targets.group.set_sensitive(settings);
        self.quick.set_visible(state.enabled);
        // BigSound refuses every write but the choice of optimization
        // while the device plays Original sound.
        let original = state.profile == targets::ORIGINAL;
        for note in &self.original_notes {
            note.set_visible(original && settings);
        }
        // A screen reader hears the toggles disabled only when they are.
        self.depth.set_sensitive(settings && !original);
        self.surround.set_sensitive(settings && !original);
        // A screen reader hears a slider disabled only when the slider
        // itself is insensitive.
        for scale in &self.scales {
            scale.set_sensitive(!original);
        }
        for row in &self.advanced {
            row.set_sensitive(!original);
        }
        self.show_targets(state);
        self.show_tiles(state);
        let depth = state.parameters.get("depth").copied().unwrap_or_default();
        self.depth
            .set_active_name(Some(&(depth.round().clamp(0.0, 3.0) as u32).to_string()));
    }

    /// The banner: what keeps processing from running, else a failed
    /// plugin that keeps BigSound's graph out of the device in use or a
    /// microphone, else the modules that failed, and the action that fixes
    /// it.
    fn show_banner(&self, state: &State) {
        let away = crate::client::away(&self.client);
        let problem = Fault::of(state, away).map(|fault| (fault.sentence(), fault.fix()));
        self.banner.set_revealed(problem.is_some());
        self.banner_fix.set(problem.as_ref().map(|(_, fix)| *fix));
        if let Some((title, fix)) = problem {
            // A banner's title is markup.
            self.banner.set_title(&glib::markup_escape_text(&title));
            let waiting =
                fix == Fix::RestartSoundService && crate::client::restarting(&self.client);
            let label = if waiting {
                tr("Restarting the sound service…")
            } else {
                fix.label()
            };
            self.banner.set_button_label(Some(&label));
            self.fix_action.set_enabled(!waiting);
        }
    }

    /// Improve the sound: the switch, what processing does now, the command
    /// that brings it back, what Type of sound plays, and whether the
    /// settings are the optimization's.
    fn show_enhance(&self, state: &State) {
        let running = Running::of(state, crate::client::away(&self.client));
        self.show_banner(state);
        big_gtk_kit::switch::set_active(&self.enhance.switch, state.enabled);
        self.enhance.say(&enhance_note(running));
        set_class(&self.enhance.note, "error", running.blocked());
        let detail = (running == Running::NotLoaded).then_some(crate::client::RESTART_WIREPLUMBER);
        self.enhance.detail.set_visible(detail.is_some());
        self.enhance.detail.set_text(detail.unwrap_or_default());
        let kind = kind_note(state);
        self.enhance.kind_note.set_text(&kind);
        self.enhance
            .kind
            .update_property(&[gtk::accessible::Property::Description(&kind)]);
        self.modified.set(state.profile_modified);
        self.show_adjusted();
        // AdwButtonContent names the button after its label by a relation,
        // which outranks a label, so that goes first.
        self.restore
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.restore
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Back to the default of {target}")
                    .replace("{target}", &targets::title(&state.profile)),
            )]);
    }

    /// Automatic or a chosen optimization, and what Automatic picks.
    fn show_targets(&self, state: &State) {
        if self.state.borrow().device != state.device {
            self.choosing.set(false);
        }
        let choose = state.chosen || self.choosing.get();
        self.targets
            .mode
            .set_active_name(Some(if choose { "escolher" } else { "auto" }));
        self.targets
            .stack
            .set_visible_child_name(if choose { "escolher" } else { "auto" });
        match targets::of_profile(&state.auto_profile) {
            Some(automatic) => {
                self.targets.auto_icon.set_from_gicon(&automatic.icon());
                self.targets.auto_row.set_title(&automatic.title());
                self.targets
                    .auto_row
                    .set_tooltip_text(Some(&automatic.subtitle(state.device_bluetooth)));
            }
            None => {
                self.targets.auto_icon.set_from_gicon(&device_icon(state));
                // A preset's name as it is: a row's title is markup.
                self.targets
                    .auto_row
                    .set_title(&glib::markup_escape_text(&targets::title(&state.profile)));
                self.targets.auto_row.set_tooltip_text(None);
            }
        }
    }

    /// The tiles of the optimizations and presets, the one playing chosen.
    fn show_tiles(&self, state: &State) {
        let focus_lost = self.sync_presets(&state.user_profiles);
        self.targets
            .presets_head
            .set_visible(!state.user_profiles.is_empty());
        self.targets
            .presets_box
            .set_visible(!state.user_profiles.is_empty());
        for (tile, target) in self.targets.tiles.iter().zip(&targets::TARGETS) {
            tile.describe(&target.subtitle(state.device_bluetooth));
        }
        let presets = self.presets.borrow();
        for tile in self.targets.tiles.iter().chain(presets.iter()) {
            tile.caption.set_visible(tile.profile == state.auto_profile);
            let list = tile.child.parent().and_downcast::<gtk::FlowBox>();
            if tile.profile == state.profile {
                if let Some(list) = &list {
                    list.select_child(&tile.child);
                }
            } else if tile.child.is_selected()
                && let Some(list) = &list
            {
                list.unselect_child(&tile.child);
            }
        }
        // A tile that held the focus went: the chosen tile takes it.
        if focus_lost {
            let chosen = self
                .targets
                .tiles
                .iter()
                .chain(presets.iter())
                .find(|tile| tile.child.is_selected());
            if let Some(tile) = chosen.or(self.targets.tiles.first()) {
                tile.child.grab_focus();
            }
        }
        drop(presets);
        self.focus_revealed();
    }

    /// Show Choose with the tile of preset `name`, just imported, focused
    /// once the state lists it.
    pub fn reveal_preset(&self, name: &str) {
        self.choosing.set(true);
        let updating = self.updating.replace(true);
        self.targets.mode.set_active_name(Some("escolher"));
        self.updating.set(updating);
        self.targets.stack.set_visible_child_name("escolher");
        self.revealing.replace(Some(name.to_string()));
        self.focus_revealed();
    }

    /// Focus the tile of the preset just imported, and say it came in.
    fn focus_revealed(&self) {
        let Some(name) = self.revealing.borrow().clone() else {
            return;
        };
        let presets = self.presets.borrow();
        let Some(tile) = presets.iter().find(|tile| tile.profile == name) else {
            return;
        };
        self.revealing.replace(None);
        tile.child.grab_focus();
        crate::announce(
            &tile.child,
            &tr("“{name}” imported to My profiles").replace("{name}", &name),
        );
    }
}

pub fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}
