//! The first page: what is processed and how, the quick adjustments, and a
//! row with the current value for each page of settings.
use crate::client::{send, Client};
use crate::controls::{decibel_text, factor_text, hrtf_modes, percent_text, Controls, HRTF_MODE};
use crate::daemon::{Command, State};
use crate::{icon_tile, profiles, tr, voice};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const QUICK_PARAMS: &[&str] = &[
    "bigbass:loudness_db",
    "bigclarity:mix",
    "bigspace:width",
    "bigloud:amount",
];

/// A label on the hero card naming one state; hidden while it does not hold.
fn chip(icon: &str, class: &str) -> (gtk::Box, gtk::Label) {
    let chip = gtk::Box::builder()
        .spacing(6)
        .css_classes(["hero-chip", class])
        .visible(false)
        .build();
    chip.append(
        &gtk::Image::builder()
            .icon_name(icon)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let label = gtk::Label::new(None);
    chip.append(&label);
    (chip, label)
}

/// A row that opens the page tagged `tag`.
fn page_row(icon: &str, title: &str, tag: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(true)
        .action_name("navigation.push")
        .action_target(&tag.to_variant())
        .build();
    row.set_subtitle_lines(2);
    row.add_prefix(&icon_tile(icon));
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row
}

pub struct Home {
    pub page: adw::PreferencesPage,
    /// The restore button and the processing switch, side by side; a narrow
    /// window stacks them.
    pub actions: gtk::Box,
    hero: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    profile: gtk::Label,
    active: gtk::Box,
    off: gtk::Box,
    fault: gtk::Box,
    held: gtk::Box,
    held_label: gtk::Label,
    adjusted: gtk::Box,
    notes: gtk::Label,
    restore: gtk::Button,
    power: gtk::Switch,
    /// The profile the restore button applies again.
    applied: Rc<RefCell<String>>,
    profile_row: adw::ActionRow,
    spatial_row: adw::ActionRow,
    equalizer_row: adw::ActionRow,
    voice_row: adw::ActionRow,
    advanced_row: adw::ActionRow,
}

impl Home {
    pub fn new(controls: &Controls, client: &Weak<Client>, updating: &Rc<Cell<bool>>) -> Self {
        let page = adw::PreferencesPage::new();

        let icon = gtk::Image::builder()
            .pixel_size(28)
            .valign(gtk::Align::Start)
            .css_classes(["hero-icon"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["hero-name"])
            .build();
        let profile = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["hero-detail"])
            .build();
        let (active, active_label) = chip("emblem-ok-symbolic", "active");
        active_label.set_text(&tr("Active"));
        let (off, off_label) = chip("media-playback-pause-symbolic", "off");
        off_label.set_text(&gettextrs::pgettext("processing", "Off"));
        let (fault, fault_label) = chip("dialog-error-symbolic", "fault");
        fault_label.set_text(&tr("Module failed"));
        let (held, held_label) = chip("dialog-warning-symbolic", "held");
        let (adjusted, adjusted_label) = chip("document-edit-symbolic", "adjusted");
        adjusted_label.set_text(&tr("Adjusted"));
        let chips = gtk::Box::builder().spacing(6).margin_top(6).build();
        for chip in [&active, &off, &fault, &held, &adjusted] {
            chips.append(chip);
        }
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        text.append(&title);
        text.append(&profile);
        text.append(&chips);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        top.append(&icon);
        top.append(&text);

        let notes = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .use_markup(false)
            .css_classes(["hero-detail"])
            .build();

        let restore = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("view-refresh-symbolic")
                    .label(tr("Restore profile"))
                    .can_shrink(true)
                    .build(),
            )
            .tooltip_text(tr("Restore selected profile"))
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let applied = Rc::new(RefCell::new(String::new()));
        {
            let client = client.clone();
            let applied = applied.clone();
            restore.connect_clicked(move |button| {
                send(&client, button, Command::Profile(applied.borrow().clone()))
            });
        }
        let power_label = gtk::Label::builder()
            .label(tr("Process system audio"))
            .xalign(1.0)
            .wrap(true)
            .hexpand(true)
            .css_classes(["hero-detail"])
            .build();
        let power = gtk::Switch::builder().valign(gtk::Align::Center).build();
        power.update_property(&[gtk::accessible::Property::Label(&tr(
            "Process system audio",
        ))]);
        {
            let client = client.clone();
            let updating = updating.clone();
            power.connect_active_notify(move |switch| {
                if !updating.get() {
                    send(&client, switch, Command::Enabled(switch.is_active()));
                }
            });
        }
        let switch_box = gtk::Box::builder().spacing(12).hexpand(true).build();
        switch_box.append(&power_label);
        switch_box.append(&power);
        let actions = gtk::Box::builder().spacing(12).margin_top(6).build();
        actions.append(&restore);
        actions.append(&switch_box);

        let hero = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["hero-card"])
            .build();
        hero.append(&top);
        hero.append(&notes);
        hero.append(&actions);
        let status = adw::PreferencesGroup::new();
        status.add(&hero);
        page.add(&status);

        let pages = adw::PreferencesGroup::new();
        let profile_row = page_row("audio-speakers-symbolic", &tr("Profile"), "profile");
        let spatial_row = page_row(
            "audio-headphones-symbolic",
            &tr("Spatialization"),
            "spatial",
        );
        let equalizer_row = page_row(
            "multimedia-equalizer-symbolic",
            &tr("Equalizer"),
            "equalizer",
        );
        let voice_row = page_row(
            "audio-input-microphone-symbolic",
            &tr("Voice cleanup"),
            "voice",
        );
        for row in [&profile_row, &spatial_row, &equalizer_row, &voice_row] {
            pages.add(row);
        }
        page.add(&pages);

        let quick = adw::PreferencesGroup::builder()
            .title(tr("Quick adjustments"))
            .build();
        for param in QUICK_PARAMS {
            let mut spec = controls.spec(param).clone();
            if spec.param == "bigspace:width" {
                spec.subtitle =
                    tr("Stereo width; 1.0 keeps the original image. Increase carefully.");
            }
            quick.add(&controls.row(&spec));
        }
        page.add(&quick);

        let more = adw::PreferencesGroup::new();
        let advanced_row = page_row(
            "preferences-system-symbolic",
            &tr("Advanced settings"),
            "advanced",
        );
        more.add(&advanced_row);
        page.add(&more);

        Home {
            page,
            actions,
            hero,
            icon,
            title,
            profile,
            active,
            off,
            fault,
            held,
            held_label,
            adjusted,
            notes,
            restore,
            power,
            applied,
            profile_row,
            spatial_row,
            equalizer_row,
            voice_row,
            advanced_row,
        }
    }

    /// Show `state`, whose active profile is `active`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, active: &str, controls: &Controls) {
        *self.applied.borrow_mut() = active.to_string();
        big_gtk_kit::switch::set_active(&self.power, state.enabled);
        self.icon.set_icon_name(Some(profiles::icon(active)));
        self.profile
            .set_text(&tr("Profile: {profile}").replace("{profile}", &tr(active)));

        let device = !state.device.is_empty();
        let processing = device && state.enabled;
        let held = processing
            && (state.parameters.get("bigloud:ceiling_db") != Some(&state.ceiling_db)
                || state
                    .parameters
                    .get("bigloud:limiter")
                    .is_some_and(|&on| on < 0.5)
                    && state.limiter);
        let fault = processing && !state.faults.is_empty();
        let (title, notes) = if !device {
            (
                tr("No device to process"),
                tr("The system output is not a sound card or Bluetooth device. Choose one in the system sound menu."),
            )
        } else if state.enabled {
            let mut lines = Vec::new();
            if fault {
                lines.push(tr("A BigSound module failed and lets the audio through unprocessed. Turn processing off and on to reload it."));
            }
            if held {
                lines.push(
                    tr("Limiter held at {ceiling} on this Bluetooth device: its codecs clip above it.")
                        .replace("{ceiling}", &decibel_text(state.ceiling_db)),
                );
            }
            if lines.is_empty() {
                lines.push(tr("Change the device in the system sound menu."));
            }
            (
                tr("Processing on: {device}").replace("{device}", &state.device_description),
                lines.join("\n"),
            )
        } else {
            (
                tr("Playing on: {device}").replace("{device}", &state.device_description),
                tr("Without processing."),
            )
        };
        self.title.set_text(&title);
        if processing {
            self.hero.remove_css_class("idle");
        } else {
            self.hero.add_css_class("idle");
        }
        self.notes.set_text(&notes);
        self.active.set_visible(processing);
        self.off.set_visible(!state.enabled);
        self.fault.set_visible(fault);
        self.held.set_visible(held);
        self.held_label.set_text(
            &tr("Limited to {ceiling}").replace("{ceiling}", &decibel_text(state.ceiling_db)),
        );
        self.adjusted.set_visible(state.profile_modified);
        // Restoring an unchanged profile would do nothing.
        self.restore.set_visible(state.profile_modified);

        let summary = profiles::summary(active);
        self.profile_row.set_subtitle(&if state.profile_modified {
            format!(
                "{summary}\n{}",
                tr("Adjusted: some controls differ from this profile.")
            )
        } else {
            summary
        });
        let value = |param: &str| state.parameters.get(param).copied().unwrap_or_default();
        let mode = hrtf_modes()
            .get(value(HRTF_MODE) as usize)
            .cloned()
            .unwrap_or_default();
        self.spatial_row.set_subtitle(
            &tr("{mode} · width {width}× · crossfeed {crossfeed}")
                .replace("{mode}", &mode)
                .replace("{width}", &factor_text(value("bigspace:width")))
                .replace("{crossfeed}", &percent_text(value("bigcross:amount"))),
        );
        let bands: Vec<String> = controls
            .specs()
            .iter()
            .filter(|spec| spec.param.starts_with("bigeq:") && value(spec.param).abs() >= 0.05)
            .map(|spec| format!("{} {}", spec.title, decibel_text(value(spec.param))))
            .collect();
        self.equalizer_row.set_subtitle(&if bands.is_empty() {
            tr("Flat")
        } else {
            bands.join(" · ")
        });
        self.voice_row.set_subtitle(&voice::status(state).1);
        self.advanced_row.set_subtitle(
            &tr("Bass mix {bass} · compression {compression} · ceiling {ceiling}")
                .replace("{bass}", &percent_text(value("bigbass:mix")))
                .replace("{compression}", &percent_text(value("bigloud:amount")))
                .replace("{ceiling}", &decibel_text(value("bigloud:ceiling_db"))),
        );
    }
}
