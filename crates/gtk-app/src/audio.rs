//! The PipeWire graph on the GTK main loop.
//!
//! `bigsound-audio` reads the graph on its own thread and sends each reading
//! down a channel; a future on the main context awaits that channel, so a
//! reading reaches the pages without polling and nothing on the main loop
//! waits for PipeWire.

// allow-noisy-log: failures go to stderr, which the session sends to the journal.

use bigsound_audio::{
    AudioCommand, AudioConnection, AudioEvent, GlobalId, Graph, Identity, Volume, SPECTRUM_BANDS,
    SPECTRUM_FLOOR_DB,
};
use gtk::glib;
use std::cell::{Cell, Ref, RefCell};
use std::rc::{Rc, Weak};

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

pub struct Audio {
    connection: AudioConnection,
    /// The last reading; `None` before the first and while PipeWire is away.
    graph: RefCell<Option<Graph>>,
    /// A reading came, or the word that PipeWire is away.
    heard: Cell<bool>,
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
                        audio.heard.set(true);
                        audio.graph.replace(Some(graph));
                        audio.announce();
                    }
                    AudioEvent::Unavailable { reason } => {
                        eprintln!("bigsound-app: PipeWire unavailable: {reason}");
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

    pub fn send(&self, command: AudioCommand) {
        self.connection.send(command);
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
