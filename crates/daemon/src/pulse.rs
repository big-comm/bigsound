//! The audio graph as the Pulse server (pipewire-pulse) reports it, read
//! with `pactl -f json`: default sink, sinks with their active port and form
//! factor, and the sink each playback stream feeds.
use crate::command::{tool, BoundedCommand};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

/// pipewire-pulse uses a node's `object.serial` as its Pulse index, and
/// copies the PipeWire node properties into `properties`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Sink {
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub active_port: Option<String>,
    #[serde(default)]
    properties: HashMap<String, String>,
}

impl Sink {
    /// PipeWire runtime id, the one `pw-cli set-param` addresses.
    pub fn node_id(&self) -> Option<u32> {
        self.properties.get("object.id")?.parse().ok()
    }

    /// `headphone`, `headset`, `speaker`, `internal`, ... when the device
    /// declares one (ALSA cards, Bluetooth class of device).
    pub fn form_factor(&self) -> Option<&str> {
        self.properties
            .get("device.form_factor")
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SinkInput {
    pub index: u32,
    /// Index of the sink the stream is linked to; absent while unlinked.
    #[serde(default)]
    pub sink: Option<u64>,
    #[serde(default)]
    properties: HashMap<String, String>,
}

impl SinkInput {
    pub fn node_id(&self) -> Option<u32> {
        self.properties.get("object.id")?.parse().ok()
    }

    fn node_name(&self) -> Option<&str> {
        self.properties.get("node.name").map(String::as_str)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub default_sink: Option<String>,
    pub sinks: Vec<Sink>,
    pub inputs: Vec<SinkInput>,
}

fn pactl_json(args: &[&str]) -> Result<Vec<u8>> {
    let output = tool("pactl")
        .args(["-f", "json"])
        .args(args)
        .bounded_output()
        .with_context(|| format!("running pactl {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "pactl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn read_sinks() -> Result<Vec<Sink>> {
    serde_json::from_slice(&pactl_json(&["list", "sinks"])?).context("parsing pactl sink list")
}

pub fn read() -> Result<Graph> {
    #[derive(Deserialize)]
    struct ServerInfo {
        #[serde(default)]
        default_sink_name: Option<String>,
    }
    let server: ServerInfo =
        serde_json::from_slice(&pactl_json(&["info"])?).context("parsing pactl info")?;
    Ok(Graph {
        default_sink: server.default_sink_name.filter(|name| !name.is_empty()),
        sinks: read_sinks()?,
        inputs: serde_json::from_slice(&pactl_json(&["list", "sink-inputs"])?)
            .context("parsing pactl sink-input list")?,
    })
}

impl Graph {
    pub fn sink(&self, name: &str) -> Option<&Sink> {
        self.sinks.iter().find(|sink| sink.name == name)
    }

    /// BigSound's own playback stream into the real device.
    pub fn output_stream(&self) -> Option<&SinkInput> {
        self.inputs
            .iter()
            .find(|input| input.node_name() == Some("BigSound.output"))
    }

    /// The real sink receiving BigSound's processed audio.
    pub fn sink_behind_output(&self) -> Option<&Sink> {
        let index = self.output_stream()?.sink?;
        self.sinks
            .iter()
            .find(|sink| u64::from(sink.index) == index && sink.name != "BigSound")
    }

    /// Sinks BigSound can play through, by name.
    pub fn real_sink_names(&self) -> Vec<String> {
        self.sinks
            .iter()
            .filter(|sink| crate::routing::valid_sink_name(&sink.name))
            .map(|sink| sink.name.clone())
            .collect()
    }

    /// `(name, description)` of every real sink, sorted by description.
    pub fn output_devices(&self) -> Vec<(String, String)> {
        let mut devices: Vec<(String, String)> = self
            .sinks
            .iter()
            .filter(|sink| crate::routing::valid_sink_name(&sink.name))
            .map(|sink| {
                let description = if sink.description.is_empty() {
                    sink.name.clone()
                } else {
                    sink.description.clone()
                };
                (sink.name.clone(), description)
            })
            .collect();
        devices.sort_by(|a, b| a.1.cmp(&b.1));
        devices
    }

    /// The device being listened on: the default sink, or the real sink
    /// behind `BigSound.output` while BigSound is the default.
    pub fn listening_sink(&self) -> Option<&Sink> {
        match self.default_sink.as_deref()? {
            "BigSound" => self.sink_behind_output(),
            name => self.sink(name),
        }
    }
}

/// Stable identifier of a listening device for per-device state:
/// `<sink>::<port>` when the sink reports an active port (a laptop codec
/// keeps one sink and flips the port when headphones are plugged in),
/// otherwise `<sink>`.
pub fn device_id(sink: &Sink) -> String {
    match sink.active_port.as_deref() {
        Some(port) if !port.is_empty() => format!("{}::{port}", sink.name),
        _ => sink.name.clone(),
    }
}

/// The text profile `match_patterns` are matched against: the device id,
/// prefixed with `<form-factor>@` when the device declares one, e.g.
/// `headphone@bluez_output.00_1B_66_A1_B2_C3.1`.
pub fn match_text(sink: &Sink) -> String {
    match sink.form_factor() {
        Some(form_factor) => format!("{form_factor}@{}", device_id(sink)),
        None => device_id(sink),
    }
}

/// Whether one `pactl -f json subscribe` line reports a change the daemon
/// follows. Client and module events are skipped: every `pactl` the daemon
/// runs is a client coming and going.
pub fn relevant_event(line: &str) -> bool {
    #[derive(Deserialize)]
    struct Event<'a> {
        on: &'a str,
    }
    serde_json::from_str::<Event>(line)
        .is_ok_and(|event| matches!(event.on, "sink" | "sink-input" | "server" | "card"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pactl -f json list sinks` (pipewire-pulse 1.6, libpulse 17).
    const SINKS: &str = r#"[
      {"index":80,"state":"RUNNING","name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
       "description":"Built-in Audio Analog Stereo","properties":{"object.id":"73",
       "object.serial":"80","device.form_factor":"internal"},
       "ports":[{"name":"analog-output-headphones","type":"Headphones"}],
       "active_port":"analog-output-headphones","formats":["pcm"]},
      {"index":38671,"name":"BigSound","description":"BigSound (DSP)",
       "properties":{"object.id":"128","object.serial":"38671"},"ports":[],"active_port":null},
      {"index":900,"name":"bluez_output.00_1B_66_A1_B2_C3.1","description":"Headphones",
       "properties":{"object.id":"95","device.form_factor":"headphone"},"active_port":null}
    ]"#;
    const INPUTS: &str = r#"[
      {"index":5046,"sink":38671,"owner_module":null,"properties":{"node.name":"Firefox","object.id":"104"}},
      {"index":38672,"sink":80,"properties":{"node.name":"BigSound.output","object.id":"119"}}
    ]"#;

    fn graph(default: &str) -> Graph {
        Graph {
            default_sink: Some(default.into()),
            sinks: serde_json::from_str(SINKS).unwrap(),
            inputs: serde_json::from_str(INPUTS).unwrap(),
        }
    }

    #[test]
    fn resolves_device_behind_bigsound() {
        let graph = graph("BigSound");
        let output = graph.output_stream().unwrap();
        assert_eq!((output.index, output.node_id()), (38672, Some(119)));
        let device = graph.listening_sink().unwrap();
        assert_eq!(
            device_id(device),
            "alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"
        );
        assert_eq!(
            match_text(device),
            "internal@alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"
        );
        let bigsound = graph.sink("BigSound").unwrap();
        assert_eq!((bigsound.index, bigsound.node_id()), (38671, Some(128)));
    }

    #[test]
    fn device_chosen_directly_is_listened_on() {
        let graph = graph("bluez_output.00_1B_66_A1_B2_C3.1");
        let device = graph.listening_sink().unwrap();
        assert_eq!(
            match_text(device),
            "headphone@bluez_output.00_1B_66_A1_B2_C3.1"
        );
    }

    #[test]
    fn unusable_node_id_is_absent() {
        let mut graph = graph("BigSound");
        let sink = &mut graph.sinks[1];
        for bad in ["", "x12", "-1", "4294967296"] {
            sink.properties.insert("object.id".into(), bad.into());
            assert_eq!(sink.node_id(), None, "{bad:?}");
        }
        sink.properties.remove("object.id");
        assert_eq!(sink.node_id(), None);
        assert!(graph.sink("speaker-a").is_none());
    }

    #[test]
    fn unlinked_output_has_no_device() {
        let mut graph = graph("BigSound");
        graph.inputs[1].sink = None;
        assert!(graph.sink_behind_output().is_none());
        graph.inputs[1].sink = Some(38671);
        assert!(graph.sink_behind_output().is_none());
    }

    #[test]
    fn output_devices_exclude_bigsound() {
        assert_eq!(
            graph("BigSound").output_devices(),
            [
                (
                    "alsa_output.pci-0000_00_1f.3.analog-stereo".to_string(),
                    "Built-in Audio Analog Stereo".to_string()
                ),
                (
                    "bluez_output.00_1B_66_A1_B2_C3.1".to_string(),
                    "Headphones".to_string()
                ),
            ]
        );
    }

    #[test]
    fn follows_sink_and_server_events_only() {
        for line in [
            r#"{"index":80,"event":"change","on":"sink"}"#,
            r#"{"index":5046,"event":"new","on":"sink-input"}"#,
            r#"{"index":4294967295,"event":"change","on":"server"}"#,
            r#"{"index":62,"event":"change","on":"card"}"#,
        ] {
            assert!(relevant_event(line), "{line}");
        }
        for line in [
            r#"{"index":46902,"event":"new","on":"client"}"#,
            r#"{"index":3,"event":"change","on":"source"}"#,
            "Got SIGINT, exiting.",
            "",
        ] {
            assert!(!relevant_event(line), "{line}");
        }
    }
}
