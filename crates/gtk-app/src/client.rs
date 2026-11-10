//! The app's side of the daemon connection: it follows the daemon's state,
//! queues writes from the controls, and shows a status page in place of the
//! controls while the engine or the daemon is not ready.
use crate::daemon::{self, Command, State};
use crate::{show_bus_error, tr};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use zbus::Proxy;

/// Most writes waiting at once; more means the daemon has stopped answering.
const QUEUE_LIMIT: usize = 64;

/// What the window shows instead of the controls, and why.
pub enum Notice {
    Connecting,
    Unreachable(String),
    Starting,
    Failed(String),
    Missing(String),
    Masked,
}

impl Notice {
    /// `None` when the controls work: the engine runs and its sink exists.
    fn for_state(state: &State) -> Option<Self> {
        Some(match state.engine.as_str() {
            "running" if state.node_id != 0 => return None,
            "failed" => Notice::Failed(state.engine_detail.clone()),
            "missing" => Notice::Missing(state.engine_detail.clone()),
            "masked" => Notice::Masked,
            _ => Notice::Starting,
        })
    }
}

/// Why the engine stopped, from systemd's result.
fn engine_failure(detail: &str) -> String {
    match detail {
        "inactive" => tr("It was stopped."),
        "start-limit-hit" => tr("It failed to start several times in a row."),
        "exit-code" => tr("It exited with an error."),
        "signal" | "core-dump" => tr("It crashed."),
        "timeout" => tr("It did not start in time."),
        _ => tr("It stopped unexpectedly ({reason}).").replace("{reason}", detail),
    }
}

/// The parts of the window that follow the daemon.
pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub pages: gtk::Stack,
    pub status: adw::StatusPage,
    pub spinner: gtk::Spinner,
    pub command: gtk::Label,
    pub retry: gtk::Button,
    pub header_controls: Vec<gtk::Widget>,
    pub view_actions: Vec<gtk::gio::SimpleAction>,
    /// Shows a state on the controls.
    pub sync: Box<dyn Fn(&State)>,
    /// A close waits for accepted writes.
    pub closing: Cell<bool>,
}

impl Ui {
    pub fn show(&self, notice: Option<Notice>) {
        let Some(notice) = notice else {
            self.spinner.set_spinning(false);
            self.pages.set_visible_child_name("controls");
            self.show_header_controls(true);
            return;
        };
        let (icon, title, description, command, retry) = match notice {
            Notice::Connecting => (None, tr("Connecting to BigSound"), String::new(), None, false),
            Notice::Starting => (
                None,
                tr("Starting the audio engine"),
                tr("BigSound will be ready in a moment."),
                None,
                false,
            ),
            Notice::Unreachable(error) => (
                Some("dialog-warning-symbolic"),
                tr("BigSound service unavailable"),
                tr("The BigSound service did not answer: {error}. It starts again on its own; to start it now, run:")
                    .replace("{error}", &error),
                Some("systemctl --user start bigsound-daemon.service"),
                false,
            ),
            Notice::Failed(detail) => (
                Some("dialog-error-symbolic"),
                tr("The audio engine stopped"),
                format!(
                    "{} {}",
                    engine_failure(&detail),
                    tr("The system log has the details:")
                ),
                Some("journalctl --user -u bigsound-filter-chain.service"),
                true,
            ),
            Notice::Missing(detail) => (
                Some("dialog-error-symbolic"),
                tr("The audio engine is not installed"),
                tr("Its service, bigsound-filter-chain.service, is not available ({reason}). Reinstall BigSound, then try again.")
                    .replace("{reason}", &detail),
                None,
                true,
            ),
            Notice::Masked => (
                Some("action-unavailable-symbolic"),
                tr("The audio engine is turned off"),
                tr("Its service, bigsound-filter-chain.service, is masked. To turn it back on, run:"),
                Some("systemctl --user unmask bigsound-filter-chain.service"),
                false,
            ),
        };
        self.status.set_icon_name(icon);
        self.spinner.set_visible(icon.is_none());
        self.spinner.set_spinning(icon.is_none());
        self.spinner
            .update_property(&[gtk::accessible::Property::Label(&title)]);
        self.status.set_title(&title);
        self.status
            .set_description((!description.is_empty()).then_some(description.as_str()));
        self.command.set_visible(command.is_some());
        self.command.set_text(command.unwrap_or_default());
        self.retry.set_visible(retry);
        self.retry.set_sensitive(true);
        self.pages.set_visible_child_name("status");
        self.show_header_controls(false);
    }

    /// The profile reset and the view switcher act on the controls only.
    fn show_header_controls(&self, visible: bool) {
        for widget in &self.header_controls {
            widget.set_visible(visible);
        }
        for action in &self.view_actions {
            action.set_enabled(visible);
        }
    }
}

/// The app's side of the daemon connection. Widget closures hold it weakly.
pub struct Client {
    proxy: RefCell<Option<Proxy<'static>>>,
    /// Writes not handed to the daemon yet, in order.
    queue: RefCell<VecDeque<Command>>,
    /// Writes accepted from the controls and not finished.
    pending: Cell<usize>,
    writing: Cell<bool>,
    /// The state the daemon last confirmed.
    confirmed: RefCell<Option<State>>,
    /// Numbers the `GetState` requests; only the newest reply is shown.
    requests: Cell<u64>,
    ui: OnceCell<Ui>,
}

