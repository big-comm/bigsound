//! Every program the daemon starts goes through here: its time and output
//! are bounded, so a stalled audio server cannot hang D-Bus, and it inherits
//! no descriptor besides its standard streams.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use anyhow::{bail, Context, Result};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How long an audio tool may take.
pub const TIMEOUT: Duration = Duration::from_secs(2);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

/// An audio tool with untranslated output: `pactl` passes its JSON event
/// names through gettext, and the daemon parses what these tools print.
pub fn tool(program: &str) -> Command {
    let mut command = program_command(program);
    command.env("LC_ALL", "C").env_remove("LANGUAGE");
    command
}

/// `program` with nothing set yet; only this module and the head model
/// builder, which starts the daemon's own executable, make one.
#[expect(
    clippy::disallowed_methods,
    reason = "the owner of every program the daemon starts"
)]
pub fn program_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(program)
}

/// Mark every descriptor above stderr close-on-exec in the child, so it
/// cannot reach a file, socket or descriptor received over D-Bus that the
/// daemon holds without `O_CLOEXEC`. Marking instead of closing keeps
/// open the pipe on which the standard library reports a failed `exec`.
fn close_inherited_fds(command: &mut Command) {
    // SAFETY: the closure runs in the child between fork and exec, where
    // only async-signal-safe calls are allowed: close_range is a system
    // call that touches only the child's descriptor table, and
    // `last_os_error` reads errno without allocating.
    unsafe {
        command.pre_exec(|| {
            let flags = libc::CLOSE_RANGE_CLOEXEC as libc::c_int;
            if libc::close_range(3, libc::c_uint::MAX, flags) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
}

/// Run `command` with its output captured, killing it and the processes it
/// started once `timeout` passes.
pub fn output(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    run(command, timeout, OUTPUT_LIMIT)
}

/// [`output`] for a tool whose exit status and output say whether it
/// worked: an error names the command and carries what it said, on stderr
/// or else on stdout.
pub fn checked_output(command: &mut Command, timeout: Duration) -> Result<Output> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = output(command, timeout).with_context(|| format!("running {program}"))?;
    if !output.status.success() {
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .collect();
        bail!("{program} {} failed: {}", args.join(" "), said(&output));
    }
    Ok(output)
}

/// What a tool printed about its failure: stderr, else stdout, without the
/// `error: ` many tools start it with.
pub fn said(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = match stderr.trim() {
        "" => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        stderr => stderr.to_string(),
    };
    match text.strip_prefix("error: ") {
        Some(rest) => rest.to_string(),
        None => text,
    }
}

fn capture(
    mut pipe: impl Read + Send + 'static,
    limit: usize,
) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.by_ref().take(limit as u64 + 1).read_to_end(&mut bytes);
        if bytes.len() > limit {
            // Drain concurrently so a chatty subprocess cannot deadlock on a full pipe.
            let _ = io::copy(&mut pipe, &mut io::sink());
            let _ = tx.send(Err(io::Error::other("subprocess output exceeds limit")));
        } else {
            let _ = tx.send(result.map(|_| bytes));
        }
    });
    rx
}

/// What `rx` delivers before `deadline`.
fn receive<T>(rx: &mpsc::Receiver<io::Result<T>>, deadline: Instant, what: &str) -> io::Result<T> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("audio command {what}")))?
}

