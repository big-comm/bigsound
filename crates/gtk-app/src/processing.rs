//! The Qualidade do som page: whether BigSound processes the device
//! in use and what it is optimized for, the depth and the quick
//! adjustments, and the way into the advanced settings.
mod card;
mod kind_prompt;
mod target_tiles;

use card::StatusCard;
use kind_prompt::KindPrompt;
use target_tiles::{tile, Targets, Tile};

use crate::audio::Audio;
use crate::client::{send, Client, Command};
use crate::controls::{quick_row, Controls, Spec};
use crate::devices;
use crate::hearing::Hearing;
use crate::mixer;
use crate::presets::Presets;
use crate::report::Fix;
use crate::running::{device_fault, microphone_fault, modules_failure, Running};
use crate::silence::{self, ProgramName, Said};
use crate::targets;
use crate::{icon_tile, n, tr};
use bigsound_audio::{Graph, NodeKind};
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
        (
            tr("Soft"),
            tr("Blends a little of each side into the other, as speakers do"),
        ),
        (tr("Natural"), tr("Like two speakers in front of you")),
        (
            tr("Intense"),
            tr("The sound seems to come from the front, more open"),
        ),
    ]
}

/// The icon of the device in use: the kind Automático takes it for. Som
/// original says nothing of the kind.
pub fn device_icon(state: &State) -> gio::ThemedIcon {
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

pub struct Processing {
    pub page: adw::PreferencesPage,
    pub banner: adw::Banner,
    /// What the banner's button does, for the problem it shows.
    banner_fix: Cell<Option<Fix>>,
    status: StatusCard,
    /// The state the card and the banner show.
    running: Cell<Running>,
    /// Whether the settings differ from the optimization's, which the
    /// card's "You changed these settings." shows.
    modified: Cell<bool>,
    /// "Parece um fone?" and "Você usa este aparelho para gravar ou
    /// transmitir?".
    prompts: [KindPrompt; 2],
    off_note: adw::PreferencesGroup,
    /// Why the depth, the quick adjustments and the advanced settings are
    /// unavailable while the device plays Som original.
    original_note: gtk::Box,
    settings: gtk::Box,
    targets: Targets,
    presets: RefCell<Vec<Tile>>,
    depth: adw::ToggleGroup,
    depth_hint: gtk::Label,
    quick: adw::PreferencesGroup,
    /// The sliders of the page: "You changed these settings." waits for their handle
    /// to be let go.
    scales: Vec<gtk::Scale>,
    more: adw::PreferencesGroup,
    /// The row into Ajustes avançados, unavailable while Som original plays.
    advanced: adw::ActionRow,
    /// The person picked Escolher and has not chosen a tile yet: the
    /// device still plays Automático's pick.
    choosing: Cell<bool>,
    /// A preset just imported, whose tile takes the focus once it shows.
    revealing: RefCell<Option<String>>,
    /// The device in use as the graph names it, with its product; the
    /// state's description until a reading has it.
    device_line: RefCell<Option<String>>,
    /// Why there is no sound, as the last reading of the graph said it.
    said: RefCell<Option<Said>>,
    /// Whether a reading of the graph was checked for a silence: before
    /// one, and while PipeWire is away, nothing is all good.
    checked: Cell<bool>,
    audio: Weak<Audio>,
    program_name: ProgramName,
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
        "Turn processing on to choose the optimization and the other settings.",
    ));
    // A hidden group keeps no room between its neighbours.
    let group = adw::PreferencesGroup::builder().visible(false).build();
    group.add(&note);
    group
}

/// Why the settings of a device playing Som original are unavailable: the
/// state refuses to change them.
pub fn original_note() -> gtk::Box {
    let note = info_note(&tr("This device plays the original sound."));
    note.set_visible(false);
    note
}

/// The four depth values, named `title` for a screen reader.
fn depth_toggles(title: &str) -> adw::ToggleGroup {
    let depth = adw::ToggleGroup::builder().homogeneous(true).build();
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
        .update_property(&[gtk::accessible::Property::Label(title)]);
    depth
}

