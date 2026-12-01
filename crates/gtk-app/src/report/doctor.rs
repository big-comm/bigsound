//! `bigsound doctor --json`, run beside the window without holding it up,
//! and what it found in plain words, each problem with the action that
//! fixes it.
//!
//! The doctor's contract (docs/user/en/command-line.md, "The JSON
//! report"): one object with the versions, the system, the count of problems
//! and the checks, each with a stable `id`, `status` `ok` or `problem`, its
//! line of the text report and the `values` it read; exit status 0 when no
//! check found a problem, 1 when one did. One run gives both: the text
//! report is the header's two lines and each check's line, rebuilt here as
//! the doctor prints them.
use crate::client::{Client, Command, Failure};
use crate::tr;
use bigsound_core::voice::Readiness;
use gtk::gio;
use serde::Deserialize;

/// One check of the doctor.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Check {
    pub(crate) id: String,
    pub(crate) status: String,
    /// The check's line of the text report, without its status and before
    /// redaction.
    pub(crate) text: String,
    pub(crate) values: serde_json::Value,
}

/// What `bigsound doctor --json` prints; a field it does not know is `None`.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Doctor {
    pub(crate) bigsound: Option<String>,
    pub(crate) pipewire: Option<String>,
    pub(crate) wireplumber: Option<String>,
    pub(crate) system: Option<String>,
    pub(crate) kernel: Option<String>,
    pub(crate) desktop: Option<String>,
    pub(crate) problems: usize,
    pub(crate) checks: Vec<Check>,
}

impl Doctor {
    /// The text report, as `bigsound doctor` prints it: the version and
    /// system lines, then a line per check, each label in nine columns.
    pub(crate) fn text(&self) -> String {
        let known = |field: &Option<String>| field.clone().unwrap_or_else(|| "unknown".into());
        let mut lines = vec![
            format!(
                "{:<9}BigSound {}, PipeWire {}, WirePlumber {}",
                "version",
                known(&self.bigsound),
                known(&self.pipewire),
                known(&self.wireplumber)
            ),
            format!(
                "{:<9}{}, Linux {}, desktop {}",
                "system",
                known(&self.system),
                known(&self.kernel),
                known(&self.desktop)
            ),
        ];
        for check in &self.checks {
            lines.push(format!("{:<9}{}", check.status, check.text));
        }
        lines.join("\n") + "\n"
    }

    /// The checks that found a problem.
    pub(crate) fn points(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| check.status == "problem")
    }
}

/// What a run of the doctor gave.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    /// It ran its checks.
    Report(Doctor),
    /// It did not run, or ended another way: why, and what it printed.
    Failed { cause: String, text: String },
}

/// Read the doctor's exit status (`None` when a signal ended it) and its
/// output. Its object must parse and agree with itself and with the
/// status: the count of problems is the checks that found one, and the
/// status is 0 without one and 1 with one. Anything else is a failure of
/// the command, not a report.
fn outcome(status: Option<i32>, stdout: &str, stderr: &str) -> Outcome {
    let printed = || {
        [stdout.trim_end(), stderr.trim_end()]
            .iter()
            .filter(|text| !text.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    };
    let Some(status) = status else {
        return Outcome::Failed {
            cause: tr("it was stopped before it finished"),
            text: printed(),
        };
    };
    let doctor = serde_json::from_str::<Doctor>(stdout)
        .ok()
        .filter(|doctor| {
            doctor.problems == doctor.points().count()
                && status == if doctor.problems == 0 { 0 } else { 1 }
        });
    match doctor {
        Some(doctor) => Outcome::Report(doctor),
        None => Outcome::Failed {
            cause: tr("it ended with status {status}").replace("{status}", &status.to_string()),
            text: printed(),
        },
    }
}

/// What fixes a problem from the dialog or the page's banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Turn processing off and on, which loads every graph anew.
    Reload,
    /// Restart WirePlumber, which loads BigSound's configuration.
    RestartWirePlumber,
    /// Restart PipeWire, pipewire-pulse and WirePlumber.
    RestartSoundService,
    /// Remove the plugins' fault marks, so the graphs holding them load
    /// again.
    TryAgain,
}

