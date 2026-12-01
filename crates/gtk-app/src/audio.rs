//! The PipeWire graph on the GTK main loop.
//!
//! `bigsound-audio` reads the graph on its own thread and sends each reading
//! down a channel; a future on the main context awaits that channel, so a
//! reading reaches the pages without polling and nothing on the main loop
//! waits for PipeWire.

use bigsound_audio::{
    AudioCommand, AudioConnection, AudioEvent, GlobalId, Graph, Identity, SPECTRUM_BANDS,
    SPECTRUM_FLOOR_DB, Volume,
};
use gtk::glib;
use std::cell::{Cell, Ref, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// How BigSound names itself in the graph. The recording lists use it to tell
/// its own meters from somebody else's recorder.
pub const BIGSOUND: Identity = Identity {
    app_id: crate::APP_ID,
    app_name: "BigSound",
    meter_name: "bigsound.meter",
};

type GraphListener = Box<dyn Fn(Option<&Graph>)>;
/// A listener a page holds while it is shown; dropping it stops it.
pub type GraphFollower = dyn Fn(Option<&Graph>);
type LevelListener = Box<dyn Fn(GlobalId, f32)>;
type SpectrumListener = Box<dyn Fn(GlobalId, &[f32; SPECTRUM_BANDS])>;

/// How far back [`Departures::recent`] counts.
pub const DEPARTURES_WINDOW: Duration = Duration::from_secs(60);

/// WirePlumber leaving the graph, as the readings show it.
#[derive(Debug, Default)]
pub struct Departures {
    /// When it left, the oldest first, none older than [`DEPARTURES_WINDOW`]
    /// at the last reading.
    times: VecDeque<Instant>,
    /// Every departure since the window opened.
    total: u64,
    /// Whether the last reading had it; `None` without a reading.
    running: Option<bool>,
    /// Since when it runs, while it does.
    up_since: Option<Instant>,
}

impl Departures {
    /// A reading at `now` with WirePlumber `running`, `None` while PipeWire
    /// is away: PipeWire going takes WirePlumber with it, which is not
    /// WirePlumber leaving.
    pub(crate) fn see(&mut self, running: Option<bool>, now: Instant) {
        if self.running == Some(true) && running == Some(false) {
            self.times.push_back(now);
            self.total += 1;
        }
        if running != Some(true) {
            self.up_since = None;
        } else if self.up_since.is_none() {
            self.up_since = Some(now);
        }
        self.running = running;
        while self
            .times
            .front()
            .is_some_and(|left| now.duration_since(*left) > DEPARTURES_WINDOW)
        {
            self.times.pop_front();
        }
    }

    /// How many times it left within [`DEPARTURES_WINDOW`] before `now`.
    pub fn recent(&self, now: Instant) -> usize {
        self.times
            .iter()
            .filter(|left| now.duration_since(**left) <= DEPARTURES_WINDOW)
            .count()
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// How long it has been running at `now`; `None` while it is not.
    pub fn up_for(&self, now: Instant) -> Option<Duration> {
        self.up_since.map(|since| now.duration_since(since))
    }
}

pub struct Audio {
    connection: AudioConnection,
    /// The last reading; `None` before the first and while PipeWire is away.
    graph: RefCell<Option<Graph>>,
    /// A reading came, or the word that PipeWire is away.
    heard: Cell<bool>,
    departures: RefCell<Departures>,
    on_graph: RefCell<Option<GraphListener>>,
    followers: RefCell<Vec<Weak<GraphFollower>>>,
    on_level: RefCell<Option<LevelListener>>,
    on_spectrum: RefCell<Option<SpectrumListener>>,
    /// The nodes being metered, as last asked.
    watching: RefCell<Vec<(GlobalId, bool)>>,
    /// The node analyzed, as last asked.
    spectrum: Cell<Option<GlobalId>>,
}

impl Audio {
    pub fn new() -> Rc<Self> {
        let audio = Rc::new(Audio {
            connection: AudioConnection::spawn(BIGSOUND),
            graph: RefCell::default(),
            heard: Cell::new(false),
            departures: RefCell::default(),
            on_graph: RefCell::default(),
            followers: RefCell::default(),
            on_level: RefCell::default(),
            on_spectrum: RefCell::default(),
            watching: RefCell::default(),
            spectrum: Cell::new(None),
        });
        let events = audio.connection.events.clone();
        let weak = Rc::downgrade(&audio);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv_async().await {
                let Some(audio) = weak.upgrade() else {
                    return;
                };
                match event {
                    AudioEvent::Graph(graph) => {
                        audio
                            .departures
                            .borrow_mut()
                            .see(Some(graph.session_manager_running()), Instant::now());
                        audio.heard.set(true);
                        audio.graph.replace(Some(graph));
                        audio.announce();
                    }
                    AudioEvent::Unavailable { reason } => {
                        eprintln!("bigsound-app: PipeWire unavailable: {reason}");
                        audio.departures.borrow_mut().see(None, Instant::now());
                        audio.heard.set(true);
                        audio.graph.replace(None);
                        audio.watching.borrow_mut().clear();
                        audio.spectrum.set(None);
                        audio.announce();
                    }
                    AudioEvent::Level { node, peak } => {
                        let peak = audio.played(node, peak);
                        if let Some(level) = audio.on_level.borrow().as_ref() {
                            level(node, peak);
                        }
                    }
                    AudioEvent::Spectrum { node, bands } => {
                        let bands = audio.played_bands(node, bands);
                        if let Some(spectrum) = audio.on_spectrum.borrow().as_ref() {
                            spectrum(node, &bands);
                        }
                    }
                    // A kind of event this window does not follow.
                    _ => {}
                }
            }
        });
        audio
    }

    fn announce(&self) {
        if let Some(listener) = self.on_graph.borrow().as_ref() {
            listener(self.graph.borrow().as_ref());
        }
        let followers: Vec<Rc<GraphFollower>> = {
            let mut followers = self.followers.borrow_mut();
            followers.retain(|follower| follower.strong_count() > 0);
            followers.iter().filter_map(Weak::upgrade).collect()
        };
        for follower in followers {
            follower(self.graph.borrow().as_ref());
        }
    }

    /// The `peak` a tap of `node` heard, as the node plays it out: an
    /// output's tap reads its monitor, which carries the sound before the
    /// output's volume and mute.
    fn played(&self, node: GlobalId, peak: f32) -> f32 {
        let output = self
            .watching
            .borrow()
            .iter()
            .any(|(watched, output)| *watched == node && *output);
        if !output {
            return peak;
        }
        played_peak(
            peak,
            self.graph
                .borrow()
                .as_ref()
                .and_then(|graph| graph.volume_of(node)),
        )
    }

    /// The `bands` of `node` as it plays them out: shifted by its volume as
    /// its level is ([`Audio::played`]), at the floor while it is muted.
    fn played_bands(&self, node: GlobalId, bands: [f32; SPECTRUM_BANDS]) -> [f32; SPECTRUM_BANDS] {
        let gain = self.played(node, 1.0);
        bands.map(|db| (db + 20.0 * gain.log10()).max(SPECTRUM_FLOOR_DB))
    }

    pub fn graph(&self) -> Ref<'_, Option<Graph>> {
        self.graph.borrow()
    }

    /// A reading came, or the word that PipeWire is away.
    pub fn heard(&self) -> bool {
        self.heard.get()
    }

    /// PipeWire said it is away, and has not come back.
    pub fn away(&self) -> bool {
        self.heard.get() && self.graph.borrow().is_none()
    }

    pub fn departures(&self) -> Ref<'_, Departures> {
        self.departures.borrow()
    }

    /// Hand the last reading to every listener again: something they show
    /// beside the graph changed.
    pub fn repeat(&self) {
        self.announce();
    }

    /// Send `command`; one naming objects goes with the generation of the
    /// reading it was made from, so a server that came back since drops it
    /// instead of applying it to whatever now holds those ids.
    pub fn send(&self, command: AudioCommand) {
        let generation = self.graph.borrow().as_ref().map(Graph::generation);
        match generation {
            Some(generation) if command.names_objects() => {
                self.connection.send(AudioCommand::Within {
                    generation,
                    command: Box::new(command),
                });
            }
            _ => self.connection.send(command),
        }
    }

    /// Where every reading goes, and `None` while there is none.
    pub fn connect_graph(&self, listener: impl Fn(Option<&Graph>) + 'static) {
        self.on_graph.replace(Some(Box::new(listener)));
    }

    /// Also hand every reading to `follower`, for as long as its owner
    /// keeps it.
    pub fn follow(&self, follower: &Rc<GraphFollower>) {
        self.followers.borrow_mut().push(Rc::downgrade(follower));
    }

    /// Where the readings of the metered nodes go.
    pub fn connect_level(&self, listener: impl Fn(GlobalId, f32) + 'static) {
        self.on_level.replace(Some(Box::new(listener)));
    }

    /// Where the spectrum of the node [`Audio::watch_spectrum`] names goes.
    pub fn connect_spectrum(&self, listener: impl Fn(GlobalId, &[f32; SPECTRUM_BANDS]) + 'static) {
        self.on_spectrum.replace(Some(Box::new(listener)));
    }

    /// Analyze the sound of `node`, one of the nodes [`Audio::watch`]
    /// meters, and of no other; `None` stops it.
    pub fn watch_spectrum(&self, node: Option<GlobalId>) {
        if self.spectrum.replace(node) != node {
            self.send(AudioCommand::WatchSpectrum { node });
        }
    }

    /// Meter exactly `nodes`, and nothing when it is empty. A list equal to
    /// the one asked last is not sent again.
    pub fn watch(&self, nodes: Vec<(GlobalId, bool)>) {
        if *self.watching.borrow() == nodes {
            return;
        }
        self.watching.replace(nodes.clone());
        self.send(AudioCommand::WatchLevels { nodes });
    }
}

