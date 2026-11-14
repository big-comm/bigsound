//! Bound subprocess time and output: a stalled audio server must not hang D-Bus.
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(2);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

/// An audio tool with untranslated output: `pactl` passes its JSON event
/// names through gettext, and the daemon parses what these tools print.
pub fn tool(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").env_remove("LANGUAGE");
    command
}

pub trait BoundedCommand {
    fn bounded_output(&mut self) -> io::Result<Output>;
    /// For a tool that waits on something itself, such as a service starting.
    fn bounded_output_within(&mut self, timeout: Duration) -> io::Result<Output>;
}

impl BoundedCommand for Command {
    fn bounded_output(&mut self) -> io::Result<Output> {
        run(self, TIMEOUT, OUTPUT_LIMIT)
    }

    fn bounded_output_within(&mut self, timeout: Duration) -> io::Result<Output> {
        run(self, timeout, OUTPUT_LIMIT)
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

/// Run a long-lived monitor and hand each output line to `on_line`,
/// starting it again when it exits (PipeWire restarts take it down). The
/// wait between runs doubles up to 30 s while runs keep ending quickly.
pub fn follow_lines(mut command: impl FnMut() -> Command, mut on_line: impl FnMut(&str)) {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    const LINE_LIMIT: u64 = 64 * 1024;
    const FIRST_WAIT: Duration = Duration::from_secs(1);
    let mut wait = FIRST_WAIT;
    loop {
        let started = Instant::now();
        let mut command = command();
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
                let _ = child.kill();
                let _ = child.wait();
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
    #[test]
    fn captures_stdout_stderr_and_exit_status() {
        let out = run(
            Command::new("sh").args(["-c", "printf hello; printf error >&2; exit 7"]),
            TIMEOUT,
            100,
        )
        .unwrap();
        assert_eq!(out.stdout, b"hello");
        assert_eq!(out.stderr, b"error");
        assert_eq!(out.status.code(), Some(7));
    }
    #[test]
    fn terminates_stalled_command_and_its_pipe_holders() {
        let start = Instant::now();
        let err = run(
            Command::new("sh").args(["-c", "sleep 10 & wait"]),
            Duration::from_millis(100),
            100,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn rejects_excessive_output_without_deadlock() {
        let err = run(
            Command::new("head").args(["-c", "1000000", "/dev/zero"]),
            TIMEOUT,
            100,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeds limit"));
    }
    #[test]
    fn times_out_on_pipe_left_open() {
        let err = run(
            Command::new("sh").args(["-c", "sleep 10 &"]),
            Duration::from_millis(100),
            100,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "audio command pipe timed out");
    }
}
