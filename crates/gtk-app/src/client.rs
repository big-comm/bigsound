//! The window's side of BigSound's state, as the `bigsound` command has
//! it: the files under `~/.config/bigsound`, what `processing.lua` tells in
//! BigSound's runtime metadata, and the node of the device in use in the
//! graph the window already reads (see [`bigsound_core::state`]). The
//! client follows `revision` in `bigsound-devices` and BigSound's runtime
//! metadata in that graph, and reads them again whenever they change.
//!
//! Changes run in order off the main loop, each under the files' lock with
//! the runtime metadata read again (see [`Sound::change`]); a failure shows
//! in an alert and the controls go back to the state read last. A slider
//! being dragged writes the entry of the device in use into the mirror at
//! once, so the sound follows it, and the files once it rests. A status
//! page stands in for the controls until the first reading, and while none
//! can be had. While PipeWire is away the files alone are read, and the
//! pages say there is no sound service.

use crate::audio::{Audio, BIGSOUND};
use crate::targets::ORIGINAL;
use crate::{show_error, tr};
use bigsound_audio::{AudioCommand, Graph};
use bigsound_core::change;
use bigsound_core::correction::Hearing;
use bigsound_core::equalizer_apo;
use bigsound_core::head_model::HeadModel;
use bigsound_core::heads;
use bigsound_core::metadata::{
    CANCELER, CAPS, CAPTURING, CLEANING, DEVICES, LISTENING, METADATA, REVISION,
};
use bigsound_core::microphone_chains::{self, Owner};
use bigsound_core::microphone_leveling;
use bigsound_core::presets::read_preset_file;
use bigsound_core::profiles::load_profiles;
use bigsound_core::sound::{Sound, read_runtime, sink_in_use};
use bigsound_core::state::{Reading, State};
use bigsound_core::state_files::Files;
use bigsound_core::{Error, faults};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;
use zbus::export::futures_core::Stream;

/// Most writes waiting at once; more means the changes have stopped
/// finishing.
const QUEUE_LIMIT: usize = 64;

/// How long a slider rests before its value goes into the files.
const SETTLE: Duration = Duration::from_millis(300);

/// The kinds `DeviceKind` takes: an output Automatic treats as a
/// headphone, or as one the person records or streams with, which plays
/// Original sound.
pub const HEADPHONE: &str = "headphone";
pub const RECORDING: &str = "recording";