/// Som envolvente: the group, its four values and the line that describes
/// the one chosen. Quantidade is in Ajustes avançados, with the angles.
fn depth_group() -> (adw::PreferencesGroup, adw::ToggleGroup, gtk::Label) {
    let title = tr("Enveloping sound");
    let depth = depth_toggles(&title);
    let hint = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", "dim-label"])
        .build();
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["depth-box"])
        .build();
    column.append(&depth);
    column.append(&hint);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(&column)
        .build();
    // The row is read with the line that describes the value chosen.
    row.update_property(&[gtk::accessible::Property::Label(&title)]);
    let described = row.downgrade();
    hint.connect_label_notify(move |hint| {
        if let Some(row) = described.upgrade() {
            row.update_property(&[gtk::accessible::Property::Description(&hint.label())]);
        }
    });
    list.append(&row);
    let group = adw::PreferencesGroup::builder().title(&title).build();
    group.add(&list);
    (group, depth, hint)
}

/// Ajustes rápidos: Bass, Clarity and Even volume, and their sliders.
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

/// Otimizado para and the depth in one group, with the note between them
/// while Som original holds the depth: the group, the box that holds them
/// and the note. Off, they stay in sight, insensitive, so the choice still
/// shows.
fn settings_group(
    targets: &adw::PreferencesGroup,
    depth: &adw::PreferencesGroup,
) -> (adw::PreferencesGroup, gtk::Box, gtk::Box) {
    let settings = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();
    let original = original_note();
    settings.append(targets);
    settings.append(&original);
    settings.append(depth);
    let group = adw::PreferencesGroup::new();
    group.add(&settings);
    (group, settings, original)
}

/// The banner of what keeps processing from running, with its fix.
fn fault_banner() -> adw::Banner {
    let banner = adw::Banner::builder().css_classes(["error"]).build();
    banner.set_button_style(adw::BannerButtonStyle::Suggested);
    banner
}

/// The way into Ajustes avançados, and its row.
fn more_group() -> (adw::PreferencesGroup, adw::ActionRow) {
    let advanced = adw::ActionRow::builder()
        .title(tr("Advanced settings"))
        .activatable(true)
        .action_name("navigation.push")
        .action_target(&"advanced".to_variant())
        .tooltip_text(tr("Equalizer, protection and other detailed controls"))
        .build();
    advanced.add_prefix(&icon_tile(&gio::ThemedIcon::new("emblem-system-symbolic")));
    advanced.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let more = adw::PreferencesGroup::new();
    more.add(&advanced);
    (more, advanced)
}

