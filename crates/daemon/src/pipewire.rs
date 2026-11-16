//! The PipeWire side of processing. BigSound's WirePlumber script
//! (`configs/wireplumber/scripts/bigsound/processing.lua`) gives every ALSA
//! and Bluetooth sink, and every echo canceller's reference stream,
//! BigSound's filter graph and its controls while the [`ENABLED`] entry of
//! the [`DEVICES`] metadata is `true`; the daemon writes that entry to turn
//! processing on and off, and the entry of each device (see [`entry_key`]),
//! which the script applies. WirePlumber keeps [`DEVICES`] across its
//! restarts.
//!
//! Voice cleanup choices go to WirePlumber in the [`METADATA`] metadata
//! object, which `voice-cleanup.lua` reads when it links a stream;
//! `processing.lua` tells there of the default sink and the profile
//! Automático picks for it (see [`Nodes::listening`]).
use crate::command::{checked_output, said, tool, TIMEOUT};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::thread;
use std::time::{Duration, Instant};

/// The node releases before [`ENABLED`] created to turn processing on; the
/// daemon destroys one left over from them.
const SWITCH_NODE: &str = "bigsound-processing";

/// The metadata object BigSound's WirePlumber configuration creates.
pub const METADATA: &str = "bigsound";

/// The metadata object `processing.lua` creates and WirePlumber keeps in its
/// state directory; only the daemon writes it.
pub const DEVICES: &str = "bigsound-devices";

/// The [`DEVICES`] entry that turns processing on (`true`) or off.
pub const ENABLED: &str = "enabled";

