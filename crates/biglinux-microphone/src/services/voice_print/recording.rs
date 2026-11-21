//! Recording the voice VoxLock keeps: `pw-cat` records the named microphone
//! at the voice file's rate while the microphones' entries leave it
//! unfiltered (see [`mirror::publish_for_voice_recording`]), and a [`Take`]
//! keeps the chunks in which somebody speaks, as the plugin's own learning
//! keeps the chunks its detector hears speech in. The samples stay in memory
//! until [`save_voice`] publishes them: no other copy is written.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bigsound_core::metadata::{Capturing, ORIGINAL_GRAPH};
use serde::Serialize;

use super::{RATE, SHORTEST};
use crate::agc::FeatureExtractor;
use crate::services::{PW_CAT, mirror, preview};
use crate::subprocess::{BigSubprocessChild, BigSubprocessOutputMode, BigSubprocessSpec};

/// The voice a recording stops at, in samples: twice what the plugin
/// enrolls, which takes the loudest 3 s of it.
const WANTED: usize = 6 * RATE;
/// The most audio a recording hears, in samples.
const LIMIT: usize = 20 * RATE;
/// The level pass's hop, which its speech evidence was tuned at.
const CHUNK: usize = RATE / 20;
const CHUNK_SECONDS: f64 = CHUNK as f64 / RATE as f64;
/// A chunk counts while the speech evidence holds somebody speaking this far
/// over the noise, as a level pass trusts it.
const SPEECH_OVER_NOISE_DB: f64 = 10.0;
/// The chunk's own peak over the noise: the evidence bridges half a second
/// between words, and a pause is no voice.
const CHUNK_OVER_NOISE_DB: f64 = 6.0;
/// Nothing in the last second reached this peak: the person is far from the
/// microphone, or its volume is low.
const QUIET_DBFS: f64 = -45.0;
/// How long the first audio may take: a stream is linked within a second,
/// seconds on a busy session.
const NO_AUDIO: Duration = Duration::from_secs(5);
/// How long the microphone's filters may take to step aside.
const UNFILTERED_WITHIN: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(50);

/// Where a recording stands, as `voice-print record` prints it each step.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Progress {
    /// Voice held so far, in seconds.
    pub voice_seconds: f64,
    /// The voice it stops at.
    pub wanted_seconds: f64,
    /// Audio heard so far.
    pub elapsed_seconds: f64,
    /// The audio it stops at, whatever it holds.
    pub limit_seconds: f64,
    /// Nothing loud enough arrived in the last second.
    pub too_quiet: bool,
}

/// The voice kept from the audio heard so far.
pub(crate) struct Take {
    speech: FeatureExtractor,
    voice: Vec<f32>,
    heard: usize,
    /// The peaks of the last second's chunks, in dBFS.
    recent: VecDeque<f64>,
}

impl Take {
    pub(crate) fn new() -> Self {
        Self {
            speech: FeatureExtractor::new(),
            voice: Vec::with_capacity(WANTED),
            heard: 0,
            recent: VecDeque::new(),
        }
    }

    /// Hear one chunk of [`CHUNK`] samples, and keep it when it holds voice.
    pub(crate) fn hear(&mut self, chunk: &[f32]) {
        self.heard += chunk.len();
        let peak = chunk.iter().fold(0.0_f32, |peak, v| peak.max(v.abs()));
        // The analyzer's floor: digital silence bounds the noise, no more.
        let peak_dbfs = (20.0 * f64::from(peak).log10()).max(-120.0);
        self.recent.push_back(peak_dbfs);
        if self.recent.len() > RATE / CHUNK {
            self.recent.pop_front();
        }
        let evidence = self.speech.observe(peak_dbfs, 0.0, CHUNK_SECONDS, true);
        let speaking =
            evidence.speech_probability >= 0.8 && evidence.snr_db >= SPEECH_OVER_NOISE_DB;
        if speaking && peak_dbfs - evidence.noise_dbfs >= CHUNK_OVER_NOISE_DB && !self.full() {
            self.voice.extend_from_slice(chunk);
        }
    }

    pub(crate) fn full(&self) -> bool {
        self.voice.len() >= WANTED
    }

