//! The Voz filter sink while the BigLinux microphone app owns it: its
//! command line, `biglinux-microphone-cli`, loads
//! [`FILTER_SINK`](crate::voice::FILTER_SINK) on `output-filter on` and
//! saves the request, so the sink comes back at login, and unloads it on
//! `off`. This module speaks contract version 1
//! (`docs/bigsound-contract.md` in biglinux-noise-reduction-pipewire) and
//! goes once the sink is BigSound's own.
//!
//! No process of BigSound's stays to drive the filter: the command and the
//! window bring it in line with what Voz wants (see [`settle`]) in the
//! change that alters it, and the window when Programas shows. Everything
//! here blocks, `output-filter on` for seconds: run it off any main loop.

use crate::metadata::METADATA;
use crate::sound::Sound;
use crate::state_files::Files;
use crate::tool::{self, ToolError};
use crate::{change, voice, Error};
use bigsound_audio::{Graph, NodeKind};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

/// The microphone app's command line.
pub const CLI: &str = "biglinux-microphone-cli";

/// The version of the contract this module speaks.
const CONTRACT: u64 = 1;

/// `output-filter on` waits for the sink and the chain behind it to start.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(20);

/// `output-filter status` reads the graph.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

/// The filter as `output-filter status` prints it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Status {
    contract: u64,
    /// Somebody asked for the sink; it comes back at login.
    pub requested: bool,
    /// The sink and its chain are in the graph; `None` when the command
    /// line could not read the graph.
    pub running: Option<bool>,
    /// `dfn3`, `dfn3-ll` or `dpdfnet`.
    pub model: String,
    /// 0 to 100.
    pub intensity: u32,
    /// `stereo` or `mono`.
    pub channels: String,
}

/// Why the filter cannot run.
#[derive(Clone, Debug, PartialEq)]
pub enum Unusable {
    /// No command line on PATH, or one without contract 1: a
    /// release from before it, or one that speaks another version. What
    /// was found.
    Missing(String),
    /// It speaks the contract and failed, or did not answer: what it said.
    Failed(String),
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unusable::Missing(why) | Unusable::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Unusable {}

/// The filter after a Voz change: its status, or why it cannot run.
pub type Filter = Result<Status, Unusable>;

/// What Voz can do now, as the command and the window say it.
#[derive(Clone, Debug, PartialEq)]
pub enum Readiness {
    /// WirePlumber does not run BigSound's configuration, so nothing links
    /// a stream to the filter.
    NotLoaded,
    /// See [`Unusable::Missing`].
    Missing(String),
    /// See [`Unusable::Failed`].
    Failed(String),
    /// The sink is in the graph.
    Running,
    /// The filter is requested and its sink is not in the graph yet, or
    /// its unit is bringing it back.
    Starting,
    /// Nobody asked for the filter.
    Off,
}

/// What Voz can do with `filter`, as read last, and `graph`, the first
/// that holds in the order of [`Readiness`].
pub fn readiness(filter: &Filter, graph: &Graph) -> Readiness {
    if graph.metadata(METADATA).is_none() {
        return Readiness::NotLoaded;
    }
    match filter {
        Err(Unusable::Missing(why)) => Readiness::Missing(why.clone()),
        Err(Unusable::Failed(why)) => Readiness::Failed(why.clone()),
        Ok(_)
            if graph
                .nodes()
                .any(|node| node.kind == NodeKind::Sink && node.name == voice::FILTER_SINK) =>
        {
            Readiness::Running
        }
        Ok(status) if status.requested => Readiness::Starting,
        Ok(_) => Readiness::Off,
    }
}

/// The command line's absolute path. Rule: the first `biglinux-microphone-cli`
/// on PATH, searched until one is found and then kept for the life of the
/// process, so every call runs the same program. On BigLinux that is
/// `/usr/bin`'s, which the contract names; a test puts a stand-in first on
/// PATH. Searched again while none is found, so installing the app while
/// the window is open takes effect on its next try.
fn path() -> Option<PathBuf> {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    if let Some(found) = FOUND.get() {
        return Some(found.clone());
    }
    let found = std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(CLI))
        .find(|path| path.is_file())?;
    Some(FOUND.get_or_init(|| found).clone())
}

