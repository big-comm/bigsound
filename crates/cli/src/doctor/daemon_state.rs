//! The doctor's verdicts on what the daemon reports: whether PipeWire took
//! the last change, whether WirePlumber runs BigSound's configuration, the
//! graph of the device in use and the plugins that failed.

use super::Report;
use crate::State;
use serde_json::json;

/// Whether output `node_name` is playing, as `pw-dump` shows its node.
fn node_running(dump: &[serde_json::Value], node_name: &str) -> bool {
    dump.iter().any(|object| {
        object["type"] == "PipeWire:Interface:Node"
            && object["info"]["props"]["node.name"] == node_name
            && object["info"]["state"] == "running"
    })
}

/// The verdicts on what the daemon reports: whether PipeWire took the last
/// change and, once it did, whether WirePlumber runs BigSound's
/// configuration and the processed device's graph; the plugins that
/// failed. `dump`, when `pw-dump` answered, tells a device that plays
/// without the graph from one that has not played yet.
pub(super) fn check_state(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    if state.pipewire_error.is_empty() {
        check_configuration(report, state, dump);
    } else {
        // What the daemon says of WirePlumber and the device comes from
        // its last reconcile that worked, which may be none, so it goes
        // unjudged.
        report.problem(
            "daemon.pipewire-error",
            &format!(
                "PipeWire did not take the last change: {}; BigSound tries again at the next \
                 change, or run bigsound disable and bigsound enable",
                state.pipewire_error
            ),
            json!({"error": state.pipewire_error}),
        );
    }
    for fault in &state.faults {
        report.problem(
            "daemon.fault",
            &format!(
                "fault: {fault} failed and passes its audio through unprocessed; \
                 turn processing off and on to reload it"
            ),
            json!({"plugin": fault}),
        );
    }
    if !state.failed_modules.is_empty() {
        report.problem(
            "daemon.failed-modules",
            &format!(
                "the controls of {} change nothing until their graph reloads",
                state.failed_modules.join(", ")
            ),
            json!({"modules": state.failed_modules}),
        );
    }
}

/// Whether WirePlumber runs BigSound's configuration and, when it does,
/// the processed device.
fn check_configuration(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    const ID: &str = "wireplumber.configuration";
    match state.configuration_loaded {
        Some(true) => {
            report.ok(ID, "WirePlumber runs BigSound's configuration", json!({}));
            check_device(report, state, dump);
        }
        Some(false) => report.problem(
            ID,
            "WirePlumber has not loaded BigSound's configuration, so no device is processed; \
             run systemctl --user restart wireplumber.service",
            json!({}),
        ),
        None => report.problem(
            "daemon.version",
            "the daemon running is older than this command; \
             run systemctl --user restart bigsound-daemon.service",
            json!({}),
        ),
    }
}

/// The check of the device in use's graph.
const ID: &str = "device.graph";

/// The values of check [`ID`]: the device in use, its profile and `graph`,
/// which verdict it is.
fn graph_values(state: &State, graph: &str) -> serde_json::Value {
    json!({
        "device": state.device,
        "description": state.device_description,
        "profile": state.profile,
        "adjusted": state.profile_modified,
        "graph": graph,
        "mismatched_controls": state.mismatched_controls,
    })
}

/// The verdict on device `name` in Som original: no graph, or on Bluetooth
/// the limiter alone; a graph reporting controls on another output is a
/// WirePlumber script older than the daemon.
fn original_verdict(report: &mut Report, state: &State, name: &str) {
    if state.device_bluetooth {
        report.ok(
            ID,
            &format!(
                "device {name}: Som original, without BigSound's graph but for the \
                 Bluetooth limiter at {:.1} dB",
                state.ceiling_db
            ),
            graph_values(state, "limiter"),
        );
    } else if state.live {
        report.problem(
            ID,
            &format!(
                "device {name}: Som original, yet a graph reports controls; restart \
                 WirePlumber (systemctl --user restart wireplumber.service) to load \
                 BigSound's current script"
            ),
            graph_values(state, "unexpected"),
        );
    } else {
        report.ok(
            ID,
            &format!(
                "device {name}: Som original, the sound as it comes, without BigSound's graph"
            ),
            graph_values(state, "original"),
        );
    }
}