    pub(crate) fn progress(&self) -> Progress {
        let seconds = |samples: usize| samples as f64 / RATE as f64;
        Progress {
            voice_seconds: seconds(self.voice.len()),
            wanted_seconds: seconds(WANTED),
            elapsed_seconds: seconds(self.heard),
            limit_seconds: seconds(LIMIT),
            too_quiet: self.recent.iter().all(|peak| *peak < QUIET_DBFS),
        }
    }
}

/// How a recording ended, each with the seconds of voice it held.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ended {
    /// The voice file holds the new voice.
    Saved(f64),
    /// Less than the plugin enrolls by the limit: nothing changed.
    TooShort(f64),
    /// Stopped from outside: nothing changed.
    Cancelled,
}

impl Ended {
    /// Why nothing was saved, as the command line names it; `None` once saved.
    #[must_use]
    pub fn cause(self) -> Option<&'static str> {
        match self {
            Self::Saved(_) => None,
            Self::TooShort(_) => Some("voice-too-short"),
            Self::Cancelled => Some("cancelled"),
        }
    }

    /// The command line's exit code for it, apart from 1 for an error.
    #[must_use]
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Saved(_) => 0,
            Self::TooShort(_) => 13,
            Self::Cancelled => 14,
        }
    }
}

/// `pw-cat` recording `microphone` to its standard output, raw f32 mono at
/// the voice file's rate, linked to that microphone or to nothing.
fn recorder(microphone: &str) -> BigSubprocessSpec {
    BigSubprocessSpec::builder()
        .program(PW_CAT)
        .args([
            "--record",
            "--raw",
            "--rate=16000",
            "--channels=1",
            "--format=f32",
            "--target",
            microphone,
            "-P",
            "{ node.name = biglinux-voice-print node.dont-fallback = true node.dont-reconnect = true }",
            "-",
        ])
        .stdout(BigSubprocessOutputMode::Capture)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([PW_CAT])
        .build()
}

/// The key BigSound's script gives `microphone`, when it handles it.
fn script_key(microphone: &str) -> Option<String> {
    let runtime = bigsound_core::sound::read_runtime(mirror::IDENTITY).ok()??;
    Capturing::of(&Capturing::told(&runtime), microphone).map(|(key, _)| key.clone())
}

/// Wait until the script tells that `microphone` holds no graph.
fn wait_unfiltered(microphone: &str) -> Result<(), String> {
    let deadline = Instant::now() + UNFILTERED_WITHIN;
    loop {
        let runtime = bigsound_core::sound::read_runtime(mirror::IDENTITY)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let told = Capturing::told(&runtime);
        if Capturing::of(&told, microphone).is_some_and(|(_, told)| told.graph == ORIGINAL_GRAPH) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("the filters of {microphone} did not step aside"));
        }
        std::thread::sleep(TICK * 2);
    }
}

/// Whether standard input closed: what ends the command when the window
/// that ran it goes.
fn input_closed() -> io::Result<bool> {
    let input = io::stdin();
    let mut buffer = [0_u8; 64];
    Ok(preview::poll_readable(input.as_raw_fd(), Duration::ZERO)?
        && input.lock().read(&mut buffer)? == 0)
}

/// Hear `child`'s audio into a take until it is full, the limit passes, or
/// `stop` is set or standard input closes, which gives `None`; `progress`
/// is told twice a second of audio.
fn listen(
    child: &mut BigSubprocessChild,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<Option<Take>, String> {
    let mut audio = child.take_stdout().ok_or("pw-cat has no output")?;
    let mut take = Take::new();
    // Bytes short of a sample, and samples short of a chunk.
    let mut pending: Vec<u8> = Vec::new();
    let mut queued: Vec<f32> = Vec::new();
    let mut buffer = [0_u8; 16 * 1024];
    let started = Instant::now();
    let patience = NO_AUDIO + Duration::from_secs((LIMIT / RATE) as u64);
    while !take.full() && take.heard < LIMIT {
        if stop.load(Ordering::Relaxed) || input_closed().map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let waited = started.elapsed();
        if take.heard == 0 && waited >= NO_AUDIO {
            return Err("the microphone sent no audio".into());
        }
        // Audio that arrives late does not stretch the recording.
        if waited >= patience {
            break;
        }
        if !preview::poll_readable(audio.as_raw_fd(), TICK).map_err(|e| e.to_string())? {
            continue;
        }
        let read = audio.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("pw-cat stopped recording".into());
        }
        pending.extend_from_slice(&buffer[..read]);
        let (samples, _) = pending.as_chunks::<4>();
        let whole = samples.len() * 4;
        queued.extend(samples.iter().map(|bytes| f32::from_le_bytes(*bytes)));
        pending.drain(..whole);
        let (chunks, _) = queued.as_chunks::<CHUNK>();
        let whole = chunks.len() * CHUNK;
        for chunk in chunks {
            let before = take.heard;
            take.hear(chunk);
            if before / (RATE / 2) != take.heard / (RATE / 2) {
                progress(take.progress());
            }
        }
        queued.drain(..whole);
    }
    Ok(Some(take))
}

