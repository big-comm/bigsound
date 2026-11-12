//! The PipeWire side of processing. BigSound's WirePlumber script
//! (`configs/wireplumber/scripts/bigsound/processing.lua`) gives every ALSA
//! and Bluetooth sink, and every echo canceller's reference stream,
//! BigSound's filter graph while a node named [`PROCESSING_NODE`] exists; the
//! daemon creates that node to turn processing on and destroys it to turn it
//! off, and sets the graph controls through each node's `Props`.
//!
//! Voice cleanup choices go to WirePlumber in the [`METADATA`]
//! metadata object, which `voice-cleanup.lua` reads when it links a stream,
//! and so do the head models of the graphs, which `processing.lua` loads
//! (see [`model_key`]).
use crate::command::{tool, BoundedCommand};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::process::Output;

pub const PROCESSING_NODE: &str = "bigsound-processing";

/// The metadata object BigSound's WirePlumber configuration creates.
pub const METADATA: &str = "bigsound";

/// What `pw-dump` shows of BigSound's nodes.
#[derive(Debug, Default, PartialEq)]
pub struct Nodes {
    /// How many nodes named [`PROCESSING_NODE`] exist.
    pub processing: usize,
    /// The graph controls each node reports, by node id. A graph reports
    /// them once it has run; until then it is absent here.
    pub controls: HashMap<u32, HashMap<String, f64>>,
    /// Echo canceller reference streams, as `processing.lua` matches them.
    pub references: Vec<Reference>,
    /// The subject-0 entries of [`METADATA`]; `None` when `pw-dump`
    /// does not show it: WirePlumber has not created it (BigSound's
    /// configuration is not loaded), or it has no entries.
    pub metadata: Option<BTreeMap<String, String>>,
}

/// A stream capturing an output's monitor for an echo canceller.
#[derive(Debug, PartialEq)]
pub struct Reference {
    pub node: u32,
    /// `object.serial`, which PipeWire never reuses.
    pub serial: Option<u64>,
    /// The node it captures from; none while nothing records.
    pub source: Option<u32>,
}

#[derive(Deserialize)]
struct Object {
    id: u32,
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
    #[serde(default)]
    params: Params,
    #[serde(default, rename = "output-node-id")]
    output_node: Option<u32>,
    #[serde(default, rename = "input-node-id")]
    input_node: Option<u32>,
}

#[derive(Deserialize)]
struct Entry {
    subject: u32,
    key: String,
    /// `pw-dump` shows a value that parses as JSON as that JSON.
    value: serde_json::Value,
}

#[derive(Default, Deserialize)]
struct Params {
    #[serde(default, rename = "Props")]
    props: Vec<serde_json::Value>,
}

/// The reference stream of `libpipewire-module-echo-cancel` in monitor mode,
/// as the BigLinux microphone loader and PipeWire's own module name it.
fn is_reference(props: &HashMap<String, serde_json::Value>) -> bool {
    let text = |key: &str| props.get(key).and_then(serde_json::Value::as_str);
    text("node.name") == Some("echo-cancel-sink")
        && text("media.class") == Some("Stream/Input/Audio")
        && props.get("stream.capture.sink") == Some(&serde_json::Value::Bool(true))
        && text("node.link-group").is_some_and(|group| group.starts_with("echo-cancel-"))
}

