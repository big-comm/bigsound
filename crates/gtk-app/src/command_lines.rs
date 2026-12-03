//! The lines a command of the microphone app prints while it runs, read as
//! they arrive, and what it said on stderr once it ends.
use gtk::prelude::*;
use gtk::{gio, glib};

/// The longest line taken: the commands' steps are short.
const LINE_LIMIT: usize = 4096;

/// What is read of a command's stderr.
const STDERR_LIMIT: usize = 64 * 1024;

/// The complete lines of output that arrive in pieces.
#[derive(Default)]
struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    /// The lines `bytes` complete; `None` once a line passes
    /// [`LINE_LIMIT`].
    fn push(&mut self, bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if line.len() > LINE_LIMIT {
                return None;
            }
            lines.push(line);
        }
        (self.pending.len() <= LINE_LIMIT).then_some(lines)
    }
}

/// Give `line` each line `process` prints until its output ends; false when
/// a line passes [`LINE_LIMIT`], which ends the reading there.
pub(crate) async fn read_lines(process: &gio::Subprocess, mut line: impl FnMut(&[u8])) -> bool {
    let Some(stdout) = process.stdout_pipe() else {
        return true;
    };
    let mut lines = Lines::default();
    loop {
        let bytes = match stdout
            .read_bytes_future(LINE_LIMIT, glib::Priority::DEFAULT)
            .await
        {
            Ok(bytes) if !bytes.is_empty() => bytes,
            _ => return true,
        };
        let Some(complete) = lines.push(&bytes) else {
            return false;
        };
        for each in &complete {
            line(each);
        }
    }
}

/// What `process` says on stderr, its first [`STDERR_LIMIT`] bytes, read to
/// the end from now on beside its stdout: a full stderr pipe would stop the
/// process before its stdout ends.
pub(crate) fn drain_stderr(process: &gio::Subprocess) -> glib::JoinHandle<String> {
    let pipe = process.stderr_pipe();
    glib::spawn_future_local(async move {
        let Some(pipe) = pipe else {
            return String::new();
        };
        let mut said = Vec::new();
        while let Ok(bytes) = pipe
            .read_bytes_future(STDERR_LIMIT, glib::Priority::DEFAULT)
            .await
            && !bytes.is_empty()
        {
            let room = STDERR_LIMIT.saturating_sub(said.len());
            said.extend_from_slice(&bytes[..bytes.len().min(room)]);
        }
        String::from_utf8_lossy(&said).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines arrive whole whatever the pieces; one past the limit, ended or
    /// not, stops the reading.
    #[test]
    fn lines_split_and_capped() {
        let mut lines = Lines::default();
        assert_eq!(lines.push(b"{\"step\":"), Some(vec![]));
        assert_eq!(
            lines.push(b"\"preparing\"}\n{\"a\":1}\n{"),
            Some(vec![
                b"{\"step\":\"preparing\"}\n".to_vec(),
                b"{\"a\":1}\n".to_vec()
            ])
        );
        let long = vec![b'x'; LINE_LIMIT + 1];
        assert_eq!(Lines::default().push(&long), None);
        let mut ended = long;
        ended.push(b'\n');
        assert_eq!(Lines::default().push(&ended), None);
        let mut at_limit = vec![b'x'; LINE_LIMIT - 1];
        at_limit.push(b'\n');
        assert_eq!(Lines::default().push(&at_limit), Some(vec![at_limit]));
    }
}