/// Record the voice from `microphone`, a `node.name` of this session, into
/// the voice file, telling `progress` as it goes. `stop` set, or standard
/// input closing, cancels it. Whatever the end, the microphones follow
/// their settings again, and the graphs that play VoxLock load anew, which
/// is when the plugin reads the voice.
///
/// # Errors
///
/// When no microphone has that name, its filters do not step aside, no
/// audio arrives, the voice cannot be saved or the microphones' entries
/// cannot be published: the voice file is as it was, but after a failed
/// publish that follows a save.
pub fn record(
    microphone: &str,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<Ended, String> {
    let (sources, _) = crate::services::pipewire::snapshot_sources();
    if !sources.iter().any(|source| source.node_name == microphone) {
        return Err(format!(
            "{microphone} is no real microphone of this session"
        ));
    }
    let voice = super::voice_file().ok_or("no data directory to keep the voice in")?;
    let key = script_key(microphone);
    let recorded = mirror::publish_for_voice_recording(key.as_deref())
        .map_err(|e| e.to_string())
        .and_then(|()| match key {
            Some(_) => wait_unfiltered(microphone),
            None => Ok(()),
        })
        .and_then(|()| recorder(microphone).spawn().map_err(|e| e.to_string()))
        .and_then(|mut child| {
            let heard = listen(&mut child, stop, progress);
            // A child that already exited has nothing to kill.
            let _ = child.kill();
            let _ = child.wait();
            heard
        })
        .and_then(|take| match take {
            None => Ok(Ended::Cancelled),
            Some(take) if take.voice.len() < SHORTEST => {
                Ok(Ended::TooShort(take.progress().voice_seconds))
            }
            Some(take) => save_voice(&voice, &take.voice)
                .map(|()| Ended::Saved(take.progress().voice_seconds))
                .map_err(|e| format!("{}: {e}", voice.display())),
        });
    let restored = mirror::publish_mirror().map_err(|e| {
        format!("the microphones still play as during the recording until the next change: {e}")
    });
    let ended = recorded?;
    restored?;
    Ok(ended)
}

/// The directory of the voice file, the owner's alone: made so, or brought
/// to it when the plugin made it first.
fn private_directory(directory: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(directory) {
        Ok(found) if !found.is_dir() => Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "the voice's directory is a link or a file",
        )),
        Ok(found) if found.mode() & 0o777 == 0o700 => Ok(()),
        Ok(_) => std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = directory.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::DirBuilder::new().mode(0o700).create(directory)
        }
        Err(error) => Err(error),
    }
}

/// Remove the staged voices in `directory` whose process is gone: each is
/// somebody's voice.
fn remove_stale_staged(directory: &Path, name: &str) -> io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let staged = entry.file_name();
        let process = staged
            .to_str()
            .and_then(|staged| {
                staged
                    .strip_prefix(name)?
                    .strip_prefix('.')?
                    .strip_suffix(".tmp")
            })
            .and_then(|process| process.parse::<u32>().ok());
        if process.is_some_and(|process| {
            process == std::process::id() || !Path::new(&format!("/proc/{process}")).exists()
        }) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Replace the voice file `path` with `samples`, raw f32 little-endian:
