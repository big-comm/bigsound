//! The outputs as the Pulse server (pipewire-pulse) reports them, read with
//! `pactl -f json`: the default sink, every sink with its active port, form
//! factor and state, and the programs playing.
use crate::command::{checked_output, tool, TIMEOUT};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

/// pipewire-pulse copies the PipeWire node properties into `properties`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Sink {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub active_port: Option<String>,
    /// `RUNNING`, `IDLE` or `SUSPENDED`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    properties: HashMap<String, String>,
}

impl Sink {
    /// PipeWire runtime id, the one `pw-cli set-param` addresses.
    pub fn node_id(&self) -> Option<u32> {
        self.properties.get("object.id")?.parse().ok()
    }

    /// PipeWire's `object.serial`, never reused within a session.
    pub fn serial(&self) -> Option<u64> {
        self.properties.get("object.serial")?.parse().ok()
    }

    /// `headphone`, `headset`, `speaker`, `internal`, ... when the device
    /// declares one (ALSA cards, Bluetooth class of device).
    pub fn form_factor(&self) -> Option<&str> {
        self.properties
            .get("device.form_factor")
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    /// An ALSA or Bluetooth output: the sinks BigSound's WirePlumber script
    /// gives the filter graph.
    pub fn is_device(&self) -> bool {
        matches!(
            self.properties.get("device.api").map(String::as_str),
            Some("alsa" | "bluez5")
        )
    }

    pub fn is_bluetooth(&self) -> bool {
        self.properties.get("device.api").map(String::as_str) == Some("bluez5")
    }

    /// An output of a card in its pro-audio profile: PipeWire's ALSA
    /// plugin marks its nodes `device.profile.pro`, and names their mapping
    /// `pro-output-<n>`. An audio interface there is set up for recording.
    pub fn is_pro_audio(&self) -> bool {
        let property = |key: &str| self.properties.get(key).map(String::as_str);
        property("device.profile.pro") == Some("true")
            || property("device.profile.name").is_some_and(|name| name.starts_with("pro-output-"))
    }

    /// An ALSA output on the USB bus, as udev reports the card.
    pub fn is_usb(&self) -> bool {
        !self.is_bluetooth() && self.properties.get("device.bus").map(String::as_str) == Some("usb")
    }

    pub fn description(&self) -> &str {
        if self.description.is_empty() {
            &self.name
        } else {
            &self.description
        }
    }
}

/// A program's playback stream (a Pulse sink input).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Stream {
    #[serde(default)]
    properties: HashMap<String, String>,
}

impl Stream {
    fn property(&self, key: &str) -> &str {
        self.properties.get(key).map_or("", String::as_str)
    }

    /// PipeWire's `object.serial`, never reused within a session.
    pub fn serial(&self) -> Option<u64> {
        self.properties.get("object.serial")?.parse().ok()
    }

    /// What identifies the program across runs: its executable, else the
    /// name it gives itself. BigSound's WirePlumber hook reads the same.
    pub fn program(&self) -> &str {
        match self.property("application.process.binary") {
            "" => self.property("application.name"),
            binary => binary,
        }
    }

    pub fn application(&self) -> &str {
        self.property("application.name")
    }

    pub fn icon(&self) -> &str {
        self.property("application.icon_name")
    }

    /// A browser tab's page title; Chromium names every stream "Playback".
    pub fn title(&self) -> &str {
        self.property("media.name")
    }

    /// A program's own stream: filters and loopbacks (a link group) play
    /// what other programs played.
    fn is_program(&self) -> bool {
        self.property("media.class") == "Stream/Output/Audio"
            && !self.properties.contains_key("node.link-group")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub default_sink: Option<String>,
    pub sinks: Vec<Sink>,
    /// The programs playing, oldest first.
    pub streams: Vec<Stream>,
}

fn pactl_json(args: &[&str]) -> Result<Vec<u8>> {
    let output = checked_output(tool("pactl").args(["-f", "json"]).args(args), TIMEOUT)?;
    Ok(output.stdout)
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
        sinks: serde_json::from_slice(&pactl_json(&["list", "sinks"])?)
            .context("parsing pactl sink list")?,
        streams: program_streams(&pactl_json(&["list", "sink-inputs"])?)?,
    })
}

