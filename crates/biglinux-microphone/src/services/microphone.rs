//! The microphone in use, as a `pw-dump` of the graph tells it.

use serde_json::Value;

fn numeric(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(crate) fn default_name(graph: &[&Value], key: &str) -> Option<String> {
    let mut metadata = graph.iter().filter(|o| {
        o["type"] == "PipeWire:Interface:Metadata" && o["props"]["metadata.name"] == "default"
    });
    let object = metadata.next()?;
    if metadata.next().is_some() {
        return None;
    }
    let mut entries = object["metadata"]
        .as_array()?
        .iter()
        .filter(|e| e["key"] == key && numeric(&e["subject"]) == Some(0));
    let value = &entries.next()?["value"];
    if entries.next().is_some() {
        return None;
    }
    let value = match value.as_str() {
        Some(text) => serde_json::from_str::<Value>(text).ok()?,
        None => value.clone(),
    };
    value
        .get("name")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn named_node<'a>(graph: &[&'a Value], name: &str) -> Option<&'a Value> {
    let mut nodes = graph.iter().copied().filter(|o| {
        o["type"] == "PipeWire:Interface:Node"
            && o["info"]["props"]["node.name"].as_str() == Some(name)
    });
    let node = nodes.next()?;
    nodes.next().is_none().then_some(node)
}

fn real_source(node: &Value) -> bool {
    let p = &node["info"]["props"];
    let name = p["node.name"].as_str().unwrap_or("");
    node["type"] == "PipeWire:Interface:Node"
        && matches!(
            p["media.class"].as_str(),
            Some("Audio/Source" | "Audio/Duplex")
        )
        && !name.is_empty()
        && !name.ends_with(".monitor")
        && name != crate::pipeline::EC_SOURCE_NAME
        && p["node.virtual"] != true
        && p["node.virtual"] != "true"
        && p["node.link-group"].is_null()
}

/// The `node.name` of the microphone in use in `graph`, a `pw-dump`: the
/// one the echo canceller captures, as the packaged Lua selector picks it.
#[must_use]
pub fn selected_source_name(graph: &[Value]) -> Option<String> {
    let graph: Vec<&Value> = graph.iter().collect();
    selected_source(&graph)?["info"]["props"]["node.name"]
        .as_str()
        .map(str::to_owned)
}

fn selected_source<'a>(graph: &[&'a Value]) -> Option<&'a Value> {
    for key in ["default.configured.audio.source", "default.audio.source"] {
        if let Some(node) = default_name(graph, key).and_then(|name| named_node(graph, &name))
            && real_source(node)
        {
            return Some(node);
        }
    }
    // Same priority order as the packaged Lua selector; stable name breaks ties.
    graph
        .iter()
        .copied()
        .filter(|node| real_source(node))
        .max_by_key(|node| {
            let p = &node["info"]["props"];
            (
                numeric(&p["priority.session"])
                    .or_else(|| numeric(&p["priority.driver"]))
                    .or_else(|| numeric(&node["id"]))
                    .unwrap_or(0),
                p["node.name"].as_str().unwrap_or(""),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Only subject 0 of the one `default` metadata object names the
    /// default, and only by a name that is non-empty text.
    #[test]
    fn default_name_takes_only_a_named_subject_zero() {
        let graph = |metadata: &str, subject: u64, value: Value| {
            json!({"type": "PipeWire:Interface:Metadata", "props": {"metadata.name": metadata},
                   "metadata": [{"subject": subject, "key": "default.audio.source", "value": value}]})
        };
        let read = |object: Value| default_name(&[&object], "default.audio.source");
        assert_eq!(
            read(graph("default", 0, json!({"name": "mic"}))).as_deref(),
            Some("mic")
        );
        assert_eq!(
            read(graph("default", 0, json!("{\"name\":\"mic\"}"))).as_deref(),
            Some("mic")
        );
        for value in [
            json!(false),
            json!(null),
            json!({"name": 23}),
            json!({"name": ""}),
        ] {
            assert_eq!(read(graph("default", 0, value.clone())), None, "{value}");
        }
        assert_eq!(read(graph("default", 42, json!({"name": "mic"}))), None);
        assert_eq!(read(graph("other", 0, json!({"name": "mic"}))), None);
    }
}
