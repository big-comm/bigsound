//! Runtime services that bridge the domain model to the PipeWire graph.
//!
//! The domain layer (`crate::config`, `crate::pipeline`) is pure data: it
//! computes what *should* be on disk and describes the filter graph we
//! *want*. This module hosts the moving parts that make those intentions
//! real: talking to the PipeWire daemon, loading / unloading modules,
//! watching the graph for new application streams, and forwarding live
//! parameter updates.

/// PipeWire's recorder, which the services run by this path alone.
const PW_CAT: &str = "/usr/bin/pw-cat";

/// The node properties that keep a recording on the microphone it names:
/// never another when that one goes, and never moved by the session.
const PINNED: &str = "node.dont-fallback=true node.dont-reconnect=true node.dont-move=true";

/// `pw-cat` recording `microphone` to its standard output, raw f32 mono at
/// `rate`, as node `name` pinned to that microphone.
fn recording(microphone: &str, rate: u32, name: &str) -> big_os_kit::subprocess::BigSubprocessSpec {
    use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};
    BigSubprocessSpec::builder()
        .program(PW_CAT)
        .args([
            "--record",
            "--raw",
            &format!("--rate={rate}"),
            "--channels=1",
            "--format=f32",
            "--target",
            microphone,
            "-P",
            &format!("{{ node.name={name} {PINNED} }}"),
            "-",
        ])
        .stdout(BigSubprocessOutputMode::Capture)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([PW_CAT])
        .build()
}

pub mod audio_monitor;
pub mod listen_back;
pub mod pipewire;

pub mod microphone;

/// The microphones' entries published into BigSound's mirror.
pub mod mirror;

/// Shared verified apply path for all application surfaces.
pub mod reconcile;

pub mod latency;
pub mod profiles;

/// VoxLock's recorded voice and whether VoxLock can run here.
pub mod voice_print;

/// Whether `fd` has data or hung up before `timeout`; a signal does not end
/// the wait early.
pub(crate) fn poll_readable(
    fd: std::os::fd::RawFd,
    timeout: std::time::Duration,
) -> std::io::Result<bool> {
    let started = std::time::Instant::now();
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        let millis = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLHUP,
            revents: 0,
        };
        // SAFETY: descriptor is one initialized pollfd and remains valid for
        // the call; fd is borrowed from a live stream, never closed here.
        let result = unsafe { libc::poll(&raw mut descriptor, 1, millis) };
        if result >= 0 {
            return Ok(result > 0);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
        if started.elapsed() >= timeout {
            return Ok(false);
        }
    }
}
