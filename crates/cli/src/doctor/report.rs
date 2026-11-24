//! What `bigsound doctor` prints: one line per check, `ok` or `problem`,
//! as the checks run, or with `--json` one object at the end that gives
//! each check a stable id and its values, for a program to word. Every
//! printed line is made to be pasted, so it goes through
//! [`bigsound_core::redact`]; the object keeps each check's text and
//! values as read, for the program to show and redact in its own words.

use bigsound_core::redact::{Identity, Markers, redact};
use serde_json::{Map, Value};
use std::process::ExitCode;

/// The checks reported so far.
#[derive(Default)]
pub(super) struct Report {
    /// Print one JSON object at the end instead of the lines.
    json: bool,
    /// What the text leaves out of the person and the machine.
    identity: Identity,
    /// The versions and the system, by key, for `--json`.
    header: Map<String, Value>,
    /// The checks as `--json` prints them.
    checks: Vec<Value>,
    /// Every line, header included, as the text output prints it.
    pub(super) lines: Vec<String>,
    problems: usize,
}

impl Report {
    /// A report printed as lines, or with `json` as one object, whose
    /// text leaves out what `identity` names.
    pub(super) fn new(json: bool, identity: Identity) -> Self {
        Report {
            json,
            identity,
            ..Report::default()
        }
    }

    /// Check `id` found nothing wrong: `what` in English, and the `values`
    /// it read (an object).
    pub(super) fn ok(&mut self, id: &'static str, what: &str, values: Value) {
        self.check(id, true, what, values);
    }

    /// Check `id` found a problem: `what` in English, with the next step,
    /// and the `values` it read (an object).
    pub(super) fn problem(&mut self, id: &'static str, what: &str, values: Value) {
        self.problems += 1;
        self.check(id, false, what, values);
    }

    fn check(&mut self, id: &'static str, ok: bool, what: &str, values: Value) {
        let status = if ok { "ok" } else { "problem" };
        self.print(format!("{status:<9}{}", self.redact(what)));
        self.checks.push(serde_json::json!({
            "id": id,
            "status": status,
            "text": what,
            "values": values,
        }));
    }

    /// A line of the header, `label` and `text`, whose `fields` `--json`
    /// carries instead: text, or null where it is unknown.
    pub(super) fn header<const N: usize>(
        &mut self,
        label: &str,
        text: &str,
        fields: [(&str, Option<String>); N],
    ) {
        let text = self.redact(text);
        self.print(format!("{label:<9}{text}"));
        for (key, value) in fields {
            self.header
                .insert(key.to_string(), value.map_or(Value::Null, Value::String));
        }
    }

    fn print(&mut self, line: String) {
        if !self.json {
            println!("{line}");
        }
        self.lines.push(line);
    }

    /// `text` without what identifies the person or the machine, with the
    /// markers in English, as every line of the report is.
    fn redact(&self, text: &str) -> String {
        let markers = Markers {
            ip: "[IP removed]".into(),
            mac: "[MAC removed]".into(),
            host: "[computer]".into(),
            user: "[user]".into(),
            serial: "[serial number removed]".into(),
        };
        redact(text, &self.identity, &markers)
    }

    /// The object `--json` prints: the header's fields, how many problems,
    /// and the checks in the order they ran.
    pub(super) fn to_json(&self) -> Value {
        let mut object = self.header.clone();
        object.insert("problems".into(), self.problems.into());
        object.insert("checks".into(), Value::Array(self.checks.clone()));
        Value::Object(object)
    }

    /// Print the object with `--json`, and the exit status: 1 once a check
    /// found a problem.
    pub(super) fn finish(&self) -> ExitCode {
        if self.json {
            println!("{:#}", self.to_json());
        }
        self.exit_code()
    }

    pub(super) fn exit_code(&self) -> ExitCode {
        if self.problems == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn identity() -> Identity {
        Identity {
            host: "nave".into(),
            user: "ana".into(),
            home: "/srv/ana".into(),
            serials: Vec::new(),
            real_name: vec!["Souza".into()],
        }
    }

    /// The printed text leaves out the home folder, device addresses and
    /// the person's names; the text and values a program reads stay as
    /// read, for it to redact with markers in the person's language.
    #[test]
    fn text_redacted_values_kept() {
        let mut report = Report::new(true, identity());
        let device = "device Souza's AirPods [bluez_output.AA_BB_CC_DD_EE_FF.1] on nave";
        report.ok(
            "files.drop-in",
            "WirePlumber drop-in: /srv/ana/.config/x.conf",
            json!({"path": "/srv/ana/.config/x.conf"}),
        );
        report.problem(
            "device.graph",
            device,
            json!({"description": "Souza's AirPods"}),
        );
        assert_eq!(
            report.lines,
            [
                "ok       WirePlumber drop-in: ~/.config/x.conf",
                "problem  device [user]'s AirPods [bluez_output.[MAC removed].1] on [computer]",
            ]
        );
        let checks = &report.to_json()["checks"];
        assert_eq!(checks[0]["values"]["path"], "/srv/ana/.config/x.conf");
        assert_eq!(checks[1]["text"], device);
        assert_eq!(checks[1]["values"]["description"], "Souza's AirPods");
    }

    /// The shape a program reads: the header's fields, the count of
    /// problems, and per check its id, status, English text and values.
    #[test]
    fn json_report_shape() {
        let mut report = Report::new(true, identity());
        let fields = [("bigsound", Some("0.7.3".into())), ("pipewire", None)];
        report.header("version", "BigSound 0.7.3", fields);
        report.ok(
            "files.drop-in",
            "WirePlumber drop-in: /srv/ana/.config/x.conf",
            json!({"path": "/srv/ana/.config/x.conf", "shadowed": []}),
        );
        report.problem(
            "daemon.fault",
            "fault: big_loud failed",
            json!({"plugin": "big_loud"}),
        );
        assert_eq!(
            report.to_json(),
            json!({
                "bigsound": "0.7.3",
                "pipewire": null,
                "problems": 1,
                "checks": [
                    {"id": "files.drop-in", "status": "ok",
                     "text": "WirePlumber drop-in: /srv/ana/.config/x.conf",
                     "values": {"path": "/srv/ana/.config/x.conf", "shadowed": []}},
                    {"id": "daemon.fault", "status": "problem",
                     "text": "fault: big_loud failed", "values": {"plugin": "big_loud"}},
                ],
            })
        );
        assert_eq!(report.exit_code(), ExitCode::FAILURE);
        assert_eq!(
            report.lines,
            [
                "version  BigSound 0.7.3",
                "ok       WirePlumber drop-in: ~/.config/x.conf",
                "problem  fault: big_loud failed",
            ]
        );
    }
}
