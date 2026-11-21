//! VoxLock's voice: the recording of one person's voice that the plugin
//! `voxlock_native_raw` reads as each instance starts, and keeps apart from
//! every other voice and the noise. The plugin is optional
//! (`voxlock-native`), reads `voxlock-native/voice.f32` under the data home,
//! raw f32 little-endian 16 kHz mono of 3 to 30 s, and, finding none, learns
//! whoever speaks first: so a microphone plays VoxLock only while both are
//! there (see [`missing`]).

use std::path::{Path, PathBuf};

use crate::config::NoiseModel;

/// The voice file's sample rate.
pub const RATE: usize = 16_000;
/// The shortest voice the plugin enrolls, in samples.
pub const SHORTEST: usize = 3 * RATE;
/// The longest voice file the plugin reads, in samples.
const LONGEST: usize = 30 * RATE;

/// Where the plugin reads the voice, as it resolves the data home; `None`
/// for a process with neither `XDG_DATA_HOME` nor `HOME`.
#[must_use]
pub fn voice_file() -> Option<PathBuf> {
    dirs::data_dir().map(|data| data.join("voxlock-native/voice.f32"))
}

/// Whether `path` is a voice the plugin starts with: a file of whole
/// samples within its lengths. It refuses to start with any other.
#[must_use]
pub fn recorded(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| {
        let bytes = file.len();
        file.is_file()
            && bytes.is_multiple_of(4)
            && (SHORTEST as u64 * 4..=LONGEST as u64 * 4).contains(&bytes)
    })
}

/// What a microphone that chose VoxLock lacks to play it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    Plugin,
    Voice,
}

impl Missing {
    /// The word its capture entry, and `capturing` after it, tell it by.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Plugin => "voxlock-plugin-missing",
            Self::Voice => "voxlock-voice-missing",
        }
    }
}

/// What VoxLock lacks on this account now; `None` while its plugin and a
/// voice are there.
#[must_use]
pub fn missing() -> Option<Missing> {
    if !NoiseModel::Voxlock.plugin_available() {
        Some(Missing::Plugin)
    } else if voice_file().is_some_and(|path| recorded(&path)) {
        None
    } else {
        Some(Missing::Voice)
    }
}
