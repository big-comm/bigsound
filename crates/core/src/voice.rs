//! Voz: the playing streams that play through [`FILTER_SINK`], the noise
//! filter sink, as `voice-cleanup.lua` links them. Two kinds of entries
//! carry the choices to that script:
//!
//! - `voice.program.<program>` = `1` in the [`DEVICES`] mirror: every
//!   stream of the program, now and after a login. One per program in
//!   `voice-programs.json` (see [`Files::voice_programs`]), which
//!   [`crate::metadata::mirror_writes`] renders under the files' lock.
//! - `voice.stream.<object.serial>` = `1` or `0` in the [`METADATA`]
//!   runtime metadata: one stream chosen or refused, which only the window
//!   writes while it is open and removes when it closes. The script drops
//!   the entry of a stream that ends, so a window that did not close
//!   leaves none behind past its streams.
//!
//! A stream's own entry wins over its program's. `processing.lua` loads the
//! filter while a stream or program is chosen and the microphone app's
//! request in [`VOICE_FILTER`] allows it, and tells why it is loaded or not
//! in [`CLEANING`] (see [`readiness`]). The filter's settings are the
//! microphone app's (see [`set_setting`]).
//!
//! [`DEVICES`]: crate::metadata::DEVICES
//! [`VOICE_FILTER`]: crate::metadata::VOICE_FILTER
//! [`CLEANING`]: crate::metadata::CLEANING
//! [`METADATA`]: crate::metadata::METADATA
//! [`Files::voice_programs`]: crate::state_files::Files::voice_programs

use crate::metadata::{Entries, Hosted, CLEANING, METADATA};
use crate::{tool, Error};
use bigsound_audio::{Graph, Node, NodeKind};
use std::time::Duration;

/// The noise filter sink: `node.name` of the sink Voz plays streams into.
pub const FILTER_SINK: &str = "output-biglinux";

/// What starts the mirror entry of a remembered program.
pub const PROGRAM_PREFIX: &str = "voice.program.";

/// What starts the runtime entry of a stream chosen or refused.
pub const STREAM_PREFIX: &str = "voice.stream.";

/// The value of an entry that sends its streams through the filter; a
/// stream entry refusing it is `0`.
pub const CHOSEN: &str = "1";

/// The value of a stream entry that keeps the stream out of the filter.
pub const REFUSED: &str = "0";

/// The mirror entry of remembered program `program`.
pub fn program_key(program: &str) -> String {
    format!("{PROGRAM_PREFIX}{program}")
}

/// The runtime entry of the stream whose `object.serial` is `serial`.
pub fn stream_key(serial: u64) -> String {
    format!("{STREAM_PREFIX}{serial}")
}

/// What identifies the program of `node` across runs, as the script reads
/// it: `application.process.binary`, else `application.name`. `None` for
/// a node that is no program's playing stream: not a playback stream, or
/// a filter or loopback (a link group) that plays what others played.
pub fn program(node: &Node) -> Option<&str> {
    if node.kind != NodeKind::PlaybackStream || node.link_group.is_some() {
        return None;
    }
    node.app_binary
        .as_deref()
        .or(node.app_name.as_deref())
        .filter(|program| !program.is_empty())
}

/// Whether `node` plays through the filter while the filter runs: its own
/// entry in `runtime`, the [`METADATA`](crate::metadata::METADATA)
/// entries, else its program's in `devices`, the
/// [`DEVICES`](crate::metadata::DEVICES) entries.
pub fn cleaned(node: &Node, runtime: Option<&Entries>, devices: Option<&Entries>) -> bool {
    let Some(program) = program(node) else {
        return false;
    };
    let own = node
        .serial
        .and_then(|serial| runtime?.get(&stream_key(serial)));
    match own {
        Some(value) => value == CHOSEN,
        None => {
            devices.and_then(|devices| devices.get(&program_key(program)))
                == Some(&CHOSEN.to_owned())
        }
    }
}

/// What Voz can do now, as the command and the window say it.
#[derive(Clone, Debug, PartialEq)]
pub enum Readiness {
    /// WirePlumber does not run BigSound's configuration, so nothing links
    /// a stream to the filter.
    NotLoaded,
    /// The filter is loaded.
    Running,
    /// Something is chosen and `processing.lua` has not loaded the filter
    /// for it yet.
    Starting,
    /// Nothing is chosen.
    Idle,
    /// The microphone app's switch keeps the filter off.
    Off,
    /// The failed plugin, by its label, that keeps the filter out.
    Fault(String),
    /// The filter's module did not load.
    Failed,
}