fn parse(json: &[u8]) -> Result<Nodes> {
    let objects: Vec<Object> = serde_json::from_slice(json).context("parsing pw-dump")?;
    let mut nodes = Nodes::default();
    let mut links = Vec::new();
    for object in objects {
        if object.kind == "PipeWire:Interface:Metadata"
            && object
                .props
                .get("metadata.name")
                .and_then(|name| name.as_str())
                == Some(METADATA)
        {
            let entries = object
                .metadata
                .into_iter()
                .filter(|entry| entry.subject == 0);
            nodes.metadata = Some(
                entries
                    .map(|entry| {
                        let value = match entry.value {
                            serde_json::Value::String(text) => text,
                            value => value.to_string(),
                        };
                        (entry.key, value)
                    })
                    .collect(),
            );
            continue;
        }
        let Some(info) = object.info else { continue };
        if object.kind == "PipeWire:Interface:Link" {
            if let (Some(output), Some(input)) = (info.output_node, info.input_node) {
                links.push((output, input));
            }
            continue;
        }
        if object.kind != "PipeWire:Interface:Node" {
            continue;
        }
        if info.props.get("node.name").and_then(|name| name.as_str()) == Some(PROCESSING_NODE) {
            nodes.processing += 1;
        }
        if is_reference(&info.props) {
            nodes.references.push(Reference {
                node: object.id,
                serial: info
                    .props
                    .get("object.serial")
                    .and_then(serde_json::Value::as_u64),
                source: None,
            });
        }
        // Each filter graph adds a Props object whose `params` list holds
        // its `<node>:<port>` controls between the converter's own keys.
        let mut controls = HashMap::new();
        for props in &info.params.props {
            let Some(params) = props.get("params").and_then(|params| params.as_array()) else {
                continue;
            };
            for [name, value] in params.as_chunks::<2>().0 {
                let Some(name) = name.as_str().filter(|name| name.contains(':')) else {
                    continue;
                };
                let value = match value {
                    serde_json::Value::Bool(on) => f64::from(u8::from(*on)),
                    value => match value.as_f64() {
                        Some(value) => value,
                        None => continue,
                    },
                };
                controls.insert(name.to_string(), value);
            }
        }
        if !controls.is_empty() {
            nodes.controls.insert(object.id, controls);
        }
    }
    for reference in &mut nodes.references {
        reference.source = links
            .iter()
            .find(|(_, input)| *input == reference.node)
            .map(|(output, _)| *output);
    }
    Ok(nodes)
}

