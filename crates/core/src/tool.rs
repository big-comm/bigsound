//! Every program the command and the window start and read, but the head
//! model builder (see [`crate::heads`]): run untranslated, within a time
//! and an output bound, so a stalled audio server or a program that hangs
//! cannot hang the command or a worker of the window. It blocks: run it off
//! any main loop.

use crate::state::printable;
use big_os_kit::subprocess::{BigSubprocessError, BigSubprocessSpec};
use std::ffi::OsStr;
use std::time::Duration;

/// The microphone app's command line, which keeps the microphones' and the
/// Voice filter's settings.
pub const MICROPHONE_CLI: &str = "biglinux-microphone-cli";

/// What a program may print on stdout: `pw-dump` of a busy graph fits.
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// What is kept of its stderr when it fails.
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
    /// It passed the time or the output bound, a pipe failed, or its
    /// arguments were refused.
    Bound(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Start(e) => write!(f, "{e}"),
            // A program that fails without a word still says how it ended.
            ToolError::Exit { status, said } if said.is_empty() => match status {
                Some(code) => write!(f, "ended with status {code}"),
                None => f.write_str("ended by a signal"),
            },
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
/// `timeout` and 4 MiB, in a process group of its own. Past the time the
/// group is killed and the program reaped.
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
    let ran = BigSubprocessSpec::builder()
        .program(program.as_ref())
        .args(args)
        .env("LC_ALL", "C")
        // gettext reads no LANGUAGE in the C locale; empty is unset to it.
        .env("LANGUAGE", "")
        .timeout(timeout)
        .unix_process_group(true)
        .build()
        .run();
    let output = match ran {
        Ok(output) => output,
        Err(BigSubprocessError::Spawn(e)) => return Err(ToolError::Start(e)),
        Err(BigSubprocessError::Timeout) => {
            return Err(ToolError::Bound(format!(
                "no answer within {} s",
                timeout.as_secs()
            )));
        }
        Err(e) => return Err(ToolError::Bound(e.to_string())),
    };
    if output.stdout_truncated || output.stdout.len() > OUTPUT_LIMIT {
        return Err(ToolError::Bound(format!(
            "printed more than {OUTPUT_LIMIT} bytes"
        )));
    }
    if !output.status.success() {
        let said = &output.stderr[..output.stderr.len().min(ERROR_LIMIT)];
        return Err(ToolError::Exit {
            status: output.status.code(),
            said: printable(String::from_utf8_lossy(said).trim()),
        });
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// A program that fails without a word is told by how it ended.
    #[test]
    fn silent_failure_says_how_it_ended() {
        for (script, told) in [
            ("exit 3", "ended with status 3"),
            ("kill -TERM $$", "ended by a signal"),
            ("echo ' no such file ' >&2; exit 1", "no such file"),
        ] {
            let error = output("sh", &["-c", script], WAIT).expect_err(script);
            assert_eq!(error.to_string(), told, "{script}");
        }
    }

    /// A program past its time bound is killed with what it started: a
    /// child still holding the output pipe would keep the reading open.
    #[test]
    fn hung_program_killed_at_its_bound() {
        let started = std::time::Instant::now();
        let error = output("sh", &["-c", "sleep 30; :"], Duration::from_millis(100))
            .expect_err("sleeps past its bound");
        assert!(matches!(error, ToolError::Bound(_)), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "returned after {:?}",
            started.elapsed()
        );
    }

    /// Oracle: `head -c` prints exactly the bytes it is given.
    #[test]
    fn output_bounded_at_limit() {
        let at_limit = OUTPUT_LIMIT.to_string();
        let printed = output("head", &["-c", &at_limit, "/dev/zero"], WAIT).unwrap();
        assert_eq!(printed.len(), OUTPUT_LIMIT);
        let past_limit = (OUTPUT_LIMIT + 1).to_string();
        let error = output("head", &["-c", &past_limit, "/dev/zero"], WAIT)
            .expect_err("prints past the limit");
        assert!(matches!(error, ToolError::Bound(_)), "{error:?}");
    }
}