/// What Voz can do in `graph`, by what `processing.lua` tells in
/// [`CLEANING`], while some stream or program is `chosen` or not.
pub fn readiness(graph: &Graph, chosen: bool) -> Readiness {
    match graph.metadata(METADATA) {
        Some(runtime) => Readiness::told(Hosted::told(runtime, CLEANING), chosen),
        None => Readiness::NotLoaded,
    }
}

impl Readiness {
    /// What `told`, what `processing.lua` tells in [`CLEANING`], says while
    /// some stream or program is `chosen` or not.
    pub fn told(told: Option<Hosted>, chosen: bool) -> Self {
        match told {
            Some(told) if told.loaded => Readiness::Running,
            Some(told) if told.reason == "fault" => {
                Readiness::Fault(told.fault.unwrap_or_default())
            }
            Some(told) if told.reason == "failed" => Readiness::Failed,
            Some(told) if told.reason == "off" => Readiness::Off,
            _ if chosen => Readiness::Starting,
            _ => Readiness::Idle,
        }
    }
}

/// The microphone app's command line, which keeps the filter's settings.
pub const CLI: &str = "biglinux-microphone-cli";

/// How long its `set` may take: it saves and publishes, nothing more.
const SET_TIMEOUT: Duration = Duration::from_secs(10);

/// The `set` arguments for filter setting `name` at `value`: `model`
/// (`dfn3`, `dpdfnet`), `intensity` (0 to 100) or `channels` (`stereo`,
/// `mono`).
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

/// Change filter setting `name` to `value` (see [`setting`]) through the
/// microphone app's command line beside the running executable, which
/// saves it and publishes the filter's request; `processing.lua` then
/// loads the chain again behind the sink, which keeps its streams. Blocks
/// for as long as the command line runs.
///
/// # Errors
///
/// Those of [`setting`] and [`tool::beside`]; [`Error::Failed`] when the
/// command line fails.
pub fn set_setting(name: &str, value: &str) -> Result<(), Error> {
    let [key, value] = setting(name, value)?;
    tool::output(tool::beside(CLI)?, &["set", &key, &value], SET_TIMEOUT)
        .map_err(|e| Error::Failed(format!("{CLI} set {key} {value}: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(serial: u64, binary: Option<&str>, name: &str) -> Node {
        Node {
            id: u32::try_from(serial).unwrap(),
            serial: Some(serial),
            kind: NodeKind::PlaybackStream,
            app_binary: binary.map(str::to_owned),
            app_name: Some(name.to_owned()),
            ..Node::default()
        }
    }

    fn entries(pairs: &[(&str, &str)]) -> Entries {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// voice-cleanup.lua's rule: the stream's own entry, else its
    /// program's, the program being the binary, else the name.
    #[test]
    fn stream_entry_wins_over_program() {
        let devices = entries(&[("voice.program.firefox", "1")]);
        let runtime = entries(&[("voice.stream.11", "0"), ("voice.stream.12", "1")]);
        let streams = [
            stream(10, Some("firefox"), "Firefox"),
            stream(11, Some("firefox"), "Firefox"),
            stream(12, None, "Totem"),
            stream(13, None, "Totem"),
        ];
        let through: Vec<bool> = streams
            .iter()
            .map(|node| cleaned(node, Some(&runtime), Some(&devices)))
            .collect();
        assert_eq!(through, [true, false, true, false]);
        let mut looped = stream(14, Some("firefox"), "Firefox");
        looped.link_group = Some("loopback-1".into());
        assert!(!cleaned(&looped, Some(&runtime), Some(&devices)));
    }

    #[test]
    fn settings_take_the_command_line_words() {
        assert_eq!(
            setting("model", "dpdfnet").unwrap(),
            ["output-model".to_string(), "dpdfnet".to_string()]
        );
        assert!(setting("intensity", "100").is_ok());
        assert!(setting("channels", "mono").is_ok());
        for (name, value) in [
            ("model", "rnnoise"),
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
}