fn run(cmd: &mut Command, timeout: Duration, limit: usize) -> io::Result<Output> {
    let deadline = Instant::now() + timeout;
    close_inherited_fds(cmd);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    let stdout = capture(child.stdout.take().expect("piped stdout"), limit);
    let stderr = capture(child.stderr.take().expect("piped stderr"), limit);
    let (tx, exit) = mpsc::channel();
    thread::spawn(move || {
        let exited = loop {
            // SAFETY: `info` is a writable siginfo_t. WNOWAIT leaves the child
            // unreaped, so `pid` keeps naming it and its group until `run`
            // reaps it.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let flags = libc::WEXITED | libc::WNOWAIT;
            if unsafe { libc::waitid(libc::P_PID, pid, &mut info, flags) } == 0 {
                break Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                break Err(e);
            }
        };
        let _ = tx.send(exited);
    });
    let received = receive(&exit, deadline, "timed out").and_then(|()| {
        Ok((
            receive(&stdout, deadline, "pipe timed out")?,
            receive(&stderr, deadline, "pipe timed out")?,
        ))
    });
    if received.is_err() {
        // SAFETY: the child leads its own process group (`process_group(0)`)
        // and is not reaped before this point, so `pid` still names that
        // group. Kill it, including helpers holding our pipes open.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let status = child.wait();
    let (stdout, stderr) = received?;
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

/// The run of a monitor [`follow_lines`] keeps going, which another thread
/// ends to have it started again.
#[derive(Default)]
pub struct Monitor(Mutex<Option<Child>>);

impl Monitor {
    /// End the monitor's run; [`follow_lines`] starts the next one.
    pub fn restart(&self) {
        if let Some(child) = self.running().as_mut() {
            let _ = child.kill();
        }
    }

    fn running(&self) -> MutexGuard<'_, Option<Child>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Run a long-lived monitor and hand each output line to `on_line`,
/// starting it again when it exits (PipeWire restarts take it down) or
/// `monitor` ends it. The wait between runs doubles up to 30 s while runs
/// keep ending quickly.
pub fn follow_lines(
    monitor: &Monitor,
    mut command: impl FnMut() -> Command,
    mut on_line: impl FnMut(&str),
) {
    const LINE_LIMIT: u64 = 64 * 1024;
    const FIRST_WAIT: Duration = Duration::from_secs(1);
    let mut wait = FIRST_WAIT;
    loop {
        let started = Instant::now();
        let mut command = command();
        close_inherited_fds(&mut command);
        match command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                // Events may have been missed while it was not running.
                on_line("");
                let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
                *monitor.running() = Some(child);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match reader
                        .by_ref()
                        .take(LINE_LIMIT)
                        .read_until(b'\n', &mut line)
                    {
                        Ok(0) | Err(_) => break,
                        Ok(_) => on_line(&String::from_utf8_lossy(&line)),
                    }
                }
                let child = monitor.running().take();
                if let Some(mut child) = child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            Err(e) => eprintln!(
                "bigsound-daemon: cannot run {:?}: {e}",
                command.get_program()
            ),
        }
        if started.elapsed() >= Duration::from_secs(30) {
            wait = FIRST_WAIT;
        }
        thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = tool("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn captures_stdout_stderr_and_exit_status() {
        let out = run(
            &mut sh("printf hello; printf error >&2; exit 7"),
            TIMEOUT,
            100,
        )
        .unwrap();
        assert_eq!(out.stdout, b"hello");
        assert_eq!(out.stderr, b"error");
        assert_eq!(out.status.code(), Some(7));
    }

    /// Whether process `pid` has ended: gone, or a zombie nobody reaped yet.
    fn ended(pid: &str) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            // The state follows the parenthesized command name.
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z')),
        }
    }

    #[test]
    fn stalled_command_group_is_killed() {
        let dir = std::env::temp_dir().join(format!("bigsound-group-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let pid_file = dir.join("pid");
        let start = Instant::now();
        let err = run(
            &mut sh(&format!(
                "sleep 30 & echo $! > '{}'; wait",
                pid_file.display()
            )),
            Duration::from_millis(300),
            100,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid.trim();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ended(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(ended(pid), "background sleep {pid} outlived the timeout");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_excessive_output_without_deadlock() {
        let mut command = tool("head");
        command.args(["-c", "1000000", "/dev/zero"]);
        let err = run(&mut command, TIMEOUT, 100).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn times_out_on_pipe_left_open() {
        let err = run(&mut sh("sleep 10 &"), Duration::from_millis(100), 100).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn child_inherits_no_extra_descriptors() {
        // Opened without O_CLOEXEC, as zbus receives descriptors.
        let path = std::ffi::CString::new("/dev/null").unwrap();
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY) };
        assert!(fd > 2);
        let out = run(
            &mut sh(&format!("test -e /proc/self/fd/{fd}")),
            TIMEOUT,
            100,
        );
        // SAFETY: `fd` was opened above and is closed once.
        unsafe { libc::close(fd) };
        assert_eq!(out.unwrap().status.code(), Some(1), "fd {fd} leaked");
    }

    #[test]
    fn failure_names_command_and_reason() {
        let error = checked_output(&mut sh("echo 'error: no server' >&2; exit 1"), TIMEOUT)
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "sh -c echo 'error: no server' >&2; exit 1 failed: no server"
        );
        let output = checked_output(&mut sh("printf ok"), TIMEOUT).unwrap();
        assert_eq!(output.stdout, b"ok");
    }
}
