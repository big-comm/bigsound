//! Presets: saving the settings in use under a name, renaming, deleting
//! with undo, and moving presets in and out of the computer as
//! `*.bigsound.json` files.
use crate::client::Client;
use crate::daemon::{Command, State};
use crate::{cause, show_error, targets, tr};
use big_gtk_kit::alert::Alert;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::io::Read;
use std::rc::{Rc, Weak};

/// The format version of a preset file, the daemon's `PROFILE_VERSION`.
const PRESET_VERSION: u64 = 7;
/// The largest SOFA file the daemon reads.
const SOFA_LIMIT: u64 = 64 << 20;
/// The largest preset file the daemon reads: 64 KiB and a SOFA file in
/// base64.
const PRESET_LIMIT: i64 = 65536 + (SOFA_LIMIT as i64 + 2) / 3 * 4;
const PATTERN: &str = "*.bigsound.json";
const EXTENSION: &str = ".bigsound.json";

/// A menu of `sections`, each a list of (label, action), as a popover of
/// buttons: GTK 4.24 gives the items of a menu model no accessible name.
fn menu(sections: &[&[(String, &str)]]) -> gtk::Popover {
    let items = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    let popover = gtk::Popover::builder()
        .child(&items)
        .has_arrow(false)
        .css_classes(["menu"])
        .build();
    for (index, section) in sections.iter().enumerate() {
        if index > 0 {
            items.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        for (label, action) in *section {
            let button = gtk::Button::builder()
                .child(&gtk::Label::builder().label(label).xalign(0.0).build())
                .action_name(*action)
                .css_classes(["flat", "menu-item"])
                .build();
            let popover = popover.downgrade();
            button.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
            items.append(&button);
        }
    }
    popover
}

/// The menu of a preset's tile, over the actions [`Presets::tile_actions`]
/// gives the tile.
pub fn tile_menu() -> gtk::Popover {
    menu(&[
        &[
            (tr("Rename…"), "tile.rename"),
            (tr("Export…"), "tile.export"),
        ],
        &[(tr("Delete"), "tile.delete")],
    ])
}

/// The window's primary menu.
pub fn main_menu() -> gtk::Popover {
    menu(&[
        &[
            (tr("Save as preset…"), "win.save-preset"),
            (tr("Import preset…"), "win.import-preset"),
            (tr("Export preset…"), "win.export-preset"),
        ],
        &[(tr("About BigSound"), "win.about")],
    ])
}

/// What is wrong with `name` for a preset, if anything; `except` is the
/// name being renamed.
fn name_problem(state: &State, name: &str, except: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        Some(tr("Give the preset a name"))
    } else if name != except && state.profiles.iter().any(|taken| taken == name) {
        Some(tr("A preset with this name already exists"))
    } else {
        None
    }
}

/// The first "My preset N" no profile takes.
fn next_name(state: &State) -> String {
    (1..)
        .map(|n| tr("My preset {number}").replace("{number}", &n.to_string()))
        .find(|name| !state.profiles.contains(name))
        .expect("a free number")
}

/// The fields a preset file needs from a profile's JSON.
fn file_fields(profile: &serde_json::Value) -> serde_json::Value {
    let mut file = serde_json::Map::new();
    for key in ["version", "name", "description", "base", "params", "hrtf"] {
        if let Some(value) = profile.get(key) {
            file.insert(key.to_string(), value.clone());
        }
    }
    file.into()
}

/// The `hrtf` of a preset file for head model `id` of `state`.
fn hrtf_json(state: &State) -> serde_json::Value {
    let id = &state.head_model;
    match id.strip_prefix("sofa:") {
        Some(sha256) => {
            let name = state
                .head_models
                .iter()
                .find(|(model, _)| model == id)
                .map(|(_, name)| name.as_str())
                .unwrap_or_default();
            serde_json::json!({"sofa": {"name": name, "sha256": sha256}})
        }
        None => serde_json::json!({ "model": id }),
    }
}

