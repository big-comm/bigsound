//! Voz in the window, without a service. Each write runs in order off the
//! main loop through `bigsound_core::voice_filter`, slider bursts
//! coalesced, and brings the microphone app's filter in line; the filter's
//! status comes back from each, and is read again whenever Programas comes
//! into view. Nothing runs between those.
//!
//! The choices per playing stream live in BigSound's runtime metadata only
//! while the window is open: it removes them when their streams end and
//! when it closes, then turns the filter off unless a program is
//! remembered. A window that does not close leaves its choices to
//! `voice-cleanup.lua`, which drops each one as its stream ends.
// allow-noisy-log: a removal nobody waits for fails on stderr, which the session keeps.
use crate::audio::BIGSOUND;
use crate::client::{coalesce, Failure};
use crate::{show_error, tr};
use bigsound_audio::Graph;
use bigsound_core::metadata::{Entries, METADATA};
use bigsound_core::sound::Sound;
use bigsound_core::voice::{self, CHOSEN, REFUSED};
use bigsound_core::voice_filter::{self, Filter, Unusable};
use bigsound_core::Error;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

/// Most writes waiting at once; more means they have stopped finishing.
const QUEUE_LIMIT: usize = 64;

/// A write of Voz.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceCommand {
    /// Clean a playing stream, by `object.serial`, or keep it plain, while
    /// the window is open.
    Stream(u64, bool),
    /// Clean every stream of a program from now on, or stop.
    Program(String, bool),
    /// A setting of the filter and its value.
    Setting(&'static str, String),
}

impl VoiceCommand {
    /// What a later write of the same slider replaces.
    pub fn slider(&self) -> Option<&str> {
        match self {
            VoiceCommand::Setting(name, _) => Some(name),
            _ => None,
        }
    }
}

/// What runs off the main loop, in order.
#[derive(Debug, PartialEq)]
enum Job {
    Command(VoiceCommand),
    /// Read the filter and bring it in line.
    Settle,
    /// Remove the window's choices for these streams, then settle.
    Remove(Vec<u64>),
}

impl Job {
    fn slider(&self) -> Option<&str> {
        match self {
            Job::Command(command) => command.slider(),
            _ => None,
        }
    }
}

type FilterListener = Box<dyn Fn()>;

/// The window's side of Voz. Widget closures hold it weakly; a write
/// running holds it strongly until the queue drains.
#[derive(Default)]
pub struct VoiceLink {
    /// The filter as read last; `None` before the first reading.
    filter: RefCell<Option<Filter>>,
    /// The choices this window made per playing stream, by
    /// `object.serial`, which its runtime entries hold or are about to.
    choices: RefCell<BTreeMap<u64, bool>>,
    /// Writes not made yet, in order.
    queue: RefCell<VecDeque<Job>>,
    writing: Cell<bool>,
    /// Keeps the application running, its window closed, until the
    /// window's choices are removed.
    leaving: RefCell<Option<gio::ApplicationHoldGuard>>,
    on_filter: RefCell<Option<FilterListener>>,
}

impl VoiceLink {
    pub fn new() -> Rc<Self> {
        Rc::default()
    }

    /// What runs when the filter's status changes.
    pub fn connect_filter(&self, listener: impl Fn() + 'static) {
        self.on_filter.replace(Some(Box::new(listener)));
    }

    /// The filter as read last; `None` before the first reading.
    pub fn filter(&self) -> Option<Filter> {
        self.filter.borrow().clone()
    }

    /// The entries of BigSound's runtime metadata in `graph`, with the
    /// choices this window made that the graph does not show yet; `None`
    /// while WirePlumber does not run BigSound's configuration.
    pub fn runtime(&self, graph: &Graph) -> Option<Entries> {
        let mut entries = graph.metadata(METADATA)?.clone();
        for (serial, chosen) in self.choices.borrow().iter() {
            let value = if *chosen { CHOSEN } else { REFUSED };
            entries.insert(voice::stream_key(*serial), value.to_owned());
        }
        Some(entries)
    }

    /// Read the filter again, and bring it in line with the choices.
    pub fn refresh(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>) {
        self.queue_job(widget, Job::Settle);
    }

