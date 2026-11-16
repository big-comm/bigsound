//! What each processed device's graph holds against the entry
//! BigSound's WirePlumber script applies to it from the `bigsound-devices`
//! metadata, both as `pw-dump` shows them.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// A number `pw-dump` shows as a JSON number or string.
fn integer(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// The key `processing.lua` gives output `node`: its `node.name`, then
/// `::` and the name of its card's Route on its `card.profile.device`, the
/// port pipewire-pulse reports as active; the name alone without one.
fn route_key(dump: &[Value], node: &Value, name: &str) -> String {
    let props = &node["info"]["props"];
    let card = integer(&props["device.id"]);
    let profile_device = integer(&props["card.profile.device"]);
    let route = dump
        .iter()
        .filter(|object| object["type"] == "PipeWire:Interface:Device")
        .find(|object| card.is_some() && integer(&object["id"]) == card)
        .and_then(|device| device["info"]["params"]["Route"].as_array())
        .and_then(|routes| {
            routes.iter().find(|route| {
                profile_device.is_some() && integer(&route["device"]) == profile_device
            })
        })
        .and_then(|route| route["name"].as_str());
    match route {
        Some(route) => format!("{name}::{route}"),
        None => name.to_owned(),
    }
}

/// The `<node>:<port>` controls the graphs in `node`'s converter report in
/// its Props; a boolean is 0 or 1.
fn graph_controls(node: &Value) -> HashMap<String, f64> {
    let mut controls = HashMap::new();
    let props = node["info"]["params"]["Props"].as_array();
    for object in props.into_iter().flatten() {
        let params = object["params"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        for [name, value] in params.as_chunks::<2>().0 {
            let Some(name) = name.as_str().filter(|name| name.contains(':')) else {
                continue;
            };
            let value = match value {
                Value::Bool(on) => f64::from(u8::from(*on)),
                value => match value.as_f64() {
                    Some(value) => value,
                    None => continue,
                },
            };
            controls.insert(name.to_owned(), value);
        }
    }
    controls
}

/// The controls of the entries in `bigsound-devices`, by device key. A
/// value `pw-dump` shows as text is the entry's JSON.
fn entry_params(dump: &[Value]) -> HashMap<String, serde_json::Map<String, Value>> {
    let mut entries = HashMap::new();
    let devices = dump
        .iter()
        .find(|object| object["props"]["metadata.name"] == "bigsound-devices");
    let metadata = devices.and_then(|devices| devices["metadata"].as_array());
    for entry in metadata.into_iter().flatten() {
        let Some(key) = entry["key"]
            .as_str()
            .and_then(|key| key.strip_prefix("device."))
        else {
            continue;
        };
        let value = match &entry["value"] {
            Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
            value => value.clone(),
        };
        if let Some(params) = value["params"].as_object() {
            entries.insert(key.to_owned(), params.clone());
        }
    }
    entries
}

/// What `processing.lua` holds the graph of each kind of output within,
/// whatever its entry asks, by `device.api`: `max` and `min` by control, as
/// it publishes them in the `bigsound` metadata; null before it does.
fn device_caps(dump: &[Value]) -> Value {
    let metadata = dump
        .iter()
        .find(|object| object["props"]["metadata.name"] == "bigsound");
    let entries = metadata.and_then(|metadata| metadata["metadata"].as_array());
    let caps = entries
        .into_iter()
        .flatten()
        .find(|entry| entry["subject"] == 0 && entry["key"] == "device-caps");
    match caps.map(|caps| &caps["value"]) {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// The processed outputs whose graph reports controls that differ from
/// their entry's, held within the bounds of their kind (see
/// [`device_caps`]), beyond the f32 the plugins store, or lacks some, by
/// `node.name`: the controls, sorted. An output whose graph reports no
/// controls, which it does once it has run, or that has no entry with
/// controls, is not judged.
pub(super) fn mismatches(dump: &[Value]) -> BTreeMap<String, Vec<String>> {
    let entries = entry_params(dump);
    let caps = device_caps(dump);
    let mut mismatched = BTreeMap::new();
    for node in dump {
        let props = &node["info"]["props"];
        let processed = node["type"] == "PipeWire:Interface:Node"
            && props["media.class"] == "Audio/Sink"
            && matches!(props["device.api"].as_str(), Some("alsa" | "bluez5"));
        let Some(name) = props["node.name"].as_str().filter(|_| processed) else {
            continue;
        };
        let live = graph_controls(node);
        let Some(params) = entries.get(&route_key(dump, node, name)) else {
            continue;
        };
        if live.is_empty() {
            continue;
        }
        let mut differing: Vec<String> = params
            .iter()
            .filter(|(control, wanted)| {
                let bounds = &caps[props["device.api"].as_str().unwrap_or_default()];
                let wanted = wanted.as_f64().unwrap_or(f64::NAN);
                let wanted = bounds["max"][control]
                    .as_f64()
                    .map_or(wanted, |most| wanted.min(most));
                let wanted = bounds["min"][control]
                    .as_f64()
                    .map_or(wanted, |least| wanted.max(least));
                live.get(*control)
                    .is_none_or(|live| (live - wanted).abs() > 1e-5 * wanted.abs().max(1.0))
            })
            .map(|(control, _)| control.clone())
            .collect();
        differing.sort();
        if !differing.is_empty() {
            mismatched.insert(name.to_owned(), differing);
        }
    }
    mismatched
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from `pw-dump -N` (PipeWire 1.6.10): a card whose output plays
    // through its UCM headphone socket, its graph holding its entry (a
    // boolean control included) while the speaker socket's entry differs;
    // a USB output whose graph differs from its entry in one control and
    // lacks another; a Bluetooth output whose graph has not run, and one
    // whose limiter the script holds on at -1.5 dB as BigSound's metadata
    // says; a filter sink BigSound does not process.
    const DUMP: &str = r#"[
      {"id":40,"type":"PipeWire:Interface:Device","info":{"props":{"device.api":"alsa"},
       "params":{"Route":[{"index":1,"direction":"Output","device":0,"name":"[Out] Headphones"},
                          {"index":3,"direction":"Input","device":1,"name":"[In] Mic"}]}}},
      {"id":50,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_output.card",
       "media.class":"Audio/Sink","device.api":"alsa","device.id":40,"card.profile.device":0},
       "params":{"Props":[{"volume":1.0,"params":["audioconvert.filter-graph.100","{ nodes }"]},
         {"params":["bigbass_l:mix",0.25,"bigbass_l:cut_dry_lows",true,"hrtf_l:Gain 1",0.561798]}]}}},
      {"id":51,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_output.usb",
       "media.class":"Audio/Sink","device.api":"alsa"},
       "params":{"Props":[{"params":["bigbass_l:mix",0.5]}]}}},
      {"id":52,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"bluez_output.x",
       "media.class":"Audio/Sink","device.api":"bluez5"},"params":{"Props":[{"params":[]}]}}},
      {"id":54,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"bluez_output.y",
       "media.class":"Audio/Sink","device.api":"bluez5"},
       "params":{"Props":[{"params":["bigloud:ceiling_db",-1.5,"bigloud:limiter",true]}]}}},
      {"id":53,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"effect_input.eq",
       "media.class":"Audio/Sink"},"params":{"Props":[{"params":["bigbass_l:mix",0.9]}]}}},
      {"id":44,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"bigsound-devices"},
       "metadata":[
        {"subject":0,"key":"device.alsa_output.card::[Out] Headphones","type":null,
         "value":"{\"graph\":\"chain\",\"params\":{\"bigbass_l:mix\":0.25,\"bigbass_l:cut_dry_lows\":1.0,\"hrtf_l:Gain 1\":0.5617979004125045}}"},
        {"subject":0,"key":"device.alsa_output.card::analog-output-speaker","type":null,
         "value":"{\"graph\":\"chain\",\"params\":{\"bigbass_l:mix\":0.9}}"},
        {"subject":0,"key":"device.alsa_output.usb","type":"Spa:String:JSON",
         "value":{"graph":"chain","params":{"bigbass_l:mix":0.3,"bigloud:amount":0.4}}},
        {"subject":0,"key":"device.bluez_output.x","type":null,
         "value":"{\"graph\":\"chain\",\"params\":{\"bigbass_l:mix\":0.3}}"},
        {"subject":0,"key":"device.effect_input.eq","type":null,
         "value":"{\"graph\":\"chain\",\"params\":{\"bigbass_l:mix\":0.3}}"},
        {"subject":0,"key":"device.bluez_output.y","type":null,
         "value":{"graph":"chain","params":{"bigloud:ceiling_db":0.0,"bigloud:limiter":0.0}}}]},
      {"id":43,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"bigsound"},
       "metadata":[{"subject":0,"key":"device-caps","type":"Spa:String:JSON",
        "value":{"bluez5":{"max":{"bigloud:ceiling_db":-1.5},"min":{"bigloud:limiter":1.0},
                 "original":"limiter"}}}]}
    ]"#;

    /// The card is judged by its active socket's entry, within the f32 the
    /// plugins store; the USB output's differing and missing controls are
    /// named; a graph that has not run and a sink BigSound does not
    /// process are not judged.
    #[test]
    fn graphs_judged_against_their_entry() {
        let dump: Vec<Value> = serde_json::from_str(DUMP).unwrap();
        let wanted = BTreeMap::from([(
            "alsa_output.usb".to_string(),
            vec!["bigbass_l:mix".to_string(), "bigloud:amount".to_string()],
        )]);
        assert_eq!(mismatches(&dump), wanted);
    }
}