/// The verdict on the device in use's graph, check [`ID`], whose `graph`
/// value says which: `live`, `mismatched`, `not-run`, `unknown`, `missing`
/// (it plays without the graph), or one of [`original_verdict`]'s:
/// `original` (Som original, no graph by choice), `limiter` (Som original
/// on Bluetooth) or `unexpected` (Som original, yet a graph reports
/// controls).
fn check_device(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    if !state.enabled {
        let values = json!({"enabled": false, "device": null});
        report.ok(
            "processing.state",
            "processing: off, no graph loaded",
            values,
        );
        return;
    }
    if state.device.is_empty() {
        report.ok(
            "processing.state",
            "processing: on; the system output is not a sound card or Bluetooth device",
            json!({"enabled": true, "device": null}),
        );
        return;
    }
    let name = format!("{} [{}]", state.device_description, state.device);
    if state.profile == crate::ORIGINAL {
        original_verdict(report, state, &name);
    } else {
        graph_verdict(report, state, &name, dump);
    }
}

/// The verdict on the graph of device `name`, which plays a profile with
/// one and has reported no controls: `dump`, when `pw-dump` answered, tells
/// a device that plays without it from one that has not played yet.
fn unseen_graph_verdict(
    report: &mut Report,
    state: &State,
    name: &str,
    dump: Option<&[serde_json::Value]>,
) {
    let values = |graph| graph_values(state, graph);
    match dump {
        Some(dump) if node_running(dump, &state.device) => report.problem(
            ID,
            &format!("device {name}: plays without the BigSound graph"),
            values("missing"),
        ),
        Some(_) => report.ok(
            ID,
            &format!(
                "device {name}: graph not run yet; it reports its controls once something plays"
            ),
            values("not-run"),
        ),
        None => report.problem(
            ID,
            &format!(
                "device {name}: graph not seen running, and without pw-dump whether it plays \
                 is unknown"
            ),
            values("unknown"),
        ),
    }
}

