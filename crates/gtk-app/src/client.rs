//! The app's side of the daemon connection: it follows the daemon's state,
//! queues writes from the controls, and shows a status page in place of the
//! controls until the daemon answers.
use crate::daemon::{self, Command, State};
use crate::targets::ORIGINAL;
use crate::{cause, show_error, tr};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use zbus::Proxy;

/// Most writes waiting at once; more means the daemon has stopped answering.
const QUEUE_LIMIT: usize = 64;

/// What the window shows instead of the controls, and why.
pub enum Notice {
    Connecting,
    Unreachable(String),
}

/// The parts of the window that follow the daemon.
pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub pages: gtk::Stack,
    pub status: adw::StatusPage,
    pub spinner: gtk::Spinner,
    /// Why the daemon did not answer, as text to copy.
    pub detail: gtk::Label,
    /// Starts the daemon and connects again.
    pub start: gtk::Button,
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
            self.enable_views(true);
            return;
        };
        let (icon, title, description, error) = match notice {
            Notice::Connecting => (None, tr("Connecting to BigSound"), None, None),
            Notice::Unreachable(error) => (
                Some("dialog-warning-symbolic"),
                tr("BigSound service unavailable"),
                Some(tr(
                    "The BigSound service did not answer. Start it to adjust the sound.",
                )),
                Some(error),
            ),
        };
        self.status.set_icon_name(icon);
        self.spinner.set_visible(icon.is_none());
        self.spinner.set_spinning(icon.is_none());
        self.spinner
            .update_property(&[gtk::accessible::Property::Label(&title)]);
        self.status.set_title(&title);
        // A status page's description is markup.
        self.status.set_description(
            description
                .map(|text| glib::markup_escape_text(&text))
                .as_deref(),
        );
        self.detail.set_visible(error.is_some());
        self.detail.set_text(error.as_deref().unwrap_or_default());
        self.start.set_visible(error.is_some());
        self.pages.set_visible_child_name("status");
        self.enable_views(false);
    }

    /// The shortcuts to the pages and the preset actions act on the
    /// controls only.
    fn enable_views(&self, enabled: bool) {
        for action in &self.view_actions {
            action.set_enabled(enabled);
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
    /// Tasks waiting for the queued writes to finish.
    settling: RefCell<Vec<Waker>>,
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
            settling: RefCell::new(Vec::new()),
            ui: OnceCell::new(),
        })
    }

    /// The window parts follow this client from now on.
    pub fn attach(self: &Rc<Self>, ui: Ui) {
        let client = Rc::downgrade(self);
        ui.start.connect_clicked(move |_| {
            if let Some(client) = client.upgrade() {
                client.start();
            }
        });
        if self.ui.set(ui).is_err() {
            unreachable!("one window per client");
        }
    }

    /// Ask the daemon for its state, which starts it through D-Bus
    /// activation, and show the state or why it did not answer.
    fn start(self: Rc<Self>) {
        self.ui().show(Some(Notice::Connecting));
        if self.proxy.borrow().is_some() {
            glib::spawn_future_local(self.refresh());
        } else {
            glib::spawn_future_local(self.follow());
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
            show_error(
                widget,
                &tr("Could not apply the change"),
                &tr("The BigSound service has not finished the earlier changes. Try again once it does."),
            );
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
                                error.get_or_insert_with(|| cause(&failure));
                            }
                        }
                        match daemon::state(proxy).await {
                            Ok(confirmed) => state = Some(confirmed),
                            Err(failure) => {
                                error.get_or_insert_with(|| cause(&failure));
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
            show_error(&ui.window, &tr("Could not apply the change"), &error);
        }
        if let Some(state) = state {
            *self.confirmed.borrow_mut() = Some(state);
        }
        if self.pending.get() == 0 {
            for waker in self.settling.take() {
                waker.wake();
            }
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

    /// Resolves once the writes queued so far have finished.
    async fn settled(&self) {
        poll_fn(|cx| {
            if self.pending.get() == 0 {
                Poll::Ready(())
            } else {
                self.settling.borrow_mut().push(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    fn connected(&self) -> zbus::Result<Proxy<'static>> {
        self.proxy
            .borrow()
            .clone()
            .ok_or_else(|| zbus::Error::Failure(tr("BigSound service unavailable")))
    }

    /// Run `commands` in order after the queued writes; the first failure
    /// stops them. The daemon announces the state they leave.
    pub async fn call(&self, commands: Vec<Command>) -> zbus::Result<()> {
        self.settled().await;
        let proxy = self.connected()?;
        for command in commands {
            daemon::run(&proxy, command).await?;
        }
        Ok(())
    }

    /// The profile `name` as JSON, after the queued writes.
    pub async fn profile(&self, name: &str) -> zbus::Result<String> {
        self.settled().await;
        daemon::profile(&self.connected()?, name).await
    }

    /// Make the SOFA file at `path` a head model and play it, after the
    /// queued writes; its id.
    pub async fn load_head_model(&self, path: &str) -> zbus::Result<String> {
        self.settled().await;
        daemon::load_head_model(&self.connected()?, path).await
    }

    /// Write the preset file of `name`, or for "" of the settings in use
    /// named `preset_name`, into the regular file open at `file`, after
    /// the queued writes.
    pub async fn export_file(
        &self,
        name: &str,
        preset_name: &str,
        file: zbus::OwnedFd,
    ) -> zbus::Result<()> {
        self.settled().await;
        daemon::export_profile_file(&self.connected()?, name, preset_name, file).await
    }

    /// Add the preset the file open at `file` holds; the name it took.
    pub async fn import_file(&self, file: zbus::OwnedFd) -> zbus::Result<String> {
        self.settled().await;
        daemon::import_profile_file(&self.connected()?, file).await
    }

    /// Restart WirePlumber through systemd, on the daemon's connection.
    /// systemd queues the restart: WirePlumber runs again a moment later.
    pub async fn restart_wireplumber(&self) -> zbus::Result<()> {
        daemon::restart_wireplumber(self.connected()?.connection()).await
    }

    fn present(&self, state: &State) {
        let ui = self.ui();
        (ui.sync)(state);
        ui.show(None);
        // A preset keeps the adjustments, and Som original has none.
        let save = ui
            .view_actions
            .iter()
            .find(|action| action.name() == "save-preset");
        if let Some(save) = save {
            save.set_enabled(state.profile != ORIGINAL);
        }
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
            Err(error) => self.ui().show(Some(Notice::Unreachable(cause(&error)))),
        }
    }

    /// Connect, show the daemon's state and follow it: a new state after
    /// every `StateChanged`, and the service going away or coming back.
    pub async fn follow(self: Rc<Self>) {
        let proxy = match daemon::connect().await {
            Ok(proxy) => proxy,
            Err(error) => {
                self.ui().show(Some(Notice::Unreachable(cause(&error))));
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
                self.ui().show(Some(Notice::Unreachable(cause(&error))));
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
}

pub fn send(client: &Weak<Client>, widget: &impl IsA<gtk::Widget>, command: Command) {
    if let Some(client) = client.upgrade() {
        client.send(widget, command);
    }
}

/// Restart WirePlumber, which loads BigSound's configuration; a failure
/// shows over `widget`. The daemon announces the state that follows.
pub fn restart_wireplumber(client: &Weak<Client>, widget: &impl IsA<gtk::Widget>) {
    let Some(client) = client.upgrade() else {
        return;
    };
    let widget = widget.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if let Err(error) = client.restart_wireplumber().await {
            show_error(
                &widget,
                &tr("Could not restart WirePlumber"),
                &cause(&error),
            );
        }
    });
}
