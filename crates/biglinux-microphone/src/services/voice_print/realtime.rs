//! Whether this CPU runs VoxLock in real time: one timed run of the
//! package's `voxlock-isolate` over a few seconds of noise, offline and on
//! one thread, kept in the cache by the identity of the plugin's file, so a
//! package update measures again.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};

const ISOLATE: &str = "/usr/bin/voxlock-isolate";
const MODEL: &str = "/usr/share/voxlock-native/model.safetensors";

/// The audio the run separates, in seconds: the tool needs 3 s to take a
/// voice from, and loading the model weighs under a tenth of the rest.
const PROBE_SECONDS: usize = 6;
/// A run this long is a CPU far from real time, or a tool that hangs.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// The most CPU seconds one thread may take per minute of audio for VoxLock
/// to count as real time: four fifths of the time the audio lasts, as the
/// run has the CPU to itself and a microphone's graph does not. The plugin's
/// second thread then leaves the audio thread busy under half of each cycle.
pub const REALTIME_LIMIT: f64 = 48.0;

/// The unit of the times in `/proc/<pid>/stat` (`USER_HZ`), per second.
const TICKS_PER_SECOND: f64 = 100.0;

/// A measurement and the plugin file it holds for.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Measured {
    plugin_bytes: u64,
    plugin_modified: i64,
    plugin_modified_nanoseconds: i64,
    cpu_seconds_per_minute: f64,
}

/// CPU seconds one thread takes per minute of audio here, from the cache
/// or measured now, which takes a few seconds.
///
/// # Errors
///
/// When the plugin's file cannot be read or the run fails, as on a CPU
/// without AVX2: nothing is cached then.
pub fn measured() -> Result<f64, String> {
    let cache = big_os_kit::settings::cache_home_checked()
        .ok_or("no cache directory")?
        .join("biglinux-microphone/voxlock-speed.json");
    measured_with(&cache, Path::new(super::PLUGIN), measure)
}

/// [`measured`] for the plugin file `plugin`, kept in `cache`, running
/// `measure` when the cache holds nothing for that file.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: the speed cache only this program writes"
)]
fn measured_with(
    cache: &Path,
    plugin: &Path,
    measure: impl FnOnce() -> Result<f64, String>,
) -> Result<f64, String> {
    let file = std::fs::metadata(plugin).map_err(|e| format!("{}: {e}", plugin.display()))?;
    let identity = (file.size(), file.mtime(), file.mtime_nsec());
    let kept = std::fs::read(cache)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Measured>(&bytes).ok())
        .filter(|kept| {
            (
                kept.plugin_bytes,
                kept.plugin_modified,
                kept.plugin_modified_nanoseconds,
            ) == identity
        });
    if let Some(kept) = kept {
        return Ok(kept.cpu_seconds_per_minute);
    }
    let cost = measure()?;
    let measured = Measured {
        plugin_bytes: identity.0,
        plugin_modified: identity.1,
        plugin_modified_nanoseconds: identity.2,
        cpu_seconds_per_minute: cost,
    };
    let json = serde_json::to_vec(&measured).map_err(|e| e.to_string())?;
    big_os_kit::storage::atomic_write_private(cache, &json)
        .map_err(|e| format!("{}: {e}", cache.display()))?;
    Ok(cost)
}

/// Noise of [`PROBE_SECONDS`] as the tool reads it, raw f32 little-endian
/// at 16 kHz: the network costs the same whatever it hears.
fn probe_noise() -> Vec<u8> {
    let mut state: u32 = 1;
    let mut bytes = Vec::with_capacity(PROBE_SECONDS * super::RATE * 4);
    for _ in 0..PROBE_SECONDS * super::RATE {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let sample = (f64::from(state >> 8) / f64::from(1_u32 << 23) - 1.0) * 0.1;
        bytes.extend_from_slice(&(sample as f32).to_le_bytes());
    }
    bytes
}

/// The CPU time process `pid` took so far, in seconds: `utime` and `stime`
/// of `/proc/<pid>/stat`, which a process keeps until it is reaped.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: /proc/PID/stat is never a FIFO"
)]
fn cpu_seconds(pid: u32) -> Result<f64, String> {
    let path = PathBuf::from(format!("/proc/{pid}/stat"));
    let stat = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // The command name, in parentheses, may hold spaces: the fields follow it.
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map_or_default(|(_, rest)| rest.split_whitespace().collect());
    let ticks = |field: usize| {
        fields
            .get(field)
            .and_then(|ticks| ticks.parse::<u64>().ok())
    };
    // State is the first field after the name; utime and stime the 12th and 13th.
    match (ticks(11), ticks(12)) {
        (Some(user), Some(system)) => Ok((user + system) as f64 / TICKS_PER_SECOND),
        _ => Err(format!("{}: no CPU times", path.display())),
    }
}

