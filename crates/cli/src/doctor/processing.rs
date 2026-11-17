//! The doctor's verdicts on what the daemon reports: whether PipeWire took
//! the last change, whether WirePlumber runs BigSound's configuration, the
//! graph of the device in use and the plugins that failed.

use super::mismatches::{mismatches, Judgment};
use super::{printable, Report};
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
/// value says which: `live`, `mismatched`, `unjudged` (see
/// [`Judgment::Unjudged`]), `not-run`, `unknown`, `missing`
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
    check_other_devices(report, state, dump);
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
    match dump.map(mismatches).unwrap_or_default().get(&state.device) {
        None => report.ok(
            ID,
            &format!("device {name}: graph live with the controls of {profile}"),
            values("live"),
        ),
        Some(judgment) => judged_verdict(report, name, judgment, values("mismatched")),
    }
}

/// The verdict of device `name`, whose graph holds controls otherwise than
/// its entry, as `judgment` says; `values` with the kind of verdict in
/// `graph`.
fn judged_verdict(
    report: &mut Report,
    name: &str,
    judgment: &Judgment,
    mut values: serde_json::Value,
) {
    let (controls, automatic, picked) = match judgment {
        Judgment::Mismatched(controls) => {
            values["graph"] = json!("mismatched");
            return mismatched_verdict(report, name, controls, values);
        }
        Judgment::Unjudged {
            controls,
            automatic,
            picked,
        } => (controls, automatic, picked),
    };
    let automatic = printable(automatic);
    let picked = picked.as_deref().map(printable);
    let playing = match &picked {
        Some(picked) => format!("Automático picks {picked} now, which WirePlumber plays instead"),
        None => "WirePlumber plays it only while Automático still picks it".to_owned(),
    };
    let text = format!(
        "device {name}: graph not judged: its entry was written for {automatic}, and {playing}"
    );
    values["graph"] = json!("unjudged");
    values["controls"] = json!(controls);
    values["automatic"] = json!(automatic);
    values["picked"] = json!(picked);
    report.ok(ID, &text, values);
}

/// The problem of device `name`, whose graph holds `controls` otherwise
/// than its entry; `values` with the controls added.
fn mismatched_verdict(
    report: &mut Report,
    name: &str,
    controls: &[String],
    mut values: serde_json::Value,
) {
    values["controls"] = json!(controls);
    report.problem(
        ID,
        &format!(
            "device {name}: graph differs from its entry in {}; \
             turn processing off and on to set them again",
            controls.join(", ")
        ),
        values,
    );
}

