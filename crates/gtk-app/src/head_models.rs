//! The Modelo de cabeça row of Ajustes avançados: the bundled head models
//! and the SOFA files loaded, and loading another one.
use crate::client::{send, Client};
use crate::daemon::{Command, State};
use crate::tr;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The Modelo de cabeça row: the bundled head models, the SOFA files
/// loaded, and, after a separator, "Load SOFA file…", which opens a file
/// dialog instead of being chosen.
pub struct HeadModels {
    pub row: adw::ComboRow,
    labels: gtk::StringList,
    /// The id of each model of the list, in order; the load item follows.
    ids: RefCell<Vec<String>>,
    /// The model in use, as the last state named it.
    current: RefCell<String>,
    /// A SOFA file is being loaded.
    loading: Cell<bool>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl HeadModels {
    pub fn new(client: &Weak<Client>, updating: &Rc<Cell<bool>>) -> Rc<Self> {
        let labels = gtk::StringList::new(&[]);
        let row = adw::ComboRow::builder()
            .title(tr("Head model (HRTF)"))
            .subtitle(head_model_subtitle())
            .model(&labels)
            .factory(&head_model_factory(None))
            .list_factory(&head_model_factory(Some(labels.clone())))
            .build();
        let models = Rc::new(HeadModels {
            row,
            labels,
            ids: RefCell::new(Vec::new()),
            current: RefCell::new(String::new()),
            loading: Cell::new(false),
            client: client.clone(),
            updating: updating.clone(),
        });
        let weak = Rc::downgrade(&models);
        models.row.connect_selected_notify(move |row| {
            let Some(models) = weak.upgrade() else {
                return;
            };
            if models.updating.get() {
                return;
            }
            let id = models.ids.borrow().get(row.selected() as usize).cloned();
            match id {
                Some(id) => {
                    row.set_subtitle(&head_model_subtitle());
                    send(&models.client, row, Command::HeadModel(id));
                }
                None => {
                    models.select_current();
                    models.load();
                }
            }
        });
        models
    }

    /// Show the models of `state`, the one in use selected; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State) {
        let ids: Vec<String> = state.head_models.iter().map(|(id, _)| id.clone()).collect();
        if *self.ids.borrow() != ids {
            let mut labels: Vec<String> = state
                .head_models
                .iter()
                .map(|(id, name)| match id.as_str() {
                    "Neumann KU100" => tr("Neumann KU100 (default)"),
                    _ if id.starts_with("sofa:") => tr("Own file: {name}").replace("{name}", name),
                    _ => name.clone(),
                })
                .collect();
            labels.push(tr("Load SOFA file…"));
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.labels.splice(0, self.labels.n_items(), &labels);
            *self.ids.borrow_mut() = ids;
        }
        *self.current.borrow_mut() = state.head_model.clone();
        self.select_current();
    }

    fn select_current(&self) {
        let index = self
            .ids
            .borrow()
            .iter()
            .position(|id| *id == *self.current.borrow());
        if let Some(index) = index {
            let updating = self.updating.replace(true);
            self.row.set_selected(index as u32);
            self.updating.set(updating);
        }
    }

    /// Choose a SOFA file and make it the head model. The focus comes back
    /// to the row when the dialog closes; the subtitle says how it goes.
    fn load(self: &Rc<Self>) {
        let Some(window) = self.row.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if self.loading.get() {
            return;
        }
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr("SOFA files")));
        filter.add_suffix("sofa");
        let dialog = crate::file_dialog(&tr("Load SOFA file"), &filter);
        let models = Rc::clone(self);
        glib::spawn_future_local(async move {
            let file = dialog.open_future(Some(&window)).await;
            models.row.grab_focus();
            if let Ok(file) = file {
                models.load_file(&file).await;
            }
        });
    }

    /// Have the daemon make SOFA file `file` the head model, and say how
    /// it went.
    async fn load_file(self: &Rc<Self>, file: &gio::File) {
        let shown = file
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        // The daemon takes the file by its path.
        let Some(path) = file
            .path()
            .and_then(|path| path.to_str().map(str::to_string))
        else {
            return self.refuse(
                &tr("“{file}” is not a file on this computer. Choose a SOFA file saved here.")
                    .replace("{file}", &shown),
                &file.uri(),
            );
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        self.loading.set(true);
        self.tell(&tr("Building the head model from “{file}”…").replace("{file}", &shown));
        let loaded = client.load_head_model(&path).await;
        self.loading.set(false);
        self.row.set_subtitle(&head_model_subtitle());
        match loaded {
            Ok(_) => crate::announce(
                &self.row,
                &tr("Head model “{file}” in use").replace("{file}", &shown),
            ),
            Err(zbus::Error::FDO(error)) if matches!(*error, zbus::fdo::Error::InvalidArgs(_)) => {
                self.refuse(
                    &tr("“{file}” is not a SOFA file of head measurements BigSound can use.")
                        .replace("{file}", &shown),
                    &crate::cause(&zbus::Error::FDO(error)),
                );
            }
            Err(error) => crate::show_error(
                &self.row,
                &tr("Could not load the SOFA file"),
                &crate::cause(&error),
            ),
        }
    }

    /// Say the SOFA file chosen was not loaded, `body` saying why in words
    /// and `reason` as the daemon put it, and offer another.
    fn refuse(self: &Rc<Self>, body: &str, reason: &str) {
        let models = Rc::downgrade(self);
        crate::refuse_file(
            self.row.upcast_ref(),
            &tr("Could not load the SOFA file"),
            body,
            reason,
            move || {
                if let Some(models) = models.upgrade() {
                    models.load();
                }
            },
        );
    }

    /// Say `text` in the subtitle, which is markup, and to a screen reader.
    fn tell(&self, text: &str) {
        self.row.set_subtitle(&glib::markup_escape_text(text));
        crate::announce(&self.row, text);
    }
}

fn head_model_subtitle() -> String {
    tr("Measurements used in Natural and Intense. Changing it pauses the sound for a moment.")
}

/// The widgets of `item`: the model's name and, in the `listed` choices, a
/// check mark after it and a separator above it.
fn head_model_item(item: &gtk::ListItem, listed: bool) {
    let line = gtk::Box::builder().spacing(6).build();
    line.append(&gtk::Label::builder().xalign(0.0).hexpand(true).build());
    if !listed {
        item.set_child(Some(&line));
        return;
    }
    let check = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    item.bind_property("selected", &check, "opacity")
        .transform_to(|_, selected: bool| Some(f64::from(u8::from(selected))))
        .sync_create()
        .build();
    line.append(&check);
    let child = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    child.append(
        &gtk::Separator::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    child.append(&line);
    item.set_child(Some(&child));
}

/// The head models in full, so the row's subtitle wraps instead of the
/// model shortening; in the `list` of `labels`, a check mark on the model
/// in use and a separator above the last item, which loads a SOFA file.
fn head_model_factory(list: Option<gtk::StringList>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let listed = list.is_some();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            head_model_item(item, listed);
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        item.set_accessible_label(&text);
        let Some(child) = item.child() else {
            return;
        };
        let line = match &list {
            Some(labels) => {
                let separator = child.first_child();
                if let Some(separator) = &separator {
                    separator.set_visible(item.position() + 1 == labels.n_items());
                }
                separator.and_then(|separator| separator.next_sibling())
            }
            None => Some(child),
        };
        if let Some(label) = line
            .and_then(|line| line.first_child())
            .and_downcast::<gtk::Label>()
        {
            label.set_text(&text);
        }
    });
    factory
}
