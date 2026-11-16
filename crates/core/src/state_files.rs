//! The per-user state files under `$XDG_CONFIG_HOME/bigsound`, and the
//! bounded read and atomic write every file BigSound keeps goes through.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::adjustments;
use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// The XDG base directory in `$var`, else `~/fallback`. The XDG spec has a
/// relative path in `$var` ignored.
pub(crate) fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into())).join(fallback)
        })
}

/// `$XDG_CONFIG_HOME`, the root under which all of BigSound's per-user
/// state lives.
pub(crate) fn config_base() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

/// Where the person's presets are kept: `$XDG_CONFIG_HOME/bigsound/profiles`.
pub fn user_profiles_dir() -> PathBuf {
    config_base().join("bigsound").join("profiles")
}

/// "0" = processing turned off by the user; absent/anything else = on.
pub(crate) fn enabled_state_path() -> PathBuf {
    config_base().join("bigsound").join("enabled")
}

/// The controls adjusted per listening device (see `adjustments.rs`).
pub fn adjustments_path() -> PathBuf {
    config_base().join("bigsound").join("device-controls.json")
}

/// The adjustments saved at [`adjustments_path`]; none without a file or
/// with one that cannot be read, which is logged. A SOFA head model that
/// is no longer stored plays the default.
pub fn load_adjustments() -> adjustments::Adjustments {
    let path = adjustments_path();
    let mut adjustments =
        load_state(&path, 256 * 1024, adjustments::Adjustments::parse).unwrap_or_default();
    adjustments.map_head_models(|model| model.or_default(&path));
    adjustments
}

/// Most programs remembered; each one is a metadata entry and a line in
/// GetState.
pub const VOICE_PROGRAMS_LIMIT: usize = 64;

/// A program name that fits in the state file, a metadata key and a line
/// of text.
pub fn valid_voice_program(program: &str) -> bool {
    !program.trim().is_empty() && program.len() <= 256 && !program.chars().any(char::is_control)
}

/// The programs whose streams voice cleanup takes, a JSON list.
pub(crate) fn voice_programs_path() -> PathBuf {
    config_base().join("bigsound").join("voice-programs.json")
}

/// The programs saved at `voice-programs.json`, at most
/// [`VOICE_PROGRAMS_LIMIT`] of those [`valid_voice_program`] takes; none
/// without a file or with one that cannot be read, which is logged.
pub fn load_voice_programs() -> BTreeSet<String> {
    let programs: BTreeSet<String> = load_state(&voice_programs_path(), 64 * 1024, |bytes| {
        serde_json::from_slice(bytes)
    })
    .unwrap_or_default();
    programs
        .into_iter()
        .filter(|program| valid_voice_program(program))
        .take(VOICE_PROGRAMS_LIMIT)
        .collect()
}

/// Save `programs`, which [`load_voice_programs`] reads.
///
/// # Errors
///
/// When the file cannot be written.
pub fn save_voice_programs(programs: &BTreeSet<String>) -> Result<()> {
    let path = voice_programs_path();
    atomic_write(&path, serde_json::to_string(programs)?.as_bytes(), false)
        .with_context(|| format!("writing {}", path.display()))
}

/// The saved on/off choice; on without a file, or with one that cannot be
/// read, which is logged.
pub fn load_enabled() -> bool {
    load_state(&enabled_state_path(), 16, |bytes| {
        Ok::<_, std::convert::Infallible>(String::from_utf8_lossy(bytes).trim() != "0")
    })
    .unwrap_or(true)
}

/// Save the on/off choice, which [`load_enabled`] reads.
///
/// # Errors
///
/// When the file cannot be written.
pub fn save_enabled(enabled: bool) -> Result<()> {
    atomic_write(
        &enabled_state_path(),
        if enabled { b"1\n" } else { b"0\n" },
        false,
    )
    .context("persisting on/off state")
}

/// The state file at `path` as `parse` reads it. `None` when there is no
/// file, or when it cannot be read or parsed, which is logged.
pub(crate) fn load_state<T, E: std::fmt::Display>(
    path: &std::path::Path,
    limit: usize,
    parse: impl FnOnce(&[u8]) -> Result<T, E>,
) -> Option<T> {
    let result = match read_regular_file(path, limit) {
        Ok(bytes) => parse(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = &result {
        eprintln!("bigsound-daemon: ignoring {}: {e}", path.display());
    }
    result.ok()
}

/// Bounded, non-blocking read of a regular file; do not follow symlinks.
pub(crate) fn read_regular_file(path: &std::path::Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    read_bounded(file, limit)
}

/// The contents of `file`, which every caller opens with its own flags:
/// `InvalidInput` when it is not a regular file (a directory, FIFO, socket
/// or device), `FileTooLarge` past `limit` bytes, even when it grows while
/// read.
///
/// # Errors
///
/// Those above, and when reading fails.
pub fn read_bounded(file: std::fs::File, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read};
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "not a regular file"));
    }
    let too_large = || {
        Error::new(
            ErrorKind::FileTooLarge,
            format!("larger than {limit} bytes"),
        )
    };
    if metadata.len() > limit as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Write beside the destination, creating its directory, and rename:
/// crashes cannot leave a torn file. `durable` also flushes it to disk
/// before returning, for files the user saved; program state (choices,
/// history, adjustments) skips that and may lose its last change in a
/// crash. A link at `path` is replaced, never followed.
///
/// # Errors
///
/// When the directory cannot be created, or writing, flushing or renaming
/// fails; the temporary file is removed then.
pub fn atomic_write(path: &std::path::Path, data: &[u8], durable: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(data)?;
        if durable {
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        if durable {
            std::fs::File::open(path.parent().unwrap_or(std::path::Path::new(".")))?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_link_itself() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir =
            std::env::temp_dir().join(format!("bigsound-persistence-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("profile.json");
        let victim = dir.join("unrelated.json");
        std::fs::write(&victim, b"unchanged").unwrap();
        symlink(&victim, &target).unwrap();
        atomic_write(&target, b"first", true).unwrap();
        atomic_write(&target, b"second", false).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
        assert_eq!(std::fs::read(&victim).unwrap(), b"unchanged");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bounded_read_refuses_links_and_oversize() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("bigsound-read-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("profile.json");
        std::fs::write(&path, b"data").unwrap();
        assert_eq!(read_regular_file(&path, 4).unwrap(), b"data");
        assert!(read_regular_file(&path, 3).is_err());
        let link = dir.join("link.json");
        symlink(&path, &link).unwrap();
        assert!(read_regular_file(&link, 10).is_err());
        assert!(read_regular_file(&dir, 10).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
