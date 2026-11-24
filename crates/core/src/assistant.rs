//! The text a person copies into an AI assistant to ask for help with the
//! sound.
//!
//! The window gives the words, already translated: a request, what the
//! person notices, then sections (system, the diagnostic's points, devices,
//! units, plugin faults) and the journal's last warnings. [`compose`] cleans
//! and redacts each line and keeps the whole within [`TEXT_LIMIT`];
//! [`gather`] reads what only this machine knows, and blocks.
//!
//! Journal lines and device names are untrusted: another program or a
//! Bluetooth device wrote them. They lose their control characters, are cut
//! to a length, and reach `journalctl` and `systemctl` never: both run with
//! a fixed argv.

use crate::redact::{Identity, Markers, redact};
use crate::state::printable;
use crate::tool::{self, ToolError};
use std::time::Duration;

/// The longest text [`compose`] gives, in characters: every assistant's
/// message box takes it whole, and it is short enough to read before
/// copying.
pub const TEXT_LIMIT: usize = 6000;
/// The longest line, in characters; a longer one ends in "…".
const LINE_LIMIT: usize = 240;
/// The most lines a section keeps.
const SECTION_LINES: usize = 16;
/// The most journal lines read, the newest.
const JOURNAL_LINES: usize = 20;
/// How long `journalctl` and `systemctl` may take.
const TIMEOUT: Duration = Duration::from_secs(5);
/// What ends a text that lost more than journal lines to [`TEXT_LIMIT`].
const CUT: &str = "[…]";

/// The sound server's units and BigSound's own, as the package installs
/// them.
pub const UNITS: [&str; 8] = [
    "pipewire.service",
    "pipewire-pulse.service",
    "wireplumber.service",
    "bigsound-sync.service",
    "bigsound-faults.path",
    "bigsound-faults.service",
    "biglinux-microphone.service",
    "biglinux-microphone-agc.service",
];

/// One line of untrusted text: line breaks and tabs become spaces, control
/// characters and the ones that reorder or hide text go, and what passes
/// [`LINE_LIMIT`] is cut.
fn clean(line: &str) -> String {
    let hidden = |c: &char| {
        matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}')
            || matches!(c, '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    };
    let spaced = line.replace(['\n', '\r', '\t'], " ");
    let shown: String = spaced.chars().filter(|c| !hidden(c)).collect();
    let line = printable(shown.trim());
    if line.chars().count() <= LINE_LIMIT {
        return line;
    }
    let mut cut: String = line.chars().take(LINE_LIMIT - 1).collect();
    cut.push('…');
    cut
}

/// A titled list of the text. One without lines is its title alone, which
/// then says there is nothing to list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    /// The title, on a line of its own.
    pub title: String,
    /// What it lists, a line each.
    pub lines: Vec<String>,
}

/// What the text is made of, in the person's language and not yet cleaned
/// or redacted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    /// The request, then what the person notices: a paragraph each.
    pub opening: Vec<String>,
    /// The sections, in order.
    pub sections: Vec<Section>,
    /// The journal's lines, the oldest first.
    pub journal: Vec<String>,
}

/// The text of `draft`, each line cleaned and redacted for `identity`, at
/// most [`TEXT_LIMIT`] characters long. The journal comes last, under
/// `journal_title` of the count of lines kept; to fit, it loses its oldest
/// lines first, then the text is cut and ends in `[…]`.
#[must_use]
pub fn compose(
    draft: &Draft,
    journal_title: &dyn Fn(usize) -> String,
    identity: &Identity,
    markers: &Markers,
) -> String {
    let safe = |line: &String| redact(&clean(line), identity, markers);
    let mut blocks: Vec<String> = draft.opening.iter().map(safe).collect();
    for section in &draft.sections {
        let mut block = safe(&section.title);
        for line in section.lines.iter().take(SECTION_LINES) {
            block.push_str("\n- ");
            block.push_str(&safe(line));
        }
        blocks.push(block);
    }
    let body = blocks.join("\n\n");
    let journal: Vec<String> = draft.journal.iter().map(safe).collect();
    for kept in (1..=journal.len()).rev() {
        let lines = journal.get(journal.len() - kept..).unwrap_or_default();
        let text = format!("{body}\n\n{}\n{}", journal_title(kept), lines.join("\n"));
        if text.chars().count() <= TEXT_LIMIT {
            return text;
        }
    }
    if body.chars().count() <= TEXT_LIMIT {
        return body;
    }
    let room = TEXT_LIMIT - CUT.chars().count() - 1;
    let mut text: String = body.chars().take(room).collect();
    text.push('\n');
    text.push_str(CUT);
    text
}

