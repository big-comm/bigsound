//! Voice in the window, without a service. Each write runs in order off the
//! main loop, slider bursts coalesced: a choice per playing stream into
//! BigSound's runtime metadata, a program remembered into the files and
//! the mirror, a setting of the filter through the microphone app's command
//! line. WirePlumber loads and unloads the filter as they ask, and tells
//! what it did in the runtime metadata, which Programs shows.
//!
//! The choices per playing stream live in BigSound's runtime metadata only
//! while the window is open: it removes them when their streams end and
//! when it closes. A window that does not close leaves its choices to
//! `voice-cleanup.lua`, which drops each one as its stream ends.
use crate::audio::BIGSOUND;
use crate::client::{Failure, coalesce};
use crate::{show_error, tr};
use bigsound_audio::Graph;
use bigsound_core::metadata::{Entries, METADATA};
use bigsound_core::sound::Sound;
use bigsound_core::voice::{self, CHOSEN, REFUSED};
use bigsound_core::{Error, change};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

/// Most writes waiting at once; more means they have stopped finishing.
const QUEUE_LIMIT: usize = 64;

/// A write of Voice.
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
    /// Remove the window's choices for these streams.
    Remove(Vec<u64>),
}

impl Job {
    fn slider(&self) -> Option<&str> {
        match self {
            Job::Command(command) => command.slider(),
            Job::Remove(_) => None,
        }
    }
}

/// The window's side of Voice. Widget closures hold it weakly; a write
/// running holds it strongly until the queue drains.
#[derive(Default)]
pub struct VoiceLink {
    /// The choices this window made per playing stream, by
    /// `object.serial`, which its runtime entries hold or are about to.
    choices: RefCell<BTreeMap<u64, bool>>,
    /// How many choices per stream are queued and not written yet.
    unwritten: RefCell<BTreeMap<u64, usize>>,
    /// Writes not made yet, in order.
    queue: RefCell<VecDeque<Job>>,
    writing: Cell<bool>,
    /// Keeps the application running, its window closed, until the
    /// window's choices are removed.
    leaving: RefCell<Option<gio::ApplicationHoldGuard>>,
}

impl VoiceLink {
    pub fn new() -> Rc<Self> {
        Rc::default()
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

    /// Forget the choices for streams gone from `graph`, and remove their
    /// entries.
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

    /// The window closes: remove its choices, holding `app` until done.
    pub fn leave(self: &Rc<Self>, app: &gio::Application, widget: &impl IsA<gtk::Widget>) {
        let serials: Vec<u64> = self.choices.take().into_keys().collect();
        if serials.is_empty() {
            return;
        }
        self.leaving.replace(Some(app.hold()));
        self.queue_job(widget, Job::Remove(serials));
    }

    fn queue_job(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, job: Job) {
        // A removal cleans up after streams and the window: never refused.
        if !matches!(job, Job::Remove(_)) && self.queue.borrow().len() >= QUEUE_LIMIT {
            show_error(
                widget,
                &tr("Could not apply the change"),
                &tr("BigSound has not finished the earlier changes. Try again once it does."),
            );
            return;
        }
        if let Job::Command(VoiceCommand::Stream(serial, chosen)) = job {
            self.choices.borrow_mut().insert(serial, chosen);
            *self.unwritten.borrow_mut().entry(serial).or_default() += 1;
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
                        Job::Command(VoiceCommand::Stream(serial, chosen)) => {
                            Some((*serial, *chosen))
                        }
                        _ => None,
                    };
                    let removal = matches!(job, Job::Remove(_));
                    let done = gio::spawn_blocking(move || run(job))
                        .await
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                    // Whether a later choice for the stream is still queued.
                    let later = stream.is_some_and(|(serial, _)| {
                        let mut unwritten = self.unwritten.borrow_mut();
                        let left = unwritten.get(&serial).map_or(0, |count| count - 1);
                        if left == 0 {
                            unwritten.remove(&serial);
                        } else {
                            unwritten.insert(serial, left);
                        }
                        left > 0
                    });
                    match done {
                        Ok(()) => {}
                        // Nobody asked for it, and the window may be gone.
                        Err(error) if removal => {
                            eprintln!("bigsound-app: removing the Voice filter choices: {error}");
                        }
                        Err(error) => {
                            // A choice queued after the failed one stands.
                            if let Some((serial, _)) = stream
                                && !later
                            {
                                self.choices.borrow_mut().remove(&serial);
                            }
                            show_error(
                                &widget,
                                &tr("Could not apply the change"),
                                &crate::cause(&Failure::State(error)),
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Make `job`. Blocks while the microphone app's command line saves a
/// setting.
fn run(job: Job) -> Result<(), Error> {
    match job {
        Job::Command(VoiceCommand::Stream(serial, chosen)) => {
            let value = if chosen { CHOSEN } else { REFUSED };
            Sound::connect(BIGSOUND)?
                .set_runtime(&[(voice::stream_key(serial), Some(value.to_owned()))])
        }
        Job::Command(VoiceCommand::Program(program, remembered)) => Sound::connect(BIGSOUND)?
            .change(|files, _, _| change::remember_voice_program(files, &program, remembered)),
        Job::Command(VoiceCommand::Setting(name, value)) => voice::set_setting(name, &value),
        Job::Remove(serials) => {
            let mut sound = Sound::connect(BIGSOUND)?;
            // Without the runtime metadata, the entries to remove are gone.
            if sound.runtime_entries().is_none() {
                return Ok(());
            }
            let removed: Vec<(String, Option<String>)> = serials
                .into_iter()
                .map(|serial| (voice::stream_key(serial), None))
                .collect();
            sound.set_runtime(&removed)
        }
    }
}

/// Queue `command` through `link`; a failure shows over `widget`.
pub fn send(link: &Weak<VoiceLink>, widget: &impl IsA<gtk::Widget>, command: VoiceCommand) {
    if let Some(link) = link.upgrade() {
        link.queue_job(widget, Job::Command(command));
    }
}
