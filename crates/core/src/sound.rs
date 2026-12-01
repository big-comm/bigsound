// SPDX-License-Identifier: GPL-3.0-or-later
//! BigSound's own state through PipeWire, for the command line and the
//! window: what `processing.lua` tells in BigSound's runtime metadata, the
//! node of the device in use, the `bigsound-devices` mirror a change
//! publishes under the files' lock (see [`crate::state_files::write`]), and
//! the window's Voice choices in the runtime metadata.
//!
//! [`Sound`] holds one connection, for the graph and for the writes into
//! `bigsound-devices`; each metadata object is read whole on a connection of
//! its own (see [`bigsound_audio::read_metadata`]: a long-lived reading may miss a
//! change made while another program binds it). It blocks: run it off any
//! main loop.

use crate::Error;
use crate::change::{Profiles, playable};
use crate::metadata::{DEVICES, Entries, Listening, METADATA, mirror_writes};
use crate::profiles::load_profiles;
use crate::state::{Reading, Sink, State};
use crate::state_files::{Files, Publishing, write};
use bigsound_audio::{AudioCommand, AudioConnection, AudioEvent, Graph, Identity, NodeState};
use std::time::{Duration, Instant};

/// How long [`Sound::publish`] waits for the graph to show its writes.
const ECHO_WAIT: Duration = Duration::from_secs(1);

/// The session manager's metadata of the default devices.
const DEFAULT: &str = "default";

/// How long [`Sound::connect`] waits for the server's reading and for
/// BigSound's metadata objects to appear (WirePlumber may be starting), and
/// a reading of a metadata object for WirePlumber, which owns it and answers
/// once the work each change starts there lets it. A busy machine takes
/// more than 2 s.
const OWNER_WAIT: Duration = Duration::from_secs(5);

/// The node of the output `listening` names by its key, in `graph`.
pub fn sink_in_use<'a>(graph: &'a Graph, listening: &Listening) -> Option<Sink<'a>> {
    let node = graph.nodes().find(|node| listening.is_of(&node.name))?;
    Some(Sink {
        name: &node.name,
        api: node.device_api.as_deref(),
        form_factor: node.form_factor.as_deref(),
        bus: node.bus.as_deref(),
        pro_audio: node.pro_audio,
        running: node.state == NodeState::Running,
    })
}

/// The entries of BigSound's runtime metadata as WirePlumber holds them now,
/// read on a connection of its own as `identity`; `None` while it does not
/// run BigSound's configuration.
///
/// # Errors
///
/// [`Error::Failed`] when the server is not there or does not answer.
pub fn read_runtime(identity: Identity) -> Result<Option<Entries>, Error> {
    read(identity, METADATA, OWNER_WAIT)
}

/// The entries of metadata object `name` as WirePlumber holds them now,
/// waiting at most `wait`; `None` without it.
fn read(identity: Identity, name: &str, wait: Duration) -> Result<Option<Entries>, Error> {
    bigsound_audio::read_metadata(identity, name, wait)
        .map_err(|e| Error::Failed(format!("reading the {name} metadata: {e}")))
}

/// A connection to PipeWire for BigSound's state.
pub struct Sound {
    identity: Identity,
    audio: AudioConnection,
    graph: Graph,
    /// The entries of BigSound's runtime metadata when connecting; `None`
    /// while WirePlumber does not run BigSound's configuration.
    runtime: Option<Entries>,
    /// How long each answer of the server is waited for.
    patience: Duration,
}

impl Sound {
    /// Connect as `identity`, read the graph and BigSound's runtime
    /// metadata, waiting at most 5 s for PipeWire and for that metadata to
    /// appear (once that passes without it, the reading says so, see
    /// [`Sound::runtime_entries`]), then at most 5 s more for WirePlumber to
    /// answer its reading.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when there is no PipeWire to connect to, or it does
    /// not answer.
    pub fn connect(identity: Identity) -> Result<Self, Error> {
        Self::connect_within(identity, OWNER_WAIT)
    }

    /// [`Sound::connect`], waiting at most `patience` for PipeWire and for
    /// both of BigSound's metadata objects, and as long for each answer
    /// after: a WirePlumber just started creates them once it has loaded
    /// BigSound's script.
    ///
    /// # Errors
    ///
    /// As [`Sound::connect`].
    pub fn connect_within(identity: Identity, patience: Duration) -> Result<Self, Error> {
        let audio = AudioConnection::spawn(identity);
        let deadline = Instant::now() + patience;
        let mut sound = Self {
            identity,
            audio,
            graph: Graph::default(),
            runtime: None,
            patience,
        };
        if !sound.next_graph(deadline)? {
            return Err(Error::Failed(format!(
                "PipeWire said nothing for {patience:?}"
            )));
        }
        sound.roundtrip(deadline)?;
        while sound.graph.metadata(METADATA).is_none() || sound.graph.metadata(DEVICES).is_none() {
            if !sound.next_graph(deadline)? {
                break;
            }
        }
        if sound.graph.metadata(METADATA).is_none() {
            return Ok(sound);
        }
        sound.runtime = read_runtime(identity)?;
        Ok(sound)
    }

