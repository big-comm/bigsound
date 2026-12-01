//! Presets: saving the settings in use under a name, renaming, deleting
//! once the person confirms, and moving presets in and out of the computer
//! as `*.bigsound.json` files.
use crate::client::{Client, Command, Failure};
use crate::{announce, cause, refuse_file, show_error, targets, tr};
use big_gtk_kit::alert::Alert;
use big_gtk_kit::file_dialog::{self, FileRequest};
use bigsound_core::Error;
use bigsound_core::presets::check_preset_name;
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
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

/// The window's primary menu: the presets, the two ways to get help, About.
pub fn main_menu() -> gtk::Popover {
    menu(&[
        &[
            (tr("Save as profile…"), "win.save-preset"),
            (tr("Import profile…"), "win.import-preset"),
            (tr("Export profile…"), "win.export-preset"),
        ],
        &[
            (tr("What is happening?…"), "win.troubleshoot"),
            (tr("Support report…"), "win.diagnostic-report"),
        ],
        &[(tr("About BigSound"), "win.about")],
    ])
}

/// What is wrong with `name` for a preset, if anything, by the preset name
/// rule of [`check_preset_name`]; `except` is the name being renamed.
fn name_problem(state: &State, name: &str, except: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        Some(tr("Give the profile a name"))
    } else if check_preset_name(name).is_err() {
        // The field holds no more characters than the rule takes: what is
        // left is a control character.
        Some(tr("The name cannot have line breaks or tabs"))
    } else if name != except && state.profiles.iter().any(|taken| taken == name) {
        Some(tr("A profile with this name already exists"))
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
    entry.update_property(&[gtk::accessible::Property::Label(&tr("Profile name"))]);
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

/// Why a profile file was refused, `said` in English by BigSound's reader,
/// in the person's words; the reader's own words go to the log.
fn import_refusal(said: &str) -> String {
    eprintln!("bigsound-app: profile file refused: {said}");
    if said.starts_with("not a BigSound preset") {
        tr("The file is damaged or is not a BigSound profile.")
    } else if said.ends_with("from a newer BigSound") {
        tr("The file was saved by a newer BigSound. Update BigSound to import it.")
    } else if said.starts_with("a preset file holds at most") {
        tr("The file is larger than a BigSound profile can be.")
    } else {
        tr("The file holds settings this BigSound cannot use.")
    }
}

/// The first "My preset N" no profile takes.
fn next_name(state: &State) -> String {
    (1..)
        .map(|n| tr("My profile {number}").replace("{number}", &n.to_string()))
        .find(|name| !state.profiles.contains(name))
        .expect("a free number")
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
            if response == "accept"
                && let Some(entry) = field_entry.upgrade()
            {
                done(entry.text().trim().to_string());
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
            &tr("Save as profile"),
            Some(&tr(
                "Keeps the optimization, the depth, the quick and advanced settings, the equalizer and the depth simulation. Volumes and devices are left out.",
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
                                &tr("Profile “{name}” saved and in use on {device}")
                                    .replace("{name}", &name)
                                    .replace("{device}", &device),
                            );
                        }
                        Err(error) => {
                            show_error(&widget, &tr("Could not save the profile"), &cause(&error));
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
            &tr("Rename profile"),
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
                        show_error(&widget, &tr("Could not rename the profile"), &cause(&error));
                    }
                });
            },
        );
    }

    /// Ask over `opener` before deleting preset `name`, which cannot be
    /// undone, then delete it. A device playing it moves to the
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
                    show_error(&window, &tr("Could not delete the profile"), &cause(&error));
                }
            });
        });
    }

    /// `request` for preset files, titled `title`.
    fn file_request(request: FileRequest, title: &str) -> FileRequest {
        crate::from_downloads(
            request
                .titled(title)
                .offering(tr("BigSound profiles"), &[PATTERN]),
        )
    }

    /// Choose a preset file and add it to My presets.
    pub fn import(self: &Rc<Self>, opener: &gtk::Widget) {
        let Some(window) = opener.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let presets = Rc::downgrade(self);
        let opener = opener.clone();
        glib::spawn_future_local(async move {
            let request = Self::file_request(FileRequest::open_file(), &tr("Import profile"));
            let file = file_dialog::present_future(Some(&window), request).await;
            opener.grab_focus();
            let (Ok(Some(file)), Some(presets)) = (file, presets.upgrade()) else {
                return;
            };
            let Some(client) = presets.client.upgrade() else {
                return;
            };
            let shown = file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default();
            let Some(path) = file.path() else {
                let body = tr("Could not read “{file}”.").replace("{file}", &shown);
                let reason =
                    tr("{uri} is not a file on this computer.").replace("{uri}", &file.uri());
                return presets.refuse(&opener, &body, &reason);
            };
            // A preset file is read within its size limit, a SOFA file in it
            // included.
            match client.import_file(path).await {
                // Choose shows its tile, focused, and says it was imported.
                Ok(name) => opener
                    .activate_action("win.show-preset", Some(&name.to_variant()))
                    .expect("the window has the show-preset action"),
                Err(Failure::State(Error::Refused(said))) => {
                    let body =
                        tr("“{file}” is not a profile BigSound can use.").replace("{file}", &shown);
                    presets.refuse(&opener, &body, &import_refusal(&said));
                }
                Err(error) => {
                    show_error(&opener, &tr("Could not import the profile"), &cause(&error))
                }
            }
        });
    }

    /// Say the file chosen was not imported, `body` saying why in words and
    /// `reason` as BigSound or the system put it, and offer another.
    fn refuse(self: &Rc<Self>, opener: &gtk::Widget, body: &str, reason: &str) {
        let presets = Rc::downgrade(self);
        let again = opener.downgrade();
        refuse_file(
            opener,
            &tr("Could not import the profile"),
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
        let alert = Alert::new(Some(opener), Some(&tr("Export profile")), None);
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
    /// and write it there.
    fn export(&self, name: Option<String>, opener: &gtk::Widget) {
        let Some(window) = opener.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let opener = opener.clone();
        // The settings in use go out under the name Save as profile would
        // give them, which an import keeps: never one another choice wears.
        let shown = name
            .clone()
            .unwrap_or_else(|| next_name(&self.state.borrow()));
        glib::spawn_future_local(async move {
            let request = Self::file_request(
                FileRequest::save_file(format!("{shown}{EXTENSION}")),
                &tr("Export profile"),
            );
            let file = file_dialog::present_future(Some(&window), request).await;
            opener.grab_focus();
            let Ok(Some(file)) = file else {
                return;
            };
            let Some(path) = file.path() else {
                let reason =
                    tr("{uri} is not a file on this computer.").replace("{uri}", &file.uri());
                return show_error(&opener, &tr("Could not export the profile"), &reason);
            };
            match client.export_file(name, shown, path).await {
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
                Err(error) => {
                    show_error(&opener, &tr("Could not export the profile"), &cause(&error));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Save rests on what core's preset name rule refuses, and on a name
    /// another profile takes.
    #[test]
    fn name_problems_by_rule() {
        let state = State {
            profiles: vec!["Rock".into()],
            ..State::default()
        };
        let refused = |name: &str| name_problem(&state, name, "").is_some();
        for name in ["", "  ", "Primeira\nlinha", "Tab\there", "Rock", " Rock "] {
            assert!(refused(name), "{name:?}");
        }
        for name in ["Rock 2", " Rock 2 ", "Configurações atuais"] {
            assert!(!refused(name), "{name:?}");
        }
        assert_eq!(name_problem(&state, "Rock", "Rock"), None);
    }

    /// Each kind of file core's preset reader refuses, said in the
    /// window's words.
    #[test]
    fn import_refusals_worded() {
        let refusal = |json: &str| match bigsound_core::change::imported_profile(json) {
            Err(Error::Refused(said)) => import_refusal(&said),
            other => panic!("{json:.40}: {other:?}"),
        };
        let too_large = " ".repeat(bigsound_core::presets::PRESET_FILE_LIMIT + 1);
        let rows = [
            (
                r#"{"name": "x", "version": 99"#,
                "The file is damaged or is not a BigSound profile.",
            ),
            ("[]", "The file is damaged or is not a BigSound profile."),
            (
                r#"{"version": 99, "name": "x", "params": {}}"#,
                "The file was saved by a newer BigSound. Update BigSound to import it.",
            ),
            (
                &too_large,
                "The file is larger than a BigSound profile can be.",
            ),
            (
                r#"{"version": 1, "name": "x\n", "params": {}}"#,
                "The file holds settings this BigSound cannot use.",
            ),
        ];
        for (json, said) in rows {
            assert_eq!(refusal(json), said, "{json:.40}");
        }
    }
}