/// The verdict on the graph of device `name`, which plays a profile with
/// one.
fn graph_verdict(
    report: &mut Report,
    state: &State,
    name: &str,
    dump: Option<&[serde_json::Value]>,
) {
    let values = |graph| graph_values(state, graph);
    // A graph reports its controls once it has run.
    if !state.live {
        unseen_graph_verdict(report, state, name, dump);
        return;
    }
    let adjusted = if state.profile_modified {
        ", adjusted"
    } else {
        ""
    };
    let profile = format!("{}{adjusted}", state.profile);
    if state.mismatched_controls.is_empty() {
        report.ok(
            ID,
            &format!("device {name}: graph live with the controls of {profile}"),
            values("live"),
        );
    } else {
        report.problem(
            ID,
            &format!(
                "device {name}: graph differs from {profile} in {}; \
                 turn processing off and on to set them again",
                state.mismatched_controls.join(", ")
            ),
            values("mismatched"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::ExitCode;

    /// A case's name, what differs from [`healthy`], the state of the
    /// device's node, the exit status the spec gives and a fact the report
    /// must name.
    type Case = (
        &'static str,
        fn(&mut State),
        &'static str,
        ExitCode,
        &'static str,
    );

    const VERDICTS: [Case; 11] = [
        (
            "all good",
            |_| {},
            "running",
            ExitCode::SUCCESS,
            "graph live",
        ),
        (
            "configuration not loaded",
            |s| s.configuration_loaded = Some(false),
            "idle",
            ExitCode::FAILURE,
            "systemctl --user restart wireplumber.service",
        ),
        (
            "daemon older than the client",
            |s| s.configuration_loaded = None,
            "idle",
            ExitCode::FAILURE,
            "bigsound-daemon.service",
        ),
        (
            "controls differ",
            |s| s.mismatched_controls = vec!["bigeq:1k".into(), "bigloud:amount".into()],
            "running",
            ExitCode::FAILURE,
            "bigeq:1k, bigloud:amount",
        ),
        (
            "plugin failed",
            |s| {
                s.faults = vec!["big_loud".into()];
                s.failed_modules = vec!["bigloud".into()];
            },
            "running",
            ExitCode::FAILURE,
            "the controls of bigloud",
        ),
        (
            "PipeWire refused",
            |s| s.pipewire_error = "pw-cli failed".into(),
            "running",
            ExitCode::FAILURE,
            "pw-cli failed",
        ),
        (
            "plays without the graph",
            |s| s.live = false,
            "running",
            ExitCode::FAILURE,
            "plays without the BigSound graph",
        ),
        (
            "not played yet",
            |s| s.live = false,
            "suspended",
            ExitCode::SUCCESS,
            "graph not run yet",
        ),
        (
            "Som original plays without a graph by choice",
            |s| {
                s.profile = crate::ORIGINAL.into();
                s.live = false;
            },
            "running",
            ExitCode::SUCCESS,
            "Som original, the sound as it comes",
        ),
        (
            "Som original on Bluetooth keeps the limiter",
            |s| {
                s.profile = crate::ORIGINAL.into();
                s.device_bluetooth = true;
                s.ceiling_db = -1.5;
            },
            "running",
            ExitCode::SUCCESS,
            "but for the Bluetooth limiter at -1.5 dB",
        ),
        (
            "Som original yet a graph runs",
            |s| s.profile = crate::ORIGINAL.into(),
            "running",
            ExitCode::FAILURE,
            "yet a graph reports controls",
        ),
    ];

    /// Processing on, a device whose graph has run with the controls
    /// wanted, WirePlumber running BigSound's configuration.
    fn healthy() -> State {
        State {
            enabled: true,
            device: "alsa_output.card".into(),
            device_description: "Card".into(),
            profile: "BigSound".into(),
            live: true,
            configuration_loaded: Some(true),
            ..State::default()
        }
    }

    fn node(state: &str) -> Vec<serde_json::Value> {
        vec![serde_json::json!({"type": "PipeWire:Interface:Node",
            "info": {"state": state, "props": {"node.name": "alsa_output.card"}}})]
    }

    /// `--json` names the verdict on the device in use `device.graph`, and
    /// says in `graph` which it is.
    #[test]
    fn device_graph_check_names_its_kind() {
        for (change, graph) in [
            (None, "live"),
            (Some(false), "original"),
            (Some(true), "limiter"),
        ] {
            let mut state = healthy();
            if let Some(bluetooth) = change {
                state.profile = crate::ORIGINAL.into();
                state.device_bluetooth = bluetooth;
                state.live = bluetooth;
            }
            let mut report = Report::new(true, None);
            check_state(&mut report, &state, Some(&node("running")));
            let json = report.to_json();
            let ids: Vec<&str> = json["checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|check| check["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, ["wireplumber.configuration", "device.graph"]);
            let device = &json["checks"][1];
            assert_eq!(device["status"], "ok", "{device}");
            assert_eq!(device["values"]["graph"], graph, "{device}");
            assert_eq!(device["values"]["device"], "alsa_output.card");
        }
    }

    #[test]
    fn verdicts_on_daemon_state() {
        for (case, change, node_state, expected, fact) in VERDICTS {
            let mut state = healthy();
            change(&mut state);
            let mut report = Report::default();
            check_state(&mut report, &state, Some(&node(node_state)));
            assert_eq!(report.exit_code(), expected, "{case}: {:?}", report.lines);
            assert!(
                report.lines.iter().any(|line| line.contains(fact)),
                "{case}: no line names {fact:?} in {:?}",
                report.lines
            );
        }
    }
}