    /// Take the next reading, waiting until `deadline`. Whether one came.
    fn next_graph(&mut self, deadline: Instant) -> Result<bool, Error> {
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.audio.events.recv_timeout(left) {
                Ok(AudioEvent::Graph(graph)) => {
                    self.graph = graph;
                    return Ok(true);
                }
                Ok(AudioEvent::Unavailable { reason }) => {
                    return Err(Error::Failed(format!("PipeWire: {reason}")));
                }
                Ok(_) => {}
                Err(flume::RecvTimeoutError::Timeout) => break,
                Err(flume::RecvTimeoutError::Disconnected) => {
                    return Err(Error::Failed("the PipeWire thread ended".into()));
                }
            }
        }
        Ok(false)
    }

    /// A roundtrip with the server: afterwards the reading holds everything
    /// it had said, and it has every write sent before.
    fn roundtrip(&mut self, deadline: Instant) -> Result<(), Error> {
        self.audio.send(AudioCommand::Roundtrip);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.audio.events.recv_timeout(left) {
                Ok(AudioEvent::Graph(graph)) => self.graph = graph,
                Ok(AudioEvent::RoundtripDone) => return Ok(()),
                Ok(AudioEvent::Unavailable { reason }) => {
                    return Err(Error::Failed(format!("PipeWire: {reason}")));
                }
                Ok(_) => {}
                Err(flume::RecvTimeoutError::Timeout) => break,
                Err(flume::RecvTimeoutError::Disconnected) => {
                    return Err(Error::Failed("the PipeWire thread ended".into()));
                }
            }
        }
        Err(Error::Failed("PipeWire did not answer in time".into()))
    }

    /// The entries of BigSound's runtime metadata when connecting; `None`
    /// while WirePlumber does not run BigSound's configuration.
    pub fn runtime_entries(&self) -> Option<&Entries> {
        self.runtime.as_ref()
    }

    /// The state as the files, the runtime metadata and the graph hold it.
    ///
    /// # Errors
    ///
    /// Those of [`Reading::read`] and [`State::new`].
    pub fn state(&self) -> Result<State, Error> {
        let reading = Reading::read(self.runtime.clone())?;
        let listening = reading.listening();
        let sink = listening
            .as_ref()
            .and_then(|listening| sink_in_use(&self.graph, listening));
        State::new(&reading, sink)
    }

    /// Change the files as `change` does, given the profiles there and the
    /// runtime metadata, under their lock (see [`write()`]), and publish the
    /// mirror before letting go.
    ///
    /// # Errors
    ///
    /// Those of [`write()`]: the files are as they were after one.
    pub fn change<T>(
        &mut self,
        change: impl FnOnce(&mut Files, &Profiles, Option<&Entries>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.change_with(change, |_, _| Ok(Vec::new()))
    }

    /// Write into the `bigsound-devices` mirror the keys no file of
    /// BigSound's renders, such as the plugins' fault marks (see
    /// [`crate::faults`]) and the microphones' entries the microphone app
    /// renders from its settings: what `writes` returns for the mirror's
    /// entries now, each `(key, value)`, a `None` value removing the key.
    /// They go with the files' rendering, under their lock, as
    /// [`Sound::change`] publishes it; whatever `writes` reads is read
    /// under that lock too, so the last publisher read the newest file.
    ///
    /// # Errors
    ///
    /// Those of [`write()`], and what `writes` returns: nothing is
    /// published then.
    pub fn change_mirror(
        &mut self,
        writes: impl FnOnce(&Files, &Entries) -> Result<Vec<(String, Option<String>)>, Error>,
    ) -> Result<(), Error> {
        self.change_with(|_, _, _| Ok(()), writes)
    }

    /// [`Sound::change`], publishing first what `extra` returns for the
    /// files as changed and the mirror's entries (see
    /// [`Sound::change_mirror`]): a change of a file whose entries another
    /// program renders, such as each microphone's own chain.
    ///
    /// # Errors
    ///
    /// As [`Sound::change_mirror`].
    pub fn change_with<T>(
        &mut self,
        change: impl FnOnce(&mut Files, &Profiles, Option<&Entries>) -> Result<T, Error>,
        extra: impl FnOnce(&Files, &Entries) -> Result<Vec<(String, Option<String>)>, Error>,
    ) -> Result<T, Error> {
        let runtime = self.runtime.clone();
        let mut extra = Some(extra);
        // Each key the change's writes touched, with the value it held.
        let mut before: Vec<(String, Option<String>)> = Vec::new();
        #[expect(
            clippy::disallowed_methods,
            reason = "the owner of a change: it publishes the mirror under the lock"
        )]
        write(
            |files| change(files, &load_profiles(), runtime.as_ref()),
            |files, publishing| {
                if publishing == Publishing::Restore {
                    return self.publish(DEVICES, &before).map(drop);
                }
                let written = self.entries_now(DEVICES)?;
                let extra = match extra.take() {
                    Some(extra) => extra(files, &written)?,
                    None => Vec::new(),
                };
                // The profiles read again: a preset the change wrote is one.
                let writes = mirror_writes(&written, extra, files, &load_profiles(), playable);
                before = writes
                    .iter()
                    .map(|(key, _)| (key.clone(), written.get(key).cloned()))
                    .collect();
                self.publish(DEVICES, &writes).map(drop)
            },
        )
    }

    /// The graph as read last: when connecting, or by a change since.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Write `writes` into BigSound's runtime metadata, each `(key,
    /// value)`, a `None` value removing the key, and read it again (see
    /// [`Sound::runtime_entries`]): every write must be there. Only the
    /// window's Voice writes there (see [`crate::voice`]); the files are not
    /// touched, so no lock is taken.
    ///
    /// # Errors
    ///
    /// [`Error::NotLoaded`] while WirePlumber does not run BigSound's
    /// configuration; [`Error::Failed`] when a write is not there, or the
    /// server does not answer.
    pub fn set_runtime(&mut self, writes: &[(String, Option<String>)]) -> Result<(), Error> {
        if self.runtime.is_none() {
            return Err(Error::NotLoaded);
        }
        self.runtime = Some(self.publish(METADATA, writes)?);
        Ok(())
    }

    /// Remove entry `key` of the session manager's `default` metadata while
    /// it names the node `node`, as `{"name": <node>}`; whether it did. The
    /// files are not touched, so no lock is taken.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the metadata cannot be read, or the removal is
    /// not there afterwards.
    pub fn forget_default(&mut self, key: &str, node: &str) -> Result<bool, Error> {
        let named = read(self.identity, DEFAULT, self.patience)?
            .and_then(|entries| entries.get(key).cloned())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|value| value["name"] == node);
        if named {
            self.publish(DEFAULT, &[(key.to_owned(), None)])?;
        }
        Ok(named)
    }

    /// Whether the graph shows every one of `writes` in metadata `name`.
    fn shows(&self, name: &str, writes: &[(String, Option<String>)]) -> bool {
        let held = self.graph.metadata(name);
        writes
            .iter()
            .all(|(key, value)| held.and_then(|held| held.get(key)) == value.as_ref())
    }

    /// The entries of BigSound's metadata object `name` as WirePlumber
    /// holds them now, this connection's writes included.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the server does not answer, [`Error::NotLoaded`]
    /// when WirePlumber has no such object.
    fn entries_now(&mut self, name: &str) -> Result<Entries, Error> {
        self.roundtrip(Instant::now() + self.patience)?;
        read(self.identity, name, self.patience)?.ok_or(Error::NotLoaded)
    }

    /// Write `writes` into metadata object `name`, each `(key, value)`, a
    /// `None` value removing the key, then read it again: every write must
    /// be there. The entries read.
    ///
    /// Before that reading binds the object, the graph shows the writes as
    /// WirePlumber passes them on, or [`ECHO_WAIT`] passes: a bind while
    /// it passes them on keeps them from every program that follows the
    /// object, such as the window watching `revision`.
    ///
    /// # Errors
    ///
    /// When one is not, or the server does not answer.
    fn publish(
        &mut self,
        name: &str,
        writes: &[(String, Option<String>)],
    ) -> Result<Entries, Error> {
        for (key, value) in writes {
            self.audio.send(AudioCommand::SetMetadata {
                name: name.to_owned(),
                key: key.clone(),
                value: value.clone(),
            });
        }
        let deadline = Instant::now() + ECHO_WAIT;
        while !self.shows(name, writes) && self.next_graph(deadline)? {}
        let held = self.entries_now(name)?;
        let missing = writes
            .iter()
            .find(|(key, value)| held.get(key) != value.as_ref());
        match missing {
            Some((key, _)) => Err(Error::Failed(format!(
                "WirePlumber did not take '{key}' of {name}"
            ))),
            None => Ok(held),
        }
    }
}