/// The lines of `systemctl show` for [`UNITS`]: each unit with its state,
/// in systemd's own words.
fn unit_lines(output: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for block in output.split("\n\n") {
        let value = |key: &str| {
            block
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        };
        let (Some(id), Some(active), Some(sub)) =
            (value("Id"), value("ActiveState"), value("SubState"))
        else {
            continue;
        };
        let mut line = match value("LoadState").filter(|load| *load != "loaded") {
            Some(load) => format!("{id}: {load}"),
            None => format!("{id}: {active} ({sub})"),
        };
        if let Some(result) = value("Result").filter(|result| *result != "success") {
            line.push_str(&format!(", Result={result}"));
        }
        if let Some(restarts) = value("NRestarts").filter(|restarts| *restarts != "0") {
            line.push_str(&format!(", NRestarts={restarts}"));
        }
        lines.push(line);
    }
    lines
}

/// The lines of `journalctl --output=json`: who said it, then the message.
/// The same line in a row is said once, and the newest [`JOURNAL_LINES`]
/// stay. An entry that is not an object with a text message is no line.
fn journal_lines(output: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    for entry in output.split(|byte| *byte == b'\n') {
        let Ok(entry) = serde_json::from_slice::<serde_json::Value>(entry) else {
            continue;
        };
        let text = |key: &str| entry.get(key).and_then(serde_json::Value::as_str);
        let Some(message) = text("MESSAGE") else {
            continue;
        };
        let who = text("SYSLOG_IDENTIFIER")
            .or_else(|| text("_COMM"))
            .unwrap_or("?");
        lines.push(match text("_PID") {
            Some(pid) => format!("{who}[{pid}]: {message}"),
            None => format!("{who}: {message}"),
        });
    }
    lines.dedup();
    lines.split_off(lines.len().saturating_sub(JOURNAL_LINES))
}

/// What only this machine knows, for the text.
#[derive(Debug)]
pub struct Gathered {
    /// What to redact.
    pub identity: Identity,
    /// The state of each of [`UNITS`], or why it could not be read.
    pub units: Result<Vec<String>, ToolError>,
    /// The last warnings and errors of PipeWire and WirePlumber in this
    /// boot's user journal, the oldest first, or why they could not be read.
    pub journal: Result<Vec<String>, ToolError>,
    /// The labels of the plugins marked as failed.
    pub faults: Vec<String>,
}

