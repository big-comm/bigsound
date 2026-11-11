//! The listening profiles: what each is for, its symbol, and the page that
//! applies one.
use crate::client::{send, Client};
use crate::daemon::{Command, State};
use crate::{icon_tile, tr};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub fn summary(name: &str) -> String {
    tr(match name {
        "BigSound" => "Balanced enhancement for everyday listening.",
        "Studio Reference" => "Minimal processing for reference listening.",
        "Audiophile" => "Restrained enhancement and gentle headphone crossfeed.",
        "Atmos / Cinema" => "Stereo cinema preset with bass and spatial processing.",
        "Headphones - Cinema" => "Cinema preset for headphones with HRTF spatialization.",
        "Gaming" => "Stereo processing for games; compare positional cues.",
        "Voice / Podcast" => "Vocal clarity and compression for dialogue.",
        "Bass Heavy" => "Strong bass harmonics and compression.",
        "Late Night" => "Reduced bass and steadier dialogue for quiet listening.",
        "Live / Concert" => "Wider stereo and gentle enhancement for live recordings.",
        "Punchy" | "Laptop Speaker" => "Strong enhancement for small speakers.",
        "Headphones" => "HRTF spatialization and a headphone equalizer, without compression.",
        "Bluetooth" => "Bass and treble enhancement for Bluetooth outputs.",
        "HDMI / TV" => "Mild enhancement for TV and display speakers.",
        _ => "Custom listening profile.",
    })
}

pub fn icon(name: &str) -> &'static str {
    match name {
        "Headphones" | "Headphones - Cinema" | "Audiophile" => "audio-headphones-symbolic",
        "Bluetooth" => "bluetooth-active-symbolic",
        "HDMI / TV" | "Atmos / Cinema" => "video-display-symbolic",
        "Gaming" => "applications-games-symbolic",
        "Voice / Podcast" => "audio-input-microphone-symbolic",
        _ => "audio-speakers-symbolic",
    }
}

pub struct ProfilePage {
    pub page: adw::PreferencesPage,
    group: adw::PreferencesGroup,
    /// The profiles the daemon offers and the row choosing each.
    rows: RefCell<Vec<(String, adw::ActionRow, gtk::CheckButton)>>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl ProfilePage {
    pub fn new(client: Weak<Client>, updating: Rc<Cell<bool>>) -> Self {
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder()
            .title(tr("Listening profile"))
            .description(tr(
                "Each output device gets the profile of its kind when you switch to it.",
            ))
            .build();
        page.add(&group);
        ProfilePage {
            page,
            group,
            rows: RefCell::new(Vec::new()),
            client,
            updating,
        }
    }

    /// Show `state`, whose active profile is `active`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, active: &str) {
        let mut rows = self.rows.borrow_mut();
        if !rows
            .iter()
            .map(|(name, _, _)| name)
            .eq(state.profiles.iter())
        {
            for (_, row, _) in rows.drain(..) {
                self.group.remove(&row);
            }
            let mut first: Option<gtk::CheckButton> = None;
            for name in &state.profiles {
                let row = adw::ActionRow::builder()
                    .title(tr(name))
                    .subtitle(summary(name))
                    .use_markup(false)
                    .build();
                row.add_prefix(&icon_tile(icon(name)));
                let check = gtk::CheckButton::builder()
                    .valign(gtk::Align::Center)
                    .build();
                check.set_group(first.as_ref());
                first.get_or_insert_with(|| check.clone());
                check.update_property(&[gtk::accessible::Property::Label(&tr(name))]);
                let client = self.client.clone();
                let updating = self.updating.clone();
                let profile = name.clone();
                check.connect_toggled(move |check| {
                    if check.is_active() && !updating.get() {
                        send(&client, check, Command::Profile(profile.clone()));
                    }
                });
                row.add_suffix(&check);
                row.set_activatable_widget(Some(&check));
                self.group.add(&row);
                rows.push((name.clone(), row, check));
            }
        }
        for (name, _, check) in rows.iter() {
            check.set_active(name == active);
        }
    }
}