/// What `pw-dump` shows of BigSound's nodes and metadata.
#[derive(Debug, Default, PartialEq)]
pub struct Nodes {
    /// How many nodes named [`SWITCH_NODE`] exist.
    pub leftover_switches: usize,
    /// The subject-0 entries of [`METADATA`]; `None` when `pw-dump`
    /// does not show it: WirePlumber has not created it (BigSound's
    /// configuration is not loaded), or it has no entries.
    pub metadata: Option<BTreeMap<String, String>>,
    /// The subject-0 entries of [`DEVICES`]; `None` as for `metadata`.
    pub devices: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Object {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    info: Option<ObjectInfo>,
    /// Metadata objects keep their properties and entries out of `info`.
    #[serde(default)]
    props: HashMap<String, serde_json::Value>,
    #[serde(default)]
    metadata: Vec<Entry>,
}

#[derive(Deserialize)]
struct ObjectInfo {
    #[serde(default)]
    props: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Entry {
    subject: u32,
    key: String,
    /// `pw-dump` shows a value that parses as JSON as that JSON.
    value: serde_json::Value,
}

/// The subject-0 entries of a metadata object, each value as text.
fn subject_zero_entries(entries: Vec<Entry>) -> BTreeMap<String, String> {
    entries
        .into_iter()
        .filter(|entry| entry.subject == 0)
        .map(|entry| {
            let value = match entry.value {
                serde_json::Value::String(text) => text,
                value => value.to_string(),
            };
            (entry.key, value)
        })
        .collect()
}

fn parse(json: &[u8]) -> Result<Nodes> {
    let objects: Vec<Object> = serde_json::from_slice(json).context("parsing pw-dump")?;
    let mut nodes = Nodes::default();
    for object in objects {
        if object.kind == "PipeWire:Interface:Metadata" {
            match object
                .props
                .get("metadata.name")
                .and_then(|name| name.as_str())
            {
                Some(METADATA) => nodes.metadata = Some(subject_zero_entries(object.metadata)),
                Some(DEVICES) => nodes.devices = Some(subject_zero_entries(object.metadata)),
                _ => {}
            }
            continue;
        }
        let Some(info) = object.info else { continue };
        if object.kind == "PipeWire:Interface:Node"
            && info.props.get("node.name").and_then(|name| name.as_str()) == Some(SWITCH_NODE)
        {
            nodes.leftover_switches += 1;
        }
    }
    Ok(nodes)
}

pub fn read() -> Result<Nodes> {
    let output = checked_output(tool("pw-dump").arg("-N"), TIMEOUT)?;
    parse(&output.stdout)
}

/// Destroy one node named [`SWITCH_NODE`], by name: an id read earlier may
/// belong to another object by now. `pw-cli` reports most failures on its
/// output with a zero exit status.
pub fn destroy_leftover_switch() -> Result<()> {
    let output = checked_output(tool("pw-cli").args(["destroy", SWITCH_NODE]), TIMEOUT)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stderr.contains("Error:") || stdout.contains("Error:") {
        bail!("pw-cli destroy failed: {}", said(&output));
    }
    Ok(())
}

/// Set a subject-0 entry of metadata object `name` ([`METADATA`] or
/// [`DEVICES`]), or delete it with `None`. `pw-metadata` succeeds without a
/// word when the object does not exist.
pub fn set_entry(name: &str, key: &str, value: Option<&str>) -> Result<()> {
    let mut command = tool("pw-metadata");
    command.args(["-n", name]);
    match value {
        Some(value) => command.args(["0", key, value]),
        None => command.args(["-d", "0", key]),
    };
    let output = checked_output(&mut command, TIMEOUT)?;
    if !String::from_utf8_lossy(&output.stdout).contains(&format!("Found \"{name}\"")) {
        bail!("no {name} metadata");
    }
    Ok(())
}

/// The name of the metadata object a line of `pw-metadata -l` reports:
/// `Found "bigsound-devices" metadata 47`.
pub fn found_metadata(line: &str) -> Option<&str> {
    let (name, _) = line.strip_prefix("Found \"")?.split_once("\" metadata ")?;
    Some(name)
}

/// The metadata objects BigSound's WirePlumber configuration creates, which
/// the daemon writes.
pub const OWN_METADATA: [&str; 2] = [DEVICES, METADATA];

/// Wait until PipeWire has a metadata object of each of `names`, at most
/// `limit`: WirePlumber creates BigSound's a moment after it starts, which
/// may be after the daemon. Looks every 100 ms.
///
/// # Errors
///
/// When `limit` passes first, naming those missing and the last failure of
/// `pw-metadata`.
pub fn wait_for_metadata(names: &[&str], limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        let listed = checked_output(tool("pw-metadata").arg("-l"), TIMEOUT);
        let missing: Vec<&str> = match &listed {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout);
                let found: Vec<&str> = text.lines().filter_map(found_metadata).collect();
                names
                    .iter()
                    .filter(|name| !found.contains(name))
                    .copied()
                    .collect()
            }
            Err(_) => names.to_vec(),
        };
        if missing.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let why = listed.err().map(|e| format!(": {e:#}")).unwrap_or_default();
            bail!(
                "no {} metadata after {limit:?}; is BigSound's WirePlumber configuration loaded?{why}",
                missing.join(", ")
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// The entry that keeps [`METADATA`] in `pw-dump`, which leaves out a
/// metadata object without entries.
pub const MARKER: &str = "daemon";

/// The [`DEVICES`] entry of the device whose key is `key` (see
/// `reconcile::device_key`): a JSON object naming its graph and the values
/// of its controls (see `reconcile::device_entry`), which `processing.lua`
/// applies to the device's converter.
pub fn entry_key(key: &str) -> String {
    format!("{ENTRY_PREFIX}{key}")
}

pub const ENTRY_PREFIX: &str = "device.";

/// The [`DEVICES`] entry of what the person said of the output whose
/// `node.name` follows: `{"headphone": <bool>, "recording": <bool>}`, which
/// `processing.lua` reads when it picks the output's profile in Automático.
pub const ANSWER_PREFIX: &str = "output.";

/// The [`METADATA`] entry where `processing.lua` tells of the default sink
/// once its graph is applied (see [`Listening`]); absent while the default
/// sink is no device.
pub const LISTENING: &str = "listening";

/// What `processing.lua` tells of the default sink in [`LISTENING`].
#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct Listening {
    /// The sink's `node.name`, then `::` and the card's active Route, the
    /// one pipewire-pulse reports as its active port.
    pub key: String,
    /// The graph its converter holds: `original` for none, `off` while
    /// processing is off.
    #[serde(default)]
    pub graph: String,
    /// The profile Automático picks for it; absent when no rule names one.
    #[serde(default)]
    pub automatic: Option<String>,
}

/// The [`METADATA`] entry where `processing.lua` publishes the
/// configuration's `bigsound.device-caps`: by `device.api`, the [`Caps`]
/// of the outputs.
const CAPS: &str = "device-caps";

/// What the graph of an output holds whatever its entry asks: each control
/// in `max` at most its value, each in `min` at least.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Caps {
    #[serde(default)]
    pub max: BTreeMap<String, f64>,
    #[serde(default)]
    pub min: BTreeMap<String, f64>,
}

impl Caps {
    /// The value control `name` holds when it is sent `value`.
    pub fn hold(&self, name: &str, value: f64) -> f64 {
        let value = self.max.get(name).map_or(value, |most| value.min(*most));
        self.min.get(name).map_or(value, |least| value.max(*least))
    }
}