/// What the command line prints, run with `args` within `timeout`.
fn run(args: &[&str], timeout: Duration) -> Result<String, ToolError> {
    let Some(cli) = path() else {
        return Err(ToolError::Start(std::io::ErrorKind::NotFound.into()));
    };
    let stdout = tool::output(cli, args, timeout)?;
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// The status `text` prints, when it speaks contract [`CONTRACT`].
fn parse_status(text: &str) -> Result<Status, Unusable> {
    let status: Status = serde_json::from_str(text.trim())
        .map_err(|e| Unusable::Missing(format!("{CLI} printed no status of the contract: {e}")))?;
    if status.contract != CONTRACT {
        return Err(Unusable::Missing(format!(
            "{CLI} speaks contract {}, not {CONTRACT}",
            status.contract
        )));
    }
    Ok(status)
}

/// The filter's status now.
///
/// # Errors
///
/// [`Unusable::Missing`] without the command line, or with one from
/// before the contract (it answers `error: unknown command`) or of another
/// version; [`Unusable::Failed`] when it does not answer.
pub fn status() -> Filter {
    match run(&["output-filter", "status"], STATUS_TIMEOUT) {
        Ok(text) => parse_status(&text),
        Err(ToolError::Start(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(Unusable::Missing(format!("{CLI} is not installed")))
        }
        Err(ToolError::Exit(said)) => Err(Unusable::Missing(format!("{CLI}: {said}"))),
        Err(e) => Err(Unusable::Failed(format!("{CLI}: {e}"))),
    }
}

/// Ask for the filter, `on`, or release it.
fn switch(on: bool) -> Filter {
    let verb = if on { "on" } else { "off" };
    match run(&["output-filter", verb], SWITCH_TIMEOUT) {
        Ok(text) => parse_status(&text),
        Err(e) => Err(Unusable::Failed(format!("{CLI} output-filter {verb}: {e}"))),
    }
}

/// Bring the filter in line with `wanted` (see [`voice::wanted`]): ask
/// for it while it is wanted and is not both requested and running, which
/// also brings back a sink whose unit stopped restarting it, and release it
/// while it is not wanted and is requested. The status after.
///
/// # Errors
///
/// Those of [`status`]; [`Unusable::Failed`] when the request fails.
pub fn settle(wanted: bool) -> Filter {
    let status = status()?;
    let runs = status.requested && status.running == Some(true);
    if (wanted && !runs) || (!wanted && status.requested) {
        switch(wanted)
    } else {
        Ok(status)
    }
}

/// The `set` arguments for filter setting `name` at `value`: `model`
/// (`dfn3`, `dpdfnet`), `intensity` (0 to 100) or `channels` (`stereo`,
/// `mono`). The contract also takes the `dfn3-ll` model, which BigSound
/// does not offer.
///
/// # Errors
///
/// [`Error::Refused`] for any other setting or value.
pub fn setting(name: &str, value: &str) -> Result<[String; 2], Error> {
    let valid = match name {
        "model" => matches!(value, "dfn3" | "dpdfnet"),
        "intensity" => value.parse::<u8>().is_ok_and(|percent| percent <= 100),
        "channels" => matches!(value, "stereo" | "mono"),
        _ => false,
    };
    if !valid {
        return Err(Error::Refused(format!(
            "no filter setting {name} = {value}: model is dfn3 or dpdfnet, intensity 0 to 100, \
             channels stereo or mono"
        )));
    }
    Ok([format!("output-{name}"), value.to_owned()])
}

/// Change one filter setting (see [`setting`]); a new model or channel
/// mode restarts the chain behind the sink, which keeps its streams. The
/// status after.
///
/// # Errors
///
/// Those of [`status`], asked first; [`Unusable::Failed`] when `set`
/// fails.
pub fn set([key, value]: &[String; 2]) -> Filter {
    status()?;
    run(&["set", key, value], SWITCH_TIMEOUT)
        .map_err(|e| Unusable::Failed(format!("{CLI} set {key} {value}: {e}")))?;
    status()
}

/// Remember `program` for Voz, or forget it, in the files and the mirror
/// under their lock (see [`change::remember_voice_program`]), then bring
/// the filter in line: on while a program is remembered or a stream is
/// chosen in `sound`'s runtime metadata. The choice stays when the filter
/// cannot run.
///
/// # Errors
///
/// Those of [`Sound::change`]: nothing changed, and the filter was not
/// asked.
pub fn remember(sound: &mut Sound, program: &str, remembered: bool) -> Result<Filter, Error> {
    let any_remembered = sound.change(|files, _, _| {
        change::remember_voice_program(files, program, remembered)?;
        Ok(!files.voice_programs.is_empty())
    })?;
    Ok(settle(voice::wanted(
        any_remembered,
        sound.runtime_entries(),
    )))
}

/// Write the window's stream choices into the runtime metadata, each
/// `(object.serial, Some(chosen))`, or `(object.serial, None)` to remove
/// the stream's entry (see [`Sound::set_runtime`]), then bring the filter
/// in line with them and the programs remembered. With no choices, only
/// that.
///
/// # Errors
///
/// Those of [`Sound::set_runtime`] and [`Files::read`]: the filter was not
/// asked.
pub fn choose(sound: &mut Sound, choices: &[(u64, Option<bool>)]) -> Result<Filter, Error> {
    let writes: Vec<(String, Option<String>)> = choices
        .iter()
        .map(|(serial, chosen)| {
            let value = chosen.map(|chosen| {
                let value = if chosen {
                    voice::CHOSEN
                } else {
                    voice::REFUSED
                };
                value.to_owned()
            });
            (voice::stream_key(*serial), value)
        })
        .collect();
    // Without the runtime metadata, the entries to remove are gone.
    let moot = sound.runtime_entries().is_none() && choices.iter().all(|(_, c)| c.is_none());
    if !writes.is_empty() && !moot {
        sound.set_runtime(&writes)?;
    }
    let any_remembered = !Files::read()?.voice_programs.is_empty();
    Ok(settle(voice::wanted(
        any_remembered,
        sound.runtime_entries(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_follow_the_contract() {
        assert_eq!(
            setting("model", "dpdfnet").unwrap(),
            ["output-model".to_string(), "dpdfnet".to_string()]
        );
        assert!(setting("intensity", "100").is_ok());
        assert!(setting("channels", "mono").is_ok());
        for (name, value) in [
            ("model", "rnnoise"),
            ("model", "dfn3-ll"),
            ("intensity", "101"),
            ("intensity", "-1"),
            ("intensity", "50.5"),
            ("channels", "5.1"),
            ("mic", "on"),
        ] {
            assert!(
                matches!(setting(name, value), Err(Error::Refused(_))),
                "{name} {value}"
            );
        }
    }

    /// The status line of the contract's example.
    #[test]
    fn status_needs_contract_one() {
        let status = r#"{"contract":1,"version":"5.0.0","requested":true,"running":true,
            "sink":"output-biglinux","model":"dfn3","intensity":70,"channels":"stereo"}"#;
        let filter = parse_status(status).unwrap();
        assert!(filter.requested);
        assert_eq!(filter.running, Some(true));
        assert_eq!((filter.model.as_str(), filter.intensity), ("dfn3", 70));
        let unread = parse_status(&status.replace("\"running\":true", "\"running\":null"));
        assert_eq!(unread.unwrap().running, None);
        for other in [
            status.replace("\"contract\":1", "\"contract\":2"),
            r#"{"requested":true}"#.to_string(),
            String::new(),
        ] {
            assert!(
                matches!(parse_status(&other), Err(Unusable::Missing(_))),
                "{other}"
            );
        }
    }
}