pub fn read() -> Result<Nodes> {
    let output = tool("pw-dump")
        .arg("-N")
        .bounded_output()
        .context("running pw-dump")?;
    if !output.status.success() {
        bail!(
            "pw-dump failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    parse(&output.stdout)
}

/// `pw-cli` reports most failures on its output with a zero exit status.
fn pw_cli(args: &[&str]) -> Result<Output> {
    let output = tool("pw-cli")
        .args(args)
        .bounded_output()
        .with_context(|| format!("running pw-cli {}", args[0]))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || stderr.contains("Error:") || stdout.contains("Error:") {
        let message = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        bail!("pw-cli {} failed: {}", args[0], message.trim());
    }
    Ok(output)
}

/// Create the processing node. It lingers after `pw-cli` exits; it has no
/// ports, and as a driver nothing follows it never runs.
pub fn start_processing() -> Result<()> {
    pw_cli(&[
        "create-node",
        "spa-node-factory",
        &format!(
            "{{ factory.name = support.node.driver node.name = {PROCESSING_NODE} \
             node.description = \"BigSound processing\" object.linger = true }}"
        ),
    ])?;
    Ok(())
}

/// Destroy one processing node, by name: an id read earlier may belong to
/// another object by now.
pub fn stop_processing() -> Result<()> {
    pw_cli(&["destroy", PROCESSING_NODE])?;
    Ok(())
}

/// Set controls of the filter graph in node `node`. `pod` is a `Props`
/// object built from validated control names.
pub fn set_controls(node: u32, pod: &str) -> Result<()> {
    pw_cli(&["set-param", &node.to_string(), "Props", pod])?;
    Ok(())
}

/// Set a subject-0 entry of [`METADATA`], or delete it with `None`.
/// `pw-metadata` succeeds without a word when the object does not exist.
pub fn set_entry(key: &str, value: Option<&str>) -> Result<()> {
    let mut command = tool("pw-metadata");
    command.args(["-n", METADATA]);
    match value {
        Some(value) => command.args(["0", key, value]),
        None => command.args(["-d", "0", key]),
    };
    let output = command.bounded_output().context("running pw-metadata")?;
    if !output.status.success() {
        bail!(
            "pw-metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if !String::from_utf8_lossy(&output.stdout).contains(&format!("Found \"{METADATA}\"")) {
        bail!("no {METADATA} metadata");
    }
    Ok(())
}

/// The entry that keeps [`METADATA`] in `pw-dump`, which leaves out a
/// metadata object without entries.
pub const MARKER: &str = "daemon";

/// The [`METADATA`] entry naming the head model the graph of the node with
/// `object.serial` `serial` holds; absent for the first model of the
/// configuration. `processing.lua` answers under [`loaded_key`] once that
/// graph is loaded.
pub fn model_key(serial: u64) -> String {
    format!("{MODEL_PREFIX}{serial}")
}

pub const MODEL_PREFIX: &str = "hrtf.model.";

pub fn loaded_key(serial: u64) -> String {
    format!("hrtf.loaded.{serial}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pw-dump -N` (PipeWire 1.6.10): a sink whose graph has
    // run, a sink without one, the processing node, an echo canceller
    // reference linked to the first sink, BigSound's metadata.
    const DUMP: &str = r#"[
      {"id":0,"type":"PipeWire:Interface:Core","info":{"props":{}}},
      {"id":49,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_output.a"},
       "params":{"Props":[
         {"volume":1.0,"params":["channelmix.disable",false,"resample.quality",4,
           "audioconvert.filter-graph",""]},
         {"params":["bigbass_l:mix",0.35,"bigbass_l:cut_dry_lows",true,"hrtf_l:Gain 1",1.0,
           "bigloud:volume_l",0.5]}]}}},
      {"id":50,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_output.b"},
       "params":{"Props":[{"params":["channelmix.disable",false]}]}}},
      {"id":51,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"bigsound-processing"}}},
      {"id":52,"type":"PipeWire:Interface:Node","info":null},
      {"id":60,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"echo-cancel-sink",
       "media.class":"Stream/Input/Audio","stream.capture.sink":true,
       "node.link-group":"echo-cancel-1789751-20","object.serial":4711}}},
      {"id":61,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"echo-cancel-sink",
       "media.class":"Audio/Sink","node.link-group":"echo-cancel-7"}}},
      {"id":70,"type":"PipeWire:Interface:Link","info":{"output-node-id":49,"input-node-id":60}},
      {"id":43,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"bigsound"},
       "metadata":[{"subject":0,"key":"voice.stream.123","type":null,"value":1},
                   {"subject":0,"key":"voice.program.Web Content","type":null,"value":"x y"},
                   {"subject":5,"key":"other","type":null,"value":1}]}
    ]"#;

    #[test]
    fn reads_graph_controls_and_switch() {
        let nodes = parse(DUMP.as_bytes()).unwrap();
        assert_eq!(nodes.processing, 1);
        assert_eq!(nodes.controls.len(), 1);
        let controls = &nodes.controls[&49];
        assert_eq!(controls["bigbass_l:mix"], 0.35);
        assert_eq!(controls["bigbass_l:cut_dry_lows"], 1.0);
        assert_eq!(controls["hrtf_l:Gain 1"], 1.0);
        assert_eq!(controls.len(), 4);
        assert_eq!(
            nodes.references,
            [Reference {
                node: 60,
                serial: Some(4711),
                source: Some(49)
            }]
        );
        let voice = nodes.metadata.unwrap();
        assert_eq!(voice.len(), 2);
        assert_eq!(voice["voice.stream.123"], "1");
        assert_eq!(voice["voice.program.Web Content"], "x y");
    }

    #[test]
    fn malformed_dump_is_an_error() {
        assert!(parse(b"{}").is_err());
        assert_eq!(parse(b"[]").unwrap(), Nodes::default());
    }
}
