//! VoxLock's voice: the recording of one person's voice that the plugin
//! `voxlock_native_raw` reads as each instance starts, and keeps apart from
//! every other voice and the noise. The plugin is optional
//! (`voxlock-native`), reads `voxlock-native/voice.f32` under the data home,
//! raw f32 little-endian 16 kHz mono of 3 to 30 s, and, finding none, learns
//! whoever speaks first: so a microphone plays VoxLock only while both are
//! there (see [`missing`]), and choosing it also asks a CPU that separates
//! faster than the audio arrives (see [`realtime`]).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::NoiseModel;
use crate::pipeline::capture::Missing;

pub mod realtime;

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

/// Whether VoxLock can be chosen here, as `voice-print show` prints it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Standing {
    /// The plugin's file is installed.
    pub installed: bool,
    /// This CPU separates in real time; `None` without the plugin.
    pub realtime: Option<bool>,
    /// The measured cost (see [`realtime::measured`]); `None` while unmeasured.
    pub cpu_seconds_per_minute: Option<f64>,
    /// The most that cost may be for `realtime`.
    pub realtime_limit: f64,
    /// A voice is recorded.
    pub voice: bool,
    /// Why the cost could not be measured.
    pub error: Option<String>,
}

/// [`Standing`] now. The first call after the plugin is installed or
/// updated runs the measurement, which takes a few seconds.
#[must_use]
pub fn standing() -> Standing {
    let installed = NoiseModel::Voxlock.plugin_available();
    let measured = installed.then(realtime::measured);
    let cost = measured
        .as_ref()
        .and_then(|cost| cost.as_ref().ok().copied());
    Standing {
        installed,
        realtime: installed.then(|| cost.is_some_and(|cost| cost <= realtime::REALTIME_LIMIT)),
        cpu_seconds_per_minute: cost,
        realtime_limit: realtime::REALTIME_LIMIT,
        voice: voice_file().is_some_and(|path| recorded(&path)),
        error: measured.and_then(Result::err),
    }
}
