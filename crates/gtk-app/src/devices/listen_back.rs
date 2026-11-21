//! Ouvir o microfone, in a microphone's ⌄ on Microfones, and "Ouvir como
//! estou soando" on Início and Falar: while it is on, the microphone app's `listen-back`
//! plays the microphone through the output in use two seconds late. Turning it off, the microphone going (its strip
//! goes with it) and the window closing close the command's input, on
//! which it stops; the window's exit closes that input too, a crash
//! included.
use crate::controls::switch_row;
use crate::tr;
use bigsound_core::tool;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the row says while it is off and nothing went wrong.
fn warning() -> String {
    tr("Plays it 2 s later through the output in use. Use headphones: on speakers the sound goes back into the microphone.")
}

/// What turns it on and off: Microfones' switch in its row, or the
/// button of Início and Falar, which says why it stopped on a line of its
/// own.
enum Control {
    Switch(gtk::Switch),
    Button(gtk::ToggleButton, gtk::Label, String),
}

pub(crate) struct ListenBack {
    /// Microfones' row; the button's owner places the button instead.
    pub(super) row: adw::ActionRow,
    control: Control,
    /// The microphone's `node.name`.
    microphone: RefCell<String>,
    /// The command playing the microphone back, and the task that waits
    /// for it.
    running: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
    updating: Cell<bool>,
}

impl ListenBack {
    /// The row with its switch.
    pub(crate) fn new() -> Rc<Self> {
        let switch = gtk::Switch::new();
        let row = switch_row(&switch, &tr("Listen to the microphone"), &warning());
        let listen = Self::with(row, Control::Switch(switch.clone()));
        let weak = Rc::downgrade(&listen);
        switch.connect_active_notify(move |switch| {
            if let Some(listen) = weak.upgrade() {
                listen.turned(switch.is_active());
            }
        });
        listen
    }

    /// "Ouvir como estou soando", "Parar de ouvir" while on, with the line
    /// that says why it stopped.
    pub(crate) fn button() -> Rc<Self> {
        Self::button_saying(tr("Hear how I sound"))
    }

    /// The same button as "Ouvir", for a row that says the rest.
    pub(crate) fn short_button() -> Rc<Self> {
        Self::button_saying(tr("Listen"))
    }