impl Fix {
    /// Its button's label.
    pub fn label(self) -> String {
        match self {
            Fix::Reload => tr("Reload"),
            Fix::RestartWirePlumber | Fix::RestartSoundService => tr("Restart the sound service"),
            Fix::TryAgain => tr("Try again"),
        }
    }

    /// Carry it out through `client`; Reload leaves processing off when
    /// `enabled` is false.
    pub async fn apply(self, client: &Client, enabled: bool) -> Result<(), Failure> {
        match self {
            Fix::Reload => {
                let mut reload = vec![Command::Enabled(false)];
                if enabled {
                    reload.push(Command::Enabled(true));
                }
                client.call(reload).await
            }
            Fix::RestartWirePlumber => client.restart_wireplumber().await,
            Fix::RestartSoundService => client.restart_sound_service().await,
            Fix::TryAgain => client.call(vec![Command::ResetFaults]).await,
        }
    }
}

/// A problem with WirePlumber's files, `files.*`, in plain words: one of
/// them missing, or shadowed by an old copy, or HOME unset.
fn file_point(check: &Check) -> String {
    let missing = check
        .values
        .get("path")
        .is_some_and(serde_json::Value::is_null);
    match check.id.as_str() {
        "files.home" => tr(
            "Your home folder is not set, so your own copies of the configuration were not checked.",
        ),
        "files.drop-in" if missing => tr("BigSound's configuration is not installed."),
        "files.drop-in" => tr("An old copy of BigSound's configuration hides the current one."),
        "files.script" if missing => tr("BigSound's script {file} is not installed.")
            .replace("{file}", fault_label(check, "file")),
        "files.script" => tr("An old copy of BigSound's script {file} hides the current one.")
            .replace("{file}", fault_label(check, "file")),
        "files.voice-script" if missing => {
            tr("The script that highlights the voice is not installed.")
        }
        "files.voice-script" => {
            tr("An old copy of the script that highlights the voice hides the current one.")
        }
        _ => check.text.clone(),
    }
}

/// A problem with the graph of the device in use, `device.graph`, by its
/// `graph` value, and its fix.
fn graph_point(check: &Check) -> (String, Option<Fix>) {
    match check
        .values
        .get("graph")
        .and_then(serde_json::Value::as_str)
    {
        Some("missing") => (
            tr("The device in use plays without BigSound's enhancements."),
            Some(Fix::Reload),
        ),
        Some("mismatched") => (
            tr("Some settings did not reach a sound device."),
            Some(Fix::Reload),
        ),
        Some("unknown") => (
            tr("Whether the device in use plays through BigSound could not be checked."),
            None,
        ),
        Some("unexpected") => (
            tr(
                "The device in use plays the original sound, yet BigSound's enhancements still run on it.",
            ),
            Some(Fix::RestartWirePlumber),
        ),
        _ => (check.text.clone(), None),
    }
}

/// The text of value `name` of `check`, a plugin label or a file name, ""
/// without one.
fn fault_label<'a>(check: &'a Check, name: &str) -> &'a str {
    check
        .values
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

