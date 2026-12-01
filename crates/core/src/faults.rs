//! The plugins' fault files (see `ladspa-wrapper`): a failed instance keeps
//! one in `$XDG_RUNTIME_DIR/bigsound/faults` until its graph reloads.
//!
//! A fault also marks its plugin in the `bigsound-devices` mirror, by
//! [`mark_writes`], until the person resets it ([`reset`]):
//! `processing.lua` loads no graph holding a marked plugin, and marks one
//! itself when a microphone's graph holding it ended two starts in a row
//! before running cleanly, as a crash leaves no file.

use crate::Error;
use crate::metadata::Entries;
use crate::sound::Sound;
use crate::state_files::read_regular_file;
use std::path::{Path, PathBuf};

/// The mirror key that marks a plugin as failed, the plugin's label after
/// it: `fault.deep_filter_net3_rs_mono`.
pub const MARK_PREFIX: &str = "fault.";

/// What a mark holds.
const MARKED: &str = "1";

/// The writes that mark each of plugin `labels` that `written`, the
/// mirror's entries, does not mark yet.
pub fn mark_writes(written: &Entries, labels: &[String]) -> Vec<(String, Option<String>)> {
    let mut writes: Vec<(String, Option<String>)> = Vec::new();
    for label in labels {
        let key = format!("{MARK_PREFIX}{label}");
        let due = written.get(&key).map(String::as_str) != Some(MARKED);
        if due && !writes.iter().any(|(written, _)| *written == key) {
            writes.push((key, Some(MARKED.to_owned())));
        }
    }
    writes
}

/// The writes that remove every mark `written`, the mirror's entries, holds.
fn reset_writes(written: &Entries) -> Vec<(String, Option<String>)> {
    written
        .keys()
        .filter(|key| key.starts_with(MARK_PREFIX))
        .map(|key| (key.clone(), None))
        .collect()
}

/// Remove every fault mark from the mirror, under the files' lock, so the
/// graphs holding those plugins load again; a plugin that fails again is
/// marked again. The labels of the plugins reset, sorted.
///
/// # Errors
///
/// Those of [`Sound::change_mirror`].
pub fn reset(sound: &mut Sound) -> Result<Vec<String>, Error> {
    let mut reset = Vec::new();
    sound.change_mirror(|_, written| {
        let writes = reset_writes(written);
        reset.extend(
            writes
                .iter()
                .map(|(key, _)| key.trim_start_matches(MARK_PREFIX).to_owned()),
        );
        Ok(writes)
    })?;
    Ok(reset)
}

/// Forget the starts `processing.lua` counted in its `bigsound-canary` state
/// before a restart the person asked for: stopping the sound service within
/// its grace period of a start is no crash, and two such stops would mark the
/// plugin failed.
///
/// # Errors
///
/// [`Error::Failed`] when the state exists and cannot be removed.
pub fn forget_unclean_starts() -> Result<(), Error> {
    let Some(state) = big_os_kit::settings::state_home_checked() else {
        return Ok(());
    };
    let canary = state.join("wireplumber/bigsound-canary");
    match std::fs::remove_file(&canary) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Failed(format!(
            "removing {}: {error}",
            canary.display()
        ))),
    }
}

/// One file per failed instance, `<pid>-<instance>`, holding the plugin
/// label.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("bigsound/faults"))
}

/// The labels of the failed plugin instances in `dir` whose process still
/// runs, sorted. The files of processes that are gone are removed, before
/// another process can take their id.
pub fn read(dir: &Path) -> Vec<String> {
    standing(dir).into_iter().map(|fault| fault.label).collect()
}

/// The fault file of one failed plugin instance whose process still runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// `<pid>-<instance>` in the fault folder.
    pub file: PathBuf,
    /// When the instance wrote it: an instance failing again under the same
    /// name writes a newer one.
    pub written: Option<std::time::SystemTime>,
    /// The plugin's LADSPA label, `unknown` when the file holds none.
    pub label: String,
}

/// As [`read`], with each fault's file, sorted by label.
pub fn standing(dir: &Path) -> Vec<Fault> {
    let (faults, stale) = scan(dir);
    for file in stale {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                crate::redact::warn(&format!("removing {}: {e}", file.display()));
            }
            _ => {}
        }
    }
    faults
}

/// The module plugin `label` names, as control names start with it
/// (`big_loud` is `bigloud`); a module names itself.
pub fn module(label: &str) -> String {
    label.replace('_', "")
}

/// The modules plugin `labels` name (see [`module`]), sorted, once each.
pub fn modules(labels: &[String]) -> Vec<String> {
    let mut modules: Vec<String> = labels.iter().map(|label| module(label)).collect();
    modules.sort();
    modules.dedup();
    modules
}

/// A part of the microphone's chain whose plugin writes fault files: not
/// one of the modules of an output's chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// DFN3 or DPDFNet.
    NoiseFilter,
    /// VoxLock, which keeps the person's recorded voice.
    OnlyMyVoice,
    /// The look-ahead limiter of the microphone's chain.
    MicrophoneLimiter,
    /// GTCRN, which module-echo-cancel loads.
    EchoCanceler,
    /// BigDeEsser, which only the microphone's chain holds.
    DeEsser,
}