    fn button_saying(off: String) -> Rc<Self> {
        let button = gtk::ToggleButton::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("audio-headphones-symbolic")
                    .label(&off)
                    .build(),
            )
            .halign(gtk::Align::Start)
            .tooltip_text(warning())
            .build();
        let said = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .visible(false)
            .css_classes(["dim-label", "caption"])
            .build();
        let control = Control::Button(button.clone(), said, off);
        let listen = Self::with(adw::ActionRow::new(), control);
        let weak = Rc::downgrade(&listen);
        button.connect_toggled(move |button| {
            if let Some(listen) = weak.upgrade() {
                listen.label_button(button);
                listen.turned(button.is_active());
            }
        });
        listen
    }

    fn with(row: adw::ActionRow, control: Control) -> Rc<Self> {
        Rc::new(ListenBack {
            row,
            control,
            microphone: RefCell::default(),
            running: RefCell::default(),
            updating: Cell::new(false),
        })
    }

    /// The button and its line, for the owner of [`ListenBack::button`]
    /// to place.
    pub(crate) fn button_parts(&self) -> Option<(&gtk::ToggleButton, &gtk::Label)> {
        match &self.control {
            Control::Button(button, said, _) => Some((button, said)),
            Control::Switch(_) => None,
        }
    }

    fn label_button(&self, button: &gtk::ToggleButton) {
        let (Control::Button(_, _, off), Some(content)) = (
            &self.control,
            button.child().and_downcast::<adw::ButtonContent>(),
        ) else {
            return;
        };
        if button.is_active() {
            content.set_label(&tr("Stop listening"));
        } else {
            content.set_label(off);
        }
    }

    /// The person turned it on or off.
    fn turned(self: &Rc<Self>, on: bool) {
        if self.updating.get() {
            return;
        }
        if on {
            self.start();
        } else {
            self.stop();
            self.say(None);
        }
    }

    /// Why playing back stopped, or `None` for the row's warning.
    fn say(&self, said: Option<&str>) {
        match &self.control {
            Control::Switch(_) => self
                .row
                .set_subtitle(&said.map_or_else(warning, str::to_owned)),
            Control::Button(_, line, _) => {
                line.set_visible(said.is_some());
                line.set_text(said.unwrap_or_default());
            }
        }
    }

    fn control(&self) -> &gtk::Widget {
        match &self.control {
            Control::Switch(switch) => switch.upcast_ref(),
            Control::Button(button, ..) => button.upcast_ref(),
        }
    }

    /// Show the microphone `name`, called `device`; another microphone
    /// than the one playing back stops it.
    pub(crate) fn show(&self, name: &str, device: &str) {
        if *self.microphone.borrow() != name {
            self.stop();
            self.set_active(false);
            name.clone_into(&mut self.microphone.borrow_mut());
        }
        // A row, or a button's content, names the control by a relation
        // that outranks its own name.
        let control = self.control();
        control.reset_relation(gtk::AccessibleRelation::LabelledBy);
        control.update_property(&[gtk::accessible::Property::Label(
            &tr("Listen to {device}").replace("{device}", device),
        )]);
    }

    fn set_active(&self, active: bool) {
        self.updating.set(true);
        match &self.control {
            Control::Switch(switch) => big_gtk_kit::switch::set_active(switch, active),
            Control::Button(button, ..) => {
                button.set_active(active);
                self.label_button(button);
            }
        }
        self.updating.set(false);
    }

    /// Start playing the microphone back.
    fn start(self: &Rc<Self>) {
        self.stop();
        let microphone = self.microphone.borrow().clone();
        let started = tool::beside(tool::MICROPHONE_CLI)
            .map_err(|error| error.to_string())
            .and_then(|program| {
                let argv = [
                    program.as_os_str(),
                    "listen-back".as_ref(),
                    microphone.as_ref(),
                ];
                let flags = gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDERR_PIPE;
                gio::Subprocess::newv(&argv, flags).map_err(|error| error.message().to_owned())
            });
        let command = match started {
            Ok(command) => command,
            Err(cause) => return self.stopped(&cause),
        };
        self.say(None);
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local({
            let command = command.clone();
            async move {
                let waited = command.wait_future().await;
                let said = match command.stderr_pipe() {
                    Some(pipe) => pipe
                        .read_bytes_future(64 * 1024, glib::Priority::DEFAULT)
                        .await
                        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                        .unwrap_or_default(),
                    None => String::new(),
                };
                let Some(listen) = weak.upgrade() else {
                    return;
                };
                listen.running.replace(None);
                let cause = match waited {
                    Err(error) => error.message().to_owned(),
                    Ok(()) if said.is_empty() => {
                        tr("The microphone app stopped without saying why")
                    }
                    Ok(()) => said.strip_prefix("error: ").unwrap_or(&said).to_owned(),
                };
                listen.stopped(&cause);
            }
        });
        self.running.replace(Some((task, command)));
    }

    /// Stop playing back: the command's input closes, on which it stops.
    fn stop(&self) {
        if let Some((task, command)) = self.running.take() {
            task.abort();
            if let Some(input) = command.stdin_pipe() {
                // Closing a pipe does not block; a failure leaves the
                // command to stop with the window.
                let _ = input.close(gio::Cancellable::NONE);
            }
        }
    }

    /// Playing back stopped on its own for `cause`: the control goes off,
    /// and says why until it is turned on again.
    fn stopped(&self, cause: &str) {
        self.set_active(false);
        let said = tr("Stopped: {cause}").replace("{cause}", cause);
        self.say(Some(&said));
        crate::announce(self.control(), &said);
    }
}

impl Drop for ListenBack {
    fn drop(&mut self) {
        self.stop();
    }
}