impl Client {
    pub fn new() -> Rc<Self> {
        Rc::new(Client {
            proxy: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            pending: Cell::new(0),
            writing: Cell::new(false),
            confirmed: RefCell::new(None),
            requests: Cell::new(0),
            ui: OnceCell::new(),
        })
    }

    /// The window parts follow this client from now on.
    pub fn attach(&self, ui: Ui) {
        if self.ui.set(ui).is_err() {
            unreachable!("one window per client");
        }
    }

    pub fn writes_pending(&self) -> bool {
        self.pending.get() > 0
    }

    pub fn ui(&self) -> &Ui {
        self.ui
            .get()
            .expect("the window is built before the client runs")
    }

    fn send(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, command: Command) {
        if self.queue.borrow().len() >= QUEUE_LIMIT {
            show_bus_error(widget, &tr("Audio controls are busy. Please try again."));
            return;
        }
        self.queue.borrow_mut().push_back(command);
        self.pending.set(self.pending.get() + 1);
        if !self.writing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).write());
        }
    }

    /// Hand the queued writes to the daemon in order, slider bursts
    /// coalesced, and show the state it confirms after each.
    async fn write(self: Rc<Self>) {
        loop {
            let batch: Vec<Command> = self.queue.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                self.writing.set(false);
                return;
            }
            let proxy = self.proxy.borrow().clone();
            for (job, completed) in daemon::coalesce(batch) {
                let mut error = None;
                let mut state = None;
                match &proxy {
                    Some(proxy) => {
                        for command in job {
                            if let Err(failure) = daemon::run(proxy, command).await {
                                error.get_or_insert_with(|| failure.to_string());
                            }
                        }
                        match daemon::state(proxy).await {
                            Ok(confirmed) => state = Some(confirmed),
                            Err(failure) => {
                                error.get_or_insert_with(|| failure.to_string());
                            }
                        }
                    }
                    None => error = Some(tr("BigSound service unavailable")),
                }
                self.finish(completed, state, error);
            }
        }
    }

    fn finish(&self, completed: usize, state: Option<State>, error: Option<String>) {
        let ui = self.ui();
        self.pending
            .set(self.pending.get().saturating_sub(completed));
        if let Some(error) = error {
            ui.closing.set(false);
            ui.window.set_cursor_from_name(None);
            show_bus_error(&ui.window, &error);
        }
        if let Some(state) = state {
            *self.confirmed.borrow_mut() = Some(state);
        }
        if self.pending.get() == 0 {
            // Without a fresh state, the last confirmed one replaces any
            // slider value the daemon never accepted.
            if let Some(state) = self.confirmed.borrow().as_ref() {
                self.present(state);
            }
            if ui.closing.get() {
                ui.window.set_cursor_from_name(None);
                ui.window.close();
            }
        }
    }

    fn present(&self, state: &State) {
        let ui = self.ui();
        (ui.sync)(state);
        ui.show(Notice::for_state(state));
    }

    async fn refresh(self: Rc<Self>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let request = self.requests.get() + 1;
        self.requests.set(request);
        let reply = daemon::state(&proxy).await;
        if self.requests.get() != request {
            return;
        }
        match reply {
            Ok(state) => {
                if self.pending.get() == 0 {
                    self.present(&state);
                }
                *self.confirmed.borrow_mut() = Some(state);
            }
            Err(error) => self.ui().show(Some(Notice::Unreachable(error.to_string()))),
        }
    }

    /// Connect, show the daemon's state and follow it: a new state after
    /// every `StateChanged`, and the service going away or coming back.
    pub async fn follow(self: Rc<Self>) {
        let proxy = match daemon::connect().await {
            Ok(proxy) => proxy,
            Err(error) => {
                self.ui().show(Some(Notice::Unreachable(error.to_string())));
                return;
            }
        };
        *self.proxy.borrow_mut() = Some(proxy.clone());
        let streams = async {
            let changes = proxy.receive_signal("StateChanged").await?;
            let owners = proxy.receive_owner_changed().await?;
            zbus::Result::Ok((changes, owners))
        };
        let (mut changes, mut owners) = match streams.await {
            Ok(streams) => streams,
            Err(error) => {
                self.ui().show(Some(Notice::Unreachable(error.to_string())));
                return;
            }
        };
        Rc::clone(&self).refresh().await;
        glib::spawn_future_local({
            let client = Rc::clone(&self);
            async move {
                while let Some(owner) = daemon::next(&mut owners).await {
                    if owner.is_some() {
                        Rc::clone(&client).refresh().await;
                    } else {
                        client.ui().show(Some(Notice::Unreachable(tr(
                            "The BigSound service stopped",
                        ))));
                    }
                }
            }
        });
        while daemon::next(&mut changes).await.is_some() {
            Rc::clone(&self).refresh().await;
        }
    }

    pub async fn start_engine(self: Rc<Self>) {
        let ui = self.ui();
        ui.retry.set_sensitive(false);
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        // Success shows as the engine's state changing.
        if let Err(error) = daemon::start_engine(&proxy).await {
            ui.retry.set_sensitive(true);
            show_bus_error(&ui.window, &error.to_string());
        }
    }
}

pub fn send(client: &Weak<Client>, widget: &impl IsA<gtk::Widget>, command: Command) {
    if let Some(client) = client.upgrade() {
        client.send(widget, command);
    }
}