    /// Forget the choices for streams gone from `graph`, and remove their
    /// entries, since the filter may not be wanted without them.
    pub fn follow(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, graph: &Graph) {
        let gone: Vec<u64> = self
            .choices
            .borrow()
            .keys()
            .copied()
            .filter(|serial| !graph.nodes().any(|node| node.serial == Some(*serial)))
            .collect();
        if gone.is_empty() {
            return;
        }
        let mut choices = self.choices.borrow_mut();
        for serial in &gone {
            choices.remove(serial);
        }
        drop(choices);
        self.queue_job(widget, Job::Remove(gone));
    }

    /// The window closes: remove its choices and settle the filter,
    /// holding `app` until done.
    pub fn leave(self: &Rc<Self>, app: &gio::Application, widget: &impl IsA<gtk::Widget>) {
        let serials: Vec<u64> = self.choices.take().into_keys().collect();
        if serials.is_empty() {
            return;
        }
        self.leaving.replace(Some(app.hold()));
        self.queue_job(widget, Job::Remove(serials));
    }

    fn queue_job(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, job: Job) {
        if self.queue.borrow().len() >= QUEUE_LIMIT {
            show_error(
                widget,
                &tr("Could not apply the change"),
                &tr("BigSound has not finished the earlier changes. Try again once it does."),
            );
            return;
        }
        if let Job::Command(VoiceCommand::Stream(serial, chosen)) = job {
            self.choices.borrow_mut().insert(serial, chosen);
        }
        self.queue.borrow_mut().push_back(job);
        if !self.writing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).write(widget.clone().upcast()));
        }
    }

    /// Make the queued writes in order, slider bursts coalesced, each off
    /// the main loop; a failure shows over `widget`.
    async fn write(self: Rc<Self>, widget: gtk::Widget) {
        loop {
            let batch: Vec<Job> = self.queue.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                self.writing.set(false);
                self.leaving.take();
                return;
            }
            for (jobs, _) in coalesce(batch, Job::slider) {
                for job in jobs {
                    let stream = match &job {
                        Job::Command(VoiceCommand::Stream(serial, _)) => Some(*serial),
                        _ => None,
                    };
                    let (settle, removal) = (job == Job::Settle, matches!(job, Job::Remove(_)));
                    let done = gio::spawn_blocking(move || run(job))
                        .await
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                    let filter = match done {
                        Ok(filter) => filter,
                        // Reading the filter fails only with PipeWire: say
                        // it where the filter's state shows.
                        Err(error) if settle => {
                            Err(Unusable::Failed(crate::cause(&Failure::State(error))))
                        }
                        // Nobody asked for it, and the window may be gone.
                        Err(error) if removal => {
                            eprintln!("bigsound-app: removing the Voz choices: {error}");
                            continue;
                        }
                        Err(error) => {
                            if let Some(serial) = stream {
                                self.choices.borrow_mut().remove(&serial);
                            }
                            show_error(
                                &widget,
                                &tr("Could not apply the change"),
                                &crate::cause(&Failure::State(error)),
                            );
                            continue;
                        }
                    };
                    self.filter.replace(Some(filter));
                    if let Some(listener) = self.on_filter.borrow().as_ref() {
                        listener();
                    }
                }
            }
        }
    }
}

/// Make `job`. Blocks, for seconds while the filter starts.
fn run(job: Job) -> Result<Filter, Error> {
    match job {
        Job::Command(VoiceCommand::Stream(serial, chosen)) => {
            voice_filter::choose(&mut Sound::connect(BIGSOUND)?, &[(serial, Some(chosen))])
        }
        Job::Command(VoiceCommand::Program(program, remembered)) => {
            voice_filter::remember(&mut Sound::connect(BIGSOUND)?, &program, remembered)
        }
        Job::Command(VoiceCommand::Setting(name, value)) => {
            Ok(voice_filter::set(&voice_filter::setting(name, &value)?))
        }
        Job::Settle => voice_filter::choose(&mut Sound::connect(BIGSOUND)?, &[]),
        Job::Remove(serials) => {
            let removed: Vec<(u64, Option<bool>)> =
                serials.into_iter().map(|serial| (serial, None)).collect();
            voice_filter::choose(&mut Sound::connect(BIGSOUND)?, &removed)
        }
    }
}

/// Queue `command` through `link`; a failure shows over `widget`.
pub fn send(link: &Weak<VoiceLink>, widget: &impl IsA<gtk::Widget>, command: VoiceCommand) {
    if let Some(link) = link.upgrade() {
        link.queue_job(widget, Job::Command(command));
    }
}
