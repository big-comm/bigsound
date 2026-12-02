#![warn(missing_docs)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! BigSound's reading of the PipeWire graph, without GTK.
//!
//! Everything the mixer pages answer (what is playing, where it is heard, who
//! is recording what) is one question about one graph, and this crate is where
//! it is asked. It runs its own PipeWire thread and hands the reading up a
//! channel.
//!
//! Derived from BigDesktop's `big-shell-audio` (GPL-3.0-or-later), without its
//! screen-share mixes.
//!
//! ```no_run
//! const OURS: bigsound_audio::Identity = bigsound_audio::Identity {
//!     app_id: "org.example.Mixer",
//!     app_name: "Mixer",
//!     meter_name: "mixer.meter",
//! };
//! let audio = bigsound_audio::AudioConnection::spawn(OURS);
//! while let Ok(event) = audio.events.recv() {
//!     if let bigsound_audio::AudioEvent::Graph(graph) = event {
//!         println!("{} nodes", graph.nodes().count());
//!     }
//! }
//! ```
//!
//! Policy stays where it belongs: WirePlumber owns profiles, routes,
//! autoconnect and persistence. This crate reads the result and writes the
//! few things the person asked for.
//!
//! Where things live:
//! - `graph`: the reading itself, and the outputs a card can reach;
//! - `runtime`: the PipeWire thread that fills the graph and carries out
//!   commands, and the room it keeps for a caller's own objects on the same
//!   connection ([`GraphExtension`]);
//! - `classify`: who is recording, and what;
//! - `route`: volumes and the card routes that keep them;
//! - `format`: the sample format, channels and rate a node runs at;
//! - `health`: the graph's timings over a few seconds, on a connection of
//!   its own, and what was late and why;
//! - `profile`: the jobs a card can do;
//! - `bluetooth_codec`: the codec a Bluetooth card sends its sound in;
//! - `pod`: the SPA pod shapes every param is written in and read from;
//! - `meter`: level taps, only while somebody looks, and the marks of a
//!   level that reached full scale;
//! - `spectrum`: the bands of what one tap hears;
//! - `named_metadata`: one metadata object read whole, on a connection of
//!   its own;
//! - `tone`: the test tones that find which speaker is which, and whether
//!   an output plays at all.

mod bluetooth_codec;
mod classify;
mod core_errors;
mod format;
mod graph;
mod health;
mod meter;
mod named_metadata;
mod pod;
mod profile;
mod route;
mod runtime;
#[cfg(feature = "spectrum")]
mod spectrum;
mod tone;
#[cfg(test)]
mod xorshift;

pub use bluetooth_codec::BluetoothCodec;
pub use classify::{Origin, Recording};
pub use core_errors::{CoreErrors, listen_core_errors};
pub use format::AudioFormat;
pub use graph::{
    Device, GlobalId, Graph, Link, Node, NodeKind, NodeState, Output, Port, PortDirection,
    ProfileSwitch,
};
pub use health::{
    Cause, Health, NodeHealth, StopSignal, StopWatching, cause_of, power_save, stopper,
    watch as watch_health,
};
pub use meter::{CLIP_LEVEL, ClipMarks, peak_dbfs};
pub use named_metadata::{metadata_name, read_metadata};
pub use profile::{Profile, profile_pod};
pub use route::{Availability, Iec958Codec, Route, Volume, channel_abbreviation};
pub use runtime::{AudioCommand, AudioEvent, Connected, GraphExtension};
#[cfg(feature = "spectrum")]
pub use spectrum::{
    BANDS as SPECTRUM_BANDS, FLOOR_DB as SPECTRUM_FLOOR_DB, HIGH_HZ as SPECTRUM_HIGH_HZ,
    LOW_HZ as SPECTRUM_LOW_HZ, band_hz as spectrum_band_hz,
};
pub use tone::TEST_TONE_NODE;

use std::thread::JoinHandle;

/// How one program using this crate names itself in the graph.
///
/// Its connection, level taps and test tones carry these words, and
/// [`Node::is_ours`] and [`Graph::recordings`] tell its own nodes from
/// somebody else's recorder by them. Two programs on the same machine (the
/// mixer and the desktop's shell) each pass their own, so neither hides the
/// other's taps as its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// `application.id` on the connection and on every node it makes.
    pub app_id: &'static str,
    /// `application.name` on the connection and on every node it makes.
    pub app_name: &'static str,
    /// `node.name` of every level tap. A node whose name starts with it is
    /// taken for one of this program's taps before its properties arrive, so
    /// it has to be a name nobody else's nodes start with.
    pub meter_name: &'static str,
}

/// The program the unit tests stand for: not BigSound, so a test that passes
/// only for BigSound's own names fails.
#[cfg(test)]
pub(crate) const TEST_PROGRAM: Identity = Identity {
    app_id: "org.example.Tested",
    app_name: "Tested",
    meter_name: "tested.meter",
};

/// A live reading of the graph. Dropping it stops the thread.
pub struct AudioConnection {
    /// Graph readings and outages, in the order they happened.
    pub events: flume::Receiver<AudioEvent>,
    commands: pipewire::channel::Sender<AudioCommand>,
    worker: Option<JoinHandle<()>>,
}

