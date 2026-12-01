//! VoxLock's voice: the recording of one person's voice that the plugin
//! `voxlock_native_raw` reads as each instance starts, and keeps apart from
//! every other voice, which is Only my voice. The plugin is optional
//! (`voxlock-native`), reads `voxlock-native/voice.f32` under the data home,
//! raw f32 little-endian 16 kHz mono of 3 to 30 s, and, finding none, learns
//! whoever speaks first: so a microphone plays VoxLock only while both are
//! there (see `missing`), and turning it on also asks a CPU that separates
//! faster than the audio arrives (see `realtime`).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::AppSettings;
use crate::config::storage::SettingsLock;
use crate::pipeline::capture::Missing;

pub mod realtime;
pub mod recording;

/// VoxLock's shared object, which the optional package installs.
pub const PLUGIN: &str = "/usr/lib/ladspa/libvoxlock.so";

/// Whether VoxLock's plugin is installed (one `stat`).
#[must_use]
pub fn installed() -> bool {
    Path::new(PLUGIN).is_file()
}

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
    big_os_kit::settings::data_home_checked().map(|data| data.join("voxlock-native/voice.f32"))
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
    if !installed() {
        Some(Missing::Plugin)
    } else if voice_file().is_some_and(|path| recorded(&path)) {
        None
    } else {
        Some(Missing::Voice)
    }
}

/// `settings` with Only my voice off for every microphone that follows
/// them; true when that changed them.
fn forget_voxlock(settings: &mut AppSettings) -> bool {
    std::mem::take(&mut settings.noise_reduction.only_my_voice)
}

/// Remove the voice file `path`; one that is not there is removed already.
fn remove_voice(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Forget the voice. First every chain turns Only my voice off, the one
/// every microphone follows and each microphone's own, and that is
/// published; the file goes last, as a graph still on VoxLock without it
/// would keep whoever speaks next.
///
/// # Errors
///
/// When the settings cannot be changed or published: the voice is kept,
/// and [`std::io::ErrorKind::WouldBlock`] says another program held their
/// lock or BigSound's. When the file cannot be removed.
pub fn delete() -> std::io::Result<()> {
    let path =
        voice_file().ok_or_else(|| std::io::Error::other("no data directory holds a voice"))?;
    {
        // Released before publishing: the settings' lock and BigSound's never nest.
        let _lock = SettingsLock::acquire()?;
        let mut settings = AppSettings::load_strict()?;
        if forget_voxlock(&mut settings) {
            settings.save()?;
        }
    }
    super::mirror::chains_without_voxlock().map_err(|e| {
        let kind = if matches!(e, bigsound_core::Error::Busy { .. }) {
            std::io::ErrorKind::WouldBlock
        } else {
            std::io::ErrorKind::Other
        };
        std::io::Error::new(
            kind,
            format!("the voice is kept, as the microphones could not be told: {e}"),
        )
    })?;
    remove_voice(&path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// Whether Only my voice can be turned on here, as `voice-print show`
/// prints it.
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
    let installed = installed();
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

/// Why Only my voice cannot be turned on here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unready {
    NotInstalled,
    NotRealtime,
    NoVoice,
}

impl Unready {
    /// The cause, as the command line names it on its error line.
    #[must_use]
    pub fn cause(self) -> &'static str {
        match self {
            Self::NotInstalled => "voxlock-not-installed",
            Self::NotRealtime => "voxlock-not-realtime",
            Self::NoVoice => "voxlock-no-voice",
        }
    }

    /// The command line's exit code for it, apart from 1 for any other failure.
    #[must_use]
    pub fn exit_code(self) -> u8 {
        match self {
            Self::NotInstalled => 10,
            Self::NotRealtime => 11,
            Self::NoVoice => 12,
        }
    }
}

impl Standing {
    /// What keeps Only my voice from turning on, the first of: no plugin, a CPU
    /// that is not known to run it in real time, no voice. Without a voice
    /// the plugin would keep whoever speaks first.
    #[must_use]
    pub fn unready(&self) -> Option<Unready> {
        if !self.installed {
            Some(Unready::NotInstalled)
        } else if self.realtime != Some(true) {
            Some(Unready::NotRealtime)
        } else if !self.voice {
            Some(Unready::NoVoice)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each thing VoxLock lacks refuses with a cause and an exit code of its
    /// own, the plugin first, then the CPU, then the voice.
    #[test]
    fn unready_names_first_lack() {
        let standing = |installed, realtime, voice| Standing {
            installed,
            realtime,
            cpu_seconds_per_minute: None,
            realtime_limit: realtime::REALTIME_LIMIT,
            voice,
            error: None,
        };
        let rows = [
            (
                standing(false, None, false),
                Some(("voxlock-not-installed", 10)),
            ),
            (
                standing(true, Some(false), true),
                Some(("voxlock-not-realtime", 11)),
            ),
            (
                standing(true, Some(false), false),
                Some(("voxlock-not-realtime", 11)),
            ),
            (
                standing(true, Some(true), false),
                Some(("voxlock-no-voice", 12)),
            ),
            (standing(true, Some(true), true), None),
        ];
        for (standing, wanted) in rows {
            let unready = standing.unready();
            assert_eq!(
                unready.map(|unready| (unready.cause(), unready.exit_code())),
                wanted,
                "{standing:?}"
            );
        }
    }

    /// Deleting the voice turns the shared Only my voice off and leaves the
    /// noise filter alone; the file goes, and going twice is no error.
    #[test]
    fn deleted_voice_leaves_no_voxlock() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.only_my_voice = true;
        settings.noise_reduction.strength = 0.4;
        let noise = settings.noise_reduction.clone();
        assert!(forget_voxlock(&mut settings));
        assert_eq!(
            settings.noise_reduction,
            crate::config::NoiseReductionConfig {
                only_my_voice: false,
                ..noise
            }
        );
        assert!(!forget_voxlock(&mut settings));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.f32");
        std::fs::write(&path, [0_u8; 8]).unwrap();
        remove_voice(&path).unwrap();
        assert!(!path.exists());
        remove_voice(&path).unwrap();
    }

    /// A voice is a file of whole samples, 3 to 30 s of them.
    #[test]
    fn recorded_takes_plugin_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.f32");
        assert!(!recorded(&path));
        for (bytes, wanted) in [
            (SHORTEST * 4 - 4, false),
            (SHORTEST * 4, true),
            (SHORTEST * 4 + 2, false),
            (LONGEST * 4, true),
            (LONGEST * 4 + 4, false),
        ] {
            std::fs::write(&path, vec![0_u8; bytes]).unwrap();
            assert_eq!(recorded(&path), wanted, "{bytes} bytes");
        }
        assert!(!recorded(dir.path()));
    }
}
