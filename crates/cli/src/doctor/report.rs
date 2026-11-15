//! What `bigsound doctor` prints: one line per check, `ok` or `problem`,
//! as the checks run, or with `--json` one object at the end that gives
//! each check a stable id and its values, for a program to word. Both
//! show a path under HOME from `~`, as the report is made to be pasted.

// allow-noisy-log: the report of `bigsound doctor` is its output.

use serde_json::{Map, Value};
use std::process::ExitCode;

/// The checks reported so far.
#[derive(Default)]
pub(super) struct Report {
    /// Print one JSON object at the end instead of the lines.
    json: bool,
    /// HOME, which every path and text shows as `~`; `None` when it is not
    /// an absolute path other than `/`.
    home: Option<String>,
    /// The versions and the system, by key, for `--json`.
    header: Map<String, Value>,
    /// The checks as `--json` prints them.
    checks: Vec<Value>,
    /// Every line, header included, as the text output prints it.
    pub(super) lines: Vec<String>,
    problems: usize,
}

impl Report {
    /// A report printed as lines, or with `json` as one object, showing
    /// paths under `home` from `~`.
    pub(super) fn new(json: bool, home: Option<&std::ffi::OsStr>) -> Self {
        let home = home
            .and_then(|home| home.to_str())
            .map(|home| home.trim_end_matches('/'))
            .filter(|home| home.starts_with('/') && home.len() > 1)
            .map(String::from);
        Report {
            json,
            home,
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

    fn check(&mut self, id: &'static str, ok: bool, what: &str, mut values: Value) {
        let text = self.redact(what);
        self.redact_value(&mut values);
        let status = if ok { "ok" } else { "problem" };
        self.print(format!("{status:<9}{text}"));
        self.checks.push(serde_json::json!({
            "id": id,
            "status": status,
            "text": text,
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
            let value = value.map_or(Value::Null, |value| Value::String(self.redact(&value)));
            self.header.insert(key.to_string(), value);
        }
    }

    fn print(&mut self, line: String) {
        if !self.json {
            println!("{line}");
        }
        self.lines.push(line);
    }

    /// `text` with HOME at the start of a path shown as `~`: where it starts
    /// the text or follows a separator, and is followed by `/`, the end or
    /// a separator, so `/home/ana` never shortens `/home/anabela` or
    /// `/srv/home/ana`.
    fn redact(&self, text: &str) -> String {
        let separator = |c: char| matches!(c, ':' | ',' | ';' | ' ' | '(' | ')' | '"' | '\'' | '=');
        let Some(home) = &self.home else {
            return text.to_string();
        };
        let mut redacted = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(home.as_str()) {
            let before = &rest[..at];
            let after = &rest[at + home.len()..];
            let starts = before.chars().next_back().map_or(
                redacted.is_empty() || redacted.ends_with(separator),
                separator,
            );
            let ends = after
                .chars()
                .next()
                .is_none_or(|next| next == '/' || separator(next));
            redacted.push_str(before);
            redacted.push_str(if starts && ends { "~" } else { home });
            rest = after;
        }
        redacted.push_str(rest);
        redacted
    }

    fn redact_value(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.redact(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.redact_value(item)),
            Value::Object(fields) => fields
                .values_mut()
                .for_each(|field| self.redact_value(field)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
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

    /// HOME shows as `~` in the text and in every value, only where a
    /// folder name ends; a HOME of `/` or a relative one shows nothing.
    #[test]
    fn home_becomes_tilde() {
        let report = Report::new(true, Some("/home/ana/".as_ref()));
        for (text, expected) in [
            (
                "/home/ana/.config/wireplumber/x.conf",
                "~/.config/wireplumber/x.conf",
            ),
            ("/home/ana", "~"),
            (
                "path (/home/ana/.local/lib/ladspa:/usr/lib/ladspa) leaves out /home/ana/a.so",
                "path (~/.local/lib/ladspa:/usr/lib/ladspa) leaves out ~/a.so",
            ),
            ("/home/anabela/x", "/home/anabela/x"),
            ("/srv/home/ana/x", "/srv/home/ana/x"),
            ("LADSPA_PATH=/home/ana/lib", "LADSPA_PATH=~/lib"),
            ("nothing here", "nothing here"),
        ] {
            assert_eq!(report.redact(text), expected, "{text}");
        }
        for home in ["/", "relative/ana", ""] {
            let report = Report::new(false, Some(home.as_ref()));
            assert_eq!(report.redact("/home/ana/x"), "/home/ana/x", "{home:?}");
        }
        assert_eq!(Report::new(false, None).redact("/home/ana"), "/home/ana");
    }

    /// The shape a program reads: the header's fields, the count of
    /// problems, and per check its id, status, English text and values,
    /// with HOME as `~` in all of them.
    #[test]
    fn json_report_shape() {
        let mut report = Report::new(true, Some("/home/ana".as_ref()));
        let fields = [("bigsound", Some("0.7.3".into())), ("pipewire", None)];
        report.header("version", "BigSound 0.7.3", fields);
        report.ok(
            "files.drop-in",
            "WirePlumber drop-in: /home/ana/.config/x.conf",
            json!({"path": "/home/ana/.config/x.conf", "shadowed": []}),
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
                     "text": "WirePlumber drop-in: ~/.config/x.conf",
                     "values": {"path": "~/.config/x.conf", "shadowed": []}},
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