impl Part {
    /// The part plugin `name` is, by its label or by the module
    /// [`modules`] makes of it; `None` for any other plugin.
    pub fn of(name: &str) -> Option<Self> {
        match module(name).as_str() {
            "deepfilternet3rsmono" | "dpdfnetnative48hr" => Some(Self::NoiseFilter),
            "voxlocknativeraw" => Some(Self::OnlyMyVoice),
            "biglinuxlookaheadlimitermono" => Some(Self::MicrophoneLimiter),
            "spaaecgtcrn" => Some(Self::EchoCanceler),
            "bigdeesser" => Some(Self::DeEsser),
            _ => None,
        }
    }

    /// Its name in English, as the command line and the doctor print it.
    pub fn name(self) -> &'static str {
        match self {
            Self::NoiseFilter => "the noise filter",
            Self::OnlyMyVoice => "only my voice",
            Self::MicrophoneLimiter => "the microphone limiter",
            Self::EchoCanceler => "the echo canceler",
            Self::DeEsser => "the de-esser",
        }
    }
}

/// Plugin `label`, with the part of the microphone's chain it is.
fn named(label: &str) -> String {
    match Part::of(label) {
        Some(part) => format!("{label} ({})", part.name()),
        None => label.to_owned(),
    }
}

/// What `bigsound status` and the doctor say of the fault of plugin `label`.
pub fn describe(label: &str) -> String {
    format!(
        "fault: {} failed and passes its audio through unprocessed; \
         no graph loads it until `bigsound reset-faults`",
        named(label)
    )
}

/// What `bigsound status` and the doctor say of a device whose graph the
/// mark of plugin `label` keeps out.
pub fn describe_mark(label: &str) -> String {
    format!(
        "{} failed, so no graph holding it loads until `bigsound reset-faults`",
        named(label)
    )
}

/// The labels of the faults of running processes, and the files of
/// processes that are gone.
fn scan(dir: &Path) -> (Vec<Fault>, Vec<PathBuf>) {
    let (mut faults, mut stale) = (Vec::new(), Vec::new());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (faults, stale);
    };
    for entry in entries.take(1024).flatten() {
        let path = entry.path();
        let pid = entry
            .file_name()
            .to_str()
            .and_then(|name| name.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        match pid {
            Some(pid) if Path::new(&format!("/proc/{pid}")).exists() => {
                let label = read_regular_file(&path, 64)
                    .ok()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .filter(|label| {
                        !label.is_empty() && label.chars().all(|c| c.is_ascii_graphic())
                    })
                    .unwrap_or_else(|| "unknown".into());
                let written = entry.metadata().and_then(|meta| meta.modified()).ok();
                faults.push(Fault {
                    file: path,
                    written,
                    label,
                });
            }
            Some(_) => stale.push(path),
            None => {}
        }
    }
    faults.sort_by(|left, right| left.label.cmp(&right.label));
    (faults, stale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faults_of_running_processes_count() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let own = std::process::id();
        std::fs::write(dir.join(format!("{own}-55d0")), b"big_loud").unwrap();
        std::fs::write(dir.join(format!("{own}-55e0")), b"").unwrap();
        // Process ids stop below 2^22.
        std::fs::write(dir.join("4294967295-1"), b"big_eq").unwrap();
        std::fs::write(dir.join("notes"), b"big_bass").unwrap();
        assert_eq!(read(dir), ["big_loud", "unknown"]);
        assert!(!dir.join("4294967295-1").exists(), "stale fault file kept");
        assert!(
            dir.join("notes").exists(),
            "a file that is no fault removed"
        );
        assert_eq!(read(dir), ["big_loud", "unknown"]);
        let labels = ["big_loud", "unknown", "big_eq", "big_loud"].map(String::from);
        assert_eq!(modules(&labels), ["bigeq", "bigloud", "unknown"]);
    }

    /// The labels the hardened plugins of speech-enhancement-native write.
    #[test]
    fn microphone_plugins_named() {
        assert_eq!(
            describe("spa_aec_gtcrn"),
            "fault: spa_aec_gtcrn (the echo canceler) failed and passes its audio through \
             unprocessed; no graph loads it until `bigsound reset-faults`"
        );
        assert_eq!(Part::of("dpdfnetnative48hr"), Some(Part::NoiseFilter));
        assert_eq!(Part::of("voxlock_native_raw"), Some(Part::OnlyMyVoice));
        assert_eq!(
            Part::of("biglinux_lookahead_limiter_mono"),
            Some(Part::MicrophoneLimiter)
        );
        assert_eq!(Part::of("big_deesser"), Some(Part::DeEsser));
        assert!(describe("big_loud").starts_with("fault: big_loud failed"));
        assert_eq!(Part::of("big_loud"), None);
    }

    #[test]
    fn marks_written_once_and_reset() {
        let written: Entries = [
            ("fault.big_loud", "1"),
            ("fault.deep_filter_net3_rs_mono", "0"),
            ("enabled", "true"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        let labels = ["big_loud", "deep_filter_net3_rs_mono", "big_eq", "big_eq"].map(String::from);
        let mark = |key: &str| (key.to_owned(), Some("1".to_owned()));
        assert_eq!(
            mark_writes(&written, &labels),
            [mark("fault.deep_filter_net3_rs_mono"), mark("fault.big_eq")]
        );
        assert_eq!(
            reset_writes(&written),
            [
                ("fault.big_loud".to_owned(), None),
                ("fault.deep_filter_net3_rs_mono".to_owned(), None)
            ]
        );
    }
}