/// Read the identity, the units, the journal and the plugin faults. It
/// runs `systemctl` and `journalctl`, each for at most five seconds: off
/// any main loop.
#[must_use]
pub fn gather() -> Gathered {
    let mut show = vec![
        "--user",
        "show",
        "--property=Id,LoadState,ActiveState,SubState,Result,NRestarts",
        "--",
    ];
    show.extend(UNITS);
    let units = tool::output("systemctl", &show, TIMEOUT)
        .map(|output| unit_lines(&String::from_utf8_lossy(&output)));
    let journal = tool::output(
        "journalctl",
        &[
            "--user",
            "--boot",
            "--priority=warning",
            "--no-pager",
            "--output=json",
            "--lines=60",
            "--user-unit=pipewire.service",
            "--user-unit=pipewire-pulse.service",
            "--user-unit=wireplumber.service",
        ],
        TIMEOUT,
    )
    .map(|output| journal_lines(&output));
    Gathered {
        identity: Identity::of_this_session(),
        units,
        journal,
        faults: crate::faults::dir()
            .map(|dir| crate::faults::read(&dir))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::tests::{identity, markers};

    fn composed(draft: &Draft) -> String {
        let title = |kept: usize| format!("Journal ({kept})");
        compose(draft, &title, &identity(), &markers())
    }

    /// `count` paragraphs of the longest line, then one of `last` characters.
    fn paragraphs(count: usize, last: usize) -> Vec<String> {
        let mut opening = vec!["x".repeat(LINE_LIMIT); count];
        opening.push("y".repeat(last));
        opening
    }

    #[test]
    fn text_laid_out_and_redacted() {
        let draft = Draft {
            opening: vec!["Help me.".into(), "I notice: no sound".into()],
            sections: vec![
                Section {
                    title: "Devices".into(),
                    lines: vec![
                        "Speakers at bluez_output.AA_BB_CC_DD_EE_FF.1".into(),
                        "config in /home/ana/.config".into(),
                    ],
                },
                Section {
                    title: "Faults: none".into(),
                    lines: Vec::new(),
                },
            ],
            journal: vec![
                "pipewire[1]: nave lost 192.168.0.9".into(),
                "pipewire[1]: bye".into(),
            ],
        };
        assert_eq!(
            composed(&draft),
            "Help me.\n\nI notice: no sound\n\nDevices\n\
             - Speakers at bluez_output.[MAC].1\n- config in ~/.config\n\n\
             Faults: none\n\nJournal (2)\n\
             pipewire[1]: [host] lost [IP]\npipewire[1]: bye"
        );
    }

    /// A journal line or a device name cannot carry a terminal escape, a
    /// second line, text that reorders what is read, or its full length.
    #[test]
    fn untrusted_lines_cleaned() {
        let hostile = [
            ("a\u{1b}]52;c;Zm9v\u{7}b", "a]52;c;Zm9vb"),
            ("first\nsecond\ttab\r", "first second tab"),
            ("safe\u{202e}gpj.exe\u{2066}\u{200b}", "safegpj.exe"),
        ];
        for (line, cleaned) in hostile {
            assert_eq!(clean(line), cleaned, "{line:?}");
        }
        let long = clean(&"é".repeat(LINE_LIMIT + 50));
        assert_eq!(long.chars().count(), LINE_LIMIT);
        assert!(long.ends_with('…'));
        let listed = composed(&Draft {
            sections: vec![Section {
                title: "Devices".into(),
                lines: vec!["one".into(); SECTION_LINES + 5],
            }],
            ..Draft::default()
        });
        assert_eq!(listed.lines().count(), 1 + SECTION_LINES);
    }

    /// The journal gives up its oldest lines first, and only as many as the
    /// limit asks.
    #[test]
    fn journal_cut_before_the_rest() {
        let journal: Vec<String> = (0..JOURNAL_LINES * 2)
            .map(|index| format!("{index:02} {}", "j".repeat(LINE_LIMIT - 3)))
            .collect();
        let text = composed(&Draft {
            opening: paragraphs(4, 10),
            sections: Vec::new(),
            journal: journal.clone(),
        });
        let count = text.chars().count();
        assert!(count <= TEXT_LIMIT, "{count}");
        // One more journal line is the longest a line gets, and its newline.
        assert!(count + LINE_LIMIT + 1 > TEXT_LIMIT, "{count}");
        assert!(text.ends_with(journal.last().unwrap().as_str()));
        let kept = text.lines().filter(|line| line.ends_with('j')).count();
        assert!(text.contains(&format!("Journal ({kept})")), "{kept}");
        assert!(text.contains(&"y".repeat(10)), "the opening was cut");
        assert!(!text.contains("\n00 "), "the oldest line stayed");
    }

    /// At the limit the text is whole; one character more and it is cut to
    /// the limit and says so.
    #[test]
    fn text_held_to_limit() {
        // 24 paragraphs of 240 characters and their separators are 5808.
        let whole = composed(&Draft {
            opening: paragraphs(24, TEXT_LIMIT - 5808),
            ..Draft::default()
        });
        assert_eq!(whole.chars().count(), TEXT_LIMIT);
        assert!(!whole.ends_with(CUT));
        let cut = composed(&Draft {
            opening: paragraphs(24, TEXT_LIMIT - 5808 + 1),
            sections: Vec::new(),
            journal: vec!["pipewire[1]: dropped".into()],
        });
        assert_eq!(cut.chars().count(), TEXT_LIMIT);
        assert!(cut.ends_with(CUT) && !cut.contains("dropped"));
    }

    /// Oracle: what `systemctl --user show` prints for these properties.
    #[test]
    fn unit_states_read() {
        let shown = "Id=pipewire.service\nLoadState=loaded\nActiveState=active\n\
            SubState=running\nResult=success\nNRestarts=0\n\n\
            Id=wireplumber.service\nLoadState=loaded\nActiveState=failed\n\
            SubState=failed\nResult=exit-code\nNRestarts=5\n\n\
            Id=bigsound-faults.path\nLoadState=loaded\nActiveState=active\n\
            SubState=waiting\nResult=success\n\n\
            Id=nope.service\nLoadState=not-found\nActiveState=inactive\n\
            SubState=dead\nResult=success\nNRestarts=0\n";
        assert_eq!(
            unit_lines(shown),
            [
                "pipewire.service: active (running)",
                "wireplumber.service: failed (failed), Result=exit-code, NRestarts=5",
                "bigsound-faults.path: active (waiting)",
                "nope.service: not-found",
            ]
        );
        assert!(unit_lines("Failed to connect to bus").is_empty());
    }

    /// Oracle: the fields of systemd.journal-fields(7) in `--output=json`,
    /// where a message that is not text comes as an array of bytes.
    #[test]
    fn journal_entries_read() {
        let mut output = String::from(concat!(
            r#"{"SYSLOG_IDENTIFIER":"pipewire","_PID":"1432","MESSAGE":"first"}"#,
            "\n",
            r#"{"SYSLOG_IDENTIFIER":"pipewire","_PID":"1432","MESSAGE":"first"}"#,
            "\n",
            r#"{"_COMM":"wireplumber","MESSAGE":"second"}"#,
            "\n",
            r#"{"SYSLOG_IDENTIFIER":"pipewire","MESSAGE":[1,2,3]}"#,
            "\nnot json\n[1]\n\n",
        ));
        assert_eq!(
            journal_lines(output.as_bytes()),
            ["pipewire[1432]: first", "wireplumber: second"]
        );
        for index in 0..JOURNAL_LINES + 3 {
            output.push_str(&format!("{{\"MESSAGE\":\"line {index}\"}}\n"));
        }
        let lines = journal_lines(output.as_bytes());
        assert_eq!(lines.len(), JOURNAL_LINES);
        assert_eq!(lines.first().map(String::as_str), Some("?: line 3"));
    }

    /// BigSound's units in the list are the unit files the package installs.
    #[test]
    fn units_are_the_packaged_ones() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut packaged = Vec::new();
        for dir in ["cli/data", "biglinux-microphone/data/systemd"] {
            for file in std::fs::read_dir(crates.join(dir)).unwrap() {
                let name = file.unwrap().file_name().into_string().unwrap();
                if name.ends_with(".service") || name.ends_with(".path") {
                    packaged.push(name);
                }
            }
        }
        packaged.sort();
        let mut listed: Vec<&str> = UNITS
            .iter()
            .copied()
            .filter(|unit| !unit.starts_with("pipewire") && !unit.starts_with("wireplumber"))
            .collect();
        listed.sort_unstable();
        assert_eq!(listed, packaged);
    }
}
