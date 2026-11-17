//! The command's PipeWire side, through `bigsound-audio`: one connection
//! for the graph (the device in use's node) and for the writes into
//! `bigsound-devices` a change publishes, and BigSound's metadata read
//! whole, each object on a connection of its own (see
//! [`bigsound_audio::read_metadata`]: a long-lived reading may miss a
//! change made while another program binds it).

use anyhow::{bail, Result};
use bigsound_audio::{AudioCommand, AudioConnection, AudioEvent, Graph, Identity, Node};
use bigsound_core::metadata::{Listening, DEVICES, LISTENING, METADATA};
use bigsound_core::Error;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How the command names its connections; it makes no node of its own.
const CLI: Identity = Identity {
    app_id: "com.bigcommunity.BigSound",
    app_name: "bigsound",
    meter_name: "bigsound-cli.meter",
};

/// How long the command waits for the server's reading, and for BigSound's
/// metadata objects to appear (WirePlumber may be starting).
const PATIENCE: Duration = Duration::from_secs(2);

/// How long a reading of a metadata object waits for WirePlumber, which
/// owns it and answers once the work each change starts there lets it.
const OWNER_WAIT: Duration = Duration::from_secs(5);

pub struct Sound {
    audio: AudioConnection,
    graph: Graph,
    /// The entries of BigSound's runtime metadata (see [`METADATA`]) when
    /// connecting; `None` while WirePlumber does not run BigSound's
    /// configuration.
    runtime: Option<BTreeMap<String, String>>,
}

impl Sound {
    /// Connect, read the graph and BigSound's runtime metadata, waiting at
    /// most [`PATIENCE`] for it to appear: once that passes without it, the
    /// reading says so (see [`Sound::runtime_entries`]).
    ///
    /// # Errors
    ///
    /// When there is no PipeWire to connect to, or it does not answer.
    pub fn connect() -> Result<Self> {
        let audio = AudioConnection::spawn(CLI);
        let deadline = Instant::now() + PATIENCE;
        let mut sound = Self {
            audio,
            graph: Graph::default(),
            runtime: None,
        };
        if !sound.next_graph(deadline)? {
            bail!("PipeWire said nothing for {PATIENCE:?}");
        }
        sound.roundtrip(deadline)?;
        while sound.graph.metadata(METADATA).is_none() {
            if !sound.next_graph(deadline)? {
                return Ok(sound);
            }
        }
        sound.runtime = read(METADATA).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(sound)
    }

    /// Take the next reading, waiting until `deadline`. Whether one came.
    fn next_graph(&mut self, deadline: Instant) -> Result<bool> {
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.audio.events.recv_timeout(left) {
                Ok(AudioEvent::Graph(graph)) => {
                    self.graph = graph;
                    return Ok(true);
                }
                Ok(AudioEvent::Unavailable { reason }) => bail!("PipeWire: {reason}"),
                Ok(_) => {}
                Err(flume::RecvTimeoutError::Timeout) => break,
                Err(flume::RecvTimeoutError::Disconnected) => bail!("the PipeWire thread ended"),
            }
        }
        Ok(false)
    }

    /// A roundtrip with the server: afterwards the reading holds everything
    /// it had said, and it has every write sent before.
    fn roundtrip(&mut self, deadline: Instant) -> Result<()> {
        self.audio.send(AudioCommand::Roundtrip);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.audio.events.recv_timeout(left) {
                Ok(AudioEvent::Graph(graph)) => self.graph = graph,
                Ok(AudioEvent::RoundtripDone) => return Ok(()),
                Ok(AudioEvent::Unavailable { reason }) => bail!("PipeWire: {reason}"),
                Ok(_) => {}
                Err(flume::RecvTimeoutError::Timeout) => break,
                Err(flume::RecvTimeoutError::Disconnected) => bail!("the PipeWire thread ended"),
            }
        }
        bail!("PipeWire did not answer in time")
    }

    /// What `processing.lua` tells of the default output, once it handles
    /// it; `None` while the default output is no device, or BigSound's
    /// configuration is not loaded.
    pub fn listening(&self) -> Option<Listening> {
        let told = self.runtime.as_ref()?.get(LISTENING)?;
        serde_json::from_str(told).ok()
    }

    /// The node of the output `listening` names by its key.
    pub fn node_of(&self, listening: &Listening) -> Option<&Node> {
        self.graph.nodes().find(|node| listening.is_of(&node.name))
    }

    /// The entries of BigSound's runtime metadata (see [`METADATA`]); `None`
    /// while WirePlumber does not run BigSound's configuration.
    pub fn runtime_entries(&self) -> Option<&BTreeMap<String, String>> {
        self.runtime.as_ref()
    }

    /// The `bigsound-devices` entries as WirePlumber holds them now, this
    /// connection's writes included.
    ///
    /// # Errors
    ///
    /// When the server does not answer, or WirePlumber has no
    /// `bigsound-devices`.
    pub fn devices_now(&mut self) -> Result<BTreeMap<String, String>, Error> {
        let failed = |e: anyhow::Error| Error::Failed(format!("{e:#}"));
        self.roundtrip(Instant::now() + OWNER_WAIT)
            .map_err(failed)?;
        read(DEVICES)?.ok_or_else(|| {
            Error::Failed(
                "WirePlumber is not running BigSound's configuration (no bigsound-devices \
                 metadata), so nothing changed; start it or run systemctl --user restart \
                 wireplumber.service"
                    .into(),
            )
        })
    }

    /// Write `writes` into `bigsound-devices`, each `(key, value)`, a
    /// `None` value removing the key, then read it again: every write must
    /// be there.
    ///
    /// # Errors
    ///
    /// When one is not, or the server does not answer.
    pub fn publish(&mut self, writes: &[(String, Option<String>)]) -> Result<(), Error> {
        for (key, value) in writes {
            self.audio.send(AudioCommand::SetMetadata {
                name: DEVICES.to_owned(),
                key: key.clone(),
                value: value.clone(),
            });
        }
        let held = self.devices_now()?;
        let missing = writes
            .iter()
            .find(|(key, value)| held.get(key) != value.as_ref());
        match missing {
            Some((key, _)) => Err(Error::Failed(format!(
                "WirePlumber did not take '{key}' of bigsound-devices"
            ))),
            None => Ok(()),
        }
    }
}

/// The entries of metadata object `name` as WirePlumber holds them now;
/// `None` without it.
fn read(name: &str) -> Result<Option<BTreeMap<String, String>>, Error> {
    bigsound_audio::read_metadata(CLI, name, OWNER_WAIT)
        .map_err(|e| Error::Failed(format!("reading the {name} metadata: {e}")))
}