/// The text of preset file `file`, with the SOFA file its head model
/// names embedded: it goes to computers that do not have it. Encoding a
/// file of megabytes runs off the main loop.
async fn file_json(client: &Client, mut file: serde_json::Value) -> zbus::Result<String> {
    let sofa = file
        .pointer("/hrtf/sofa/sha256")
        .and_then(serde_json::Value::as_str)
        .map(|sha256| format!("sofa:{sha256}"));
    let opened = match sofa {
        Some(id) => Some(client.head_model_file(&id).await?),
        None => None,
    };
    gio::spawn_blocking(move || {
        if let (Some(opened), Some(sofa)) = (opened, file.pointer_mut("/hrtf/sofa")) {
            let mut bytes = Vec::new();
            std::fs::File::from(std::os::fd::OwnedFd::from(opened))
                .take(SOFA_LIMIT)
                .read_to_end(&mut bytes)?;
            sofa["data"] = glib::base64_encode(&bytes).to_string().into();
        }
        Ok::<_, std::io::Error>(
            serde_json::to_string_pretty(&file).expect("a JSON value serializes"),
        )
    })
    .await
    .map_err(|_| zbus::Error::Failure(tr("Could not write the preset file")))?
    .map_err(|error| zbus::Error::Failure(error.to_string()))
}

/// The daemon refused the file's content, as opposed to not answering.
fn invalid_file(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::FDO(error) if matches!(**error, zbus::fdo::Error::InvalidArgs(_)))
}

/// The dialogs and files of presets, over the window's toasts.
pub struct Presets {
    toasts: adw::ToastOverlay,
    state: Rc<RefCell<State>>,
    client: Weak<Client>,
}

impl Presets {
    pub fn new(
        toasts: &adw::ToastOverlay,
        state: &Rc<RefCell<State>>,
        client: &Weak<Client>,
    ) -> Rc<Self> {
        Rc::new(Presets {
            toasts: toasts.clone(),
            state: state.clone(),
            client: client.clone(),
        })
    }

