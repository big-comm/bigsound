//! The watch on the plugins' fault files (see [`bigsound_core::faults`]).

use anyhow::{Context, Result};
use std::path::Path;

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
