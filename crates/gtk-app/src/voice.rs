//! Voz, which only the daemon drives: the window follows the daemon's voice
//! cleanup over D-Bus once Programas first shows, which starts the daemon
//! through D-Bus activation, and sends the writes of Voz in order, slider
//! bursts coalesced. Nothing else in the window talks to the daemon but
//! loading a SOFA file (see [`crate::daemon`]).
use crate::client::{coalesce, Failure};
use crate::daemon::{self, Voice, VoiceCommand};
use crate::{show_error, tr};
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use zbus::Proxy;

/// Most writes waiting at once; more means the daemon has stopped answering.
const QUEUE_LIMIT: usize = 64;

/// What [`Voice::voice`] says while the daemon cannot be reached: its
/// error is in [`Voice::voice_error`].
pub const UNREACHABLE: &str = "unreachable";

type VoiceListener = Box<dyn Fn(&Voice)>;

/// The window's side of the daemon's voice cleanup. Widget closures hold it
/// weakly.
#[derive(Default)]
pub struct VoiceLink {
    proxy: RefCell<Option<Proxy<'static>>>,
    /// Following the daemon has started.
    started: Cell<bool>,
    /// Writes not handed to the daemon yet, in order.
    queue: RefCell<VecDeque<VoiceCommand>>,
    writing: Cell<bool>,
    /// Numbers the `GetState` requests; only the newest reply is shown.
    requests: Cell<u64>,
    on_voice: RefCell<Option<VoiceListener>>,
}

impl VoiceLink {
    pub fn new() -> Rc<Self> {
        Rc::default()
    }

    /// Where each voice state goes.
    pub fn connect_voice(&self, listener: impl Fn(&Voice) + 'static) {
        self.on_voice.replace(Some(Box::new(listener)));
    }

    fn show(&self, voice: &Voice) {
        if let Some(listener) = self.on_voice.borrow().as_ref() {
            listener(voice);
        }
    }

    /// The daemon could not be reached: say why.
    fn unreachable(&self, error: Failure) {
        self.show(&Voice {
            voice: UNREACHABLE.into(),
            voice_error: crate::cause(&error),
            ..Voice::default()
        });
    }

    /// Follow the daemon's voice cleanup, starting the daemon, unless it is
    /// followed already; again after it could not be reached.
    pub fn start(self: &Rc<Self>) {
        if self.started.replace(true) {
            return;
        }
        glib::spawn_future_local(Rc::clone(self).follow());
    }

    /// Connect, show the voice state and follow it: a new state after every
    /// `StateChanged`, and the daemon going away or coming back.
    async fn follow(self: Rc<Self>) {
        let streams = async {
            let proxy = daemon::daemon().await?;
            let changes = proxy.receive_signal("StateChanged").await?;
            let owners = proxy.receive_owner_changed().await?;
            zbus::Result::Ok((proxy, changes, owners))
        };
        let (proxy, mut changes, mut owners) = match streams.await {
            Ok(streams) => streams,
            Err(error) => {
                self.started.set(false);
                return self.unreachable(error.into());
            }
        };
        self.proxy.replace(Some(proxy));
        Rc::clone(&self).refresh().await;
        glib::spawn_future_local({
            let link = Rc::clone(&self);
            async move {
                while let Some(owner) = daemon::next(&mut owners).await {
                    if owner.is_some() {
                        Rc::clone(&link).refresh().await;
                    } else {
                        link.unreachable(Failure::Bus(zbus::Error::Failure(tr(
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

    async fn refresh(self: Rc<Self>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let request = self.requests.get() + 1;
        self.requests.set(request);
        let reply = daemon::voice(&proxy).await;
        if self.requests.get() != request {
            return;
        }
        match reply {
            Ok(voice) => self.show(&voice),
            Err(error) => self.unreachable(error.into()),
        }
    }

    fn send(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, command: VoiceCommand) {
        if self.queue.borrow().len() >= QUEUE_LIMIT {
            show_error(
                widget,
                &tr("Could not apply the change"),
                &tr("The BigSound service has not finished the earlier changes. Try again once it does."),
            );
            return;
        }
        self.queue.borrow_mut().push_back(command);
        if !self.writing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).write(widget.clone().upcast()));
        }
    }

    /// Hand the queued writes to the daemon in order, slider bursts
    /// coalesced; a failure shows over `widget`.
    async fn write(self: Rc<Self>, widget: gtk::Widget) {
        loop {
            let batch: Vec<VoiceCommand> = self.queue.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                self.writing.set(false);
                return;
            }
            let held = self.proxy.borrow().clone();
            let proxy = match held {
                Some(proxy) => Ok(proxy),
                None => daemon::daemon().await,
            };
            for (job, _) in coalesce(batch, VoiceCommand::slider) {
                for command in job {
                    let written = match &proxy {
                        Ok(proxy) => daemon::run(proxy, command).await,
                        Err(error) => Err(error.clone()),
                    };
                    if let Err(error) = written {
                        show_error(
                            &widget,
                            &tr("Could not apply the change"),
                            &crate::cause(&error.into()),
                        );
                    }
                }
            }
        }
    }
}

/// Queue `command` through `link`; a failure shows over `widget`.
pub fn send(link: &Weak<VoiceLink>, widget: &impl IsA<gtk::Widget>, command: VoiceCommand) {
    if let Some(link) = link.upgrade() {
        link.send(widget, command);
    }
}
