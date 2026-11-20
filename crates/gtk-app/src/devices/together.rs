//! "Tocar em mais de um lugar ao mesmo tempo…", under the outputs of Saída:
//! the outputs turn into check boxes, and the sound plays on every one
//! checked once there are two; "Acertar a sincronia" moves the others in
//! time against the output in use.
use crate::client::{self, Client, Command};
use crate::tr;
use bigsound_core::adjustments::SYNC_MS;
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// The value "Acertar a sincronia" shows, as `+20 ms`.
fn sync_text(ms: i32) -> String {
    tr("{ms} ms").replace("{ms}", &format!("{ms:+}"))
}

pub(super) struct Together {
    pub(super) group: adw::PreferencesGroup,
    entry: gtk::Button,
    /// The list holding "Acertar a sincronia" alone.
    sync: gtk::ListBox,
    scale: gtk::Scale,
    value: gtk::Label,
    single: gtk::Button,
    /// The person opened the check boxes, which stay until they go back to
    /// one place, even with one output checked.
    choosing: Cell<bool>,
    client: Weak<Client>,
    updating: Cell<bool>,
}

/// "Acertar a sincronia": its row, its slider and the value it shows.
fn sync_row() -> (adw::ActionRow, gtk::Scale, gtk::Label) {
    let scale = crate::scale::page_scale(
        gtk::Orientation::Horizontal,
        f64::from(*SYNC_MS.start()),
        f64::from(*SYNC_MS.end()),
        10.0,
    );
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_width_request(200);
    scale.set_valign(gtk::Align::Center);
    scale.add_mark(0.0, gtk::PositionType::Bottom, None);
    scale.update_property(&[gtk::accessible::Property::Label(&tr("Fix the sync"))]);
    let value = gtk::Label::builder()
        .width_chars(7)
        .xalign(1.0)
        .css_classes(["numeric"])
        .build();
    let sync = adw::ActionRow::builder()
        .title(tr("Fix the sync"))
        .subtitle(tr(
            "Positive plays the other places later; negative plays the output in use later",
        ))
        .build();
    sync.set_subtitle_lines(3);
    sync.add_suffix(&scale);
    sync.add_suffix(&value);
    (sync, scale, value)
}

impl Together {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        // Buttons rather than button rows: a screen reader finds an action
        // on a button, and none on an AdwButtonRow.
        let entry = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label(tr("Play on more than one place at once…"))
                    .icon_name("view-app-grid-symbolic")
                    .build(),
            )
            .halign(gtk::Align::Start)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(&tr(
            "Play on more than one place at once…",
        ))]);
        let (sync, scale, value) = sync_row();
        let single = gtk::Button::builder()
            .label(tr("Back to one place only"))
            .halign(gtk::Align::Start)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&sync);
        let group = adw::PreferencesGroup::new();
        group.add(&entry);
        group.add(&list);
        group.add(&single);
        let sync = list;
        let together = Rc::new(Together {
            group,
            entry,
            sync,
            scale,
            value,
            single,
            choosing: Cell::new(false),
            client: client.clone(),
            updating: Cell::new(false),
        });
        together.connect();
        together
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.scale.connect_value_changed(move |scale| {
            let Some(together) = weak.upgrade() else {
                return;
            };
            // Whole steps of the scale: f64 to i32 within SYNC_MS.
            #[expect(clippy::cast_possible_truncation, reason = "a value within SYNC_MS")]
            let ms = scale.value().round() as i32;
            together.value.set_text(&sync_text(ms));
            if !together.updating.get() {
                client::send(&together.client, scale, Command::Sync(ms));
            }
        });
        let weak = Rc::downgrade(self);
        self.single.connect_clicked(move |button| {
            if let Some(together) = weak.upgrade() {
                together.choosing.set(false);
                client::send(&together.client, button, Command::PlayTogether(Vec::new()));
            }
        });
    }

    /// Run `opened` when the person opens the check boxes.
    pub(super) fn connect_open(self: &Rc<Self>, opened: impl Fn() + 'static) {
        let weak = Rc::downgrade(self);
        self.entry.connect_clicked(move |_| {
            if let Some(together) = weak.upgrade() {
                together.choosing.set(true);
                opened();
            }
        });
    }

    /// Whether the outputs show check boxes: the person opened them, or the
    /// sound plays on several.
    pub(super) fn choosing(&self, state: &State) -> bool {
        self.choosing.get() || !state.multi_output.outputs.is_empty()
    }

    /// Show the entry under `outputs` outputs, or what plays on several
    /// with `checked` of them checked.
    pub(super) fn show(&self, state: &State, outputs: usize, checked: usize) {
        let choosing = self.choosing(state);
        self.group.set_visible(outputs >= 2 || choosing);
        self.entry.set_visible(!choosing);
        self.sync.set_visible(choosing && checked >= 2);
        self.single.set_visible(choosing);
        self.group.set_description(Some(&if !choosing {
            String::new()
        } else if checked >= 2 {
            tr("The sound may be a little out of sync between them; adjust it in Fix the sync")
        } else {
            tr("Choose 2 places or more")
        }));
        let ms = state.multi_output.sync_ms;
        self.updating.set(true);
        if (self.scale.value() - f64::from(ms)).abs() >= 0.5 {
            self.scale.set_value(f64::from(ms));
        }
        self.value.set_text(&sync_text(ms));
        self.updating.set(false);
    }
}
