//! Conservative migration of application-owned configuration files.
//!
//! Never migrate a generic PipeWire configuration by filename. A hard link
//! creates a backup without replacing an existing backup; only then may the
//! old directory entry be removed. Unknown files and symlinks are left alone.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) fn archive(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => archive_as_seen(path, &metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Archive `path` as `metadata` saw it; a file that has replaced it since
/// stays where it is.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: the directory just written into, opened to flush it"
)]
fn archive_as_seen(path: &Path, metadata: &std::fs::Metadata) -> io::Result<()> {
    if !metadata.file_type().is_file() {
        return Err(io::Error::other(
            "legacy path is not a regular file; left unchanged",
        ));
    }
    let Some(name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing filename",
        ));
    };
    let mut backup_name = name.to_os_string();
    backup_name.push(".biglinux-backup");
    let backup = path.with_file_name(backup_name);
    // Both entries are in the same directory/filesystem. hard_link is an
    // atomic create-if-absent, unlike rename, which could overwrite a backup.
    match std::fs::hard_link(path, &backup) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let saved = std::fs::symlink_metadata(&backup)?;
            if !same_regular_file(metadata, &saved) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "a different legacy backup exists; both files were left unchanged",
                ));
            }
            // Resume after a crash between linking and unlinking.
        }
        Err(error) => return Err(error),
    }
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    // Moved aside, then checked, rather than checked, then removed: a file
    // renamed over `path` between a check and the removal would be lost,
    // and Linux removes no entry by descriptor.
    // Never over another file: one left by a migration whose put-back found
    // the path taken holds data of its own.
    let aside = path.with_added_extension("biglinux-migrating");
    big_os_kit::file_io::rename_no_replace(path, &aside)?;
    let moved = std::fs::symlink_metadata(&aside)?;
    if !same_regular_file(metadata, &moved) {
        // Put back without replacing what may have taken the path since.
        std::fs::hard_link(&aside, path)?;
        std::fs::remove_file(&aside)?;
        return Err(io::Error::other(
            "legacy configuration changed during migration",
        ));
    }
    std::fs::remove_file(&aside)?;
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    log::info!(
        "pipeline: preserved legacy configuration at {}",
        backup.display()
    );
    Ok(())
}

fn same_regular_file(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    left.is_file() && right.is_file() && left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    #[test]
    fn migration_keeps_a_recoverable_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        std::fs::write(&path, "user edits\n").unwrap();
        archive(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("biglinux.conf.biglinux-backup")).unwrap(),
            "user edits\n"
        );
        archive(&path).unwrap();
    }

    /// A file left aside by an earlier migration is never replaced.
    #[test]
    fn earlier_aside_file_survives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        let aside = dir.path().join("biglinux.conf.biglinux-migrating");
        std::fs::write(&path, "user edits").unwrap();
        std::fs::write(&aside, "kept aside").unwrap();
        assert!(archive(&path).is_err());
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "kept aside");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "user edits");
    }

    #[test]
    fn migration_never_overwrites_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        let backup = dir.path().join("biglinux.conf.biglinux-backup");
        std::fs::write(&path, "new user edits").unwrap();
        std::fs::write(&backup, "original backup").unwrap();
        assert!(archive(&path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new user edits");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "original backup");
    }

    #[test]
    fn interrupted_migration_resumes_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        let backup = dir.path().join("biglinux.conf.biglinux-backup");
        std::fs::write(&path, "original edits").unwrap();
        std::fs::hard_link(&path, &backup).unwrap();
        archive(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "original edits");
    }

    /// A crash left the backup linked; the person then wrote a new file in
    /// its place before the migration ran again, which keeps the new file.
    #[test]
    fn file_replaced_during_migration_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        let backup = dir.path().join("biglinux.conf.biglinux-backup");
        std::fs::write(&path, "original edits").unwrap();
        std::fs::hard_link(&path, &backup).unwrap();
        let seen = std::fs::symlink_metadata(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "newer edits").unwrap();
        assert!(archive_as_seen(&path, &seen).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer edits");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "original edits");
    }

    #[test]
    fn backup_symlink_is_no_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("biglinux.conf");
        let backup = dir.path().join("biglinux.conf.biglinux-backup");
        std::fs::write(&path, "original edits").unwrap();
        std::os::unix::fs::symlink(&path, &backup).unwrap();
        assert!(archive(&path).is_err());
        assert!(path.exists());
        assert!(backup.is_symlink());
    }

    #[test]
    fn migration_never_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("personal.conf");
        let link = dir.path().join("biglinux.conf");
        std::fs::write(&target, "personal configuration").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(archive(&link).is_err());
        assert!(link.is_symlink());
        assert!(
            std::fs::symlink_metadata(dir.path().join("biglinux.conf.biglinux-backup")).is_err(),
            "a link was archived"
        );
        assert_eq!(
            std::fs::read_to_string(target).unwrap(),
            "personal configuration"
        );
    }
}
