//! Ouvir o microfone, in a microphone's ⌄ on Entrada: while it is on, the
//! microphone app's `listen-back` plays the microphone through the output
//! in use two seconds late. Turning it off, the microphone going (its strip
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

pub(super) struct ListenBack {
    pub(super) row: adw::ActionRow,
    switch: gtk::Switch,
    /// The microphone's `node.name`.
    microphone: RefCell<String>,
    /// The command playing the microphone back, and the task that waits
    /// for it.
    running: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
    updating: Cell<bool>,
}

impl ListenBack {
    pub(super) fn new() -> Rc<Self> {
        let switch = gtk::Switch::new();
        let row = switch_row(&switch, &tr("Listen to the microphone"), &warning());
        let listen = Rc::new(ListenBack {
            row,
            switch,
            microphone: RefCell::default(),
            running: RefCell::default(),
            updating: Cell::new(false),
        });
        let weak = Rc::downgrade(&listen);
        listen.switch.connect_active_notify(move |switch| {
            let Some(listen) = weak.upgrade() else {
                return;
            };
            if listen.updating.get() {
                return;
            }
            if switch.is_active() {
                listen.start();
            } else {
                listen.stop();
                listen.row.set_subtitle(&warning());
            }
        });
        listen
    }

    /// Show the microphone `name`, called `device`; another microphone
    /// than the one playing back stops it.
    pub(super) fn show(&self, name: &str, device: &str) {
        if *self.microphone.borrow() != name {
            self.stop();
            self.set_active(false);
            name.clone_into(&mut self.microphone.borrow_mut());
        }
        // The row names its switch by a relation that outranks the
        // switch's own name.
        self.switch
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.switch
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Listen to {device}").replace("{device}", device),
            )]);
    }

    fn set_active(&self, active: bool) {
        self.updating.set(true);
        big_gtk_kit::switch::set_active(&self.switch, active);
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
        self.row.set_subtitle(&warning());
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

    /// Playing back stopped on its own for `cause`: the switch goes off,
    /// and the row says why until it is turned on again.
    fn stopped(&self, cause: &str) {
        self.set_active(false);
        let said = tr("Stopped: {cause}").replace("{cause}", cause);
        self.row.set_subtitle(&said);
        crate::announce(&self.switch, &said);
    }
}

impl Drop for ListenBack {
    fn drop(&mut self) {
        self.stop();
    }
}