impl AudioConnection {
    /// Connect on a worker thread as `identity` and start reading.
    ///
    /// Never fails synchronously: a server that is not there arrives as
    /// [`AudioEvent::Unavailable`] and is retried, because PipeWire restarting
    /// is a normal event on a desktop and not an error the caller can act on.
    #[must_use]
    pub fn spawn(identity: Identity) -> Self {
        Self::start(identity, None)
    }

    /// As [`AudioConnection::spawn`], with the caller's own work on the
    /// PipeWire thread: `make` runs there once, before the first connection,
    /// and what it builds lives there until the connection is dropped. See
    /// [`GraphExtension`]; its commands go through
    /// [`AudioCommand::Extension`].
    #[must_use]
    pub fn spawn_extended<E: GraphExtension + 'static>(
        identity: Identity,
        make: impl FnOnce() -> E + Send + 'static,
    ) -> Self {
        Self::start(
            identity,
            Some(Box::new(move || {
                Box::new(make()) as Box<dyn GraphExtension>
            })),
        )
    }

    fn start(identity: Identity, make_extension: Option<runtime::MakeExtension>) -> Self {
        let (events_tx, events_rx) = flume::unbounded();
        let (commands_tx, commands_rx) = pipewire::channel::channel();
        let worker_events = events_tx.clone();
        let worker = match std::thread::Builder::new()
            .name("audio-pipewire".into())
            .spawn(move || runtime::run(identity, make_extension, worker_events, commands_rx))
        {
            Ok(worker) => Some(worker),
            Err(error) => {
                let reason = format!("audio worker spawn failed: {error}");
                log::warn!("{reason}");
                let _ = events_tx.send(AudioEvent::Unavailable { reason });
                None
            }
        };
        Self {
            events: events_rx,
            commands: commands_tx,
            worker,
        }
    }

    /// Ask the server for something. Answers arrive as the next
    /// [`AudioEvent::Graph`], never as a return value: what happened is what the
    /// server says happened, and a command that reported its own success would
    /// be the mixer believing itself.
    pub fn send(&self, command: AudioCommand) {
        if self.commands.send(command).is_err() {
            log::warn!("audio worker gone; command dropped");
        }
    }
}

/// One reading, then hang up. Blocks: call it from a worker thread.
///
/// For the pages that draw the graph as it was when they opened. Anything that
/// has to stay right while a person looks at it wants [`AudioConnection`]
/// instead, and a screen that offers actions wants the connection kept.
///
/// Returns the graph once it has **stopped changing**, not the first one that
/// arrives. Startup is a burst: the registry describes every object, then each
/// proxy answers with its properties, then the metadata says which device is the
/// default, so the first reading is real but incomplete, and a page drawn from
/// it would be missing the word "In use": the first reading has no default
/// output and the next one, a roundtrip later, does. So after each reading it
/// asks the server for a roundtrip, and the graph is settled once two in a
/// row come back with no reading before them: an object announced before the
/// first answer is bound before the second is asked, so its properties, the
/// default metadata's among them, arrive before the second answer.
///
/// # Errors
/// The server's own words when it is not there, or a timeout when the graph
/// has not settled within `patience`.
pub fn read_once(identity: Identity, patience: std::time::Duration) -> Result<Graph, String> {
    let audio = AudioConnection::spawn(identity);
    let deadline = std::time::Instant::now() + patience;
    let mut latest: Option<Graph> = None;
    // A reading arrived since the roundtrip in flight was asked for.
    let mut changed = false;
    let mut asked = false;
    // Roundtrips in a row that came back with no reading before them.
    let mut quiet = 0;
    loop {
        let unsettled = || format!("the sound server did not settle within {patience:?}");
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .ok_or_else(unsettled)?;
        match audio.events.recv_timeout(left) {
            Ok(AudioEvent::Graph(graph)) => {
                latest = Some(graph);
                changed = true;
                if !asked {
                    audio.send(AudioCommand::Roundtrip);
                    asked = true;
                    changed = false;
                }
            }
            Ok(AudioEvent::RoundtripDone) => {
                quiet = if changed { 0 } else { quiet + 1 };
                if quiet == 2
                    && let Some(graph) = latest.take()
                {
                    return Ok(graph);
                }
                changed = false;
                audio.send(AudioCommand::Roundtrip);
            }
            Ok(AudioEvent::Unavailable { reason }) => return Err(reason),
            // A one-shot read asked for no meters, so this is somebody else's
            // level arriving on a shared channel; it says nothing about whether
            // the graph has settled.
            Ok(AudioEvent::Level { .. }) => {}
            #[cfg(feature = "spectrum")]
            Ok(AudioEvent::Spectrum { .. }) => {}
            Err(flume::RecvTimeoutError::Timeout) => return Err(unsettled()),
            Err(flume::RecvTimeoutError::Disconnected) => {
                return Err(String::from("the audio worker stopped"));
            }
        }
    }
}

impl Drop for AudioConnection {
    fn drop(&mut self) {
        let _ = self.commands.send(AudioCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
