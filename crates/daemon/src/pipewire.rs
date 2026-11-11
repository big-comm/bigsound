//! The PipeWire side of processing. BigSound's WirePlumber script
//! (`configs/wireplumber/scripts/bigsound/processing.lua`) gives every ALSA
//! and Bluetooth sink BigSound's filter graph while a node named
//! [`PROCESSING_NODE`] exists; the daemon creates that node to turn
//! processing on and destroys it to turn it off, and sets the graph controls
//! through the sink's `Props`.
use crate::command::{tool, BoundedCommand};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::process::Output;

pub const PROCESSING_NODE: &str = "bigsound-processing";

/// What `pw-dump` shows of BigSound's nodes.
#[derive(Debug, Default, PartialEq)]
pub struct Nodes {
    /// How many nodes named [`PROCESSING_NODE`] exist.
    pub processing: usize,
    /// The graph controls each sink node reports, by node id. A graph
    /// reports them once it has run; until then it is absent here.
    pub controls: HashMap<u32, HashMap<String, f64>>,
}

#[derive(Deserialize)]
struct Object {
    id: u32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    info: Option<Info>,
}

#[derive(Deserialize)]
struct Info {
    #[serde(default)]
    props: HashMap<String, serde_json::Value>,
    #[serde(default)]
    params: Params,
}

#[derive(Default, Deserialize)]
struct Params {
    #[serde(default, rename = "Props")]
    props: Vec<serde_json::Value>,
}

fn parse(json: &[u8]) -> Result<Nodes> {
    let objects: Vec<Object> = serde_json::from_slice(json).context("parsing pw-dump")?;
    let mut nodes = Nodes::default();
    for object in objects {
        let Some(info) = object.info else { continue };
        if object.kind != "PipeWire:Interface:Node" {
            continue;
        }
        if info.props.get("node.name").and_then(|name| name.as_str()) == Some(PROCESSING_NODE) {
            nodes.processing += 1;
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

/// Set controls of the filter graph in sink node `node`. `pod` is a
/// `Props` object built from validated control names.
pub fn set_controls(node: u32, pod: &str) -> Result<()> {
    pw_cli(&["set-param", &node.to_string(), "Props", pod])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pw-dump -N` (PipeWire 1.6.10): a sink whose graph has
    // run, a sink without one, and the processing node.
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
      {"id":52,"type":"PipeWire:Interface:Node","info":null}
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
    }

    #[test]
    fn malformed_dump_is_an_error() {
        assert!(parse(b"{}").is_err());
        assert_eq!(parse(b"[]").unwrap(), Nodes::default());
    }
}
