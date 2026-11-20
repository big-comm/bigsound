//! The PipeWire graph on the GTK main loop.
//!
//! `bigsound-audio` reads the graph on its own thread and sends each reading
//! down a channel; a future on the main context awaits that channel, so a
//! reading reaches the pages without polling and nothing on the main loop
//! waits for PipeWire.

// allow-noisy-log: failures go to stderr, which the session sends to the journal.

use bigsound_audio::{AudioCommand, AudioConnection, AudioEvent, GlobalId, Graph, Identity};
use gtk::glib;
use std::cell::{Ref, RefCell};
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

pub struct Audio {
    connection: AudioConnection,
    /// The last reading; `None` before the first and while PipeWire is away.
    graph: RefCell<Option<Graph>>,
    on_graph: RefCell<Option<GraphListener>>,
    followers: RefCell<Vec<Weak<GraphFollower>>>,
    on_level: RefCell<Option<LevelListener>>,
    /// The nodes being metered, as last asked.
    watching: RefCell<Vec<(GlobalId, bool)>>,
}

impl Audio {
    pub fn new() -> Rc<Self> {
        let audio = Rc::new(Audio {
            connection: AudioConnection::spawn(BIGSOUND),
            graph: RefCell::default(),
            on_graph: RefCell::default(),
            followers: RefCell::default(),
            on_level: RefCell::default(),
            watching: RefCell::default(),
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
                        audio.graph.replace(Some(graph));
                        audio.announce();
                    }
                    AudioEvent::Unavailable { reason } => {
                        eprintln!("bigsound-app: PipeWire unavailable: {reason}");
                        audio.graph.replace(None);
                        audio.watching.borrow_mut().clear();
                        audio.announce();
                    }
                    AudioEvent::Level { node, peak } => {
                        if let Some(level) = audio.on_level.borrow().as_ref() {
                            level(node, peak);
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

    pub fn graph(&self) -> Ref<'_, Option<Graph>> {
        self.graph.borrow()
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