/// Run the tool over the noise and return its CPU seconds per minute of
/// audio. The tool reads its whole input, separates and writes at the end,
/// so its output closing means it is done and not yet reaped.
fn measure() -> Result<f64, String> {
    let mut child = BigSubprocessSpec::builder()
        .program(ISOLATE)
        .args(["--model", MODEL, "--threads", "1"])
        .stdin(Vec::new())
        .stdout(BigSubprocessOutputMode::Capture)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([ISOLATE])
        .build()
        .spawn()
        .map_err(|e| e.to_string())?;
    // Fed from its own thread, so a tool that stops reading is still
    // bounded by PROBE_TIMEOUT: killing it ends the write.
    let feeder = child
        .take_stdin()
        .ok_or_else(|| "no input pipe".to_owned())
        .map(|mut input| std::thread::spawn(move || input.write_all(&probe_noise())));
    let output = child
        .take_stdout()
        .ok_or_else(|| "no output pipe".to_owned());
    let cost = output.and_then(|mut output| {
        drain(&mut output, PROBE_TIMEOUT)?;
        cpu_seconds(child.id())
    });
    let cost = match cost {
        Ok(cost) => cost,
        Err(error) => {
            // A child that already exited has nothing to kill; a killed one
            // failed for the reason `cost` gives, not its own.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "{ISOLATE} failed ({status:?}): this CPU or the installed model cannot run VoxLock"
        ));
    }
    // A tool that ran to its end read all its input.
    feeder?
        .join()
        .map_err(|_| "the input thread panicked".to_owned())?
        .map_err(|e| e.to_string())?;
    Ok(cost * 60.0 / PROBE_SECONDS as f64)
}

/// Read `output` to its end within `timeout`, each read waited for with
/// what is left of it: a tool may stall after it began to write.
fn drain(output: &mut (impl Read + AsRawFd), timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let readable =
            crate::services::poll_readable(output.as_raw_fd(), left).map_err(|e| e.to_string())?;
        if !readable {
            return Err(format!("{ISOLATE} did not finish in {timeout:?}"));
        }
        match output.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One measurement serves a plugin file until the file changes, as a
    /// package update changes it; a failed one is asked again.
    #[test]
    fn measurement_cached_per_plugin_file() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, plugin) = (
            dir.path().join("cache/speed.json"),
            dir.path().join("plugin.so"),
        );
        let never = || -> Result<f64, String> { panic!("measured again") };
        assert!(measured_with(&cache, &plugin, never).is_err(), "no plugin");
        std::fs::write(&plugin, b"one").unwrap();
        let failed = measured_with(&cache, &plugin, || Err("no AVX2".into()));
        assert_eq!(failed, Err("no AVX2".into()));
        assert_eq!(measured_with(&cache, &plugin, || Ok(24.5)), Ok(24.5));
        assert_eq!(measured_with(&cache, &plugin, never), Ok(24.5));
        std::fs::write(&plugin, b"another build").unwrap();
        assert_eq!(measured_with(&cache, &plugin, || Ok(61.0)), Ok(61.0));
        assert_eq!(measured_with(&cache, &plugin, never), Ok(61.0));
        std::fs::write(&cache, b"{ damaged").unwrap();
        assert_eq!(measured_with(&cache, &plugin, || Ok(30.0)), Ok(30.0));
    }

    /// The noise is whole samples of the probe's length, audible and within
    /// full scale; the tool refuses silence and non-finite samples.
    #[test]
    fn probe_noise_is_audible() {
        let noise = probe_noise();
        assert_eq!(noise.len(), PROBE_SECONDS * 16_000 * 4);
        let (samples, _) = noise.as_chunks::<4>();
        let peak = samples
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes).abs())
            .fold(0.0_f32, f32::max);
        assert!((0.05..=0.1).contains(&peak), "{peak}");
    }

    /// Guards: regression: a tool that stalls after its first byte ends
    /// the measurement at the deadline instead of holding it for good.
    #[test]
    fn output_drained_within_deadline() {
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let writing = std::thread::spawn(move || writer.write_all(&vec![0; 200_000]));
        assert_eq!(drain(&mut reader, Duration::from_secs(5)), Ok(()));
        writing.join().unwrap().unwrap();

        let (mut reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"x").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            sender
                .send(drain(&mut reader, Duration::from_millis(200)))
                .unwrap();
        });
        let drained = receiver.recv_timeout(Duration::from_secs(5));
        drop(writer);
        assert!(matches!(drained, Ok(Err(_))), "{drained:?}");

        // A byte every 100 ms for 2 s does not move a 300 ms deadline: it
        // bounds the run, not each read.
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let trickle = std::thread::spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(100));
                if writer.write_all(b"x").is_err() {
                    return;
                }
            }
        });
        let started = Instant::now();
        let drained = drain(&mut reader, Duration::from_millis(300));
        let took = started.elapsed();
        drop(reader);
        trickle.join().unwrap();
        assert!(drained.is_err(), "{drained:?}");
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    /// Oracle: proc(5), where utime and stime are fields 14 and 15 and the
    /// command name may hold spaces and parentheses. This process has run.
    #[test]
    fn cpu_seconds_read_from_proc() {
        let mut spin = 0_u64;
        while cpu_seconds(std::process::id()).unwrap() == 0.0 {
            spin = spin.wrapping_add(1);
            std::hint::black_box(spin);
        }
        assert!(cpu_seconds(u32::MAX).is_err());
    }
}
