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
//! A stream's own entry wins over its program's. The filter runs while it
//! is wanted (see [`wanted`]); [`crate::voice_filter`] turns it on and off.
//!
//! [`DEVICES`]: crate::metadata::DEVICES
//! [`METADATA`]: crate::metadata::METADATA
//! [`Files::voice_programs`]: crate::state_files::Files::voice_programs

use crate::metadata::Entries;
use bigsound_audio::{Node, NodeKind};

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

/// Whether some stream is chosen in `runtime`, the entries of
/// [`METADATA`](crate::metadata::METADATA).
pub fn stream_chosen(runtime: &Entries) -> bool {
    runtime
        .iter()
        .any(|(key, value)| key.starts_with(STREAM_PREFIX) && value == CHOSEN)
}

/// Whether the filter should run: while a program is remembered, the same
/// on every desktop and after a login, and while a stream is chosen in
/// `runtime`.
pub fn wanted(program_remembered: bool, runtime: Option<&Entries>) -> bool {
    program_remembered || runtime.is_some_and(stream_chosen)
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
    fn wanted_by_program_or_chosen_stream() {
        let refused = entries(&[("voice.stream.11", "0"), ("listening", "{}")]);
        let chosen = entries(&[("voice.stream.11", "0"), ("voice.stream.12", "1")]);
        assert!(!wanted(false, None));
        assert!(!wanted(false, Some(&refused)));
        assert!(wanted(false, Some(&chosen)));
        assert!(wanted(true, Some(&refused)));
    }
}