impl Nodes {
    /// What `processing.lua` tells of the default sink (see [`LISTENING`]).
    pub fn listening(&self) -> Option<Listening> {
        let value = self.metadata.as_ref()?.get(LISTENING)?;
        serde_json::from_str(value).ok()
    }

    /// The [`Caps`] of the outputs of `device.api` `api`; none while
    /// `processing.lua` has not published them.
    pub fn caps(&self, api: &str) -> Caps {
        let published = self.metadata.as_ref().and_then(|entries| entries.get(CAPS));
        published
            .and_then(|value| serde_json::from_str::<HashMap<String, Caps>>(value).ok())
            .and_then(|mut caps| caps.remove(api))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pw-dump -N` (PipeWire 1.6.10): a sink, a switch node of
    // an earlier release, a node without info, BigSound's two metadata
    // objects.
    const DUMP: &str = r#"[
      {"id":0,"type":"PipeWire:Interface:Core","info":{"props":{}}},
      {"id":49,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_output.a"}}},
      {"id":51,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"bigsound-processing"}}},
      {"id":52,"type":"PipeWire:Interface:Node","info":null},
      {"id":43,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"bigsound"},
       "metadata":[{"subject":0,"key":"voice.stream.123","type":null,"value":1},
                   {"subject":0,"key":"listening","type":"Spa:String:JSON","value":
                     {"key":"alsa_output.a::[Out] Headphones","description":"A","graph":"off",
                      "automatic":"Headphones"}},
                   {"subject":0,"key":"device-caps","type":"Spa:String:JSON","value":
                     {"bluez5":{"max":{"bigloud:ceiling_db":-1.5},"min":{"bigloud:limiter":1.0},
                      "original":"limiter"}}},
                   {"subject":0,"key":"voice.program.Web Content","type":null,"value":"x y"},
                   {"subject":5,"key":"other","type":null,"value":1}]},
      {"id":44,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"bigsound-devices"},
       "metadata":[{"subject":0,"key":"enabled","type":null,"value":true},
                   {"subject":0,"key":"device.alsa_output.a::[Out] Headphones","type":null,
                    "value":{"graph":"original"}}]}
    ]"#;

    #[test]
    fn reads_metadata_and_switch_nodes() {
        let nodes = parse(DUMP.as_bytes()).unwrap();
        assert_eq!(nodes.leftover_switches, 1);
        assert_eq!(
            nodes.listening(),
            Some(Listening {
                key: "alsa_output.a::[Out] Headphones".into(),
                graph: "off".into(),
                automatic: Some("Headphones".into()),
            })
        );
        // Within the bounds published for Bluetooth; nothing bounds ALSA.
        let bluetooth = nodes.caps("bluez5");
        let held = |name: &str, value| {
            (
                bluetooth.hold(name, value),
                nodes.caps("alsa").hold(name, value),
            )
        };
        assert_eq!(held("bigloud:ceiling_db", 0.0), (-1.5, 0.0));
        assert_eq!(held("bigloud:ceiling_db", -3.0), (-3.0, -3.0));
        assert_eq!(held("bigloud:limiter", 0.0), (1.0, 0.0));
        assert_eq!(held("bigloud:amount", 0.5), (0.5, 0.5));
        let devices = nodes.devices.unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[ENABLED], "true");
        assert_eq!(
            devices[&entry_key("alsa_output.a::[Out] Headphones")],
            r#"{"graph":"original"}"#
        );
        let voice = nodes.metadata.unwrap();
        assert_eq!(voice.len(), 4);
        assert_eq!(voice["voice.stream.123"], "1");
        assert_eq!(voice["voice.program.Web Content"], "x y");
    }

    /// Lines of `pw-metadata -l` (PipeWire 1.6.10): the name between the
    /// quotes, spaces included; nothing from other lines.
    #[test]
    fn found_line_names_metadata() {
        for (line, name) in [
            (
                "Found \"bigsound-devices\" metadata 47\n",
                Some("bigsound-devices"),
            ),
            ("Found \"bigsound\" metadata 43", Some("bigsound")),
            (
                "Found \"route settings\" metadata 3",
                Some("route settings"),
            ),
            ("update: id:0 key:'enabled' value:'true' type:''", None),
            ("Found \"default\"", None),
            ("", None),
        ] {
            assert_eq!(found_metadata(line), name, "{line:?}");
        }
    }

    #[test]
    fn malformed_dump_is_an_error() {
        assert!(parse(b"{}").is_err());
        assert_eq!(parse(b"[]").unwrap(), Nodes::default());
    }
}