    /// A toast saying `text`, which names presets, devices and files as they
    /// are: a toast's title is markup.
    pub fn toast(&self, text: &str) {
        self.toasts
            .add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    /// The actions of the tile of preset `name`, whose menu is `menu`.
    pub fn tile_actions(
        self: &Rc<Self>,
        name: &str,
        menu: &gtk::MenuButton,
    ) -> gio::SimpleActionGroup {
        let group = gio::SimpleActionGroup::new();
        for action in ["rename", "export", "delete"] {
            let entry = gio::SimpleAction::new(action, None);
            let presets = Rc::downgrade(self);
            let menu = menu.downgrade();
            let name = name.to_string();
            entry.connect_activate(move |_, _| {
                let (Some(presets), Some(menu)) = (presets.upgrade(), menu.upgrade()) else {
                    return;
                };
                let opener = menu.upcast_ref();
                match action {
                    "rename" => presets.rename(&name, opener),
                    "export" => presets.export(Some(name.clone()), opener),
                    _ => presets.delete(&name),
                }
            });
            group.add_action(&entry);
        }
        group
    }

    /// Ask for a name: `heading`, `body`, the field holding `name`, which
    /// is taken by no other preset, and the response `accept`; `done` takes
    /// the trimmed name. The focus returns to `opener`.
    fn ask_name(
        &self,
        opener: &gtk::Widget,
        heading: &str,
        body: Option<&str>,
        name: &str,
        accept: &str,
        done: impl FnOnce(String) + 'static,
    ) {
        let alert = Alert::new(Some(opener), Some(heading), body);
        let entry = gtk::Entry::builder()
            .text(name)
            .max_length(64)
            .activates_default(true)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(&tr("Preset name"))]);
        let problem = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "error"])
            .visible(false)
            .build();
        big_gtk_kit::accessible::relate(
            &entry,
            gtk::AccessibleRelation::DescribedBy,
            &[problem.upcast_ref()],
        );
        let field = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        field.append(&entry);
        field.append(&problem);
        alert.set_extra_child(Some(&field));
        alert.add_response("cancel", &tr("Cancel"));
        alert.add_response("accept", accept);
        alert.set_response_appearance("accept", adw::ResponseAppearance::Suggested);
        alert.set_default_response(Some("accept"));
        alert.set_close_response("cancel");
        let (state, except_name) = (self.state.clone(), name.to_string());
        let weak = alert.downgrade();
        entry.connect_changed(move |entry| {
            let wrong = name_problem(&state.borrow(), &entry.text(), &except_name);
            problem.set_visible(wrong.is_some());
            problem.set_text(wrong.as_deref().unwrap_or_default());
            if let Some(alert) = weak.upgrade() {
                alert.set_response_enabled("accept", wrong.is_none());
            }
            if wrong.is_some() {
                entry.add_css_class("error");
            } else {
                entry.remove_css_class("error");
            }
            entry.update_state(&[gtk::accessible::State::Invalid(if wrong.is_some() {
                gtk::AccessibleInvalidState::True
            } else {
                gtk::AccessibleInvalidState::False
            })]);
        });
        let opener = opener.downgrade();
        alert.connect_closed(move |_| {
            if let Some(opener) = opener.upgrade() {
                opener.grab_focus();
            }
        });
        let field_entry = entry.downgrade();
        alert.choose(move |response| {
            if response == "accept" {
                if let Some(entry) = field_entry.upgrade() {
                    done(entry.text().trim().to_string());
                }
            }
        });
        // A dialog asked again takes no focus by itself.
        entry.connect_map(|entry| {
            entry.grab_focus();
        });
    }

    /// Save the settings in use as a preset and play it on the device.
    pub fn save(self: &Rc<Self>, opener: &gtk::Widget) {
        let name = next_name(&self.state.borrow());
        let presets = Rc::downgrade(self);
        let widget = opener.downgrade();
        self.ask_name(
            opener,
            &tr("Save as preset"),
            Some(&tr(
                "Keeps the optimization, the depth, the quick and advanced settings, the equalizer and the head model. Volumes and devices are left out.",
            )),
            &name,
            &tr("Save"),
            move |name| {
                let (Some(presets), Some(widget)) = (presets.upgrade(), widget.upgrade()) else {
                    return;
                };
                let Some(client) = presets.client.upgrade() else {
                    return;
                };
                glib::spawn_future_local(async move {
                    let commands = vec![Command::SaveProfile(name.clone()), Command::Profile(name.clone())];
                    match client.call(commands).await {
                        Ok(()) => {
                            let device = presets.state.borrow().device_description.clone();
                            presets.toast(
                                &tr("Preset “{name}” saved and in use on {device}")
                                    .replace("{name}", &name)
                                    .replace("{device}", &device),
                            );
                        }
                        Err(error) => {
                            show_error(&widget, &tr("Could not save the preset"), &cause(&error));
                        }
                    }
                });
            },
        );
    }

    fn rename(self: &Rc<Self>, old: &str, opener: &gtk::Widget) {
        let presets = Rc::downgrade(self);
        let widget = opener.downgrade();
        let previous = old.to_string();
        self.ask_name(
            opener,
            &tr("Rename preset"),
            None,
            old,
            &tr("Rename"),
            move |name| {
                let (Some(presets), Some(widget)) = (presets.upgrade(), widget.upgrade()) else {
                    return;
                };
                let Some(client) = presets.client.upgrade() else {
                    return;
                };
                glib::spawn_future_local(async move {
                    if let Err(error) = client
                        .call(vec![Command::RenameProfile(previous, name)])
                        .await
                    {
                        show_error(&widget, &tr("Could not rename the preset"), &cause(&error));
                    }
                });
            },
        );
    }

    /// Delete preset `name` without asking; the toast offers Undo, which
    /// imports it again. A preset in use leaves its device on the target
    /// it was saved from.
    fn delete(self: &Rc<Self>, name: &str) {
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let presets = Rc::downgrade(self);
        // Errors show on the window: the tile and its menu go with the preset.
        let widget = self.toasts.clone();
        let name = name.to_string();
        glib::spawn_future_local(async move {
            let json = match client.profile(&name).await {
                Ok(json) => json,
                Err(error) => {
                    return show_error(&widget, &tr("Could not delete the preset"), &cause(&error));
                }
            };
            let Some(presets) = presets.upgrade() else {
                return;
            };
            let mut commands = vec![Command::DeleteProfile(name.clone())];
            if presets.state.borrow().profile == name {
                let base = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|profile| profile["base"].as_str().and_then(targets::of_base))
                    .map(|target| target.profile);
                commands.push(base.map_or(Command::Automatic, |profile| {
                    Command::Profile(profile.to_string())
                }));
            }
            if let Err(error) = client.call(commands).await {
                return show_error(&widget, &tr("Could not delete the preset"), &cause(&error));
            }
            let toast = adw::Toast::builder()
                .title(glib::markup_escape_text(
                    &tr("“{name}” deleted").replace("{name}", &name),
                ))
                .button_label(tr("Undo"))
                .build();
            let (client, widget) = (Rc::downgrade(&client), widget.downgrade());
            toast.connect_button_clicked(move |_| {
                let (Some(client), Some(widget)) = (client.upgrade(), widget.upgrade()) else {
                    return;
                };
                let json = json.clone();
                glib::spawn_future_local(async move {
                    if let Err(error) = client.import(&json).await {
                        show_error(&widget, &tr("Could not restore the preset"), &cause(&error));
                    }
                });
            });
            presets.toasts.add_toast(toast);
        });
    }

    /// A file dialog for preset files, opening in Downloads.
    fn file_dialog(title: &str) -> gtk::FileDialog {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr("BigSound presets")));
        filter.add_pattern(PATTERN);
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(title)
            .filters(&filters)
            .modal(true)
            .build();
        if let Some(downloads) =
            glib::user_special_dir(glib::UserDirectory::Downloads).filter(|path| path.is_dir())
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
        }
        dialog
    }

    /// Choose a preset file and add it to My presets.
    pub fn import(self: &Rc<Self>, opener: &gtk::Widget) {
        let Some(window) = opener.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let presets = Rc::downgrade(self);
        let opener = opener.clone();
        glib::spawn_future_local(async move {
            let dialog = Self::file_dialog(&tr("Import preset"));
            let file = dialog.open_future(Some(&window)).await;
            opener.grab_focus();
            let (Ok(file), Some(presets)) = (file, presets.upgrade()) else {
                return;
            };
            let Some(client) = presets.client.upgrade() else {
                return;
            };
            let shown = file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default();
            let read = async {
                let size = file
                    .query_info_future(
                        "standard::size",
                        gio::FileQueryInfoFlags::NONE,
                        glib::Priority::DEFAULT,
                    )
                    .await
                    .ok()?
                    .size();
                if size > PRESET_LIMIT {
                    return None;
                }
                // The daemon reads it: a SOFA file in it can be larger than
                // a D-Bus message.
                let path = file.path()?;
                let opened = gio::spawn_blocking(move || std::fs::File::open(path))
                    .await
                    .ok()?
                    .ok()?;
                Some(zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened)))
            };
            let imported = match read.await {
                Some(opened) => client.import_file(opened).await,
                None => {
                    return presets.refuse(&shown, &opener);
                }
            };
            match imported {
                Ok(name) => {
                    presets.toast(&tr("“{name}” imported to My presets").replace("{name}", &name))
                }
                Err(error) if invalid_file(&error) => presets.refuse(&shown, &opener),
                Err(error) => show_error(&opener, &tr("Could not import the preset"), &cause(&error)),
            }
        });
    }

    /// Say the file `shown` holds no preset, and offer another.
    fn refuse(self: &Rc<Self>, shown: &str, opener: &gtk::Widget) {
        let alert = Alert::new(
            Some(opener),
            Some(&tr("Could not import")),
            Some(
                &tr("“{file}” is not a BigSound preset or is damaged. Choose another file.")
                    .replace("{file}", shown),
            ),
        );
        alert.add_response("close", &tr("Close"));
        alert.add_response("again", &tr("Choose another"));
        alert.set_response_appearance("again", adw::ResponseAppearance::Suggested);
        alert.set_default_response(Some("again"));
        alert.set_close_response("close");
        let presets = Rc::downgrade(self);
        let opener = opener.downgrade();
        alert.choose(move |response| {
            let (Some(presets), Some(opener)) = (presets.upgrade(), opener.upgrade()) else {
                return;
            };
            if response == "again" {
                presets.import(&opener);
            } else {
                opener.grab_focus();
            }
        });
    }

    /// Ask what to export, the settings in use or a preset, then export it.
    pub fn export_menu(self: &Rc<Self>, opener: &gtk::Widget) {
        let names = self.state.borrow().user_profiles.clone();
        // Without presets there is nothing to choose from.
        if names.is_empty() {
            return self.export(None, opener);
        }
        let alert = Alert::new(Some(opener), Some(&tr("Export preset")), None);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(&tr("What to export"))]);
        let mut first: Option<gtk::CheckButton> = None;
        let mut choices = Vec::new();
        let preset = gio::ThemedIcon::new(targets::PRESET_ICON);
        for (name, icon) in std::iter::once((None, targets::equalizer_icon())).chain(
            names
                .iter()
                .map(|name| (Some(name.clone()), preset.clone())),
        ) {
            let title = name.clone().unwrap_or_else(|| tr("Current settings"));
            let check = gtk::CheckButton::builder()
                .valign(gtk::Align::Center)
                .build();
            check.set_group(first.as_ref());
            if first.is_none() {
                check.set_active(true);
            }
            first.get_or_insert_with(|| check.clone());
            // A preset's name as it is: a row's title is markup.
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title))
                .build();
            row.add_prefix(
                &gtk::Image::builder()
                    .gicon(&icon)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build(),
            );
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            list.append(&row);
            choices.push((name, check));
        }
        let heading = gtk::Label::builder()
            .label(tr("What to export"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let field = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        field.append(&heading);
        field.append(&list);
        alert.set_extra_child(Some(&field));
        alert.add_response("cancel", &tr("Cancel"));
        alert.add_response("export", &tr("Export"));
        alert.set_response_appearance("export", adw::ResponseAppearance::Suggested);
        alert.set_default_response(Some("export"));
        alert.set_close_response("cancel");
        let presets = Rc::downgrade(self);
        let opener = opener.downgrade();
        alert.choose(move |response| {
            let (Some(presets), Some(opener)) = (presets.upgrade(), opener.upgrade()) else {
                return;
            };
            if response != "export" {
                opener.grab_focus();
                return;
            }
            let chosen = choices
                .into_iter()
                .find(|(_, check)| check.is_active())
                .and_then(|(name, _)| name);
            presets.export(chosen, &opener);
        });
        // The focus opens on "What to export".
        if let Some(first) = &first {
            first.connect_map(|check| {
                check.grab_focus();
            });
        }
    }

    /// The file content of preset `name`, or of the settings in use, and
    /// the name it goes by.
    async fn content(
        &self,
        client: &Client,
        name: Option<String>,
    ) -> zbus::Result<(String, String)> {
        match name {
            Some(name) => {
                let json = client.profile(&name).await?;
                let profile: serde_json::Value = serde_json::from_str(&json)
                    .map_err(|error| zbus::Error::Failure(error.to_string()))?;
                Ok((name, file_json(client, file_fields(&profile)).await?))
            }
            None => {
                let (profile, mut params, hrtf) = {
                    let state = self.state.borrow();
                    (
                        state.profile.clone(),
                        state.parameters.clone(),
                        hrtf_json(&state),
                    )
                };
                params.remove("depth");
                let json = client.profile(&profile).await?;
                let base = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|profile| profile.get("base").cloned())
                    .ok_or_else(|| {
                        zbus::Error::Failure(tr("The profile in use names no target"))
                    })?;
                let name = tr("Current settings");
                let file = serde_json::json!({
                    "version": PRESET_VERSION,
                    "name": name,
                    "description": "User-saved profile",
                    "base": base,
                    "params": params,
                    "hrtf": hrtf,
                });
                Ok((name, file_json(client, file).await?))
            }
        }
    }

    /// Choose where preset `name` (the settings in use for `None`) goes,
    /// and write it there.
    fn export(self: &Rc<Self>, name: Option<String>, opener: &gtk::Widget) {
        let Some(window) = opener.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let presets = Rc::downgrade(self);
        let opener = opener.clone();
        glib::spawn_future_local(async move {
            let Some(this) = presets.upgrade() else {
                return;
            };
            let (shown, json) = match this.content(&client, name).await {
                Ok(content) => content,
                Err(error) => {
                    return show_error(&opener, &tr("Could not export the preset"), &cause(&error));
                }
            };
            drop(this);
            let dialog = Self::file_dialog(&tr("Export preset"));
            dialog.set_initial_name(Some(&format!("{shown}{EXTENSION}")));
            let file = dialog.save_future(Some(&window)).await;
            opener.grab_focus();
            let Ok(file) = file else {
                return;
            };
            // GIO writes beside the file and renames it into place.
            let written = file
                .replace_contents_future(
                    json.into_bytes(),
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                )
                .await;
            let Some(presets) = presets.upgrade() else {
                return;
            };
            match written {
                Ok(_) => {
                    let base = |file: &gio::File| {
                        file.basename()
                            .map(|name| name.display().to_string())
                            .unwrap_or_default()
                    };
                    let folder = file
                        .parent()
                        .map(|parent| base(&parent))
                        .unwrap_or_default();
                    presets.toast(
                        &tr("“{file}” exported to {folder}")
                            .replace("{file}", &base(&file))
                            .replace("{folder}", &folder),
                    );
                }
                Err((_, error)) => {
                    show_error(&opener, &tr("Could not export the preset"), error.message());
                }
            }
        });
    }
}