impl Processing {
    pub fn new(
        controls: &Controls,
        presets: &Rc<Presets>,
        (state, audio, program_name): (&Rc<RefCell<State>>, &Rc<Audio>, &ProgramName),
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Rc<Self> {
        let page = adw::PreferencesPage::new();
        let status = StatusCard::new(Hearing::new(&Rc::downgrade(audio), program_name));
        page.add(&status.group);
        // An answer gives the focus to the switch, as the question goes.
        let prompts = KindPrompt::both(&page, client, state, status.power.upcast_ref());
        let off_note = off_note();
        page.add(&off_note);
        let targets = Targets::new();
        let (depth_group, depth, depth_hint) = depth_group();
        let (settings_group, settings, original_note) =
            settings_group(&targets.group, &depth_group);
        page.add(&settings_group);
        let (quick, quick_scales) = quick_group(controls);
        page.add(&quick);
        let (more, advanced) = more_group();
        page.add(&more);
        let processing = Rc::new(Processing {
            page,
            banner: fault_banner(),
            banner_fix: Cell::new(None),
            status,
            running: Cell::new(Running::Off),
            modified: Cell::new(false),
            prompts,
            off_note,
            original_note,
            settings,
            targets,
            presets: RefCell::new(Vec::new()),
            depth,
            depth_hint,
            quick,
            scales: quick_scales,
            more,
            advanced,
            choosing: Cell::new(false),
            revealing: RefCell::default(),
            device_line: RefCell::default(),
            said: RefCell::default(),
            checked: Cell::new(false),
            audio: Rc::downgrade(audio),
            program_name: program_name.clone(),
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
        self.connect_status();
        self.connect_banner();
        self.connect_choices();
    }

    /// The switch, the state word that works it, Back to default and Save as preset.
    fn connect_status(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.status.power.connect_active_notify(move |switch| {
            if let Some(page) = weak.upgrade() {
                if !page.updating.get() {
                    send(&page.client, switch, Command::Enabled(switch.is_active()));
                }
            }
        });
        // The state word is the switch's label: clicking it works the
        // switch, which keeps the focus.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(page) = weak.upgrade() {
                big_gtk_kit::switch::set_active(&page.status.power, !page.status.power.is_active());
                page.status.power.grab_focus();
            }
        });
        self.status.word.add_controller(click);
        let weak = Rc::downgrade(self);
        self.status.restore.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                let state = page.state.borrow();
                let command = if !state.chosen {
                    Command::Automatic
                } else {
                    Command::Profile(state.profile.clone())
                };
                drop(state);
                send(&page.client, button, command);
                page.status.power.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.status.save.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                page.presets_dialogs.save(button.upcast_ref());
            }
        });
        let weak = Rc::downgrade(self);
        self.status.problem_fix.connect_clicked(move |button| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let fix = page.said.borrow().as_ref().map(|said| said.fix.clone());
            if let Some(fix) = fix {
                // An unmute takes the line away: the focus stays on the card.
                page.status.power.grab_focus();
                silence::apply(&fix, &page.audio, button);
            }
        });
    }

    /// The banner's button: restart WirePlumber, reset the plugins' fault
    /// marks, or turn processing off and on again, which loads every graph
    /// anew.
    fn connect_banner(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.banner.connect_button_clicked(move |banner| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            match page.banner_fix.get() {
                Some(Fix::RestartWirePlumber) => crate::client::restart_wireplumber(banner),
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

    /// Automático or Escolher, the depth, and the tiles.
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
            if !page.updating.get() && index < 4 {
                send(&page.client, depth, Command::Set("depth", index as f64));
            }
        });

        for list in [&self.targets.list, &self.targets.presets_box] {
            let weak = Rc::downgrade(self);
            list.connect_selected_children_changed(move |list| {
                if let Some(page) = weak.upgrade() {
                    if !page.updating.get() {
                        if let Some(child) = list.selected_children().first() {
                            page.choose(child, false);
                        }
                    }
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
    /// profile in use, which Automático was playing, as the person's choice.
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
                .tooltip_text(&options)
                .build();
            menu.update_property(&[gtk::accessible::Property::Label(&options)]);
            let tile = tile(
                name,
                &gio::ThemedIcon::new(targets::PRESET_ICON),
                name,
                &tr("Preset saved by you"),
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

    /// "You changed these settings." while the settings differ from the optimization's.
    /// The line is above the sliders: it changes once their handle is let
    /// go, so a dragged slider stays under the pointer.
    fn show_adjusted(&self) {
        if !self.scales.iter().any(mixer::held) {
            self.status.adjusted.set_visible(self.modified.get());
        }
    }

    /// Name the device in use as the graph does: "Alto-falantes do notebook ·
    /// Realtek ALC257".
    pub fn set_device_line(&self, line: Option<String>) {
        if *self.device_line.borrow() == line {
            return;
        }
        self.device_line.replace(line);
        let state = self.state.borrow();
        if !state.device.is_empty() {
            self.show_device(&state);
        }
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

    fn show_device(&self, state: &State) {
        self.status.device.set_text(&if state.device.is_empty() {
            tr("The system output is not a sound card or Bluetooth device. Choose one in the system sound menu.")
        } else {
            self.device_name(state)
        });
        self.status.describe();
    }

    /// Show `state`, naming its device by `device_line`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, device_line: Option<String>) {
        let device_known = !state.device.is_empty();
        self.device_line.replace(device_line);
        self.show_card(state);
        for prompt in &self.prompts {
            prompt.show(state);
        }
        self.off_note.set_visible(!state.enabled);
        self.settings.set_sensitive(state.enabled && device_known);
        self.quick.set_visible(state.enabled);
        self.more.set_visible(state.enabled);
        // BigSound refuses every write but the choice of optimization
        // while the device plays Som original.
        let original = state.profile == targets::ORIGINAL;
        self.original_note
            .set_visible(original && state.enabled && device_known);
        self.depth.set_sensitive(!original);
        // A screen reader hears a slider disabled only when the slider
        // itself is insensitive.
        for scale in &self.scales {
            scale.set_sensitive(!original);
        }
        self.advanced.set_sensitive(!original);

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
    fn show_banner(&self, state: &State, running: Running) {
        let microphone = state
            .microphones
            .values()
            .find_map(|microphone| microphone.fault.as_deref());
        let problem = match (running, &state.device_fault, microphone) {
            (Running::NotLoaded, _, _) => Some((
                tr("WirePlumber has not loaded BigSound's configuration, so no device is processed."),
                Fix::RestartWirePlumber,
            )),
            (_, Some(label), _) if state.enabled => Some((device_fault(label), Fix::TryAgain)),
            (_, _, Some(label)) => Some((microphone_fault(label), Fix::TryAgain)),
            _ if state.enabled && !state.failed_modules.is_empty() => {
                Some((modules_failure(&state.failed_modules), Fix::Reload))
            }
            _ => None,
        };
        self.banner.set_revealed(problem.is_some());
        self.banner_fix.set(problem.as_ref().map(|(_, fix)| *fix));
        if let Some((title, fix)) = problem {
            // A banner's title is markup.
            self.banner.set_title(&glib::markup_escape_text(&title));
            self.banner.set_button_label(Some(&fix.label()));
        }
    }

    /// Check a reading of the graph, or that there is none, for why there
    /// is no sound, and show it; the sound test follows the output in use.
    pub fn show_graph(&self, graph: Option<&Graph>) {
        if let Some(graph) = graph {
            let in_use = graph.default_sink().filter(|sink| {
                devices::devices(graph, NodeKind::Sink)
                    .iter()
                    .any(|output| output.id == sink.id)
            });
            self.status.hearing.show(graph, in_use);
        } else {
            self.status.hearing.reset();
        }
        let graph = graph.filter(|graph| silence::described(graph));
        let said = graph.and_then(|graph| {
            silence::silence(graph).map(|silence| silence.say(graph, &*self.program_name))
        });
        if *self.said.borrow() == said && self.checked.get() == graph.is_some() {
            return;
        }
        self.said.replace(said);
        self.checked.set(graph.is_some());
        let running = self.running.get();
        self.status.word.set_text(&running.word(self.all_clear()));
        self.show_problem();
        self.status.describe();
    }

    /// Whether a reading of the graph was checked and nothing in it
    /// explains a silence.
    pub fn all_clear(&self) -> bool {
        self.checked.get() && self.said.borrow().is_none()
    }

    /// Why there is no sound, with its fix, on the card.
    fn show_problem(&self) {
        let said = self.said.borrow();
        self.status.problem.set_visible(said.is_some());
        if let Some(said) = said.as_ref() {
            self.status.problem_text.set_text(&said.sentence);
            silence::label_fix(&self.status.problem_fix, said);
        }
    }

    /// The status card: what processing does now, the device, and whether
    /// the settings are the optimization's.
    fn show_card(&self, state: &State) {
        let running = Running::of(state);
        self.running.set(running);
        self.show_banner(state, running);
        self.status.word.set_text(&running.word(self.all_clear()));
        self.show_problem();
        if running.blocked() {
            self.status
                .tile
                .set_icon_name(Some("dialog-error-symbolic"));
        } else {
            self.status.tile.set_from_gicon(&device_icon(state));
        }
        set_class(&self.status.list, "idle", running != Running::Live);
        set_class(&self.status.list, "fault", running.blocked());
        self.show_device(state);
        let detail = (running == Running::NotLoaded).then_some(crate::client::RESTART_WIREPLUMBER);
        self.status.detail.set_visible(detail.is_some());
        self.status.detail.set_text(detail.unwrap_or_default());
        set_class(
            &self.status.detail,
            "monospace",
            running == Running::NotLoaded,
        );
        big_gtk_kit::switch::set_active(&self.status.power, state.enabled);
        let target = targets::title(&state.profile);
        self.modified.set(state.profile_modified);
        self.show_adjusted();
        // AdwButtonContent names the button after its label by a relation,
        // which outranks a label, so that goes first.
        self.status
            .restore
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.status
            .restore
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Back to the default of {target}").replace("{target}", &target),
            )]);
        self.status
            .original
            .set_visible(running == Running::Original);
        self.status.held.set_visible(
            matches!(
                running,
                Running::Live | Running::Waiting | Running::Original
            ) && state.device_bluetooth,
        );
    }

    /// Automático or a chosen optimization, and what Automático picks.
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
            } else if tile.child.is_selected() {
                if let Some(list) = &list {
                    list.unselect_child(&tile.child);
                }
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

    /// Show Escolher with the tile of preset `name`, just imported, focused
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
            &tr("“{name}” imported to My presets").replace("{name}", &name),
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
