//! Every program the command and the window start and read, but the head
//! model builder (see [`crate::heads`]): run untranslated, within a time
//! and an output bound, so a stalled audio server or a program that hangs
//! cannot hang the command or a worker of the window. It blocks: run it off
//! any main loop.

use crate::state::printable;
use std::ffi::OsStr;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// The microphone app's command line, which keeps the microphones' and the
/// Voz filter's settings.
pub const MICROPHONE_CLI: &str = "biglinux-microphone-cli";

/// What a program may print on stdout: `pw-dump` of a busy graph fits.
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// What is kept of its stderr.
const ERROR_LIMIT: usize = 64 * 1024;

/// Why [`output`] has no output to give.
#[derive(Debug)]
pub enum ToolError {
    /// It did not start; [`std::io::ErrorKind::NotFound`] when there is no
    /// such program.
    Start(std::io::Error),
    /// It ran and exited unsuccessfully: its exit status, `None` when a
    /// signal ended it, and what it said on stderr, trimmed and without
    /// control characters.
    Exit {
        /// The exit status.
        status: Option<i32>,
        /// What it said.
        said: String,
    },
    /// It passed the time or the output bound, or a pipe failed.
    Bound(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Start(e) => write!(f, "{e}"),
            ToolError::Exit { said, .. } | ToolError::Bound(said) => f.write_str(said),
        }
    }
}

impl std::error::Error for ToolError {}

/// The BigSound program `name` beside the running executable, by absolute
/// path and without a `PATH` lookup. Every BigSound program is installed in
/// one directory (`/usr/bin`, or `~/.local/bin` by `install.sh`) and built
/// into one (`target/release`), so the window, the command and the tests
/// all find it there.
///
/// # Errors
///
/// [`crate::Error::Failed`] when the running executable cannot be found.
pub fn beside(name: &str) -> Result<std::path::PathBuf, crate::Error> {
    let running = std::env::current_exe()
        .map_err(|e| crate::Error::Failed(format!("finding the running program: {e}")))?;
    // A program replaced while it runs reads as "bigsound-app (deleted)":
    // its file name goes either way.
    Ok(running.with_file_name(name))
}

/// What `program` prints on stdout, run with `args` and `LC_ALL=C` within
/// `timeout` and 4 MiB. Past the time it is killed and reaped.
///
/// # Errors
///
/// [`ToolError`]: it does not start, exits unsuccessfully, or passes a
/// bound.
pub fn output(
    program: impl AsRef<OsStr>,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, ToolError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the owner the ban names: every bounded program run starts here"
    )]
    let mut command = Command::new(program);
    let mut child = command
        .args(args)
        .env("LC_ALL", "C")
        .env_remove("LANGUAGE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(ToolError::Start)?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        unreachable!("both pipes were asked for");
    };
    let stdout = capture_pipe(stdout, OUTPUT_LIMIT);
    let stderr = capture_pipe(stderr, ERROR_LIMIT);
    let deadline = Instant::now() + timeout;
    let received = captured_by(&stdout, deadline, timeout)
        .and_then(|out| Ok((out, captured_by(&stderr, deadline, timeout)?)));
    if received.is_err() {
        // It may still run, blocked on a full pipe or a silent server. An
        // error here means it already exited, which `wait` collects.
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| ToolError::Bound(e.to_string()))?;
    let (stdout, stderr) = received.map_err(ToolError::Bound)?;
    if !status.success() {
        return Err(ToolError::Exit {
            status: status.code(),
            said: printable(String::from_utf8_lossy(&stderr).trim()),
        });
    }
    Ok(stdout)
}

/// What `pipe` delivers until it closes, read on a thread of its own so
/// two pipes drain at once; an error once it passes `limit` bytes.
fn capture_pipe(
    pipe: impl Read + Send + 'static,
    limit: usize,
) -> Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = match pipe.take(limit as u64 + 1).read_to_end(&mut bytes) {
            Ok(_) if bytes.len() > limit => Err(format!("printed more than {limit} bytes")),
            Ok(_) => Ok(bytes),
            Err(e) => Err(e.to_string()),
        };
        // The receiver is gone only once the caller gave up on the run.
        let _ = tx.send(result);
    });
    rx
}

/// What `rx` delivers before `deadline`, which is `timeout` after the start.
fn captured_by(
    rx: &Receiver<Result<Vec<u8>, String>>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| format!("no answer within {} s", timeout.as_secs()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_capture_stops_past_limit() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let at_limit = capture_pipe(std::io::Cursor::new(vec![b'x'; 4]), 4);
        assert_eq!(
            captured_by(&at_limit, deadline, Duration::from_secs(1)),
            Ok(vec![b'x'; 4])
        );
        let past_limit = capture_pipe(std::io::Cursor::new(vec![b'x'; 5]), 4);
        assert!(captured_by(&past_limit, deadline, Duration::from_secs(1)).is_err());
    }
}
