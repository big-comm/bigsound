//! The Processamento de áudio page: whether BigSound processes the device
//! in use and what it is optimized for, the depth and the quick
//! adjustments, and the way into the advanced settings.
use crate::client::{send, Client};
use crate::controls::{quick_row, Controls, Spec};
use crate::daemon::{Command, State};
use crate::mixer;
use crate::presets::Presets;
use crate::targets::{self, TARGETS};
use crate::{icon_tile, n, tr};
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
        (tr("Intense"), tr("A wider, more enveloping stage")),
    ]
}

/// The icon of the device in use: the kind Automático takes it for.
pub fn device_icon(state: &State) -> gio::ThemedIcon {
    match targets::of_profile(&state.auto_profile) {
        Some(target) => target.icon(),
        None if state.device_bluetooth => {
            gio::ThemedIcon::from_names(&["bluetooth-symbolic", "bluetooth-active-symbolic"])
        }
        None => gio::ThemedIcon::new("audio-speakers-symbolic"),
    }
}

/// What processing does now, as the status card and the sidebar say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Running {
    Off,
    /// The device in use plays through BigSound's graph.
    Live,
    /// On, and the graph of the device in use has not played yet: it
    /// starts with the first sound.
    Waiting,
    /// On, and the system output is not a sound card or Bluetooth device.
    NoDevice,
    /// On, and WirePlumber does not run BigSound's configuration, so no
    /// device is processed.
    NotLoaded,
    /// The last change did not reach PipeWire.
    Failed,
}

impl Running {
    pub fn of(state: &State) -> Self {
        if !state.pipewire_error.is_empty() {
            Running::Failed
        } else if !state.enabled {
            Running::Off
        } else if !state.configuration_loaded {
            Running::NotLoaded
        } else if state.device.is_empty() {
            Running::NoDevice
        } else if state.live {
            Running::Live
        } else {
            Running::Waiting
        }
    }

    /// The word of the status card.
    pub fn word(self) -> String {
        match self {
            Running::Off => gettextrs::pgettext("processing", "Off"),
            Running::Live => tr("On"),
            Running::Waiting => tr("Waiting for sound"),
            Running::NoDevice => tr("No device processed"),
            Running::NotLoaded => tr("Stopped"),
            Running::Failed => tr("Failed"),
        }
    }

    /// Something keeps processing from running, which the banner explains.
    pub fn blocked(self) -> bool {
        matches!(self, Running::NotLoaded | Running::Failed)
    }
}

/// What the failure of `modules` (`bigloud`, `bigeq`...) leaves undone. The
/// daemon cannot tell which device's graph failed, so it is "a device".
fn modules_failure(modules: &[String]) -> String {
    let [module] = modules else {
        let names: Vec<String> = modules.iter().map(|module| module_name(module)).collect();
        return tr("{modules} failed on a device: its sound plays without them.")
            .replace("{modules}", &names.join(", "));
    };
    match module.as_str() {
        "bigbass" => tr("Bass failed on a device: its sound plays without the recreated bass."),
        "bigclarity" => {
            tr("Clarity failed on a device: its sound plays without the added brightness.")
        }
        "bigspace" => tr("Stereo width failed on a device: its sound plays without widening."),
        "bigcross" => tr("Depth failed on a device: its sound plays without depth."),
        "bigeq" => tr("The equalizer failed on a device: its sound plays without equalization."),
        "bigloud" => tr("The limiter failed on a device: its sound plays without protection."),
        _ => tr("A module failed on a device: its sound plays without part of the processing."),
    }
}

/// A module as the controls name it.
fn module_name(module: &str) -> String {
    match module {
        "bigbass" => tr("Bass"),
        "bigclarity" => tr("Clarity"),
        "bigspace" => tr("Stereo width"),
        "bigcross" => tr("Depth"),
        "bigeq" => tr("Equalizer"),
        "bigloud" => tr("Clipping protection"),
        _ => tr("Unknown module"),
    }
}