/// A problem in plain words, and its fix where the window has one. An id
/// a newer doctor adds reads as its English line.
pub(crate) fn point(check: &Check) -> (String, Option<Fix>) {
    let (sentence, fix) = match check.id.as_str() {
        id if id.starts_with("files.") => (file_point(check), None),
        "device.graph" => graph_point(check),
        "pipewire.dump" => (tr("The sound service did not answer."), None),
        "plugins.load" => (tr("Part of BigSound's enhancements do not load."), None),
        "plugins.search-path" => (
            tr("The sound service does not find part of BigSound's enhancements."),
            None,
        ),
        "pipewire.ladspa-support" => (
            tr("The pipewire-audio package is missing, so no device is processed."),
            None,
        ),
        "device.fault" => (
            crate::running::device_fault(fault_label(check, "plugin")),
            Some(Fix::TryAgain),
        ),
        "microphone.capturing" => (
            crate::running::microphone_fault(fault_label(check, "fault")),
            Some(Fix::TryAgain),
        ),
        "microphone.echo-canceler" => match fault_label(check, "fault") {
            "" => (
                tr("Echo removal could not start."),
                Some(Fix::RestartWirePlumber),
            ),
            label => (crate::running::microphone_fault(label), Some(Fix::TryAgain)),
        },
        "voice.filter" => {
            let told = serde_json::from_value(check.values.clone()).ok();
            match crate::programs::voice_problem(&Readiness::told(told, false)) {
                Some((sentence, fix)) => (sentence, Some(fix)),
                None => (check.text.clone(), None),
            }
        }
        "state.read" => (tr("Could not read BigSound's settings"), None),
        "daemon.fault" | "daemon.failed-modules" => (
            tr("One of the enhancements stopped working, and the sound plays without it."),
            Some(Fix::Reload),
        ),
        "wireplumber.configuration" => (
            tr(
                "The sound service has not loaded BigSound's configuration, so no device is processed.",
            ),
            Some(Fix::RestartWirePlumber),
        ),
        "device.measurement" => (
            tr("Whether the sound breaks up could not be measured."),
            None,
        ),
        "device.dropouts" => (tr("The sound of a device breaks up now."), None),
        _ => (check.text.clone(), None),
    };
    (sentence, fix)
}

/// What check `microphone.in-use` read, as its four rows say it: the
/// quality chosen, the quality running, the microphone and the estimated
/// latency. A model this window does not know reads as its word.
pub(super) fn microphone_facts(doctor: &Doctor) -> Option<[String; 4]> {
    let values = &doctor
        .checks
        .iter()
        .find(|check| check.id == "microphone.in-use")?
        .values;
    let text = |name: &str| values.get(name).and_then(serde_json::Value::as_str);
    let quality = |model: &str| crate::programs::quality_name(model).unwrap_or(model.into());
    let none = || tr("None");
    Some([
        text("chosen_model").map_or_else(none, quality),
        text("model").map_or_else(|| tr("Not running"), quality),
        text("description")
            .or_else(|| text("microphone"))
            .map_or_else(none, str::to_owned),
        values
            .get("latency_ms")
            .and_then(serde_json::Value::as_f64)
            .map_or_else(
                || tr("Unknown"),
                |ms| crate::controls::text(ms, crate::controls::Unit::Ms),
            ),
    ])
}

/// Start `bigsound doctor --json`, the command beside the window's own
/// executable, as `bigsound notify-faults` finds the window beside its own. Starting a
/// process does not wait for it.
pub(crate) fn start_doctor() -> Result<gio::Subprocess, String> {
    let program = bigsound_core::tool::beside("bigsound").map_err(|error| error.to_string())?;
    let argv = [program.as_os_str(), "doctor".as_ref(), "--json".as_ref()];
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    gio::Subprocess::newv(&argv, flags).map_err(|error| error.message().to_owned())
}