/// The problems of the processed outputs other than the device in use whose
/// graph holds controls otherwise than their entry.
fn check_other_devices(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    let Some(dump) = dump else {
        return;
    };
    for (device, judgment) in mismatches(dump) {
        if device != state.device {
            let name = format!("[{}]", printable(&device));
            let values = json!({"device": printable(&device)});
            judged_verdict(report, &name, &judgment, values);
        }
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

    const VERDICTS: [Case; 10] = [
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

    /// A pw-dump with two processed outputs whose `bigbass_l:mix` is
    /// `in_use` and `other`, and the `bigsound-devices` entries of both,
    /// which ask for 0.25.
    fn entries_dump(in_use: f64, other: f64) -> Vec<serde_json::Value> {
        let output = |name: &str, mix: f64| {
            serde_json::json!({"type": "PipeWire:Interface:Node", "info": {"state": "running",
                "props": {"node.name": name, "media.class": "Audio/Sink", "device.api": "alsa"},
                "params": {"Props": [{"params": ["bigbass_l:mix", mix, "bigeq:1k", 0.0]}]}}})
        };
        let entry = |name: &str| {
            serde_json::json!({"subject": 0, "key": format!("device.{name}"), "type": null,
                "value": "{\"graph\":\"chain\",\"params\":{\"bigbass_l:mix\":0.25,\"bigeq:1k\":0.0}}"})
        };
        vec![
            output("alsa_output.card", in_use),
            output("alsa_output.usb", other),
            serde_json::json!({"type": "PipeWire:Interface:Metadata",
                "props": {"metadata.name": "bigsound-devices"},
                "metadata": [entry("alsa_output.card"), entry("alsa_output.usb")]}),
        ]
    }

    /// The exit code and each `device.graph` check of a healthy daemon's
    /// report over `dump`, as (device, graph, controls).
    fn graph_checks(
        dump: &[serde_json::Value],
    ) -> (ExitCode, Vec<(String, String, serde_json::Value)>) {
        let mut report = Report::new(true, None);
        check_state(&mut report, &healthy(), Some(dump));
        let json = report.to_json();
        let graphs = json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["id"] == ID)
            .map(|check| {
                let values = &check["values"];
                (
                    values["device"].as_str().unwrap().to_owned(),
                    values["graph"].as_str().unwrap().to_owned(),
                    values["controls"].clone(),
                )
            })
            .collect();
        (report.exit_code(), graphs)
    }

    /// A graph holding controls other than its device's entry is a
    /// `device.graph` problem naming them, for the device in use and for
    /// another processed output alike; a graph holding its entry is live.
    #[test]
    fn graph_differing_from_entry_is_mismatched() {
        let mismatched = |device: &str| {
            (
                device.to_owned(),
                "mismatched".to_owned(),
                serde_json::json!(["bigbass_l:mix"]),
            )
        };
        let live = (
            "alsa_output.card".to_owned(),
            "live".to_owned(),
            serde_json::Value::Null,
        );
        assert_eq!(
            graph_checks(&entries_dump(0.25, 0.25)),
            (ExitCode::SUCCESS, vec![live.clone()])
        );
        assert_eq!(
            graph_checks(&entries_dump(0.5, 0.25)),
            (ExitCode::FAILURE, vec![mismatched("alsa_output.card")])
        );
        assert_eq!(
            graph_checks(&entries_dump(0.25, 0.5)),
            (ExitCode::FAILURE, vec![mismatched("alsa_output.usb"), live])
        );
    }

    /// `processing.lua` plays an entry written for Automático's pick only
    /// while Automático still picks that profile: a graph that differs from
    /// such an entry is `unjudged`, not a problem, on the device in use when
    /// `listening` tells another pick, and on an output whose pick it does
    /// not tell. On the device in use whose pick is the entry's, a
    /// difference is a mismatch.
    #[test]
    fn stale_automatic_entry_unjudged() {
        let dump = |in_use, other, picked: &str| {
            let mut dump = entries_dump(in_use, other);
            for entry in dump[2]["metadata"].as_array_mut().unwrap() {
                entry["value"] = serde_json::json!({"graph": "chain", "automatic": "Headphones",
                    "params": {"bigbass_l:mix": 0.25, "bigeq:1k": 0.0}});
            }
            dump.push(serde_json::json!({"type": "PipeWire:Interface:Metadata",
                "props": {"metadata.name": "bigsound"},
                "metadata": [{"subject": 0, "key": "listening", "type": "Spa:String:JSON",
                    "value": {"key": "alsa_output.card", "graph": "Neumann KU100@47,0",
                              "automatic": picked}}]}));
            dump
        };
        let check = |device: &str, graph: &str| {
            let controls = serde_json::json!(["bigbass_l:mix"]);
            (device.to_owned(), graph.to_owned(), controls)
        };
        assert_eq!(
            graph_checks(&dump(0.5, 0.5, "BigSound")),
            (
                ExitCode::SUCCESS,
                vec![
                    check("alsa_output.usb", "unjudged"),
                    check("alsa_output.card", "unjudged")
                ]
            )
        );
        assert_eq!(
            graph_checks(&dump(0.5, 0.25, "Headphones")),
            (
                ExitCode::FAILURE,
                vec![check("alsa_output.card", "mismatched")]
            )
        );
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
