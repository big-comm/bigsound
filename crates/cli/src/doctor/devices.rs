//! The doctor's line for each processed device: the format it was opened
//! with, its dropouts and the load of its graph, as `pw-top` measures them.

use super::measurement::{measure, Measurement};
use super::{printable, Report};
use bigsound_core::tool;
use serde_json::json;
use std::time::Duration;

/// How long `pw-top` may take: its five tables come within about two
/// seconds, the first ones as it starts.
const PW_TOP_TIMEOUT: Duration = Duration::from_secs(6);

/// An output BigSound's WirePlumber script processes: an ALSA or Bluetooth
/// sink (`processing.lua`).
struct ProcessedDevice {
    /// `node.name`.
    name: String,
    /// `node.description`, else the name.
    description: String,
    /// Whether it is awake: running or idle.
    awake: bool,
}

fn processed_devices(dump: &[serde_json::Value]) -> Vec<ProcessedDevice> {
    let mut devices = Vec::new();
    for object in dump {
        let props = &object["info"]["props"];
        let processed = object["type"] == "PipeWire:Interface:Node"
            && props["media.class"] == "Audio/Sink"
            && matches!(props["device.api"].as_str(), Some("alsa" | "bluez5"));
        let Some(name) = props["node.name"].as_str().filter(|_| processed) else {
            continue;
        };
        devices.push(ProcessedDevice {
            name: name.to_owned(),
            description: props["node.description"]
                .as_str()
                .unwrap_or(name)
                .to_owned(),
            awake: matches!(object["info"]["state"].as_str(), Some("running" | "idle")),
        });
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// `count` and `noun`, plural unless it is 1.
fn counted(count: u64, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// pw-top's `S32LE 2 48000` in words; a rate of 0 is the graph's.
fn format_words(format: &str) -> String {
    let parts: Vec<&str> = format.split(' ').collect();
    match parts.as_slice() {
        [sample_format, channels, "0"] => {
            format!("{sample_format}, {channels} channels at the rate of its graph")
        }
        [sample_format, channels, rate] => {
            format!("{sample_format}, {channels} channels, {rate} Hz")
        }
        _ => format.to_owned(),
    }
}

/// The verdict on what pw-top measured of device `name`. A problem only when
/// its count of dropouts grew while pw-top ran: each one is a gap in the
/// sound now, while the count since the device started also holds those a
/// start, a rate change or a busy moment long gone left behind.
/// Check `device.dropouts`, of output `device` (its `node.name`).
fn device_verdict(report: &mut Report, name: &str, device: &str, measurement: &Measurement) {
    let format = format_words(&printable(&measurement.format));
    let load = measurement.load_percent.map_or_else(
        || String::from("DSP load unknown"),
        |load| format!("DSP load {load} %"),
    );
    let since_start = measurement.last_errors;
    let new = measurement.new_errors();
    let values = json!({
        "device": printable(device),
        "awake": true,
        "format": printable(&measurement.format),
        "dropouts": since_start,
        "dropouts_during_check": new,
        "load_percent": measurement.load_percent,
    });
    if new == 0 {
        report.ok(
            ID,
            &format!(
                "{name}: {format}; {} since it started, none during the check; {load}",
                counted(since_start, "dropout")
            ),
            values,
        );
    } else {
        report.problem(
            ID,
            &format!(
                "{name}: {} during the check, {since_start} since it started: the sound breaks \
                 up now; {load}; {format}",
                counted(new, "dropout")
            ),
            values,
        );
    }
}

/// The check of each processed device's dropouts and load.
const ID: &str = "device.dropouts";

/// Dropouts, load and format of every processed device, measured by pw-top
/// only when one of them is awake: a sleeping device has none of them.
pub(super) fn check_devices(report: &mut Report, dump: &[serde_json::Value]) {
    let devices = processed_devices(dump);
    let output = if devices.iter().any(|device| device.awake) {
        let args = ["--batch-mode", "--iterations", "5"];
        match tool::output("pw-top", &args, PW_TOP_TIMEOUT).map_err(|e| format!("pw-top: {e}")) {
            Ok(output) => Some(String::from_utf8_lossy(&output).into_owned()),
            Err(e) => {
                report.problem(
                    "device.measurement",
                    &format!("dropouts and DSP load not measured: {e}"),
                    json!({"error": e}),
                );
                None
            }
        }
    } else {
        None
    };
    for device in devices {
        let name = format!(
            "device {} [{}]",
            printable(&device.description),
            printable(&device.name)
        );
        let measurement = output
            .as_deref()
            .and_then(|output| measure(output, &device.name));
        let unmeasured = json!({
            "device": printable(&device.name),
            "awake": device.awake,
            "format": null,
            "dropouts": null,
            "dropouts_during_check": null,
            "load_percent": null,
        });
        match (measurement, device.awake) {
            (Some(measurement), _) => device_verdict(report, &name, &device.name, &measurement),
            (None, true) => report.ok(
                ID,
                &format!("{name}: playing; pw-top measured nothing, run bigsound doctor again"),
                unmeasured,
            ),
            (None, false) => report.ok(
                ID,
                &format!("{name}: asleep, nothing to measure"),
                unmeasured,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::ExitCode;

    #[test]
    fn processed_devices_are_alsa_and_bluetooth_sinks() {
        let node = |name: &str, class: &str, api: Option<&str>, state: &str| {
            let mut props = serde_json::json!({"node.name": name, "media.class": class});
            if let Some(api) = api {
                props["device.api"] = api.into();
            }
            serde_json::json!({"type": "PipeWire:Interface:Node",
                "info": {"state": state, "props": props}})
        };
        let dump = [
            node("alsa_output.card", "Audio/Sink", Some("alsa"), "running"),
            node(
                "bluez_output.phone",
                "Audio/Sink",
                Some("bluez5"),
                "suspended",
            ),
            node("alsa_input.card", "Audio/Source", Some("alsa"), "running"),
            node("effect_input.filter", "Audio/Sink", None, "idle"),
            node("v4l2_input.camera", "Video/Source", Some("v4l2"), "idle"),
        ];
        let found: Vec<(String, String, bool)> = processed_devices(&dump)
            .into_iter()
            .map(|device| (device.name, device.description, device.awake))
            .collect();
        assert_eq!(
            found,
            [
                ("alsa_output.card".into(), "alsa_output.card".into(), true),
                (
                    "bluez_output.phone".into(),
                    "bluez_output.phone".into(),
                    false
                ),
            ]
        );
    }

    /// A problem only when the count grows during the check.
    #[test]
    fn dropouts_judged_by_growth() {
        let cases = [
            (
                (24, 24),
                ExitCode::SUCCESS,
                "24 dropouts since it started, none during",
            ),
            (
                (0, 1),
                ExitCode::FAILURE,
                "1 dropout during the check, 1 since",
            ),
            (
                (11, 80),
                ExitCode::FAILURE,
                "69 dropouts during the check, 80 since",
            ),
            ((80, 2), ExitCode::SUCCESS, "2 dropouts since it started"),
        ];
        for ((first_errors, last_errors), expected, fact) in cases {
            let mut report = Report::default();
            let measurement = Measurement {
                first_errors,
                last_errors,
                load_percent: Some(3),
                format: String::from("S32LE 2 48000"),
            };
            device_verdict(
                &mut report,
                "device Card [alsa_output.card]",
                "alsa_output.card",
                &measurement,
            );
            let line = &report.lines[0];
            assert_eq!(report.exit_code(), expected, "{line}");
            assert!(line.contains(fact), "{line}");
            assert!(
                line.contains("DSP load 3 %; ") || line.ends_with("DSP load 3 %"),
                "{line}"
            );
            assert!(line.contains("S32LE, 2 channels, 48000 Hz"), "{line}");
        }
    }
}