/// One tile of "Otimizado para" and the profile it applies.
struct Tile {
    profile: String,
    child: gtk::FlowBoxChild,
    caption: gtk::Label,
}

/// A tile with `icon`, `title` and `subtitle`, a check mark while chosen,
/// and room for `extra` at its end.
fn tile(
    icon: &impl IsA<gio::Icon>,
    title: &str,
    subtitle: &str,
    extra: Option<&gtk::Widget>,
) -> (gtk::FlowBoxChild, gtk::Label) {
    let image = gtk::Image::builder()
        .gicon(icon)
        .pixel_size(20)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile", "small"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(1)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    titles.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    titles.append(
        &gtk::Label::builder()
            .label(subtitle)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    let caption = gtk::Label::builder()
        .label(tr("Automatic choice"))
        .xalign(0.0)
        .css_classes(["caption-heading"])
        .visible(false)
        .build();
    titles.append(&caption);
    let mark = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .pixel_size(12)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(6)
        .margin_end(6)
        .css_classes(["tile-mark"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let body = gtk::Box::builder()
        .spacing(12)
        .css_classes(["tile"])
        .build();
    body.append(&image);
    body.append(&titles);
    // The mark and the menu float over the corners, so the text keeps the width.
    let layers = gtk::Overlay::builder().child(&body).build();
    layers.add_overlay(&mark);
    if let Some(extra) = extra {
        extra.set_halign(gtk::Align::End);
        extra.set_valign(gtk::Align::End);
        extra.set_margin_end(4);
        extra.set_margin_bottom(4);
        body.add_css_class("with-menu");
        layers.add_overlay(extra);
    }
    let child = gtk::FlowBoxChild::builder().child(&layers).build();
    child.update_property(&[
        gtk::accessible::Property::Label(title),
        gtk::accessible::Property::Description(subtitle),
    ]);
    (child, caption)
}

fn tile_box() -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .min_children_per_line(2)
        .max_children_per_line(2)
        .homogeneous(true)
        .column_spacing(8)
        .row_spacing(8)
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["tiles"])
        .build()
}

