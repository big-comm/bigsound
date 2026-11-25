//! The graph as `pw-dump` shows it, and the filter-graph controls a node
//! reports in its `Props`.

use std::collections::HashMap;
use std::io;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};
use serde_json::Value;

/// Every object of the graph, as `pw-dump` prints them.
pub(crate) fn graph_snapshot() -> io::Result<Vec<Value>> {
    let output = BigSubprocessSpec::builder()
        .program("/usr/bin/pw-dump")
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list(["/usr/bin/pw-dump"])
        .timeout(std::time::Duration::from_secs(2))
        .unix_process_group(true)
        .build()
        .run()
        .map_err(io::Error::other)?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "pw-dump exited with {:?}",
            output.status.code(),
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(io::Error::other)
}

/// One filter-graph control as the node reports it in its `Props`.
pub(crate) fn live_control(node: &Value, key: &str) -> Option<f64> {
    control_values(node).get(key).copied()
}

fn control_values(node: &Value) -> HashMap<&str, f64> {
    let mut values = HashMap::new();
    if let Some(props) = node["info"]["params"]["Props"].as_array() {
        for entry in props {
            if let Some(params) = entry["params"].as_array() {
                for pair in params.as_chunks::<2>().0 {
                    if let (Some(key), Some(value)) = (pair[0].as_str(), pair[1].as_f64()) {
                        values.insert(key, value);
                    }
                }
            }
        }
    }
    values
}
