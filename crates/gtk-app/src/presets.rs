//! Presets: saving the settings in use under a name, renaming, deleting
//! once the person confirms, and moving presets in and out of the computer
//! as `*.bigsound.json` files.
use crate::client::Client;
use crate::daemon::{Command, State};
use crate::{announce, cause, open_for_daemon, refuse_file, show_error, targets, tr};
use big_gtk_kit::alert::Alert;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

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
        &[
            (tr("Diagnostic report…"), "win.diagnostic-report"),
            (tr("About BigSound"), "win.about"),
        ],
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

/// The field of a preset's name, holding `name`: the entry and, under it,
/// what is wrong with the name, which describes the entry.
fn name_field(name: &str) -> (gtk::Box, gtk::Entry, gtk::Label) {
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
    (field, entry, problem)
}

/// Show `wrong`, what is wrong with the name in `entry`, under it, and mark
/// the entry invalid; nothing while the name is right.
fn show_name_problem(entry: &gtk::Entry, problem: &gtk::Label, wrong: Option<&str>) {
    problem.set_visible(wrong.is_some());
    problem.set_text(wrong.unwrap_or_default());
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
}

/// What to export: the settings in use, chosen, then each preset of
/// `names`, as radio rows; each choice's preset name (none for the settings
/// in use) and its radio.
fn export_choices(names: &[String]) -> (gtk::Box, Vec<(Option<String>, gtk::CheckButton)>) {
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
    let field = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    field.append(
        &gtk::Label::builder()
            .label(tr("What to export"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    field.append(&list);
    (field, choices)
}

/// The first "My preset N" no profile takes.
fn next_name(state: &State) -> String {
    (1..)
        .map(|n| tr("My preset {number}").replace("{number}", &n.to_string()))
        .find(|name| !state.profiles.contains(name))
        .expect("a free number")
}

/// Have the daemon write the preset file of `name` ("" for the settings in
/// use, named `preset_name`), SOFA file included, to `path`. It fills a new
/// file beside `path`, which replaces it once complete and on disk, so a
/// failure leaves the old file whole. Why it failed, else.
async fn write_preset(
    client: &Client,
    name: &str,
    preset_name: &str,
    path: PathBuf,
) -> Result<(), String> {
    let partial = path.with_added_extension(format!("{}.part", std::process::id()));
    let created = {
        let partial = partial.clone();
        gio::spawn_blocking(move || {
            let file = std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(partial)?;
            let daemon = file.try_clone()?;
            Ok::<_, std::io::Error>((file, daemon))
        })
        .await
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .map_err(|error| error.to_string())?
    };
    let (file, daemon) = created;
    let written = client
        .export_file(
            name,
            preset_name,
            zbus::OwnedFd::from(OwnedFd::from(daemon)),
        )
        .await
        .map_err(|error| cause(&error));
    gio::spawn_blocking(move || {
        let published = written.and_then(|()| {
            file.sync_all()
                .and_then(|()| std::fs::rename(&partial, &path))
                .map_err(|error| error.to_string())
        });
        if published.is_err() {
            // The export's own failure is the one to report.
            let _ = std::fs::remove_file(&partial);
        }
        published
    })
    .await
    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The daemon refused the file's content, as opposed to not answering.
fn invalid_file(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::FDO(error) if matches!(**error, zbus::fdo::Error::InvalidArgs(_)))
}

/// The dialogs and files of presets.
pub struct Presets {
    state: Rc<RefCell<State>>,
    client: Weak<Client>,
}

impl Presets {
    pub fn new(state: &Rc<RefCell<State>>, client: &Weak<Client>) -> Rc<Self> {
        Rc::new(Presets {
            state: state.clone(),
            client: client.clone(),
        })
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
                    _ => presets.delete(&name, opener),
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
        let (field, entry, problem) = name_field(name);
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
            if let Some(alert) = weak.upgrade() {
                alert.set_response_enabled("accept", wrong.is_none());
            }
            show_name_problem(entry, &problem, wrong.as_deref());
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
                            // The tile of the preset shows it chosen.
                            announce(
                                &widget,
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

    /// Ask over `opener` before deleting preset `name`, which cannot be
    /// undone, then delete it. The daemon moves a device playing it to the
    /// target it was saved from.
    fn delete(&self, name: &str, opener: &gtk::Widget) {
        // Errors show on the window: the tile and its menu go with the preset.
        let Some(window) = opener.root() else {
            return;
        };
        let alert = Alert::new(
            Some(opener),
            Some(&tr("Delete “{name}”?").replace("{name}", name)),
            Some(&tr("Its settings are lost.")),
        );
        alert.add_response("cancel", &tr("Cancel"));
        alert.add_response("delete", &tr("Delete"));
        alert.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        let (client, name, opener) = (self.client.clone(), name.to_string(), opener.downgrade());
        alert.choose(move |response| {
            if response != "delete" {
                if let Some(opener) = opener.upgrade() {
                    opener.grab_focus();
                }
                return;
            }
            let Some(client) = client.upgrade() else {
                return;
            };
            glib::spawn_future_local(async move {
                if let Err(error) = client.call(vec![Command::DeleteProfile(name)]).await {
                    show_error(&window, &tr("Could not delete the preset"), &cause(&error));
                }
            });
        });
    }

    /// A file dialog for preset files.
    fn file_dialog(title: &str) -> gtk::FileDialog {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr("BigSound presets")));
        filter.add_pattern(PATTERN);
        crate::file_dialog(title, &filter)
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
            // The daemon reads the file: a SOFA file in it can be larger than
            // a D-Bus message. It refuses one too large with the limits.
            let imported = match open_for_daemon(&file).await {
                Ok(opened) => client.import_file(opened).await,
                Err(reason) => {
                    let body = tr("Could not read “{file}”.").replace("{file}", &shown);
                    return presets.refuse(&opener, &body, &reason);
                }
            };
            match imported {
                // Escolher shows its tile, focused, and says it was imported.
                Ok(name) => opener
                    .activate_action("win.show-preset", Some(&name.to_variant()))
                    .expect("the window has the show-preset action"),
                Err(error) if invalid_file(&error) => {
                    let body =
                        tr("“{file}” is not a preset BigSound can use.").replace("{file}", &shown);
                    presets.refuse(&opener, &body, &cause(&error));
                }
                Err(error) => {
                    show_error(&opener, &tr("Could not import the preset"), &cause(&error))
                }
            }
        });
    }

    /// Say the file chosen was not imported, `body` saying why in words and
    /// `reason` as the daemon or the system put it, and offer another.
    fn refuse(self: &Rc<Self>, opener: &gtk::Widget, body: &str, reason: &str) {
        let presets = Rc::downgrade(self);
        let again = opener.downgrade();
        refuse_file(
            opener,
            &tr("Could not import the preset"),
            body,
            reason,
            move || {
                if let (Some(presets), Some(opener)) = (presets.upgrade(), again.upgrade()) {
                    presets.import(&opener);
                }
            },
        );
    }

    /// Ask what to export, the settings in use or a preset, then export it.
    pub fn export_menu(self: &Rc<Self>, opener: &gtk::Widget) {
        let names = self.state.borrow().user_profiles.clone();
        // Without presets there is nothing to choose from.
        if names.is_empty() {
            return self.export(None, opener);
        }
        let alert = Alert::new(Some(opener), Some(&tr("Export preset")), None);
        let (field, choices) = export_choices(&names);
        let first = choices.first().map(|(_, check)| check.clone());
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

    /// Choose where preset `name` (the settings in use for `None`) goes,
    /// and have the daemon write it there.
    fn export(&self, name: Option<String>, opener: &gtk::Widget) {
        let Some(window) = opener.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let opener = opener.clone();
        glib::spawn_future_local(async move {
            let shown = name.clone().unwrap_or_else(|| tr("Current settings"));
            let dialog = Self::file_dialog(&tr("Export preset"));
            dialog.set_initial_name(Some(&format!("{shown}{EXTENSION}")));
            let file = dialog.save_future(Some(&window)).await;
            opener.grab_focus();
            let Ok(file) = file else {
                return;
            };
            let Some(path) = file.path() else {
                let reason =
                    tr("{uri} is not a file on this computer.").replace("{uri}", &file.uri());
                return show_error(&opener, &tr("Could not export the preset"), &reason);
            };
            // The settings in use take their name in the file from the window,
            // in the person's language; a preset keeps its own.
            let (name, preset_name) = match &name {
                Some(name) => (name.as_str(), ""),
                None => ("", shown.as_str()),
            };
            match write_preset(&client, name, preset_name, path).await {
                Ok(()) => {
                    let base = |file: &gio::File| {
                        file.basename()
                            .map(|name| name.display().to_string())
                            .unwrap_or_default()
                    };
                    let folder = file
                        .parent()
                        .map(|parent| base(&parent))
                        .unwrap_or_default();
                    announce(
                        &opener,
                        &tr("“{file}” exported to {folder}")
                            .replace("{file}", &base(&file))
                            .replace("{folder}", &folder),
                    );
                }
                Err(reason) => show_error(&opener, &tr("Could not export the preset"), &reason),
            }
        });
    }
}