fn program_streams(json: &[u8]) -> Result<Vec<Stream>> {
    let mut streams: Vec<Stream> =
        serde_json::from_slice(json).context("parsing pactl sink input list")?;
    streams.retain(|stream| stream.is_program() && stream.serial().is_some());
    streams.sort_by_key(Stream::serial);
    Ok(streams)
}

impl Graph {
    /// The device BigSound processes: the default sink, when it is a
    /// device (see [`Sink::is_device`]).
    pub fn default_device(&self) -> Option<&Sink> {
        let name = self.default_sink.as_deref()?;
        self.sinks
            .iter()
            .find(|sink| sink.name == name)
            .filter(|sink| sink.is_device())
    }

    pub fn devices(&self) -> impl Iterator<Item = &Sink> {
        self.sinks.iter().filter(|sink| sink.is_device())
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
/// `headphone@bluez_output.00_1B_66_A1_B2_C3.1`. With `headphone`, the
/// person said it is one, whatever it declares.
pub fn match_text(sink: &Sink, headphone: bool) -> String {
    let form_factor = if headphone {
        Some("headphone")
    } else {
        sink.form_factor()
    };
    match form_factor {
        Some(form_factor) => format!("{form_factor}@{}", device_id(sink)),
        None => device_id(sink),
    }
}

/// The device declares a headphone or headset form factor.
pub fn declares_headphone(sink: &Sink) -> bool {
    matches!(sink.form_factor(), Some("headphone" | "headset"))
}

/// The device declares a headphone, headset or speaker form factor: what it
/// is for listening.
pub fn declares_listening_kind(sink: &Sink) -> bool {
    declares_headphone(sink) || sink.form_factor() == Some("speaker")
}

/// Whether one `pactl -f json subscribe` line reports a change the daemon
/// follows: outputs coming, going or starting to play, the default sink and
/// port switches, programs playing and recording streams (an echo
/// canceller's reference is one). Client and module events are skipped:
/// every `pactl` the daemon runs is a client coming and going.
pub fn relevant_event(line: &str) -> bool {
    #[derive(Deserialize)]
    struct Event<'a> {
        on: &'a str,
    }
    serde_json::from_str::<Event>(line).is_ok_and(|event| {
        matches!(
            event.on,
            "sink" | "server" | "card" | "sink-input" | "source-output"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pactl -f json list sinks` (pipewire-pulse 1.6, libpulse 17).
    const SINKS: &str = r#"[
      {"index":80,"state":"RUNNING","name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
       "description":"Built-in Audio Analog Stereo","properties":{"object.id":"73",
       "object.serial":"80","device.api":"alsa","device.form_factor":"internal"},
       "ports":[{"name":"analog-output-headphones","type":"Headphones"}],
       "active_port":"analog-output-headphones","formats":["pcm"]},
      {"index":38671,"name":"effect_input.eq","description":"",
       "properties":{"object.id":"128","object.serial":"38671"},"ports":[],"active_port":null},
      {"index":900,"name":"bluez_output.00_1B_66_A1_B2_C3.1","description":"Headphones",
       "properties":{"object.id":"95","device.api":"bluez5","device.form_factor":"headphone"},
       "active_port":null}
    ]"#;

    fn graph(default: &str) -> Graph {
        Graph {
            default_sink: Some(default.into()),
            sinks: serde_json::from_str(SINKS).unwrap(),
            streams: Vec::new(),
        }
    }

    #[test]
    fn default_device_has_port_and_form_factor() {
        let graph = graph("alsa_output.pci-0000_00_1f.3.analog-stereo");
        let device = graph.default_device().unwrap();
        assert_eq!(
            (device.node_id(), device.state.as_str()),
            (Some(73), "RUNNING")
        );
        assert_eq!(
            device_id(device),
            "alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"
        );
        assert_eq!(
            match_text(device, false),
            "internal@alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"
        );
        assert!(!declares_headphone(device));
        let headphones = graph.sinks[2].clone();
        assert_eq!(
            match_text(&headphones, false),
            "headphone@bluez_output.00_1B_66_A1_B2_C3.1"
        );
        assert!(declares_headphone(&headphones));
    }

    #[test]
    fn headphone_answer_overrides_form_factor() {
        let mut speaker = graph("missing").sinks[2].clone();
        speaker.properties.remove("device.form_factor");
        assert_eq!(
            match_text(&speaker, false),
            "bluez_output.00_1B_66_A1_B2_C3.1"
        );
        speaker
            .properties
            .insert("device.form_factor".into(), "speaker".into());
        assert_eq!(
            match_text(&speaker, true),
            "headphone@bluez_output.00_1B_66_A1_B2_C3.1"
        );
    }

    #[test]
    fn virtual_default_sink_is_no_device() {
        assert!(graph("missing").default_device().is_none());
        let graph = graph("effect_input.eq");
        assert!(graph.default_device().is_none());
        assert_eq!(graph.sinks[1].description(), "effect_input.eq");
        assert_eq!(graph.devices().count(), 2);
    }

    #[test]
    fn unusable_node_id_is_absent() {
        let mut graph = graph("effect_input.eq");
        let sink = &mut graph.sinks[1];
        for bad in ["", "x12", "-1", "4294967296"] {
            sink.properties.insert("object.id".into(), bad.into());
            assert_eq!(sink.node_id(), None, "{bad:?}");
        }
        sink.properties.remove("object.id");
        assert_eq!(sink.node_id(), None);
    }

    #[test]
    fn follows_sink_server_and_card_events() {
        for line in [
            r#"{"index":80,"event":"change","on":"sink"}"#,
            r#"{"index":4294967295,"event":"change","on":"server"}"#,
            r#"{"index":62,"event":"change","on":"card"}"#,
            r#"{"index":5046,"event":"new","on":"sink-input"}"#,
            r#"{"index":5050,"event":"remove","on":"source-output"}"#,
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

    // Trimmed from `pactl -f json list sink-inputs` (pipewire-pulse 1.6): a
    // Pulse client, a native one, the filter's own playback and a stream
    // without a serial.
    const SINK_INPUTS: &str = r#"[
      {"index":141,"sink":98,"corked":false,"properties":{"application.name":"Chromium",
       "application.process.binary":"chromium","media.name":"Playback",
       "media.class":"Stream/Output/Audio","object.serial":"141"}},
      {"index":135,"sink":98,"properties":{"application.name":"Firefox",
       "media.name":"Some video - YouTube","media.class":"Stream/Output/Audio",
       "object.serial":"135"}},
      {"index":150,"sink":98,"properties":{"media.class":"Stream/Output/Audio",
       "node.name":"output-biglinux-out","node.link-group":"filter-chain-1",
       "object.serial":"150"}},
      {"index":151,"sink":98,"properties":{"media.class":"Stream/Output/Audio"}}
    ]"#;

    #[test]
    fn programs_by_binary_else_name() {
        let streams = program_streams(SINK_INPUTS.as_bytes()).unwrap();
        let seen: Vec<_> = streams
            .iter()
            .map(|stream| (stream.serial(), stream.program(), stream.title()))
            .collect();
        assert_eq!(
            seen,
            [
                (Some(135), "Firefox", "Some video - YouTube"),
                (Some(141), "chromium", "Playback"),
            ]
        );
        assert_eq!(streams[1].application(), "Chromium");
        assert_eq!(streams[1].icon(), "");
    }
}