pub struct Processing {
    pub page: adw::PreferencesPage,
    pub banner: adw::Banner,
    card: gtk::ListBox,
    device_tile: gtk::Image,
    state_word: gtk::Label,
    device: gtk::Label,
    /// What keeps processing from running, as text to copy: PipeWire's
    /// error, or the command that restarts WirePlumber.
    detail: gtk::Label,
    /// The state the card and the banner show.
    running: Cell<Running>,
    adjusted: adw::WrapBox,
    /// Whether the settings differ from the optimization's, which
    /// `adjusted` shows.
    modified: Cell<bool>,
    restore: gtk::Button,
    held: gtk::Box,
    pub power: gtk::Switch,
    prompt: adw::PreferencesGroup,
    prompt_optimize: gtk::Button,
    prompt_dismiss: gtk::Button,
    off_note: adw::PreferencesGroup,
    settings: gtk::Box,
    mode: adw::ToggleGroup,
    targets_stack: gtk::Stack,
    auto_row: adw::ActionRow,
    auto_icon: gtk::Image,
    tiles: Vec<Tile>,
    presets_head: gtk::Label,
    presets_box: gtk::FlowBox,
    presets: RefCell<Vec<Tile>>,
    depth: adw::ToggleGroup,
    depth_hint: gtk::Label,
    quick: adw::PreferencesGroup,
    quick_scales: Vec<gtk::Scale>,
    more: adw::PreferencesGroup,
    /// The person picked Escolher and has not chosen a tile yet: the
    /// daemon still plays Automático's pick.
    choosing: Cell<bool>,
    /// A preset just imported, whose tile takes the focus once it shows.
    revealing: RefCell<Option<String>>,
    /// The device in use as the graph names it, with its product; the
    /// daemon's description until a reading has it.
    device_line: RefCell<Option<String>>,
    state: Rc<RefCell<State>>,
    presets_dialogs: Rc<Presets>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl Processing {
    pub fn new(
        controls: &Controls,
        presets: &Rc<Presets>,
        state: &Rc<RefCell<State>>,
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Rc<Self> {
        let page = adw::PreferencesPage::new();
        let banner = adw::Banner::builder().css_classes(["error"]).build();
        banner.set_button_style(adw::BannerButtonStyle::Suggested);

        // The state, the device and the switch that turns processing on.
        let device_tile = gtk::Image::builder()
            .pixel_size(22)
            .valign(gtk::Align::Start)
            .css_classes(["icon-tile", "status-tile"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let state_word = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["status-word"])
            .build();
        state_word.set_cursor_from_name(Some("pointer"));
        let device = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .visible(false)
            .build();
        let power = gtk::Switch::builder().valign(gtk::Align::Start).build();
        power.set_tooltip_text(Some(&tr(
            "Process the audio: applies the chosen optimization to all the sound of this device",
        )));
        power.update_property(&[gtk::accessible::Property::Label(&tr("Process the audio"))]);
        let note = |icon: &str, text: &str| {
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
        };
        // A narrow window puts the buttons under the note.
        let adjusted = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(4)
            .visible(false)
            .build();
        let adjusted_note = note("document-edit-symbolic", &tr("Adjusted by you"));
        adjusted_note.set_valign(gtk::Align::Center);
        adjusted.append(&adjusted_note);
        let restore = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("edit-undo-symbolic")
                    .label(tr("Restore"))
                    .build(),
            )
            .build();
        let save = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("document-save-symbolic")
                    .label(tr("Save as preset…"))
                    .build(),
            )
            .build();
        let linked = gtk::Box::builder()
            .css_classes(["linked", "status-actions"])
            .valign(gtk::Align::Center)
            .build();
        linked.append(&restore);
        linked.append(&save);
        adjusted.append(&linked);
        let held = note(
            "dialog-information-symbolic",
            &tr("Maximum volume limited so this Bluetooth device does not distort."),
        );
        held.set_visible(false);
        let lines = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        lines.append(&state_word);
        lines.append(&device);
        lines.append(&detail);
        lines.append(&adjusted);
        lines.append(&held);
        let body = gtk::Box::builder()
            .spacing(12)
            .css_classes(["status-body"])
            .build();
        body.append(&device_tile);
        body.append(&lines);
        body.append(&power);
        let card = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list", "status-card"])
            .build();
        card.update_property(&[gtk::accessible::Property::Label(&tr("Audio processing"))]);
        card.append(
            &gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .child(&body)
                .build(),
        );
        let status = adw::PreferencesGroup::new();
        status.add(&card);
        page.add(&status);

        // "Parece um fone?" while the Bluetooth device in use may be one.
        let prompt_row = adw::ActionRow::builder()
            .title(tr("Looks like headphones?"))
            .subtitle(tr("Recognized as a Bluetooth speaker"))
            .build();
        prompt_row.add_prefix(&icon_tile(&gio::ThemedIcon::new(
            "audio-headphones-symbolic",
        )));
        let prompt_optimize = gtk::Button::builder()
            .label(tr("Optimize for headphones"))
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        let prompt_dismiss = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        prompt_row.add_suffix(&prompt_optimize);
        prompt_row.add_suffix(&prompt_dismiss);
        let prompt = adw::PreferencesGroup::builder().visible(false).build();
        prompt.add(&prompt_row);
        page.add(&prompt);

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
                .label(tr(
                    "Turn processing on to choose the optimization and the other settings.",
                ))
                .wrap(true)
                .xalign(0.0)
                .build(),
        );
        // A hidden group keeps no room between its neighbours.
        let off_note = adw::PreferencesGroup::builder().visible(false).build();
        off_note.add(&note);
        page.add(&off_note);

        // "Otimizado para": Automático shows what it applies; Escolher, the
        // tiles and the saved presets.
        let mode = adw::ToggleGroup::builder()
            .css_classes(["small"])
            .valign(gtk::Align::Center)
            .build();
        mode.add(
            adw::Toggle::builder()
                .name("auto")
                .label(tr("Automatic"))
                .build(),
        );
        mode.add(
            adw::Toggle::builder()
                .name("escolher")
                .label(tr("Choose"))
                .build(),
        );
        mode.upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&tr(
                "How to choose the optimization",
            ))]);
        mode.set_tooltip_text(Some(&tr("Remembered for each device")));
        let auto_icon = icon_tile(&gio::ThemedIcon::new("audio-speakers-symbolic"));
        let auto_row = adw::ActionRow::builder()
            .subtitle(tr("Automatic choice"))
            .activatable(false)
            .focusable(false)
            .build();
        auto_row.add_prefix(&auto_icon);
        let auto_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        auto_list.append(&auto_row);
        let tile_list = tile_box();
        tile_list.update_property(&[gtk::accessible::Property::Label(&tr("Optimized for"))]);
        let mut tiles = Vec::new();
        for target in &TARGETS {
            let (child, caption) = tile(&target.icon(), &target.title(), &target.subtitle(), None);
            tile_list.append(&child);
            tiles.push(Tile {
                profile: target.profile.to_string(),
                child,
                caption,
            });
        }
        let presets_head = gtk::Label::builder()
            .label(tr("My presets"))
            .xalign(0.0)
            .css_classes(["heading", "presets-head"])
            .visible(false)
            .build();
        let presets_box = tile_box();
        presets_box.update_property(&[gtk::accessible::Property::Label(&tr("My presets"))]);
        presets_box.set_visible(false);
        let choose = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        choose.append(&tile_list);
        choose.append(&presets_head);
        choose.append(&presets_box);
        let targets_stack = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .build();
        targets_stack.add_named(&auto_list, Some("auto"));
        targets_stack.add_named(&choose, Some("escolher"));
        let target_group = adw::PreferencesGroup::builder()
            .title(tr("Optimized for"))
            .header_suffix(&mode)
            .build();
        target_group.add(&targets_stack);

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
            .update_property(&[gtk::accessible::Property::Label(&tr("Sound with depth"))]);
        let depth_hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["caption", "dim-label"])
            .build();
        let depth_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["depth-box"])
            .build();
        depth_box.append(&depth);
        depth_box.append(&depth_hint);
        let depth_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        depth_list.append(
            &gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .child(&depth_box)
                .build(),
        );
        let depth_group = adw::PreferencesGroup::builder()
            .title(tr("Sound with depth"))
            .build();
        depth_group.add(&depth_list);

        // Off, these stay in sight, insensitive, so the choice still shows.
        let settings = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .build();
        settings.append(&target_group);
        settings.append(&depth_group);
        let settings_group = adw::PreferencesGroup::new();
        settings_group.add(&settings);
        page.add(&settings_group);

        let quick = adw::PreferencesGroup::builder()
            .title(tr("Quick adjustments"))
            .description(tr(
                "Bass and Clarity recreate what the speaker does not play; the equalizer only changes what is already there.",
            ))
            .build();
        let mut quick_scales = Vec::new();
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
            (
                Spec::amount("bigloud:amount", n("Even volume"), ""),
                Some(tr("Keeps ads and loud scenes from shouting")),
            ),
        ] {
            let slider = controls.slider(spec, gtk::Orientation::Horizontal, true);
            quick.add(&quick_row(&slider, tooltip.as_deref()));
            quick_scales.push(slider.scale.clone());
        }
        page.add(&quick);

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
        page.add(&more);

        let processing = Rc::new(Processing {
            page,
            banner,
            card,
            device_tile,
            state_word,
            device,
            detail,
            running: Cell::new(Running::Off),
            adjusted,
            modified: Cell::new(false),
            restore,
            held,
            power,
            prompt,
            prompt_optimize,
            prompt_dismiss,
            off_note,
            settings,
            mode,
            targets_stack,
            auto_row,
            auto_icon,
            tiles,
            presets_head,
            presets_box,
            presets: RefCell::new(Vec::new()),
            depth,
            depth_hint,
            quick,
            quick_scales,
            more,
            choosing: Cell::new(false),
            revealing: RefCell::default(),
            device_line: RefCell::default(),
            state: state.clone(),
            presets_dialogs: presets.clone(),
            client: client.clone(),
            updating: updating.clone(),
        });
        processing.connect(&save, &tile_list);
        processing
    }

    fn connect(self: &Rc<Self>, save: &gtk::Button, tile_list: &gtk::FlowBox) {
        for scale in &self.quick_scales {
            let weak = Rc::downgrade(self);
            mixer::on_release(scale, move || {
                if let Some(page) = weak.upgrade() {
                    page.show_adjusted();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.power.connect_active_notify(move |switch| {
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
                big_gtk_kit::switch::set_active(&page.power, !page.power.is_active());
                page.power.grab_focus();
            }
        });
        self.state_word.add_controller(click);

        let weak = Rc::downgrade(self);
        self.banner.connect_button_clicked(move |banner| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if page.running.get() == Running::NotLoaded {
                crate::client::restart_wireplumber(&page.client, banner);
                return;
            }
            // Off and on again loads every graph anew.
            let enabled = page.state.borrow().enabled;
            send(&page.client, banner, Command::Enabled(false));
            if enabled {
                send(&page.client, banner, Command::Enabled(true));
            }
        });

        let weak = Rc::downgrade(self);
        self.restore.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                let state = page.state.borrow();
                let command = if state.mode == "auto" {
                    Command::Automatic
                } else {
                    Command::Profile(state.profile.clone())
                };
                drop(state);
                send(&page.client, button, command);
                page.power.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        save.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                page.presets_dialogs.save(button.upcast_ref());
            }
        });

        let weak = Rc::downgrade(self);
        self.prompt_optimize.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                let (device, name) = {
                    let state = page.state.borrow();
                    (state.device.clone(), state.device_description.clone())
                };
                let client = page.client.clone();
                let power = page.power.clone();
                let widget = button.clone();
                glib::spawn_future_local(async move {
                    let Some(client) = client.upgrade() else {
                        return;
                    };
                    power.grab_focus();
                    match client.call(vec![Command::Headphone(device, true)]).await {
                        Ok(()) => crate::announce(
                            &power,
                            &tr("{device}: optimized for headphones").replace("{device}", &name),
                        ),
                        Err(error) => crate::show_error(
                            &widget,
                            &tr("Could not optimize for headphones"),
                            &crate::cause(&error),
                        ),
                    }
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.prompt_dismiss.connect_clicked(move |button| {
            if let Some(page) = weak.upgrade() {
                let device = page.state.borrow().device.clone();
                send(&page.client, button, Command::DismissKindPrompt(device));
                page.power.grab_focus();
            }
        });

        let weak = Rc::downgrade(self);
        self.mode.connect_active_name_notify(move |mode| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if page.updating.get() {
                return;
            }
            let choose = mode.active_name().as_deref() == Some("escolher");
            page.choosing.set(choose);
            page.targets_stack
                .set_visible_child_name(if choose { "escolher" } else { "auto" });
            if !choose && page.state.borrow().mode != "auto" {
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

        for list in [tile_list, &self.presets_box] {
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
            .tiles
            .iter()
            .chain(tiles.iter())
            .find(|tile| &tile.child == child)
        else {
            return;
        };
        let state = self.state.borrow();
        let in_use = tile.profile == state.profile;
        if in_use && (!activated || state.mode == "escolher") {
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
        let focused = self.presets_box.focus_child().is_some();
        for tile in presets.drain(..) {
            self.presets_box.remove(&tile.child);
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
            let (child, caption) = tile(
                &gio::ThemedIcon::new(targets::PRESET_ICON),
                name,
                &tr("Preset saved by you"),
                Some(menu.upcast_ref()),
            );
            child.insert_action_group(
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
            child.add_controller(click);
            self.presets_box.append(&child);
            presets.push(Tile {
                profile: name.clone(),
                child,
                caption,
            });
        }
        focused
    }

    /// "Adjusted by you" while the settings differ from the optimization's.
    /// The line is above the quick adjustments: it changes once their handle
    /// is let go, so a dragged slider stays under the pointer.
    fn show_adjusted(&self) {
        if !self.quick_scales.iter().any(mixer::held) {
            self.adjusted.set_visible(self.modified.get());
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

    fn show_device(&self, state: &State) {
        self.device.set_text(&if state.device.is_empty() {
            tr("The system output is not a sound card or Bluetooth device. Choose one in the system sound menu.")
        } else {
            self.device_line
                .borrow()
                .clone()
                .unwrap_or_else(|| state.device_description.clone())
        });
    }

    /// Show `state`, naming its device by `device_line`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, device_line: Option<String>) {
        let device_known = !state.device.is_empty();
        self.device_line.replace(device_line);
        self.show_card(state);
        self.prompt
            .set_visible(state.asks_headphones && device_known);
        self.prompt_optimize
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Optimize {device} for headphones")
                    .replace("{device}", &state.device_description),
            )]);
        let dismiss = tr("Dismiss: {device} is not headphones")
            .replace("{device}", &state.device_description);
        self.prompt_dismiss.set_tooltip_text(Some(&dismiss));
        self.prompt_dismiss
            .update_property(&[gtk::accessible::Property::Label(&dismiss)]);
        self.off_note.set_visible(!state.enabled);
        self.settings.set_sensitive(state.enabled && device_known);
        self.quick.set_visible(state.enabled);
        self.more.set_visible(state.enabled);

        self.show_targets(state);
        self.show_tiles(state);
        let depth = state.parameters.get("depth").copied().unwrap_or_default();
        self.depth
            .set_active_name(Some(&(depth.round().clamp(0.0, 3.0) as u32).to_string()));
    }

    /// The banner: what keeps processing from running, else the modules
    /// that failed, and the action that fixes it.
    fn show_banner(&self, state: &State, running: Running) {
        let problem = match running {
            Running::Failed => Some((
                tr("Processing could not be applied. The sound plays without BigSound's adjustments."),
                tr("Reload"),
            )),
            Running::NotLoaded => Some((
                tr("WirePlumber has not loaded BigSound's configuration, so no device is processed."),
                tr("Restart WirePlumber"),
            )),
            _ if state.enabled && !state.failed_modules.is_empty() => {
                Some((modules_failure(&state.failed_modules), tr("Reload")))
            }
            _ => None,
        };
        self.banner.set_revealed(problem.is_some());
        if let Some((title, action)) = problem {
            // A banner's title is markup.
            self.banner.set_title(&glib::markup_escape_text(&title));
            self.banner.set_button_label(Some(&action));
        }
    }

    /// The status card: what processing does now, the device, and whether
    /// the settings are the optimization's.
    fn show_card(&self, state: &State) {
        let running = Running::of(state);
        self.running.set(running);
        self.show_banner(state, running);
        self.state_word.set_text(&running.word());
        if running.blocked() {
            self.device_tile
                .set_icon_name(Some("dialog-error-symbolic"));
        } else {
            self.device_tile.set_from_gicon(&device_icon(state));
        }
        set_class(&self.card, "idle", running != Running::Live);
        set_class(&self.card, "fault", running.blocked());
        self.show_device(state);
        let detail = match running {
            Running::Failed => Some(state.pipewire_error.as_str()),
            Running::NotLoaded => Some(crate::daemon::RESTART_WIREPLUMBER),
            _ => None,
        };
        self.detail.set_visible(detail.is_some());
        self.detail.set_text(detail.unwrap_or_default());
        set_class(&self.detail, "monospace", running == Running::NotLoaded);
        big_gtk_kit::switch::set_active(&self.power, state.enabled);
        let target = targets::title(&state.profile);
        self.modified.set(state.profile_modified);
        self.show_adjusted();
        self.restore
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Restore the settings of {target}").replace("{target}", &target),
            )]);
        self.held.set_visible(
            matches!(running, Running::Live | Running::Waiting) && state.device_bluetooth,
        );
    }

    /// Automático or a chosen optimization, and what Automático picks.
    fn show_targets(&self, state: &State) {
        if self.state.borrow().device != state.device {
            self.choosing.set(false);
        }
        let choose = state.mode == "escolher" || self.choosing.get();
        self.mode
            .set_active_name(Some(if choose { "escolher" } else { "auto" }));
        self.targets_stack
            .set_visible_child_name(if choose { "escolher" } else { "auto" });
        match targets::of_profile(&state.auto_profile) {
            Some(automatic) => {
                self.auto_icon.set_from_gicon(&automatic.icon());
                self.auto_row.set_title(&automatic.title());
                self.auto_row.set_tooltip_text(Some(&automatic.subtitle()));
            }
            None => {
                self.auto_icon.set_from_gicon(&device_icon(state));
                // A preset's name as it is: a row's title is markup.
                self.auto_row
                    .set_title(&glib::markup_escape_text(&targets::title(&state.profile)));
                self.auto_row.set_tooltip_text(None);
            }
        }
    }

    /// The tiles of the optimizations and presets, the one playing chosen.
    fn show_tiles(&self, state: &State) {
        let focus_lost = self.sync_presets(&state.user_profiles);
        self.presets_head
            .set_visible(!state.user_profiles.is_empty());
        self.presets_box
            .set_visible(!state.user_profiles.is_empty());
        let presets = self.presets.borrow();
        for tile in self.tiles.iter().chain(presets.iter()) {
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
                .tiles
                .iter()
                .chain(presets.iter())
                .find(|tile| tile.child.is_selected());
            if let Some(tile) = chosen.or(self.tiles.first()) {
                tile.child.grab_focus();
            }
        }
        drop(presets);
        self.focus_revealed();
    }

    /// Show Escolher with the tile of preset `name`, just imported, focused
    /// once the daemon's state lists it.
    pub fn reveal_preset(&self, name: &str) {
        self.choosing.set(true);
        let updating = self.updating.replace(true);
        self.mode.set_active_name(Some("escolher"));
        self.updating.set(updating);
        self.targets_stack.set_visible_child_name("escolher");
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Processing on, WirePlumber running BigSound's configuration, and the
    /// graph of a sound card playing.
    fn live() -> State {
        State {
            enabled: true,
            configuration_loaded: true,
            device: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
            live: true,
            ..State::default()
        }
    }

    #[test]
    fn on_only_while_the_device_plays_through_the_graph() {
        assert_eq!(Running::of(&live()), Running::Live);
        let cases = [
            (
                State {
                    enabled: false,
                    ..live()
                },
                Running::Off,
            ),
            (
                State {
                    live: false,
                    ..live()
                },
                Running::Waiting,
            ),
            (
                State {
                    device: String::new(),
                    live: false,
                    ..live()
                },
                Running::NoDevice,
            ),
            (
                State {
                    configuration_loaded: false,
                    live: false,
                    ..live()
                },
                Running::NotLoaded,
            ),
            (
                State {
                    pipewire_error: "pw-cli: no such node".into(),
                    ..live()
                },
                Running::Failed,
            ),
            // Turning off failed: the graphs still run.
            (
                State {
                    enabled: false,
                    pipewire_error: "pw-cli: timed out".into(),
                    ..live()
                },
                Running::Failed,
            ),
        ];
        for (state, running) in cases {
            assert_eq!(Running::of(&state), running, "{state:?}");
        }
    }

    #[test]
    fn module_failures_name_what_is_left_undone() {
        let modules = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(
            modules_failure(&modules(&["bigloud"])),
            "The limiter failed on a device: its sound plays without protection."
        );
        assert_eq!(
            modules_failure(&modules(&["bigeq", "bigloud"])),
            "Equalizer, Clipping protection failed on a device: its sound plays without them."
        );
        assert_eq!(
            modules_failure(&modules(&["unknown"])),
            "A module failed on a device: its sound plays without part of the processing."
        );
    }
}