/// The doctor's output once it has exited, read without blocking.
pub(crate) async fn doctor_outcome(doctor: gio::Subprocess) -> Outcome {
    let (stdout, stderr) = match doctor.communicate_utf8_future(None).await {
        Ok((stdout, stderr)) => (
            stdout.map(String::from).unwrap_or_default(),
            stderr.map(String::from).unwrap_or_default(),
        ),
        Err(error) => {
            doctor.force_exit();
            return Outcome::Failed {
                cause: error.message().to_owned(),
                text: String::new(),
            };
        }
    };
    if let Err(error) = doctor.wait_future().await {
        return Outcome::Failed {
            cause: error.message().to_owned(),
            text: stdout,
        };
    }
    let status = doctor.has_exited().then(|| doctor.exit_status());
    outcome(status, &stdout, &stderr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A report of `checks`, as `bigsound doctor --json` prints it.
    fn printed(checks: serde_json::Value) -> String {
        let problems = checks
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["status"] == "problem")
            .count();
        json!({
            "bigsound": "0.7.3", "pipewire": "1.6.10", "wireplumber": null,
            "system": "BigLinux", "kernel": "7.2.15-2-big", "desktop": "KDE",
            "problems": problems, "checks": checks,
        })
        .to_string()
    }

    fn check(id: &str, status: &str, text: &str, values: serde_json::Value) -> serde_json::Value {
        json!({"id": id, "status": status, "text": text, "values": values})
    }

    /// Each exit of the doctor against the object it printed. Oracle: the
    /// contract in this module's doc.
    #[test]
    fn doctor_outcomes() {
        let clean = printed(json!([check(
            "files.drop-in",
            "ok",
            "WirePlumber drop-in: ~/.config/x.conf",
            json!({"path": "~/.config/x.conf", "shadowed": []})
        )]));
        let two = printed(json!([
            check(
                "files.script",
                "problem",
                "WirePlumber script: not installed",
                json!({"path": null, "shadowed": []})
            ),
            check("plugins.load", "ok", "plugins: 6 load", json!({"count": 6})),
            check(
                "wireplumber.configuration",
                "problem",
                "WirePlumber has not loaded it",
                json!({})
            ),
        ]));
        let report = |status, stdout: &str| outcome(status, stdout, "");
        assert!(matches!(report(Some(0), &clean), Outcome::Report(doctor) if doctor.problems == 0));
        assert!(matches!(report(Some(1), &two), Outcome::Report(doctor) if doctor.problems == 2));
        // A status that disagrees with the problems, a count that disagrees
        // with the checks, text that is not the object, or a signal, is the
        // command failing.
        let miscounted = two.replace("\"problems\":2", "\"problems\":1");
        for (status, stdout) in [
            (Some(1), clean.as_str()),
            (Some(0), two.as_str()),
            (Some(1), miscounted.as_str()),
            (Some(2), ""),
            (Some(0), "ok       everything\n"),
            (None, clean.as_str()),
        ] {
            assert!(
                matches!(report(status, stdout), Outcome::Failed { .. }),
                "{status:?} {stdout}"
            );
        }
        assert_eq!(
            outcome(Some(2), "", "error: unknown command\n"),
            Outcome::Failed {
                cause: String::from("it ended with status 2"),
                text: String::from("error: unknown command"),
            }
        );
    }

    /// The text report rebuilt from the object. Oracle: the lines of
    /// `bigsound doctor` in docs/user/en/troubleshooting.md, a label in nine
    /// columns, "unknown" for what it could not read.
    #[test]
    fn text_report_rebuilt() {
        let Outcome::Report(doctor) = outcome(
            Some(1),
            &printed(json!([
                check(
                    "files.drop-in",
                    "ok",
                    "WirePlumber drop-in: ~/.config/x.conf",
                    json!({})
                ),
                check(
                    "daemon.fault",
                    "problem",
                    "fault: big_loud failed",
                    json!({"plugin": "big_loud"})
                ),
            ])),
            "",
        ) else {
            panic!("the report did not read");
        };
        assert_eq!(
            doctor.text(),
            "version  BigSound 0.7.3, PipeWire 1.6.10, WirePlumber unknown\n\
             system   BigLinux, Linux 7.2.15-2-big, desktop KDE\n\
             ok       WirePlumber drop-in: ~/.config/x.conf\n\
             problem  fault: big_loud failed\n"
        );
    }

    /// The microphone's rows by check `microphone.in-use`. Oracle: its
    /// values in docs/user/en/command-line.md and the window's names
    /// of the qualities.
    #[test]
    fn microphone_rows_read() {
        let facts = |values: serde_json::Value| {
            let Outcome::Report(doctor) = outcome(
                Some(0),
                &printed(json!([check("microphone.in-use", "ok", "line", values)])),
                "",
            ) else {
                panic!("the report did not read");
            };
            microphone_facts(&doctor)
        };
        assert_eq!(
            facts(
                json!({"microphone": "alsa_input.usb", "description": "USB Mic",
                "chosen_model": "dpdfnet", "model": "dfn3", "latency_ms": 61.24})
            ),
            Some(["High quality", "Light", "USB Mic", "61 ms"].map(String::from))
        );
        assert_eq!(
            facts(json!({"microphone": "alsa_input.usb", "description": null,
                "chosen_model": "dfn3", "model": null, "latency_ms": null})),
            Some(["Light", "Not running", "alsa_input.usb", "Unknown"].map(String::from))
        );
        assert_eq!(
            facts(json!({"microphone": null, "description": null,
                "chosen_model": "future", "model": null, "latency_ms": null}))
            .map(|facts| [facts[0].clone(), facts[2].clone()]),
            Some(["future", "None"].map(String::from))
        );
        let Outcome::Report(without) = outcome(Some(0), &printed(json!([])), "") else {
            panic!("the report did not read");
        };
        assert_eq!(microphone_facts(&without), None);
    }

    /// Each problem's words and fix by its id and values. Oracle: the ids
    /// of docs/user/en/command-line.md and plan v2's actions; an id
    /// unknown here reads as the doctor's line.
    #[test]
    fn problems_said_with_their_fix() {
        let cases = [
            (
                "files.script",
                json!({"file": "multi-output.lua", "path": null, "shadowed": []}),
                "BigSound's script multi-output.lua is not installed.",
                None,
            ),
            (
                "files.script",
                json!({"file": "reopen-chosen.lua",
                    "path": "/home/ana/.local/share/wireplumber/scripts/bigsound/reopen-chosen.lua",
                    "shadowed": ["/usr/share/wireplumber/scripts/bigsound/reopen-chosen.lua"]}),
                "An old copy of BigSound's script reopen-chosen.lua hides the current one.",
                None,
            ),
            (
                "files.drop-in",
                json!({"path": null}),
                "BigSound's configuration is not installed.",
                None,
            ),
            (
                "files.voice-script",
                json!({"path": "/usr/x", "shadowed": ["~/x"]}),
                "An old copy of the script that highlights the voice hides the current one.",
                None,
            ),
            (
                "daemon.fault",
                json!({"plugin": "big_loud"}),
                "One of the enhancements stopped working, and the sound plays without it.",
                Some(Fix::Reload),
            ),
            (
                "device.fault",
                json!({"device": "alsa_output.card", "plugin": "big_eq"}),
                "Equalizer stopped working, so the device in use plays without BigSound's enhancements until you try again.",
                Some(Fix::TryAgain),
            ),
            (
                "microphone.capturing",
                json!({"microphone": "alsa_input.card", "graph": "original", "model": null, "fault": "dpdfnet_native_48hr"}),
                "Noise filter stopped working, so the microphone records without its filters until you try again.",
                Some(Fix::TryAgain),
            ),
            (
                "microphone.echo-canceler",
                json!({"loaded": false, "reason": "fault", "fault": "spa_aec_gtcrn"}),
                "Echo removal stopped working, so the microphone records with its echo until you try again.",
                Some(Fix::TryAgain),
            ),
            (
                "microphone.echo-canceler",
                json!({"loaded": false, "reason": "failed", "fault": null}),
                "Echo removal could not start.",
                Some(Fix::RestartWirePlumber),
            ),
            (
                "wireplumber.configuration",
                json!({}),
                "The sound service has not loaded BigSound's configuration, so no device is processed.",
                Some(Fix::RestartWirePlumber),
            ),
            (
                "device.graph",
                json!({"graph": "missing"}),
                "The device in use plays without BigSound's enhancements.",
                Some(Fix::Reload),
            ),
            (
                "device.graph",
                json!({"graph": "unexpected"}),
                "The device in use plays the original sound, yet BigSound's enhancements still run on it.",
                Some(Fix::RestartWirePlumber),
            ),
            (
                "pipewire.ladspa-support",
                json!({}),
                "The pipewire-audio package is missing, so no device is processed.",
                None,
            ),
            (
                "voice.filter",
                json!({"loaded": false, "reason": "fault", "fault": "dpdfnet_native_48hr"}),
                "The voice filter stopped working, so the voice cannot be highlighted.",
                Some(Fix::TryAgain),
            ),
            (
                "voice.filter",
                json!({"loaded": false, "reason": "failed", "fault": null}),
                "The voice filter did not start, so the voice cannot be highlighted.",
                Some(Fix::RestartWirePlumber),
            ),
            (
                "state.read",
                json!({"error": "bigsound-devices: no answer"}),
                "Could not read BigSound's settings",
                None,
            ),
            ("a.future-check", json!({}), "the doctor's own line", None),
        ];
        for (id, values, sentence, fix) in cases {
            let check = Check {
                id: id.into(),
                status: "problem".into(),
                text: "the doctor's own line".into(),
                values,
            };
            assert_eq!(point(&check), (sentence.to_owned(), fix), "{id}");
        }
    }

    /// Every id the doctor reports a problem under, with values it gives,
    /// reads in the window's words. Oracle: the `report.problem` calls of
    /// crates/cli/src/doctor.rs and crates/cli/src/doctor/.
    #[test]
    fn every_problem_id_worded() {
        let problems = [
            ("files.home", json!({"variables": ["HOME"]})),
            ("files.drop-in", json!({"path": null, "shadowed": []})),
            (
                "files.script",
                json!({"path": "/usr/x", "shadowed": ["~/x"]}),
            ),
            ("files.voice-script", json!({"path": null, "shadowed": []})),
            ("plugins.load", json!({"count": 0})),
            (
                "plugins.search-path",
                json!({"host": "pipewire", "outside": ["x"]}),
            ),
            (
                "pipewire.ladspa-support",
                json!({"host": "pipewire", "path": null}),
            ),
            ("pipewire.dump", json!({"error": "timed out"})),
            ("state.read", json!({"error": "no answer"})),
            ("daemon.fault", json!({"plugin": "big_loud"})),
            ("daemon.failed-modules", json!({"modules": ["bigloud"]})),
            ("wireplumber.configuration", json!({})),
            (
                "device.fault",
                json!({"device": "alsa_output.card", "plugin": "big_eq"}),
            ),
            ("device.graph", json!({"graph": "missing"})),
            ("device.graph", json!({"graph": "mismatched"})),
            ("device.graph", json!({"graph": "unknown"})),
            ("device.graph", json!({"graph": "unexpected"})),
            (
                "microphone.capturing",
                json!({"fault": "dpdfnet_native_48hr"}),
            ),
            (
                "microphone.echo-canceler",
                json!({"loaded": false, "reason": "failed", "fault": null}),
            ),
            (
                "voice.filter",
                json!({"loaded": false, "reason": "fault", "fault": "dpdfnet_native_48hr"}),
            ),
            (
                "voice.filter",
                json!({"loaded": false, "reason": "failed", "fault": null}),
            ),
            ("device.measurement", json!({"error": "pw-top: timed out"})),
            ("device.dropouts", json!({"device": "alsa_output.card"})),
        ];
        for (id, values) in problems {
            let check = Check {
                id: id.into(),
                status: "problem".into(),
                text: "the doctor's own line".into(),
                values,
            };
            assert_ne!(point(&check).0, check.text, "{id} {}", check.values);
        }
    }
}
