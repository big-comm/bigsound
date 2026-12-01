//! The "Depth simulation (HRTF)" row of Advanced settings: the bundled head models
//! and the SOFA files loaded, and loading another one.
use crate::client::{Client, Command, send};
use crate::tr;
use big_gtk_kit::file_dialog::{self, FileRequest};
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The "Depth simulation (HRTF)" row: the bundled head models, the SOFA files
/// loaded, and, after a separator, "Load your head measurements (SOFA)…", which opens a file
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
            .title(tr("Depth simulation (HRTF)"))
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
            labels.push(tr("Load your head measurements (SOFA)…"));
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
        let request = crate::from_downloads(
            FileRequest::open_file()
                .titled(tr("Load your head measurements (SOFA)"))
                .offering_suffixes(tr("Head measurements (SOFA)"), &["sofa"]),
        );
        let models = Rc::clone(self);
        glib::spawn_future_local(async move {
            let file = file_dialog::present_future(Some(&window), request).await;
            models.row.grab_focus();
            if let Ok(Some(file)) = file {
                models.load_file(&file).await;
            }
        });
    }

    /// Make SOFA file `file` the head model, building its impulse responses
    /// off the main loop, and say how it went.
    async fn load_file(self: &Rc<Self>, file: &gio::File) {
        let shown = file
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        // The builder reads the file by its path.
        let Some(path) = file.path() else {
            return self.refuse(
                &tr("“{file}” is not a file on this computer. Choose a head measurements file (SOFA) saved here.")
                    .replace("{file}", &shown),
                &file.uri(),
            );
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        self.loading.set(true);
        self.tell(&tr("Preparing the depth simulation from “{file}”…").replace("{file}", &shown));
        let loaded = client.call(vec![Command::LoadHeadModel(path)]).await;
        self.loading.set(false);
        self.row.set_subtitle(&head_model_subtitle());
        match loaded {
            Ok(_) => crate::announce(
                &self.row,
                &tr("Your head measurements “{file}” in use").replace("{file}", &shown),
            ),
            Err(error) if error.refused() => {
                self.refuse(
                    &tr("“{file}” is not a head measurements file (SOFA) BigSound can use.")
                        .replace("{file}", &shown),
                    &crate::cause(&error),
                );
            }
            Err(error) => crate::show_error(
                &self.row,
                &tr("Could not load the head measurements"),
                &crate::cause(&error),
            ),
        }
    }

    /// Say the SOFA file chosen was not loaded, `body` saying why in words
    /// and `reason` as the builder put it, and offer another.
    fn refuse(self: &Rc<Self>, body: &str, reason: &str) {
        let models = Rc::downgrade(self);
        crate::refuse_file(
            self.row.upcast_ref(),
            &tr("Could not load the head measurements"),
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
    tr("Measurements used in Soft, Natural and Intense. Changing it pauses the sound for a moment.")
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
