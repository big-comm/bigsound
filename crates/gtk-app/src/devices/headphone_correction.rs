//! "Correct my headphones", in the ⌄ of the output in use on Sound outputs: the person
//! imports the ParametricEQ.txt autoeq.app makes for their headphone model
//! (Equalizer APO format), which BigSound plays on that output; the row
//! says what it applies, turns it off and on, and removes it.
use crate::client::{Client, Command, Correction};
use crate::tr;
use big_gtk_kit::file_dialog::{self, FileRequest};
use bigsound_core::correction::Headphone;
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// What the row says while there is no correction.
fn invitation() -> String {
    tr("Import the ParametricEQ.txt file that autoeq.app makes for your headphone model")
}

/// What the row says of `headphone`.
fn summary(headphone: &Headphone) -> String {
    if headphone.off {
        return tr("Correction for {name} kept, turned off").replace("{name}", &headphone.name);
    }
    let count = headphone.filters.len();
    gettextrs::ngettext(
        "Correction for {name} applied · {count} filter",
        "Correction for {name} applied · {count} filters",
        u32::try_from(count).unwrap_or(u32::MAX),
    )
    .replace("{name}", &headphone.name)
    .replace("{count}", &count.to_string())
}

pub(super) struct HeadphoneCorrection {
    pub(super) row: adw::ActionRow,
    import: gtk::Button,
    switch: gtk::Switch,
    remove: gtk::Button,
    /// The name of the output it shows, for the controls' names.
    device: RefCell<String>,
    client: Weak<Client>,
    updating: Cell<bool>,
}

impl HeadphoneCorrection {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        let row = adw::ActionRow::builder()
            .title(tr("Correct my headphones"))
            .subtitle(invitation())
            .use_markup(false)
            .build();
        row.set_subtitle_lines(3);
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text(tr("Remove the correction"))
            .css_classes(["flat"])
            .build();
        let import = gtk::Button::builder()
            .label(tr("Import…"))
            .valign(gtk::Align::Center)
            .build();
        row.add_suffix(&import);
        row.add_suffix(&remove);
        row.add_suffix(&switch);
        let correction = Rc::new(HeadphoneCorrection {
            row,
            import,
            switch,
            remove,
            device: RefCell::default(),
            client: client.clone(),
            updating: Cell::new(false),
        });
        correction.connect();
        correction
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.import.connect_clicked(move |_| {
            if let Some(correction) = weak.upgrade() {
                correction.choose();
            }
        });
        let weak = Rc::downgrade(self);
        self.switch.connect_active_notify(move |switch| {
            let Some(correction) = weak.upgrade() else {
                return;
            };
            if !correction.updating.get() {
                let command = Command::Correct(None, Correction::Play(switch.is_active()));
                crate::client::send(&correction.client, switch, command);
            }
        });
        let weak = Rc::downgrade(self);
        self.remove.connect_clicked(move |_| {
            if let Some(correction) = weak.upgrade() {
                // Import takes the focus the button leaves: the switch hides
                // once the correction is gone.
                correction.import.grab_focus();
                let command = Command::Correct(None, Correction::Remove);
                crate::client::send(&correction.client, &correction.row, command);
            }
        });
    }

    /// Show the correction of the output named `device`, shown only while
    /// it is in use: the state tells only of that one.
    pub(super) fn show(&self, in_use: bool, device: &str, state: &State) {
        self.updating.set(true);
        self.row.set_visible(in_use);
        device.clone_into(&mut self.device.borrow_mut());
        let original = state.profile == crate::targets::ORIGINAL;
        let headphone = state.headphone.as_ref();
        self.row.set_subtitle(&match (headphone, original) {
            (_, true) => {
                tr("Original sound plays no correction; choose another optimization to use one")
            }
            (Some(headphone), false) => summary(headphone),
            (None, false) => invitation(),
        });
        self.import.set_sensitive(!original);
        self.import.set_label(&if headphone.is_some() {
            tr("Replace…")
        } else {
            tr("Import…")
        });
        // A button names itself by its label, a relation that outranks
        // the name given here.
        self.import
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.import
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Import a headphone correction for {device}").replace("{device}", device),
            )]);
        self.switch.set_visible(headphone.is_some());
        self.switch.set_sensitive(!original);
        big_gtk_kit::switch::set_active(
            &self.switch,
            headphone.is_some_and(|headphone| !headphone.off),
        );
        self.switch
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Play the headphone correction on {device}").replace("{device}", device),
            )]);
        self.remove.set_visible(headphone.is_some());
        // Under Original sound it rests with Import, which its click focuses.
        self.remove.set_sensitive(!original);
        self.remove
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Remove the headphone correction of {device}").replace("{device}", device),
            )]);
        self.updating.set(false);
    }

    /// Choose a file and import it; a refused one offers another choice.
    fn choose(self: &Rc<Self>) {
        let Some(window) = self.row.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let weak = Rc::downgrade(self);
        // The output the picker opened for, and its name, whichever plays when
        // it returns.
        let output = self.client.upgrade().and_then(|client| client.output_key());
        let device = self.device.borrow().clone();
        glib::spawn_future_local(async move {
            let request = crate::from_downloads(
                FileRequest::open_file()
                    .titled(tr("Import a headphone correction"))
                    .offering_suffixes(tr("Headphone corrections (Equalizer APO)"), &["txt"]),
            );
            let file = file_dialog::present_future(Some(&window), request).await;
            let Some(correction) = weak.upgrade() else {
                return;
            };
            correction.import.grab_focus();
            let Ok(Some(file)) = file else {
                return;
            };
            let shown = file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default();
            match file.path() {
                Some(path) => correction.import_file(output, &device, path, &shown).await,
                None => correction.refuse(
                    &shown,
                    &tr("{uri} is not a file on this computer.").replace("{uri}", &file.uri()),
                ),
            }
        });
    }

    async fn import_file(
        self: &Rc<Self>,
        output: Option<String>,
        device: &str,
        path: PathBuf,
        shown: &str,
    ) {
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let command = Command::Correct(output, Correction::Import(path));
        match client.call(vec![command]).await {
            Ok(()) => crate::announce(
                &self.import,
                &tr("Headphone correction applied on {device}").replace("{device}", device),
            ),
            Err(error) if error.refused() => self.refuse(shown, &crate::cause(&error)),
            Err(error) => crate::show_error(
                &self.import,
                &tr("Could not import the headphone correction"),
                &crate::cause(&error),
            ),
        }
    }

    /// Say that `shown`, the file chosen, cannot correct the headphones,
    /// and why; "Choose another" opens the dialog again.
    fn refuse(self: &Rc<Self>, shown: &str, reason: &str) {
        let weak = Rc::downgrade(self);
        crate::refuse_file(
            self.import.upcast_ref(),
            &tr("Could not import the headphone correction"),
            &tr("“{file}” is not an Equalizer APO correction BigSound can play.")
                .replace("{file}", shown),
            reason,
            move || {
                if let Some(correction) = weak.upgrade() {
                    correction.choose();
                }
            },
        );
    }
}
