//! The plugins' fault files (see `ladspa-wrapper`): a failed instance keeps
//! one in `$XDG_RUNTIME_DIR/bigsound/faults` until its graph reloads.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::state_files::read_regular_file;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// One file per failed instance, `<pid>-<instance>`, holding the plugin
/// label.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("bigsound/faults"))
}

/// The labels of the failed plugin instances in `dir` whose process still
/// runs, sorted. The files of processes that are gone are removed, before
/// another process can take their id.
pub fn read(dir: &Path) -> Vec<String> {
    let (faults, stale) = scan(dir);
    for file in stale {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("bigsound-daemon: removing {}: {e}", file.display());
            }
            _ => {}
        }
    }
    faults
}

/// The modules plugin `labels` name, as control names start with them
/// (`big_loud` is `bigloud`), sorted, once each.
pub fn modules(labels: &[String]) -> Vec<String> {
    let mut modules: Vec<String> = labels.iter().map(|label| label.replace('_', "")).collect();
    modules.sort();
    modules.dedup();
    modules
}

/// The labels of the faults of running processes, and the files of
/// processes that are gone.
fn scan(dir: &Path) -> (Vec<String>, Vec<PathBuf>) {
    let (mut faults, mut stale) = (Vec::new(), Vec::new());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (faults, stale);
    };
    for entry in entries.take(1024).flatten() {
        let path = entry.path();
        let pid = entry
            .file_name()
            .to_str()
            .and_then(|name| name.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        match pid {
            Some(pid) if Path::new(&format!("/proc/{pid}")).exists() => {
                let label = read_regular_file(&path, 64)
                    .ok()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .filter(|label| {
                        !label.is_empty() && label.chars().all(|c| c.is_ascii_graphic())
                    })
                    .unwrap_or_else(|| "unknown".into());
                faults.push(label);
            }
            Some(_) => stale.push(path),
            None => {}
        }
    }
    faults.sort();
    (faults, stale)
}

/// Calls `changed` whenever a fault file comes or goes.
pub fn follow(dir: &Path, changed: impl Fn()) -> Result<()> {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: inotify_init1 returns a new descriptor or -1; on success the
    // File owns it and closes it on drop.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("inotify_init1");
    }
    let mut events = unsafe { std::fs::File::from_raw_fd(fd) };
    let mask = libc::IN_CLOSE_WRITE | libc::IN_DELETE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM;
    // SAFETY: `fd` is open and `path` a NUL-terminated string.
    if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), mask) } < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("watching {}", dir.display()));
    }
    let mut buffer = [0_u8; 4096];
    loop {
        events.read(&mut buffer).context("reading inotify events")?;
        changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faults_of_running_processes_count() {
        let dir = std::env::temp_dir().join(format!("bigsound-faults-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let own = std::process::id();
        std::fs::write(dir.join(format!("{own}-55d0")), b"big_loud").unwrap();
        std::fs::write(dir.join(format!("{own}-55e0")), b"").unwrap();
        // Process ids stop below 2^22.
        std::fs::write(dir.join("4294967295-1"), b"big_eq").unwrap();
        std::fs::write(dir.join("notes"), b"big_bass").unwrap();
        assert_eq!(read(&dir), ["big_loud", "unknown"]);
        assert!(!dir.join("4294967295-1").exists(), "stale fault file kept");
        assert!(
            dir.join("notes").exists(),
            "a file that is no fault removed"
        );
        assert_eq!(read(&dir), ["big_loud", "unknown"]);
        let labels = ["big_loud", "unknown", "big_eq", "big_loud"].map(String::from);
        assert_eq!(modules(&labels), ["bigeq", "bigloud", "unknown"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