/// staged beside it for its owner alone, then renamed over it, which
/// replaces a link there. A voice can be recorded again: nothing is synced.
pub(crate) fn save_voice(path: &Path, samples: &[f32]) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "no voice file name");
    let directory = path.parent().ok_or_else(invalid)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    private_directory(directory)?;
    remove_stale_staged(directory, name)?;
    let staged = directory.join(format!("{name}.{}.tmp", std::process::id()));
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .and_then(|mut file| file.write_all(&bytes))
        .and_then(|()| std::fs::rename(&staged, path));
    if written.is_err() {
        // Whatever it holds is part of a voice.
        let _ = std::fs::remove_file(&staged);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of chunks, each a 200 Hz tone at `level(chunk index)` dBFS.
    fn chunks(seconds: usize, level: impl Fn(usize) -> f64) -> Vec<Vec<f32>> {
        (0..seconds * RATE / CHUNK)
            .map(|index| {
                let amplitude = 10_f64.powf(level(index) / 20.0);
                (0..CHUNK)
                    .map(|n| {
                        let phase = std::f64::consts::TAU * 200.0 * n as f64 / RATE as f64;
                        (amplitude * phase.sin()) as f32
                    })
                    .collect()
            })
            .collect()
    }

    /// Syllables: 100 ms at `loud` dBFS, 100 ms at the room's -70, five a second.
    fn syllables(loud: f64) -> impl Fn(usize) -> f64 {
        move |index| if index % 4 < 2 { loud } else { -70.0 }
    }

    fn heard(chunks: &[Vec<f32>]) -> Take {
        let mut take = Take::new();
        for chunk in chunks {
            take.hear(chunk);
        }
        take
    }

    /// Syllables over a quiet room fill the take with their loud halves
    /// only; a steady hum, however loud, and silence hold no voice.
    #[test]
    fn take_fills_from_syllables() {
        let mut speech = chunks(1, |_| -70.0);
        speech.extend(chunks(19, syllables(-20.0)));
        let take = heard(&speech);
        assert!(take.full(), "{:?}", take.progress());
        assert_eq!(take.voice.len(), WANTED);
        let quietest = take
            .voice
            .chunks(CHUNK)
            .map(|chunk| chunk.iter().fold(0.0_f32, |peak, v| peak.max(v.abs())))
            .fold(f32::INFINITY, f32::min);
        assert!(quietest > 0.05, "a pause was kept: {quietest}");
        assert!(!take.progress().too_quiet);

        for (what, level) in [("hum", -20.0), ("silence", f64::NEG_INFINITY)] {
            let take = heard(&chunks(20, |_| level));
            assert_eq!(take.voice.len(), 0, "{what}");
            assert_eq!(take.heard, LIMIT, "{what}");
        }
    }

    /// Speech far from the microphone is told as too quiet while it lasts.
    #[test]
    fn take_tells_quiet_speech() {
        let take = heard(&chunks(5, syllables(-50.0)));
        assert!(take.progress().too_quiet);
        assert!((take.progress().elapsed_seconds - 5.0).abs() < 1e-9);
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    /// The voice is whole f32 samples in a file and a directory of the
    /// owner's alone, whatever the directory was, and nothing staged stays.
    #[test]
    fn voice_saved_private_and_whole() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("share/voxlock-native");
        let path = directory.join("voice.f32");
        save_voice(&path, &[0.5, -0.25]).unwrap();
        assert_eq!((mode(&path), mode(&directory)), (0o600, 0o700));
        let mut wanted = 0.5_f32.to_le_bytes().to_vec();
        wanted.extend((-0.25_f32).to_le_bytes());
        assert_eq!(std::fs::read(&path).unwrap(), wanted);

        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        let stale = directory.join("voice.f32.4294967295.tmp");
        std::fs::write(&stale, b"a dead process's voice").unwrap();
        save_voice(&path, &[1.0; 3]).unwrap();
        assert_eq!((mode(&path), mode(&directory)), (0o600, 0o700));
        assert_eq!(std::fs::read(&path).unwrap().len(), 12);
        let left: Vec<_> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["voice.f32"]);
    }

    /// A link where the voice goes is replaced, never written through, and
    /// a linked directory is refused; a failed save leaves the voice there.
    #[test]
    fn voice_never_follows_links() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("voxlock-native");
        let path = directory.join("voice.f32");
        let elsewhere = home.path().join("elsewhere.f32");
        std::fs::write(&elsewhere, b"not a voice").unwrap();
        std::fs::create_dir(&directory).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        save_voice(&path, &[0.5]).unwrap();
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"not a voice");
        assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
        assert_eq!(mode(&path), 0o600);

        let linked = home.path().join("linked");
        std::os::unix::fs::symlink(&directory, &linked).unwrap();
        let refused = save_voice(&linked.join("voice.f32"), &[0.25]);
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::NotADirectory);
        assert_eq!(std::fs::read(&path).unwrap(), 0.5_f32.to_le_bytes());
    }
}