/// A linear `peak` through `volume`: its loudest channel's gain, or silence
/// while muted. Without a volume the peak is as heard.
fn played_peak(peak: f32, volume: Option<&Volume>) -> f32 {
    match volume {
        Some(volume) if volume.muted => 0.0,
        Some(volume) => peak * volume.channels.iter().copied().fold(0.0_f32, f32::max),
        None => peak,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(channels: &[f32], muted: bool) -> Volume {
        Volume {
            channels: channels.to_vec(),
            muted,
            positions: Vec::new(),
        }
    }

    /// WirePlumber leaving between two readings that have PipeWire counts;
    /// PipeWire going away does not, and the minute is counted back from
    /// the time asked.
    #[test]
    fn departures_counted() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut departures = Departures::default();
        departures.see(Some(false), at(0));
        assert_eq!((departures.total(), departures.up_for(at(0))), (0, None));
        departures.see(Some(true), at(1));
        departures.see(Some(false), at(2));
        departures.see(Some(true), at(3));
        departures.see(None, at(4));
        departures.see(Some(false), at(5));
        departures.see(Some(true), at(6));
        departures.see(Some(false), at(30));
        departures.see(Some(true), at(31));
        assert_eq!(departures.total(), 2);
        assert_eq!(departures.recent(at(31)), 2);
        assert_eq!(departures.up_for(at(40)), Some(Duration::from_secs(9)));
        assert_eq!(departures.recent(at(63)), 1);
        departures.see(Some(true), at(91));
        assert_eq!((departures.recent(at(91)), departures.total()), (0, 2));
    }

    /// Oracle: PipeWire's channel volumes are linear gains, the cube of the
    /// percentage shown, so 30 % plays a full-scale peak at 0.027.
    #[test]
    fn output_level_after_its_volume() {
        let full = volume(&[1.0, 1.0], false);
        assert_eq!(played_peak(0.9, Some(&full)), 0.9);
        let low = volume(&[0.3_f32.powi(3), 0.2_f32.powi(3)], false);
        assert!((played_peak(1.0, Some(&low)) - 0.027).abs() < 1e-6);
        assert_eq!(played_peak(0.9, Some(&volume(&[1.0, 1.0], true))), 0.0);
        assert_eq!(played_peak(0.4, None), 0.4);
    }
}