/// A change of BigSound's state, as `bigsound` makes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Set(&'static str, f64),
    HeadModel(String),
    /// Store the SOFA file the person chose, build its impulse responses
    /// and play it, as `bigsound head-model load` does: seconds of work.
    LoadHeadModel(PathBuf),
    Profile(String),
    Automatic,
    SaveProfile(String),
    RenameProfile(String, String),
    DeleteProfile(String),
    /// An output's `node.name`, and what Automatic takes it for:
    /// [`HEADPHONE`] or [`RECORDING`].
    DeviceKind(String, &'static str),
    DismissKindPrompt(String),
    Enabled(bool),
    /// Remove every plugin's fault mark, as `bigsound reset-faults` does.
    ResetFaults,
    /// Settings of the microphone app's chain or of a microphone's own,
    /// each a word of the app's `set` and its value (see
    /// [`microphone_chains::set`]).
    Chain(Owner, Vec<(&'static str, String)>),
    /// The microphone, by its key, follows the microphone app's settings
    /// again.
    ChainDefault(String),
    /// The microphone app's level daemon follows the voice on the
    /// microphone, by its `node.name`, between two volumes in percent, or
    /// keeps its volume still (see [`microphone_leveling::set_range`]).
    LevelRange(String, Option<(u32, u32)>),
    /// A change of the corrections of the output by its key, the one in use
    /// without one.
    Correct(Option<String>, Correction),
    /// Play on these outputs at once, by `node.name`; none plays on the
    /// output in use alone (see [`change::play_together`]).
    PlayTogether(Vec<String>),
    /// Play the outputs besides the one in use this many ms later (see
    /// [`change::set_sync`]).
    Sync(i32),
    /// Publish the microphone app's saved settings again, after a change
    /// it saved but could not publish (see
    /// [`microphone_chains::publish_again`]).
    PublishMicrophones,
    /// Publish every output's entry again as the files hold it.
    Publish,
}

/// A change of the corrections of the output in use (see
/// [`change::correct`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Correction {
    /// Play the Equalizer APO file at the path, read off the main loop.
    Import(PathBuf),
    /// Play the headphone correction kept, or keep it without playing it.
    Play(bool),
    /// Forget the headphone correction.
    Remove,
    /// Keep what the hearing test found, or forget it with `None`.
    Hearing(Option<Hearing>),
}

/// The slider name of [`Command::Sync`], apart from every control's.
const SYNC_SLIDER: &str = "multi-output sync";

impl Command {
    /// What a later write of the same slider replaces.
    fn slider(&self) -> Option<&str> {
        match self {
            Command::Set(name, _) => Some(name),
            Command::Sync(_) => Some(SYNC_SLIDER),
            _ => None,
        }
    }
}

/// Coalesce only consecutive slider writes, by the name `slider` gives
/// them: each burst is one job holding the last value of each slider, in
/// the order they first moved. Other writes are ordering barriers, so a
/// drag cannot migrate across a profile change. Each job comes with the
/// number of writes it stands for.
pub fn coalesce<C>(commands: Vec<C>, slider: impl Fn(&C) -> Option<&str>) -> Vec<(Vec<C>, usize)> {
    let mut jobs = Vec::new();
    let mut sets: Vec<C> = Vec::new();
    let mut count = 0;
    for command in commands {
        if let Some(name) = slider(&command) {
            count += 1;
            match sets.iter().position(|item| slider(item) == Some(name)) {
                Some(index) => sets[index] = command,
                None => sets.push(command),
            }
        } else {
            if count != 0 {
                jobs.push((std::mem::take(&mut sets), count));
                count = 0;
            }
            jobs.push((vec![command], 1));
        }
    }
    if count != 0 {
        jobs.push((sets, count));
    }
    jobs
}

/// Whose chain, and settings of it, each a word of the microphone app's
/// `set` and its value.
type ChainSets = (Owner, Vec<(&'static str, String)>);

/// Why a change or a reading did not happen.
#[derive(Debug)]
pub enum Failure {
    /// BigSound's own refusal or failure.
    State(Error),
    /// The session bus's, restarting WirePlumber through systemd.
    Bus(zbus::Error),
    /// systemd's word on a restart that did not end well.
    Restart(String),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure::State(error)
    }
}

impl From<zbus::Error> for Failure {
    fn from(error: zbus::Error) -> Self {
        Failure::Bus(error)
    }
}

impl Failure {
    /// What was asked for, or the file it names, was refused, as opposed
    /// to failing.
    pub fn refused(&self) -> bool {
        matches!(self, Failure::State(Error::Refused(_)))
    }
}

/// Run `work` on a thread of GIO's pool and wait for it without blocking
/// the main loop.
async fn off_main_loop<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    gio::spawn_blocking(work)
        .await
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The files, the runtime metadata and the microphone app's settings, read
/// now; while PipeWire is `away`, the files alone, with no runtime to read.
fn read(away: bool) -> Result<Reading, Error> {
    let runtime = if away { None } else { read_runtime(BIGSOUND)? };
    let mut reading = Reading::read(runtime)?;
    reading.read_microphone_app();
    Ok(reading)
}

/// What a change leaves: whether it was made, and the state read after.
struct Done {
    changed: Result<(), Error>,
    reading: Result<Reading, Error>,
}

/// Make the change `job` holds, a burst of [`Command::Set`] or one other
/// command, under the files' lock, then read the state again, the files
/// alone while PipeWire is `away`. Blocks.
fn change(job: Vec<Command>, away: bool) -> Done {
    let changed = Sound::connect(BIGSOUND).and_then(|mut sound| apply(&mut sound, job));
    Done {
        changed,
        reading: read(away),
    }
}

/// Make `job`: a burst of [`Command::Set`] in one change, else each
/// command in its own.
fn apply(sound: &mut Sound, job: Vec<Command>) -> Result<(), Error> {
    let controls: Option<Vec<(&str, f64)>> = job
        .iter()
        .map(|command| match command {
            Command::Set(name, value) => Some((*name, *value)),
            _ => None,
        })
        .collect();
    match controls {
        Some(controls) => sound.change(|files, profiles, runtime| {
            change::set_controls(files, profiles, runtime, &controls)
        }),
        None => job
            .into_iter()
            .try_for_each(|command| apply_one(sound, command)),
    }
}

fn apply_one(sound: &mut Sound, command: Command) -> Result<(), Error> {
    match command {
        Command::Set(name, value) => sound.change(|files, profiles, runtime| {
            change::set_controls(files, profiles, runtime, &[(name, value)])
        }),
        Command::HeadModel(id) => {
            let model = change::head_model(&id)?;
            sound.change(|files, profiles, runtime| {
                change::set_head_model(files, profiles, runtime, model)
            })
        }
        Command::LoadHeadModel(path) => {
            // Built before the change, which holds the files' lock.
            let model = HeadModel::Own {
                sofa: heads::load(&path)?,
            };
            sound.change(|files, profiles, runtime| {
                change::set_head_model(files, profiles, runtime, model)
            })
        }
        Command::Profile(name) => sound.change(|files, profiles, runtime| {
            change::apply_profile(files, profiles, runtime, &name)
        }),
        Command::Automatic => sound.change(change::use_automatic),
        Command::SaveProfile(name) => sound.change(|files, profiles, runtime| {
            change::save_profile(files, profiles, runtime, &name)
        }),
        Command::RenameProfile(old, new) => {
            sound.change(|files, profiles, _| change::rename_profile(files, profiles, &old, &new))
        }
        Command::DeleteProfile(name) => sound.change(|files, profiles, runtime| {
            change::delete_profile(files, profiles, runtime, &name)
        }),
        Command::DeviceKind(device, kind) => sound.change(|files, _, _| {
            change::answer(files, &device, |output| {
                output.headphone = kind == HEADPHONE;
                output.recording = kind == RECORDING;
            })
        }),
        Command::DismissKindPrompt(device) => sound
            .change(|files, _, _| change::answer(files, &device, |output| output.dismissed = true)),
        Command::Enabled(enabled) => sound.change(|files, _, _| {
            change::set_enabled(files, enabled);
            Ok(())
        }),
        Command::ResetFaults => faults::reset(sound).map(drop),
        Command::Chain(owner, sets) => microphone_chains::set(&owner, &sets).inspect_err(|_| {
            // The mirror holds what was dragged: back to the files.
            let restored = sound.change_mirror(|files, _| {
                let kept = match &owner {
                    Owner::Every => true,
                    Owner::Microphone(key) => files.microphone_chains.get(key).is_some(),
                };
                let entry = if kept {
                    Some(microphone_chains::render(&owner, &[])?)
                } else {
                    None
                };
                Ok(vec![(owner.entry_key(), entry)])
            });
            if let Err(e) = restored {
                let entry = owner.entry_key();
                eprintln!("bigsound-app: {entry} plays what was dragged: {e}");
            }
        }),
        Command::ChainDefault(key) => microphone_chains::reset(&key),
        Command::PublishMicrophones => microphone_chains::publish_again(),
        Command::LevelRange(microphone, range) => {
            microphone_leveling::set_range(&microphone, range)
        }
        Command::PlayTogether(outputs) => {
            sound.change(|files, _, _| change::play_together(files, &outputs))
        }
        Command::Sync(ms) => sound.change(|files, _, _| change::set_sync(files, ms)),
        Command::Publish => sound.change(|_, _, _| Ok(())).map(drop),
        Command::Correct(output, correction) => {
            // The file is read before the change, which holds the files' lock.
            let imported = match &correction {
                Correction::Import(path) => Some(equalizer_apo::read(path)?),
                _ => None,
            };
            sound
                .change(|files, profiles, runtime| {
                    change::correct(files, profiles, runtime, output.as_deref(), |corrections| {
                        match correction {
                            Correction::Import(_) => corrections.headphone = imported,
                            Correction::Play(on) => change::headphone_of(corrections)?.off = !on,
                            Correction::Remove => corrections.headphone = None,
                            Correction::Hearing(hearing) => corrections.hearing = hearing,
                        }
                        Ok(())
                    })
                })
                .map(drop)
        }
    }
}

/// What the graph says of BigSound's state: the runtime metadata's device
/// in use, bounds, microphones, echo canceler and Clearer voice filter, and
/// the revision of the files. When it changes, the state is read again.
#[derive(Debug, Default, PartialEq)]
struct Followed {
    runtime: Option<[Option<String>; 5]>,
    revision: Option<String>,
}

impl Followed {
    fn of(graph: &Graph) -> Self {
        let entry = |name: &str, key: &str| graph.metadata(name)?.get(key).cloned();
        Followed {
            runtime: graph.metadata(METADATA).map(|_| {
                [LISTENING, CAPS, CAPTURING, CANCELER, CLEANING].map(|key| entry(METADATA, key))
            }),
            revision: entry(DEVICES, REVISION),
        }
    }
}

/// Shows a state on the controls, with the values of its profile.
pub type StateListener = Box<dyn Fn(&State, Option<&HashMap<String, f64>>)>;

/// What the window shows instead of the controls, and why.
pub enum Notice {
    Reading,
    Unreadable(String),
}

/// The parts of the window that follow the state.
pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub pages: gtk::Stack,
    pub status: adw::StatusPage,
    pub spinner: gtk::Spinner,
    /// Why the state could not be read, as text to copy.
    pub detail: gtk::Label,
    /// Reads the state again.
    pub again: gtk::Button,
    pub view_actions: Vec<gio::SimpleAction>,
    /// Shows a state on the controls, with the values of its profile,
    /// which the sliders mark.
    pub sync: StateListener,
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
            Notice::Reading => (None, tr("Reading BigSound's settings"), None, None),
            Notice::Unreadable(error) => (
                Some("dialog-warning-symbolic"),
                tr("Could not read BigSound's settings"),
                Some(tr(
                    "BigSound reads its settings and the sound service to adjust the sound.",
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
        self.again.set_visible(error.is_some());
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

/// The window's side of BigSound's state. Widget closures hold it weakly.
pub struct Client {
    audio: Weak<Audio>,
    /// Writes not made yet, in order.
    queue: RefCell<VecDeque<Command>>,
    /// Writes accepted from the controls and not finished.
    pending: Cell<usize>,
    writing: Cell<bool>,
    /// The files and the runtime metadata as read last.
    reading: RefCell<Option<Reading>>,
    /// The state shown last.
    confirmed: RefCell<Option<State>>,
    /// Numbers the readings; only the newest is taken.
    requests: Cell<u64>,
    /// The number of the last reading [`Client::refresh`] asked for.
    refreshed: Cell<u64>,
    /// What the graph said of BigSound's state at the last reading.
    followed: RefCell<Option<Followed>>,
    /// Slider values moved since the last rest, in order, not yet queued.
    dragged: RefCell<Vec<(&'static str, f64)>>,
    /// Slider values not yet in a reading, in order: the entry of the
    /// device in use carries them meanwhile.
    unwritten: RefCell<Vec<(&'static str, f64)>>,
    /// Chain settings moved since the last rest: whose chain, and each
    /// setting's last value, in the order they first moved.
    chain_dragged: RefCell<Option<ChainSets>>,
    /// The chain's entry for the settings dragged is being rendered.
    previewing: Cell<bool>,
    /// Runs once the slider rests.
    settle: big_gtk_kit::timer::OnceTimer,
    /// Tasks waiting for the queued writes to finish.
    settling: RefCell<Vec<Waker>>,
    /// The watch on the plugins' fault files: a plugin failing or its
    /// graph going changes the state.
    faults: OnceCell<gio::FileMonitor>,
    /// The key of the output the hearing test plays through its neutral
    /// chain, as `listening` names it.
    hearing: RefCell<HearingMark>,
    /// "Restart the sound service" under way: the tasks waiting for its end.
    restarting: RefCell<Option<Vec<Waker>>>,
    /// How the last restart ended: the cause of its failure, in words.
    restarted: RefCell<Result<(), String>>,
    ui: OnceCell<Ui>,
}

/// Put `(name, value)` last in `values`, in place of an earlier value of
/// `name`.
fn set_last(values: &mut Vec<(&'static str, f64)>, name: &'static str, value: f64) {
    values.retain(|(each, _)| *each != name);
    values.push((name, value));
}

impl Client {
    pub fn new(audio: &Rc<Audio>) -> Rc<Self> {
        Rc::new(Client {
            audio: Rc::downgrade(audio),
            queue: RefCell::default(),
            pending: Cell::new(0),
            writing: Cell::new(false),
            reading: RefCell::default(),
            confirmed: RefCell::default(),
            requests: Cell::new(0),
            refreshed: Cell::new(0),
            followed: RefCell::default(),
            dragged: RefCell::default(),
            unwritten: RefCell::default(),
            chain_dragged: RefCell::default(),
            previewing: Cell::new(false),
            settle: big_gtk_kit::timer::OnceTimer::new(),
            settling: RefCell::default(),
            faults: OnceCell::new(),
            hearing: RefCell::default(),
            restarting: RefCell::default(),
            restarted: RefCell::new(Ok(())),
            ui: OnceCell::new(),
        })
    }

    /// The window parts follow this client from now on; the first reading
    /// starts.
    pub fn attach(self: &Rc<Self>, ui: Ui) {
        let client = Rc::downgrade(self);
        ui.again.connect_clicked(move |_| {
            if let Some(client) = client.upgrade() {
                client.ui().show(Some(Notice::Reading));
                client.refresh();
            }
        });
        if self.ui.set(ui).is_err() {
            unreachable!("one window per client");
        }
        self.ui().show(Some(Notice::Reading));
        self.refresh();
        glib::spawn_future_local(Rc::clone(self).watch_faults());
    }

    /// Read the state again whenever a fault file comes or goes. The
    /// folder is made first, as a plugin makes it: a missing one would be
    /// looked for on a timer.
    async fn watch_faults(self: Rc<Self>) {
        let Some(dir) = faults::dir() else {
            return;
        };
        let made = {
            let dir = dir.clone();
            off_main_loop(move || {
                let mut builder = std::fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                builder.recursive(true).create(dir)
            })
            .await
        };
        let monitor = made.map_err(|e| e.to_string()).and_then(|()| {
            gio::File::for_path(&dir)
                .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                .map_err(|e| e.to_string())
        });
        let monitor = match monitor {
            Ok(monitor) => monitor,
            Err(error) => {
                return eprintln!("bigsound-app: watching {}: {error}", dir.display());
            }
        };
        let client = Rc::downgrade(&self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(client) = client.upgrade() {
                client.refresh();
            }
        });
        let _ = self.faults.set(monitor);
    }

    pub fn writes_pending(&self) -> bool {
        !self.settled_now()
    }

    pub fn ui(&self) -> &Ui {
        self.ui
            .get()
            .expect("the window is built before the client runs")
    }

    /// A close waits for the writes accepted, a slider still moving
    /// included, then closes the window.
    pub fn close_when_written(self: &Rc<Self>) {
        self.ui().closing.set(true);
        self.ui().window.set_cursor_from_name(Some("wait"));
        self.rest();
    }

    /// The values of profile `name` as its file holds them, which the
    /// sliders mark and "Back to default" returns to.
    fn reference(&self, name: &str) -> Option<HashMap<String, f64>> {
        let reading = self.reading.borrow();
        Some(reading.as_ref()?.profiles.get(name)?.params.clone())
    }

    /// Each reading of the graph: a change of what it says of BigSound's
    /// state reads it again; else the device in use's node may have
    /// changed, which the state shows.
    pub fn follow(self: &Rc<Self>, graph: Option<&Graph>) {
        let Some(graph) = graph else {
            // PipeWire went: the files are all there is to read. Its return
            // is a change of what the graph says, which reads it all again.
            if self.followed.replace(None).is_some() || self.reading.borrow().is_none() {
                self.refresh();
            }
            return;
        };
        let followed = Followed::of(graph);
        if self.followed.borrow().as_ref() != Some(&followed) {
            self.followed.replace(Some(followed));
            self.refresh();
            return;
        }
        if self.settled_now() {
            self.present();
        }
    }

    /// Read the state again, off the main loop; only the newest reading
    /// asked for is taken. One a change's own reading overtook is asked
    /// again: it may have begun after that reading did.
    fn refresh(self: &Rc<Self>) {
        let request = self.requests.get() + 1;
        self.requests.set(request);
        self.refreshed.set(request);
        let away = self.away();
        let client = Rc::clone(self);
        glib::spawn_future_local(async move {
            let reading = off_main_loop(move || read(away)).await;
            if client.requests.get() == request {
                client.take(reading);
            } else if client.refreshed.get() == request {
                client.refresh();
            }
        });
    }

    /// Keep `reading` and show it, unless writes are still to finish.
    fn take(&self, reading: Result<Reading, Error>) {
        match reading {
            Ok(reading) => {
                self.reading.replace(Some(reading));
                if self.settled_now() {
                    self.present();
                }
            }
            Err(error) => {
                self.reading.replace(None);
                self.confirmed.replace(None);
                // PipeWire not answering before the window's own connection
                // said whether it is there: that word reads the state again.
                if self.audio.upgrade().is_some_and(|audio| !audio.heard()) {
                    return;
                }
                self.ui()
                    .show(Some(Notice::Unreadable(crate::cause(&error.into()))));
            }
        }
    }

    /// The window's connection says PipeWire is away.
    fn away(&self) -> bool {
        self.audio.upgrade().is_some_and(|audio| audio.away())
    }

    /// No write is waiting, running or being dragged.
    fn settled_now(&self) -> bool {
        self.pending.get() == 0
            && self.dragged.borrow().is_empty()
            && self.chain_dragged.borrow().is_none()
            && !self.previewing.get()
    }

    /// The state the last reading and the graph give; `None` before a
    /// reading.
    fn assemble(&self) -> Option<Result<State, Error>> {
        let reading = self.reading.borrow();
        let reading = reading.as_ref()?;
        let audio = self.audio.upgrade();
        let graph = audio.as_ref().map(|audio| audio.graph());
        let graph = graph.as_ref().and_then(|graph| graph.as_ref());
        let listening = reading.listening();
        let sink = graph
            .zip(listening.as_ref())
            .and_then(|(graph, listening)| sink_in_use(graph, listening));
        Some(State::new(reading, sink))
    }

    /// Show the state the last reading and the graph give, when it differs
    /// from the one shown.
    fn present(&self) {
        let ui = self.ui();
        let state = match self.assemble() {
            None => return,
            Some(Ok(state)) => state,
            Some(Err(error)) => {
                self.confirmed.replace(None);
                return ui.show(Some(Notice::Unreadable(crate::cause(&error.into()))));
            }
        };
        let shown = self.confirmed.borrow().as_ref() == Some(&state)
            && ui.pages.visible_child_name().as_deref() == Some("controls");
        if shown {
            return;
        }
        (ui.sync)(&state, self.reference(&state.profile).as_ref());
        ui.show(None);
        // A preset keeps the adjustments, and Original sound has none.
        let save = ui
            .view_actions
            .iter()
            .find(|action| action.name() == "save-preset");
        if let Some(save) = save {
            save.set_enabled(state.profile != ORIGINAL);
        }
        self.confirmed.replace(Some(state));
    }

    /// Show the state again, the same state, once the writes are done:
    /// what the window shows beside it changed.
    fn present_again(&self) {
        self.confirmed.replace(None);
        if self.settled_now() {
            self.present();
        }
    }

    /// Queue `command` after the writes before it, the slider values not
    /// yet written included, so they reach the profile they were moved in;
    /// a failure shows over the window. Whether it was queued.
    fn send(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, command: Command) -> bool {
        if !matches!(command, Command::Set(..) | Command::Chain(..))
            && (!self.dragged.borrow().is_empty() || self.chain_dragged.borrow().is_some())
        {
            self.rest();
        }
        if self.queue.borrow().len() >= QUEUE_LIMIT {
            show_error(
                widget,
                &tr("Could not apply the change"),
                &tr("BigSound has not finished the earlier changes. Try again once it does."),
            );
            return false;
        }
        // A reset outranks the values dragged on that microphone and not yet
        // written: a preview still rendering would queue them after it.
        if let Command::ChainDefault(key) = &command {
            let mut dragged = self.chain_dragged.borrow_mut();
            if matches!(dragged.as_ref(), Some((Owner::Microphone(of), _)) if of == key) {
                *dragged = None;
            }
        }
        self.queue.borrow_mut().push_back(command);
        self.pending.set(self.pending.get() + 1);
        if !self.writing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).write());
        }
        true
    }

    /// Slider `name` moved to `value`: the device in use's entry in the
    /// mirror takes it now, so the sound follows the drag, and the files
    /// once the slider rests for [`SETTLE`].
    fn drag(self: &Rc<Self>, name: &'static str, value: f64) {
        set_last(&mut self.dragged.borrow_mut(), name, value);
        set_last(&mut self.unwritten.borrow_mut(), name, value);
        self.publish_entry();
        self.settle_later();
    }

    /// Setting `word` of `owner`'s chain moved to `value`: its entry in the
    /// mirror takes it as the microphone app renders it, so the sound
    /// follows the drag, and the files once it rests for [`SETTLE`]. A drag
    /// of another chain writes the one before.
    fn drag_chain(self: &Rc<Self>, owner: &Owner, word: &'static str, value: String) {
        let other = self
            .chain_dragged
            .borrow_mut()
            .take_if(|(dragged, _)| dragged != owner);
        if let Some((other, sets)) = other {
            let window = self.ui().window.clone();
            self.send(&window, Command::Chain(other, sets));
        }
        let mut dragged = self.chain_dragged.borrow_mut();
        let (_, sets) = dragged.get_or_insert_with(|| (owner.clone(), Vec::new()));
        sets.retain(|(each, _)| *each != word);
        sets.push((word, value));
        drop(dragged);
        if !self.previewing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).preview());
        }
        self.settle_later();
    }

    /// Render the dragged chain's entry off the main loop and write it into
    /// the mirror, again while the drag moved on meanwhile. A slider that
    /// rested meanwhile has its values written once the last one is in.
    async fn preview(self: Rc<Self>) {
        let mut rendered = None;
        loop {
            let dragged = self.chain_dragged.borrow().clone();
            let Some((owner, sets)) = dragged.filter(|now| Some(now) != rendered.as_ref()) else {
                break;
            };
            let job = (owner.clone(), sets.clone());
            let entry = off_main_loop(move || microphone_chains::render(&job.0, &job.1)).await;
            // A refusal shows once the values are written; values already
            // on their way to the files are not overtaken.
            let still = self
                .chain_dragged
                .borrow()
                .as_ref()
                .is_some_and(|(dragged, _)| *dragged == owner);
            if let (Ok(entry), Some(audio), true) = (entry, self.audio.upgrade(), still) {
                audio.send(AudioCommand::SetMetadata {
                    name: DEVICES.to_owned(),
                    key: owner.entry_key(),
                    value: Some(entry),
                });
            }
            rendered = Some((owner, sets));
        }
        self.previewing.set(false);
        if !self.settle.is_pending() {
            self.rest();
        }
    }

    /// Run [`Client::rest`] once no slider moved for [`SETTLE`].
    fn settle_later(self: &Rc<Self>) {
        let client = Rc::downgrade(self);
        self.settle.arm(SETTLE, move || {
            if let Some(client) = client.upgrade() {
                client.rest();
            }
        });
    }

    /// The slider rests: the values dragged go into the files, a chain's
    /// once its last step is in the mirror, so the files' entry is the last
    /// one written there.
    fn rest(self: &Rc<Self>) {
        self.settle.cancel();
        let window = self.ui().window.clone();
        // Each value waits for room in the queue rather than be refused: the
        // sound already plays it.
        let full = || self.queue.borrow().len() >= QUEUE_LIMIT;
        loop {
            if full() {
                self.settle_later();
                return;
            }
            let next = {
                let mut dragged = self.dragged.borrow_mut();
                (!dragged.is_empty()).then(|| dragged.remove(0))
            };
            let Some((name, value)) = next else {
                break;
            };
            self.send(&window, Command::Set(name, value));
        }
        if !self.previewing.get() && self.chain_dragged.borrow().is_some() {
            if full() {
                self.settle_later();
                return;
            }
            if let Some((owner, sets)) = self.chain_dragged.take() {
                self.send(&window, Command::Chain(owner, sets));
            }
        }
        // A preview that ends with nothing left to write runs no `finish`.
        self.when_settled();
    }

    /// The key of the output in use at the last reading, as `listening`
    /// names it.
    pub fn output_key(&self) -> Option<String> {
        let reading = self.reading.borrow();
        Some(reading.as_ref()?.listening()?.key)
    }

    /// The key of the output the hearing test made neutral, while it is.
    pub fn hearing_tested(&self) -> Option<String> {
        self.hearing.borrow().output.clone()
    }

    /// The hearing test started last, as [`Client::hearing_test_corrected`]
    /// takes it.
    pub fn hearing_run(&self) -> u64 {
        self.hearing.borrow().runs
    }

    /// Hearing test `run`'s correction is written: its write published the
    /// tested output's entry from the files, so nothing is left to put back,
    /// unless a later test runs now.
    pub fn hearing_test_corrected(&self, run: u64) {
        self.hearing.borrow_mut().settled(run);
    }

    /// Play the device in use through the hearing test's neutral chain
    /// (see [`Reading::hearing_test_entry`]), or with `false` as its files
    /// hold it again: its entry, written into the mirror. Any change of the
    /// files publishes the files' entry again too.
    ///
    /// # Errors
    ///
    /// [`Error::NotLoaded`] before the first reading; those of
    /// [`Reading::hearing_test_entry`]; [`Error::Failed`] when the output
    /// tested, no longer in use, cannot be put back for a full queue, and
    /// when a test starts before the writes queued, or on another output
    /// before the last one tested was put back.
    pub fn hearing_test_chain(self: &Rc<Self>, testing: bool) -> Result<(), Error> {
        let (key, entry, output) = {
            let reading = self.reading.borrow();
            let reading = reading.as_ref().ok_or(Error::NotLoaded)?;
            let (key, entry) = if testing {
                reading.hearing_test_entry()?
            } else {
                reading.tuned_entry(&[])?
            };
            (
                key,
                entry,
                reading.listening().map(|listening| listening.key),
            )
        };
        let busy = || {
            Error::Failed(tr(
                "BigSound has not finished the earlier changes. Try again once it does.",
            ))
        };
        // A test waits for the writes before it, as one still queued would
        // replace its neutral chain, and on another output for the last
        // test's to be put back: starting would forget which it was.
        if testing && (!self.settled_now() || self.hearing.borrow().refuses(output.as_deref())) {
            return Err(busy());
        }
        // The output in use first, so a refused restore below leaves no more
        // than the tested one wrong.
        if let Some(audio) = self.audio.upgrade() {
            audio.send(AudioCommand::SetMetadata {
                name: DEVICES.to_owned(),
                key,
                value: Some(entry),
            });
        }
        if testing {
            self.hearing.borrow_mut().start(output);
            return Ok(());
        }
        let tested = self.hearing.borrow().output.clone();
        // The output tested is no longer the one in use: every entry goes back
        // to what the files hold, the tested one's included. A full queue
        // refuses that, which the caller says.
        if tested.is_some_and(|tested| Some(tested) != output) {
            let full = self.queue.borrow().len() >= QUEUE_LIMIT;
            let window = self.ui().window.clone();
            if full || !self.send(&window, Command::Publish) {
                return Err(busy());
            }
        }
        self.hearing.borrow_mut().output = None;
        Ok(())
    }

    /// Write the device in use's entry, as the files hold it with the
    /// slider values not written yet, into the mirror. Nothing while the
    /// state refuses them: the write that follows says why.
    fn publish_entry(&self) {
        let reading = self.reading.borrow();
        let Some(reading) = reading.as_ref() else {
            return;
        };
        let Ok((key, entry)) = reading.tuned_entry(&self.unwritten.borrow()) else {
            return;
        };
        if let Some(audio) = self.audio.upgrade() {
            audio.send(AudioCommand::SetMetadata {
                name: DEVICES.to_owned(),
                key,
                value: Some(entry),
            });
        }
    }

    /// Make the queued changes in order, slider bursts coalesced, each off
    /// the main loop, and show the state each leaves.
    async fn write(self: Rc<Self>) {
        loop {
            let batch: Vec<Command> = self.queue.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                self.writing.set(false);
                return;
            }
            for (job, completed) in coalesce(batch, Command::slider) {
                let tuned = job.iter().any(|command| command.slider().is_some());
                let away = self.away();
                let done = off_main_loop(move || change(job, away)).await;
                self.finish(completed, tuned, done);
            }
        }
    }

    fn finish(self: &Rc<Self>, completed: usize, tuned: bool, done: Done) {
        let ui = self.ui();
        self.pending
            .set(self.pending.get().saturating_sub(completed));
        // A reading taken after a change is newer than any asked before.
        // The controls show it even when it equals the state shown: they
        // may hold a change refused.
        self.requests.set(self.requests.get() + 1);
        self.confirmed.replace(None);
        self.take(done.reading);
        if let Err(error) = done.changed {
            ui.closing.set(false);
            ui.window.set_cursor_from_name(None);
            if matches!(error, Error::Unpublished(_)) {
                self.offer_publish(error);
            } else {
                show_error(
                    &ui.window,
                    &tr("Could not apply the change"),
                    &crate::cause(&error.into()),
                );
            }
            if tuned {
                // The mirror holds what was dragged: back to the files.
                self.unwritten.borrow_mut().clear();
                self.publish_entry();
            }
        }
        self.when_settled();
    }

    /// Once no write is waiting, running or being dragged: nothing is left
    /// unwritten, the callers of [`Client::settled`] go on, and a window
    /// closing closes.
    fn when_settled(&self) {
        if !self.settled_now() {
            return;
        }
        self.unwritten.borrow_mut().clear();
        for waker in self.settling.take() {
            waker.wake();
        }
        let ui = self.ui();
        if ui.closing.get() {
            ui.window.set_cursor_from_name(None);
            ui.window.close();
        }
    }

    /// Say that the microphone app saved a change it could not publish,
    /// `error`, and offer to publish it again.
    fn offer_publish(self: &Rc<Self>, error: Error) {
        use adw::prelude::*;
        let window = self.ui().window.clone();
        let detail = error.to_string();
        let alert = crate::error_alert(
            &window,
            &tr("Could not apply the change"),
            Some(&crate::cause(&Failure::State(error))),
            &detail,
        );
        alert.add_response("close", &tr("Close"));
        alert.add_response("again", &tr("Try again"));
        alert.set_response_appearance("again", adw::ResponseAppearance::Suggested);
        alert.set_default_response(Some("again"));
        alert.set_close_response("close");
        let client = Rc::downgrade(self);
        alert.choose(move |response| {
            if response == "again"
                && let Some(client) = client.upgrade()
            {
                let window = client.ui().window.clone();
                client.send(&window, Command::PublishMicrophones);
            }
        });
    }

    /// Resolves once the writes queued so far have finished.
    async fn settled(&self) {
        poll_fn(|cx| {
            if self.settled_now() {
                Poll::Ready(())
            } else {
                self.settling.borrow_mut().push(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    /// Make `commands` in order after the queued writes; the first failure
    /// stops them. The state they leave shows.
    pub async fn call(&self, commands: Vec<Command>) -> Result<(), Failure> {
        self.settled().await;
        for command in commands {
            let away = self.away();
            let done = off_main_loop(move || change(vec![command], away)).await;
            self.requests.set(self.requests.get() + 1);
            self.confirmed.replace(None);
            self.take(done.reading);
            done.changed?;
        }
        Ok(())
    }

    /// Write the preset file of `name`, or for `None` of the settings in
    /// use named `preset_name`, SOFA file included, to `path`, after the
    /// queued writes. It fills a new file beside `path`, which replaces it
    /// once complete and on disk, so a failure leaves the old file whole.
    pub async fn export_file(
        &self,
        name: Option<String>,
        preset_name: String,
        path: PathBuf,
    ) -> Result<(), Failure> {
        self.settled().await;
        off_main_loop(move || export(name.as_deref(), &preset_name, &path)).await
    }

    /// Add the preset the file at `path` holds, after the queued writes;
    /// the name it took. A SOFA file it carries is stored and built first
    /// (see [`change::imported_profile`]).
    pub async fn import_file(&self, path: PathBuf) -> Result<String, Failure> {
        self.settled().await;
        off_main_loop(move || import(&path)).await
    }

    /// Restart WirePlumber through systemd. The state that follows comes
    /// as the graph shows BigSound's metadata again.
    pub async fn restart_wireplumber(&self) -> Result<(), Failure> {
        restart_units(&[WIREPLUMBER]).await
    }

    /// Restart PipeWire, pipewire-pulse and WirePlumber through systemd,
    /// then dial PipeWire at once: the window's connection would otherwise
    /// wait out its pause between tries. One restart runs at a time, which
    /// the window shows: a call meanwhile waits for it and ends as it does.
    pub async fn restart_sound_service(&self) -> Result<(), Failure> {
        if self.restarting() {
            poll_fn(|cx| match self.restarting.borrow_mut().as_mut() {
                Some(waiting) => {
                    waiting.push(cx.waker().clone());
                    Poll::Pending
                }
                None => Poll::Ready(()),
            })
            .await;
            return self.restarted.borrow().clone().map_err(Failure::Restart);
        }
        self.restarting.replace(Some(Vec::new()));
        self.present_again();
        let restarted = restart_units(&SOUND_SERVICE).await;
        if restarted.is_ok()
            && let Some(audio) = self.audio.upgrade()
        {
            audio.send(AudioCommand::Reconnect);
        }
        *self.restarted.borrow_mut() = restarted.as_ref().copied().map_err(crate::cause);
        for waker in self.restarting.take().into_iter().flatten() {
            waker.wake();
        }
        self.present_again();
        restarted
    }

    fn restarting(&self) -> bool {
        self.restarting.borrow().is_some()
    }
}

/// The command that restarts WirePlumber, which [`restart_wireplumber`]
/// runs through systemd.
pub const RESTART_WIREPLUMBER: &str = "systemctl --user restart wireplumber.service";

const WIREPLUMBER: &str = "wireplumber.service";

/// The units "Restart the sound service" restarts, in the order
/// `systemctl --user restart` takes them.
const SOUND_SERVICE: [&str; 3] = ["pipewire.service", "pipewire-pulse.service", WIREPLUMBER];

/// How long systemd may take to restart the units before the restart is
/// said to have failed.
const RESTART_PATIENCE: Duration = Duration::from_secs(30);

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Restart `units` and wait for systemd to finish; a unit that did not
/// start again is the failure, with systemd's word for it.
async fn restart_units(units: &[&str]) -> Result<(), Failure> {
    if let Err(error) = off_main_loop(faults::forget_unclean_starts).await {
        eprintln!("bigsound-app: {error}");
    }
    match glib::future_with_timeout(RESTART_PATIENCE, systemd_restart(units)).await {
        Err(_) => Err(Failure::Restart(
            tr("systemd did not finish within {seconds} seconds")
                .replace("{seconds}", &RESTART_PATIENCE.as_secs().to_string()),
        )),
        Ok(Err(error)) => Err(Failure::Bus(error)),
        Ok(Ok(failed)) if failed.is_empty() => Ok(()),
        Ok(Ok(failed)) => Err(Failure::Restart(failed.join(", "))),
    }
}

/// Restart the person's `units` in order through their systemd user manager,
/// as `systemctl --user restart` does; the units whose job did not end
/// "done", each with systemd's result.
async fn systemd_restart(units: &[&str]) -> zbus::Result<Vec<String>> {
    let connection = zbus::Connection::session().await?;
    let ended = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD)
        .interface(SYSTEMD_MANAGER)
        .member("JobRemoved")
        .build()?;
    let mut ended = zbus::MessageStream::for_match_rule(ended, &connection, None).await?;
    // systemd sends job signals only once a client subscribed.
    connection
        .call_method(
            Some(SYSTEMD),
            SYSTEMD_PATH,
            Some(SYSTEMD_MANAGER),
            "Subscribe",
            &(),
        )
        .await?;
    let mut jobs = Vec::new();
    for unit in units {
        let reply = connection
            .call_method(
                Some(SYSTEMD),
                SYSTEMD_PATH,
                Some(SYSTEMD_MANAGER),
                "RestartUnit",
                &(*unit, "replace"),
            )
            .await?;
        jobs.push(reply.body().deserialize::<zbus::OwnedObjectPath>()?);
    }
    let mut failed = Vec::new();
    while !jobs.is_empty() {
        let message = poll_fn(|cx| std::pin::Pin::new(&mut ended).poll_next(cx))
            .await
            .ok_or_else(|| zbus::Error::Failure("the session bus closed".into()))??;
        let (_, job, unit, result) = message
            .body()
            .deserialize::<(u32, zbus::OwnedObjectPath, String, String)>()?;
        if let Some(at) = jobs.iter().position(|each| *each == job) {
            jobs.swap_remove(at);
            if result != "done" {
                failed.push(format!("{unit}: {result}"));
            }
        }
    }
    Ok(failed)
}

/// The preset file of `name`, or of the settings in use named
/// `preset_name`, saved at `path` as a document the person chose. Blocks.
fn export(name: Option<&str>, preset_name: &str, path: &std::path::Path) -> Result<(), Failure> {
    let json = match name {
        Some(name) => change::export_profile(&load_profiles(), name)?,
        None => change::export_current(
            &Files::read()?,
            &load_profiles(),
            read_runtime(BIGSOUND)?.as_ref(),
            preset_name,
        )?,
    };
    big_os_kit::storage::atomic_save_document(path, json.as_bytes())
        .map_err(|e| Failure::State(Error::Failed(e.to_string())))
}

/// Add the preset the file at `path` holds; the name it took. Blocks.
fn import(path: &std::path::Path) -> Result<String, Failure> {
    let json = read_preset_file(path)?;
    let profile = change::imported_profile(&json)?;
    let name = Sound::connect(BIGSOUND)?
        .change(|files, profiles, _| change::import_profile(files, profiles, profile))?;
    Ok(name)
}

/// Queue `command` through `client`; a failure shows over `widget`.
pub fn send(client: &Weak<Client>, widget: &impl IsA<gtk::Widget>, command: Command) {
    if let Some(client) = client.upgrade() {
        client.send(widget, command);
    }
}

/// Read the state again, as something the state does not follow changed
/// it (see [`Client::refresh`]).
pub fn refresh(client: &Weak<Client>) {
    if let Some(client) = client.upgrade() {
        client.refresh();
    }
}

/// Slider `name` moved to `value` (see [`Client::drag`]).
pub fn drag(client: &Weak<Client>, name: &'static str, value: f64) {
    if let Some(client) = client.upgrade() {
        client.drag(name, value);
    }
}

/// Setting `word` of `owner`'s chain moved to `value` (see
/// [`Client::drag_chain`]).
pub fn drag_chain(client: &Weak<Client>, owner: &Owner, word: &'static str, value: String) {
    if let Some(client) = client.upgrade() {
        client.drag_chain(owner, word, value);
    }
}

/// Whether "Restart the sound service" is under way (see
/// [`Client::restart_sound_service`]).
pub fn restarting(client: &Weak<Client>) -> bool {
    client.upgrade().is_some_and(|client| client.restarting())
}

/// Whether the window's connection says PipeWire is away (see
/// [`Running::of`](crate::running::Running::of)).
pub fn away(client: &Weak<Client>) -> bool {
    client.upgrade().is_some_and(|client| client.away())
}

/// Restart WirePlumber, which loads BigSound's configuration; a failure
/// shows over `widget`.
pub fn restart_wireplumber(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        if let Err(error) = restart_units(&[WIREPLUMBER]).await {
            show_error(
                &widget,
                &tr("Could not restart the sound service"),
                &crate::cause(&error),
            );
        }
    });
}

/// The output the hearing test made neutral, and which test did.
#[derive(Default)]
struct HearingMark {
    /// The tested output's key, while its neutral chain may play.
    output: Option<String>,
    /// Tests started, so a test's late write ends no later test's mark.
    runs: u64,
}

impl HearingMark {
    /// Whether a test on `output` must wait for another output's chain to
    /// be put back.
    fn refuses(&self, output: Option<&str>) -> bool {
        self.output
            .as_deref()
            .is_some_and(|tested| Some(tested) != output)
    }

    /// A test starts on `output`.
    fn start(&mut self, output: Option<String>) {
        self.output = output;
        self.runs += 1;
    }

    /// The outputs play as their files hold them again after test `run`;
    /// a later test keeps its mark.
    fn settled(&mut self, run: u64) {
        if self.runs == run {
            self.output = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A written correction frees other outputs; an older test's late write
    /// keeps a newer test's mark; a mark stays until its outputs settle.
    #[test]
    fn hearing_mark_follows_its_test() {
        let mut mark = HearingMark::default();
        mark.start(Some("a".into()));
        assert!(mark.refuses(Some("b")) && !mark.refuses(Some("a")));
        mark.settled(1);
        assert!(!mark.refuses(Some("b")));

        mark.start(Some("a".into()));
        mark.start(Some("a".into()));
        mark.settled(2);
        assert_eq!(mark.output.as_deref(), Some("a"));
        mark.settled(3);
        assert_eq!(mark.output, None);
    }

    #[test]
    fn slider_burst_coalesces_to_latest_values() {
        let jobs = coalesce(
            vec![
                Command::Set("bass", 0.1),
                Command::Set("clarity", 0.2),
                Command::Set("bass", 0.9),
            ],
            Command::slider,
        );
        assert_eq!(
            jobs,
            vec![(
                vec![Command::Set("bass", 0.9), Command::Set("clarity", 0.2)],
                3
            )]
        );
    }

    #[test]
    fn profile_and_switch_are_ordering_barriers() {
        let jobs = coalesce(
            vec![
                Command::Set("bass", 0.1),
                Command::Set("bass", 0.2),
                Command::Profile("Cinema".into()),
                Command::Set("bass", 0.8),
                Command::Enabled(false),
                Command::Set("bass", 0.9),
            ],
            Command::slider,
        );
        assert_eq!(jobs.len(), 5);
        assert_eq!(jobs[0], (vec![Command::Set("bass", 0.2)], 2));
        assert_eq!(jobs[1], (vec![Command::Profile("Cinema".into())], 1));
        assert_eq!(jobs[2], (vec![Command::Set("bass", 0.8)], 1));
        assert_eq!(jobs[3], (vec![Command::Enabled(false)], 1));
        assert_eq!(jobs[4], (vec![Command::Set("bass", 0.9)], 1));
    }

    #[test]
    fn filter_intensity_drag_coalesces() {
        use crate::voice::VoiceCommand;
        let intensity = |value: &str| VoiceCommand::Setting("intensity", value.into());
        let jobs = coalesce(
            vec![
                intensity("40"),
                VoiceCommand::Setting("model", "dfn3".into()),
                intensity("55"),
                VoiceCommand::Stream(7, true),
                intensity("60"),
            ],
            VoiceCommand::slider,
        );
        assert_eq!(
            jobs,
            vec![
                (
                    vec![
                        intensity("55"),
                        VoiceCommand::Setting("model", "dfn3".into())
                    ],
                    3
                ),
                (vec![VoiceCommand::Stream(7, true)], 1),
                (vec![intensity("60")], 1),
            ]
        );
    }
}
