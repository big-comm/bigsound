//! Voice cleanup: the programs and browser tabs the person chooses play
//! through the noise filter of the BigLinux microphone app, the
//! `output-biglinux` sink, driven by `biglinux-microphone-cli` (contract
//! version [`CONTRACT`], `docs/bigsound-contract.md` in that project).
//!
//! BigSound routes the chosen streams itself: the daemon writes its choices
//! into the `bigsound` metadata and `voice-cleanup.lua` reads them when
//! WirePlumber links a stream. A move through the default metadata would be
//! remembered per application, and every tab of the browser would follow.
use crate::command::{tool, BoundedCommand};
use crate::pulse::Stream;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Duration;

pub const CLI: &str = "biglinux-microphone-cli";
pub const FILTER_SINK: &str = "output-biglinux";
const CONTRACT: u64 = 1;

/// `output-filter on` waits for the sink and the chain behind it to start.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Most programs remembered; each one is a metadata entry and a line in
/// GetState.
pub const PROGRAMS_LIMIT: usize = 64;

/// The output filter's state, as `output-filter status` prints it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Filter {
    contract: u64,
    /// Somebody asked for the sink; it comes back at login.
    pub requested: bool,
    pub model: String,
    pub intensity: u32,
    pub channels: String,
}

/// The microphone app's command line, when one is installed.
fn cli_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(CLI))
        .find(|path| path.is_file())
}

/// Changes when the command line is installed, removed or upgraded, so its
/// contract is read again only then.
pub fn cli_stamp() -> Option<(u64, u64, i64)> {
    let metadata = std::fs::metadata(cli_path()?).ok()?;
    Some((metadata.dev(), metadata.ino(), metadata.mtime()))
}

fn cli(args: &[&str], timeout: Duration) -> Result<String> {
    let output = tool(CLI)
        .args(args)
        .bounded_output_within(timeout)
        .with_context(|| format!("running {CLI} {}", args.join(" ")))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "{CLI} {}: {}",
            args.join(" "),
            stderr.trim().trim_start_matches("error: ")
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_filter(text: &str) -> Result<Filter> {
    let filter: Filter = serde_json::from_str(text.trim()).context("reading the filter status")?;
    if filter.contract != CONTRACT {
        bail!("{CLI} speaks contract {}", filter.contract);
    }
    Ok(filter)
}

/// The filter's state; an error when the command line is missing, is older
/// than the contract or speaks another version of it.
pub fn status() -> Result<Filter> {
    parse_filter(&cli(&["output-filter", "status"], SWITCH_TIMEOUT)?)
}

/// Ask for the filter or release it.
pub fn request(on: bool) -> Result<Filter> {
    let verb = if on { "on" } else { "off" };
    parse_filter(&cli(&["output-filter", verb], SWITCH_TIMEOUT)?)
}

/// The `set` arguments for a filter setting, or `None` for one BigSound does
/// not offer. The contract also takes the `dfn3-ll` model.
pub fn setting(name: &str, value: &str) -> Option<[String; 2]> {
    let valid = match name {
        "model" => matches!(value, "dfn3" | "dpdfnet"),
        "intensity" => value.parse::<u8>().is_ok_and(|percent| percent <= 100),
        "channels" => matches!(value, "stereo" | "mono"),
        _ => false,
    };
    valid.then(|| [format!("output-{name}"), value.to_string()])
}

/// Change one filter setting; a new model or channel mode restarts the
/// chain behind the sink, which keeps its streams.
pub fn set([key, value]: &[String; 2]) -> Result<()> {
    cli(&["set", key, value], SWITCH_TIMEOUT).map(drop)
}

/// A program name that fits in the state file, a metadata key and a line
/// of text.
pub fn valid_program(program: &str) -> bool {
    !program.trim().is_empty() && program.len() <= 256 && !program.chars().any(char::is_control)
}

/// Whether `stream` plays through the filter: the choice made for it this
/// session, else whether its program is remembered.
pub fn cleaned(stream: &Stream, choices: &HashMap<u64, bool>, programs: &BTreeSet<String>) -> bool {
    stream
        .serial()
        .and_then(|serial| choices.get(&serial).copied())
        .unwrap_or_else(|| programs.contains(stream.program()))
}

/// The metadata entries that carry the choices to `voice-cleanup.lua`.
pub fn entries(
    streams: &[Stream],
    choices: &HashMap<u64, bool>,
    programs: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut entries: BTreeMap<String, String> = programs
        .iter()
        .map(|program| (format!("voice.program.{program}"), "1".to_string()))
        .collect();
    for serial in streams.iter().filter_map(Stream::serial) {
        if let Some(&on) = choices.get(&serial) {
            entries.insert(
                format!("voice.stream.{serial}"),
                if on { "1" } else { "0" }.to_string(),
            );
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn streams() -> Vec<Stream> {
        serde_json::from_str(
            r#"[
              {"properties":{"application.process.binary":"firefox","object.serial":"10"}},
              {"properties":{"application.process.binary":"firefox","object.serial":"11"}},
              {"properties":{"application.name":"Totem","object.serial":"12"}}
            ]"#,
        )
        .unwrap()
    }

    #[test]
    fn stream_choice_overrides_program() {
        let streams = streams();
        let programs = BTreeSet::from(["firefox".to_string()]);
        let choices = HashMap::from([(11, false), (12, true), (99, true)]);
        let cleaned: Vec<bool> = streams
            .iter()
            .map(|stream| cleaned(stream, &choices, &programs))
            .collect();
        assert_eq!(cleaned, [true, false, true]);
        let entries = entries(&streams, &choices, &programs);
        let entries: Vec<(&str, &str)> = entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            entries,
            [
                ("voice.program.firefox", "1"),
                ("voice.stream.11", "0"),
                ("voice.stream.12", "1"),
            ]
        );
    }

    #[test]
    fn settings_follow_the_contract() {
        assert_eq!(
            setting("model", "dpdfnet"),
            Some(["output-model".into(), "dpdfnet".into()])
        );
        assert!(setting("intensity", "100").is_some());
        for (name, value) in [
            ("model", "rnnoise"),
            ("model", "dfn3-ll"),
            ("intensity", "101"),
            ("intensity", "-1"),
            ("intensity", "50.5"),
            ("channels", "5.1"),
            ("mic", "on"),
        ] {
            assert_eq!(setting(name, value), None, "{name} {value}");
        }
    }

    #[test]
    fn status_needs_contract_one() {
        let status = r#"{"contract":1,"version":"5.0.0","requested":true,"running":true,
            "sink":"output-biglinux","model":"dfn3","intensity":70,"channels":"stereo"}"#;
        let filter = parse_filter(status).unwrap();
        assert!(filter.requested);
        assert_eq!((filter.model.as_str(), filter.intensity), ("dfn3", 70));
        assert!(parse_filter(&status.replace("\"contract\":1", "\"contract\":2")).is_err());
        assert!(parse_filter(r#"{"requested":true}"#).is_err());
        assert!(parse_filter("").is_err());
    }
}
