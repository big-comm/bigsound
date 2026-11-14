//! Voice cleanup: the programs and browser tabs the person chooses play
//! through the noise filter of the BigLinux microphone app, the
//! `output-biglinux` sink, driven by `biglinux-microphone-cli` (contract
//! version [`CONTRACT`], `docs/bigsound-contract.md` in that project).
//!
//! BigSound routes the chosen streams itself: the daemon writes its choices
//! into the `bigsound` metadata and `voice-cleanup.lua` reads them when
//! WirePlumber links a stream. A move through the default metadata would be
//! remembered per application, and every tab of the browser would follow.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::command::{checked_output, tool};
use crate::pulse::Stream;
use crate::service_inner::{lock, ServiceInner};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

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
    let output = checked_output(tool(CLI).args(args), timeout)?;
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

/// The daemon's voice cleanup state.
#[derive(Default)]
pub struct Voice {
    /// Choices made per playing stream this session, by `object.serial`.
    pub choices: HashMap<u64, bool>,
    /// Programs whose streams are cleaned. Persisted.
    pub programs: BTreeSet<String>,
    /// The programs playing, from the last reconcile.
    pub streams: Vec<Stream>,
    /// The filter sink is in the graph.
    pub sink: bool,
    /// WirePlumber created BigSound's metadata: its configuration is loaded.
    /// `None` until a reconcile has read PipeWire's metadata.
    pub hooked: Option<bool>,
    /// What the microphone app reported last; `None` when it has none to
    /// offer (see [`status`]).
    pub filter: Option<Filter>,
    /// The command line [`Voice::filter`] came from (see [`cli_stamp`]);
    /// outer `None` until it has been asked.
    pub checked: Option<Option<(u64, u64, i64)>>,
    /// The last filter request that failed, and why. Not tried again until
    /// a choice changes.
    pub failure: Option<(bool, String)>,
    /// A choice changed: ask for the filter even when it is requested
    /// already, since its unit may have stopped restarting a crashed sink.
    pub ask_again: bool,
}

impl Voice {
    /// The filter runs while a program is remembered or a playing stream
    /// is chosen.
    pub fn wanted(&self) -> bool {
        !self.programs.is_empty()
            || self
                .streams
                .iter()
                .any(|stream| cleaned(stream, &self.choices, &self.programs))
    }

    /// The state GetState reports as `voice`. What keeps voice cleanup from
    /// working comes first, the most fundamental first: WirePlumber without
    /// BigSound's configuration (once known), then no microphone app, then
    /// a failed filter request.
    pub fn state(&self) -> &'static str {
        if self.hooked == Some(false) {
            "not-loaded"
        } else if self.checked.is_some() && self.filter.is_none() {
            "missing"
        } else if self.failure.is_some() {
            "unavailable"
        } else if self.sink {
            "running"
        } else if self.wanted() {
            "starting"
        } else {
            "off"
        }
    }
}

/// Turn the voice filter on while it is wanted, and off once it has not been
/// for a while, so a program closing one stream and opening the next does
/// not restart it. The microphone app is asked for its state again when its
/// command line changes (installed, removed or upgraded).
pub fn drive_voice_filter(inner: &ServiceInner, wakes: &Receiver<()>) {
    const HOLD: Duration = Duration::from_secs(5);
    let mut release_at: Option<Instant> = None;
    loop {
        let woken = match release_at {
            Some(at) => wakes.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => wakes.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        let stamp = cli_stamp();
        let (checked, wanted, filter, failure, missing) = {
            let mut voice = lock(&inner.voice);
            let missing = std::mem::take(&mut voice.ask_again) && !voice.sink;
            (
                voice.checked == Some(stamp),
                voice.wanted(),
                voice.filter.clone(),
                voice.failure.clone(),
                missing,
            )
        };
        let filter = if checked {
            filter
        } else {
            ask_status(inner, stamp)
        };
        let settled = filter
            .is_none_or(|filter| filter.requested == wanted && !(wanted && missing))
            || failure.is_some_and(|(asked, _)| asked == wanted);
        if settled {
            release_at = None;
            continue;
        }
        if !wanted && Instant::now() < *release_at.get_or_insert_with(|| Instant::now() + HOLD) {
            continue;
        }
        release_at = None;
        request_filter(inner, wanted);
    }
}

/// Ask the microphone app at `stamp` for the filter's state, and keep it.
fn ask_status(inner: &ServiceInner, stamp: Option<(u64, u64, i64)>) -> Option<Filter> {
    let filter = match status() {
        Ok(filter) => Some(filter),
        Err(e) => {
            if stamp.is_some() {
                eprintln!("bigsound-daemon: no voice cleanup: {e:#}");
            }
            None
        }
    };
    let mut voice = lock(&inner.voice);
    voice.checked = Some(stamp);
    voice.filter = filter.clone();
    voice.failure = None;
    drop(voice);
    inner.changed();
    filter
}

/// Ask for the filter, or release it, and keep what the app answered.
fn request_filter(inner: &ServiceInner, wanted: bool) {
    let result = request(wanted);
    let mut voice = lock(&inner.voice);
    match result {
        Ok(filter) => {
            voice.filter = Some(filter);
            voice.failure = None;
        }
        Err(e) => {
            eprintln!("bigsound-daemon: voice cleanup filter: {e:#}");
            voice.failure = Some((wanted, format!("{e:#}")));
        }
    }
    drop(voice);
    inner.changed();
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

    /// WirePlumber without BigSound's configuration is reported over a
    /// missing microphone app, and only once a reconcile has read it.
    #[test]
    fn voice_state_reports_fundamental_first() {
        let missing = |hooked| Voice {
            hooked,
            checked: Some(None),
            failure: Some((true, "failed".into())),
            ..Voice::default()
        };
        assert_eq!(missing(Some(false)).state(), "not-loaded");
        assert_eq!(missing(None).state(), "missing");
        assert_eq!(missing(Some(true)).state(), "missing");
        assert_eq!(Voice::default().state(), "off");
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
