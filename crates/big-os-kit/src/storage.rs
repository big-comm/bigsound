// SPDX-License-Identifier: MIT

//! Atomic file replacement for BigLinux apps.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically write `bytes` to `path`: write a uniquely-named sibling temp file,
/// `fsync` it, then rename it over the target. A crash mid-write leaves the
/// previous contents intact (a plain `fs::write` truncates first). The temp file
/// is created in the target's parent directory so the rename stays within one
/// filesystem (a cross-filesystem rename fails). Creates the parent dir if
/// missing.
///
/// Blocking: keep it off a GUI main loop so a slow or network filesystem cannot
/// stall the window.
///
/// NOTE: the rename installs a *new* inode, so the result carries the temp
/// file's permissions/owner (default umask), not the previous file's, and any
/// hard links to the old inode are left pointing at the old contents. Right for
/// config/state and fresh files; for editing a user document whose mode must be
/// preserved, write in place instead.
///
/// # Errors
/// Returns the underlying [`std::io::Error`] from the dir create, temp write,
/// `fsync`, or rename.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "store".to_string());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let temporary_write_path = parent.join(format!(".{name}.tmp.{pid}.{seq}"));
    {
        let mut file = fs::File::create(&temporary_write_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    match fs::rename(&temporary_write_path, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temporary_write_path);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn storage_test_path(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let pid = std::process::id();
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        p.push(format!("big-app-kit-storage-test-{pid}-{seq}-{name}.json"));
        p
    }

    #[test]
    fn atomic_write_creates_file_with_exact_bytes() {
        let path = storage_test_path("atomic-create");
        atomic_write(&path, b"hello\0world").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"hello\0world");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn atomic_write_overwrites_and_leaves_no_temp() {
        let path = storage_test_path("atomic-overwrite");
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second-longer").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second-longer");
        // The sibling temp file (`.<name>.tmp.<pid>.<seq>`) must be renamed away,
        // not left behind.
        let parent = path.parent().unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let stray: Vec<_> = fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(&format!(".{name}.tmp."))
            })
            .collect();
        assert!(stray.is_empty(), "temp file left behind: {stray:?}");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn atomic_write_creates_missing_parent_dirs() {
        let base = std::env::temp_dir().join(format!(
            "bigosk-mkdir-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let raw = base.join("c").join("d").join("blob.bin");
        atomic_write(&raw, b"xyz").unwrap();
        assert_eq!(fs::read(&raw).unwrap(), b"xyz");
        let _ = fs::remove_dir_all(&base);
    }
}
