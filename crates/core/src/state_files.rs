//! The per-user state files under `$XDG_CONFIG_HOME/bigsound`, the one
//! way they change, and the bounded read and atomic write every file
//! BigSound keeps goes through.
//!
//! Every program that writes the files (the command line, `bigsound sync`
//! at each start of WirePlumber, the window) goes through [`write()`]: it takes an exclusive lock on `.lock`
//! there, reads the files again, applies the change, writes what changed,
//! and has the caller publish the `bigsound-devices` mirror before it lets
//! go. A change from another program between the read and the write waits
//! for the lock, so none undoes another's, and the mirror never lags the
//! files a writer saw.
//!
//! Each JSON file carries a `version`: a file of a newer version than this
//! build knows is refused, and nothing is written. A file without one is
//! read as the current version. `enabled` holds one word, `0` or `1`.

use crate::Error;
use crate::adjustments::Adjustments;
use crate::microphone_chains::{self, MicrophoneChains};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The XDG base directory in `$var`, else `fallback` in the home directory,
/// which GLib takes from `$HOME` or the password database, as the
/// microphone app's `dirs` does. The XDG spec has a relative path in `$var`
/// ignored.
pub(crate) fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(fallback))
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

/// Most programs remembered; each one is an entry of the mirror and a line
/// of `bigsound voice status`.
pub const VOICE_PROGRAMS_LIMIT: usize = 64;

/// A program name that fits in the state file, a metadata key and a line
/// of text.
pub fn valid_voice_program(program: &str) -> bool {
    !program.trim().is_empty() && program.len() <= 256 && !program.chars().any(char::is_control)
}

/// The programs whose streams voice cleanup takes.
pub(crate) fn voice_programs_path() -> PathBuf {
    config_base().join("bigsound").join("voice-programs.json")
}

/// Each microphone's own chain (see [`crate::microphone_chains`]).
pub(crate) fn microphone_chains_path() -> PathBuf {
    config_base()
        .join("bigsound")
        .join("microphone-chains.json")
}

/// How long [`write()`] waits for another writer to let go of the lock.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(5);

/// The largest `device-controls.json` read.
const ADJUSTMENTS_LIMIT: usize = 256 * 1024;

/// The largest `voice-programs.json` read.
const VOICE_PROGRAMS_FILE_LIMIT: usize = 64 * 1024;

/// Version 1: an object holding the programs; before, a bare list.
const VOICE_PROGRAMS_VERSION: u32 = 1;

/// The person's state as the files hold it.
#[derive(Debug)]
pub struct Files {
    /// Processing on; `false` only when the person turned it off.
    pub enabled: bool,
    /// What each device plays and what was said of each output.
    pub adjustments: Adjustments,
    /// The programs whose streams voice cleanup takes.
    pub voice_programs: BTreeSet<String>,
    /// The microphones with a chain of their own.
    pub microphone_chains: MicrophoneChains,
    /// Each file as read, `None` when it was absent, to put back when
    /// publishing fails: the four above first, then the presets written.
    read: Vec<(PathBuf, Option<Vec<u8>>)>,
    /// What the four files above take for the state as read, so a change
    /// is told from none whatever format or default the file had.
    as_read: [Vec<u8>; 4],
    /// The files written while the change ran, presets among them.
    written: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Versioned {
    #[serde(default)]
    version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum VoicePrograms {
    Current {
        version: u32,
        #[serde(default)]
        programs: BTreeSet<String>,
    },
    /// Before version 1.
    List(BTreeSet<String>),
}

/// The file at `path`, or `None` when there is none.
fn read_bytes(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, Error> {
    match read_regular_file(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Failed(format!("reading {}: {e}", path.display()))),
    }
}

/// Refuse `bytes`, the JSON file at `path`, when its `version` is past
/// `newest`.
fn check_version(path: &Path, bytes: &[u8], newest: u32) -> Result<(), Error> {
    let version = serde_json::from_slice::<Versioned>(bytes).map_or(0, |file| file.version);
    if version > newest {
        return Err(Error::Newer {
            path: path.to_path_buf(),
            version,
            newest,
        });
    }
    Ok(())
}

impl Files {
    /// The files as they are on disk. A malformed file reads as its default,
    /// which is logged; a SOFA head model whose files are gone plays the
    /// default.
    ///
    /// # Errors
    ///
    /// [`Error::Newer`] when a file is of a newer version than this build
    /// knows; [`Error::Failed`] when one cannot be read: a link, not a
    /// regular file, or past its size limit.
    pub fn read() -> Result<Self, Error> {
        Self::read_files(false)
    }

    /// The files as [`Files::read`] reads them; `strict`, for a writer,
    /// refuses a malformed file instead, which saving would replace with
    /// the default.
    fn read_files(strict: bool) -> Result<Self, Error> {
        let enabled_path = enabled_state_path();
        let enabled_bytes = read_bytes(&enabled_path, 16)?;
        let enabled = parse_state(
            &enabled_path,
            enabled_bytes.as_deref(),
            |bytes| Ok::<_, std::convert::Infallible>(String::from_utf8_lossy(bytes).trim() != "0"),
            strict,
        )?
        .unwrap_or(true);

        let path = adjustments_path();
        let adjustments_bytes = read_bytes(&path, ADJUSTMENTS_LIMIT)?;
        if let Some(bytes) = &adjustments_bytes {
            check_version(&path, bytes, crate::adjustments::VERSION)?;
        }
        let mut adjustments = parse_state(
            &path,
            adjustments_bytes.as_deref(),
            Adjustments::parse,
            strict,
        )?
        .unwrap_or_default();
        adjustments.map_head_models(|model| model.or_default(&path));

        let programs_path = voice_programs_path();
        let (voice_programs, programs_bytes) = read_voice_programs(&programs_path, strict)?;

        let chains_path = microphone_chains_path();
        let (microphone_chains, chains_bytes) = read_microphone_chains(&chains_path, strict)?;

        let mut files = Self {
            enabled,
            adjustments,
            voice_programs,
            microphone_chains,
            read: vec![
                (enabled_path, enabled_bytes),
                (path, adjustments_bytes),
                (programs_path, programs_bytes),
                (chains_path, chains_bytes),
            ],
            as_read: Default::default(),
            written: Vec::new(),
        };
        files.as_read = files.contents();
        Ok(files)
    }

    /// What the four files take for this state, in the order of `read`.
    fn contents(&self) -> [Vec<u8>; 4] {
        let programs = VoicePrograms::Current {
            version: VOICE_PROGRAMS_VERSION,
            programs: self.voice_programs.clone(),
        };
        [
            if self.enabled { b"1\n" } else { b"0\n" }.to_vec(),
            self.adjustments.to_json().into_bytes(),
            serde_json::to_vec(&programs).expect("a set of strings"),
            self.microphone_chains.to_json(),
        ]
    }

    /// Whether the change wrote a file or changed what one holds.
    pub fn changed(&self) -> bool {
        !self.written.is_empty() || self.contents() != self.as_read
    }

    /// Write preset `json` at `path`, a file in the presets directory, as
    /// part of this change: undone with it when publishing fails.
    ///
    /// # Errors
    ///
    /// [`Error::Newer`] when the preset there is of a newer version than
    /// this build knows; [`Error::Failed`] when it cannot be written.
    pub fn save_preset(&mut self, path: &Path, json: &str) -> Result<(), Error> {
        let before = read_bytes(path, crate::profiles::PROFILE_FILE_LIMIT)?;
        if let Some(bytes) = &before {
            check_version(path, bytes, crate::profiles::PROFILE_VERSION)?;
        }
        self.read.push((path.to_path_buf(), before));
        self.written.push(path.to_path_buf());
        // A preset is a document the person saved: on disk before this
        // returns.
        atomic_write(path, json.as_bytes(), true)
            .map_err(|e| Error::Failed(format!("writing {}: {e}", path.display())))
    }

    /// Remove preset file `path` as part of this change: put back with it
    /// when publishing fails.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when it cannot be read or removed.
    pub fn remove_preset(&mut self, path: &Path) -> Result<(), Error> {
        let before = read_bytes(path, crate::profiles::PROFILE_FILE_LIMIT)?;
        self.read.push((path.to_path_buf(), before));
        self.written.push(path.to_path_buf());
        std::fs::remove_file(path)
            .map_err(|e| Error::Failed(format!("removing {}: {e}", path.display())))
    }

    /// Write the files whose contents changed, and record them.
    fn save(&mut self) -> Result<(), Error> {
        let paths: Vec<PathBuf> = self.read[..4]
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        let contents = self.contents();
        for ((path, bytes), before) in paths.into_iter().zip(contents).zip(self.as_read.clone()) {
            if bytes == before {
                continue;
            }
            self.written.push(path.clone());
            // Program state: replaced whole, not flushed to disk.
            atomic_write(&path, &bytes, false)
                .map_err(|e| Error::Failed(format!("writing {}: {e}", path.display())))?;
        }
        Ok(())
    }

    /// Files read as `before` holds, then changed to `after`, without
    /// touching the disk.
    #[cfg(test)]
    pub(crate) fn changed_to(before: (bool, Adjustments), after: (bool, Adjustments)) -> Self {
        let mut files = Self {
            enabled: before.0,
            adjustments: before.1,
            voice_programs: BTreeSet::new(),
            microphone_chains: MicrophoneChains::default(),
            read: Vec::new(),
            as_read: Default::default(),
            written: Vec::new(),
        };
        files.as_read = files.contents();
        (files.enabled, files.adjustments) = after;
        files
    }

    /// Put every file written back as it was read; what cannot be is
    /// logged.
    fn undo(&self) {
        for path in &self.written {
            let Some((_, before)) = self.read.iter().rev().find(|(read, _)| read == path) else {
                continue;
            };
            let result = match before {
                Some(bytes) => atomic_write(path, bytes, false),
                None => match std::fs::remove_file(path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    result => result,
                },
            };
            if let Err(e) = result {
                eprintln!("bigsound: putting {} back: {e}", path.display());
            }
        }
    }
}

/// The programs whose voice is highlighted at `path`, the valid ones up to
/// [`VOICE_PROGRAMS_LIMIT`], and the file's bytes, as [`read_microphone_chains`]
/// reads its file.
///
/// # Errors
///
/// As [`Files::read`].
fn read_voice_programs(
    path: &Path,
    strict: bool,
) -> Result<(BTreeSet<String>, Option<Vec<u8>>), Error> {
    let bytes = read_bytes(path, VOICE_PROGRAMS_FILE_LIMIT)?;
    if let Some(bytes) = &bytes {
        check_version(path, bytes, VOICE_PROGRAMS_VERSION)?;
    }
    let parsed = parse_state(
        path,
        bytes.as_deref(),
        |bytes| serde_json::from_slice::<VoicePrograms>(bytes),
        strict,
    )?;
    let programs = match parsed {
        Some(VoicePrograms::Current { programs, .. } | VoicePrograms::List(programs)) => programs,
        None => BTreeSet::new(),
    };
    let valid = programs
        .into_iter()
        .filter(|program| valid_voice_program(program))
        .take(VOICE_PROGRAMS_LIMIT)
        .collect();
    Ok((valid, bytes))
}

/// The microphones' chains at `path`, and the file's bytes, `None` when
/// there is none. A malformed file reads as none, which is logged, or is
/// refused under `strict` (see [`parse_state`]).
///
/// # Errors
///
/// As [`Files::read`].
fn read_microphone_chains(
    path: &Path,
    strict: bool,
) -> Result<(MicrophoneChains, Option<Vec<u8>>), Error> {
    let bytes = read_bytes(path, microphone_chains::FILE_LIMIT)?;
    if let Some(bytes) = &bytes {
        check_version(path, bytes, microphone_chains::VERSION)?;
    }
    let chains =
        parse_state(path, bytes.as_deref(), MicrophoneChains::parse, strict)?.unwrap_or_default();
    Ok((chains, bytes))
}

/// The lock every writer of the files takes, held while the returned file
/// is open.
fn lock() -> Result<std::fs::File, Error> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = config_base().join("bigsound");
    let failed = |what: &str, path: &Path, e: std::io::Error| {
        Error::Failed(format!("{what} {}: {e}", path.display()))
    };
    std::fs::create_dir_all(&dir).map_err(|e| failed("creating", &dir, e))?;
    let path = dir.join(".lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| failed("opening", &path, e))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Error::Busy {
                    path: Some(path),
                    waited: LOCK_WAIT,
                });
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(failed("locking", &path, e)),
        }
    }
}

/// Remove the temporary files [`atomic_write`] left in `dir` when the
/// process writing them was killed: those named `<file>.tmp-<pid>-<n>` of a
/// process that is gone. Called under the lock, which every writer there
/// holds while its own are in place.
pub fn remove_stale_temporaries(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some((_, temporary)) = name.to_str().and_then(|name| name.rsplit_once(".tmp-")) else {
            continue;
        };
        let pid = temporary.split_once('-').map(|(pid, _)| pid);
        let gone = pid
            .filter(|pid| pid.parse::<u32>().is_ok())
            .is_some_and(|pid| !Path::new("/proc").join(pid).exists());
        if gone {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Change the files as `change` does, under the lock: read them again,
/// run `change`, write the files it changed, then run `publish` with them
/// before letting go of the lock, so the caller writes the mirror (see
/// [`crate::metadata::mirror_writes`]) while no other writer can. When
/// `publish` fails, every file written is put back as it was.
///
/// # Errors
///
/// [`Error::Busy`] when the lock is not taken within 5 s, [`Error::Newer`]
/// for a file of a newer version (see [`Files::read`]), and the first error
/// of `change`, writing or `publish`; after one, the files are as they were.
pub fn write<T>(
    change: impl FnOnce(&mut Files) -> Result<T, Error>,
    publish: impl FnOnce(&Files) -> Result<(), Error>,
) -> Result<T, Error> {
    let _lock = lock()?;
    let dir = config_base().join("bigsound");
    for dir in [dir.join("profiles"), dir] {
        remove_stale_temporaries(&dir);
    }
    let mut files = Files::read_files(true)?;
    let done = change(&mut files)
        .and_then(|done| files.save().map(|()| done))
        .and_then(|done| publish(&files).map(|()| done));
    if done.is_err() {
        files.undo();
    }
    done
}

/// `path` as a warning on stderr names it: from `~` inside the home
/// directory, as a terminal's lines end up pasted into a report.
pub(crate) fn path_from_home(path: &Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(inside) => Path::new("~").join(inside).display().to_string(),
        Err(_) => path.display().to_string(),
    }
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
        eprintln!("bigsound: ignoring {}: {e}", path_from_home(path));
    }
    result.ok()
}

/// State file `bytes`, read from `path`, as `parse` reads them. `None`
/// when there were none, or when they cannot be parsed, which is logged.
///
/// # Errors
///
/// Under `strict`, [`Error::Failed`] naming the file when it cannot be
/// parsed: a writer would replace what it holds with the default.
fn parse_state<T, E: std::fmt::Display>(
    path: &Path,
    bytes: Option<&[u8]>,
    parse: impl FnOnce(&[u8]) -> Result<T, E>,
    strict: bool,
) -> Result<Option<T>, Error> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    match parse(bytes) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(e) if strict => Err(Error::Failed(format!(
            "{} cannot be read ({e}), so nothing was changed: fix the file or move it away",
            path.display()
        ))),
        Err(e) => {
            eprintln!("bigsound: ignoring {}: {e}", path_from_home(path));
            Ok(None)
        }
    }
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

/// Open the file at `path` to read it, following links. Only a regular
/// file is opened: anything else (a FIFO, a device, whose opening can wait
/// or act on it) comes back as a descriptor that names it without opening
/// it (`O_PATH`), which [`read_bounded`] refuses and nothing can read.
///
/// # Errors
///
/// When the path cannot be resolved or the file cannot be opened.
pub fn open_nonblocking(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let named = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)?;
    if !named.metadata()?.is_file() {
        return Ok(named);
    }
    // The same file, whatever has taken its name since.
    std::fs::OpenOptions::new()
        .read(true)
        .open(format!("/proc/self/fd/{}", named.as_raw_fd()))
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
            #[expect(
                clippy::disallowed_methods,
                reason = "kept: the directory just written into, opened to flush it"
            )]
            let directory =
                std::fs::File::open(path.parent().unwrap_or(std::path::Path::new(".")))?;
            directory.sync_all()?;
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
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    #[test]
    fn atomic_write_replaces_link_itself() {
        use std::os::unix::fs::{PermissionsExt, symlink};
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

    /// A FIFO, a device or a directory is refused without being opened: a
    /// writer finds no reader on the FIFO (ENXIO, fifo(7)).
    #[test]
    fn open_leaves_other_than_regular_closed() {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("bigsound-open-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let fifo = dir.join("fifo.json");
        let made = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `made` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(made.as_ptr(), 0o600) }, 0);
        let held = open_nonblocking(&fifo).unwrap();
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo);
        assert_eq!(
            writer.map(drop).map_err(|e| e.raw_os_error()),
            Err(Some(libc::ENXIO))
        );
        for path in [fifo.as_path(), Path::new("/dev/null"), &dir] {
            let refused = open_nonblocking(path).and_then(|file| read_bounded(file, 16));
            assert_eq!(
                refused.map_err(|e| e.kind()),
                Err(std::io::ErrorKind::InvalidInput),
                "{}",
                path.display()
            );
        }
        drop(held);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn warning_paths_from_home() {
        let home = glib::home_dir();
        assert_eq!(
            path_from_home(&home.join(".config/bigsound/microphone-chains.json")),
            "~/.config/bigsound/microphone-chains.json"
        );
        assert_eq!(
            path_from_home(Path::new("/usr/share/x.json")),
            "/usr/share/x.json"
        );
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

    /// No file is no chain, as on installs from before them; a newer
    /// version is refused; a malformed file reads as none, and its bytes are
    /// kept to put back.
    #[test]
    fn microphone_chains_file_read() {
        let dir = std::env::temp_dir().join(format!("bigsound-chains-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("microphone-chains.json");
        let (chains, bytes) = read_microphone_chains(&path, false).unwrap();
        assert_eq!((chains, bytes), (MicrophoneChains::default(), None));

        let mut saved = MicrophoneChains::default();
        saved.set("alsa_input.usb", serde_json::Map::new()).unwrap();
        std::fs::write(&path, saved.to_json()).unwrap();
        assert_eq!(read_microphone_chains(&path, false).unwrap().0, saved);

        std::fs::write(&path, br#"{"version":2,"microphones":{}}"#).unwrap();
        assert!(matches!(
            read_microphone_chains(&path, false),
            Err(Error::Newer {
                version: 2,
                newest: 1,
                ..
            })
        ));

        std::fs::write(&path, br#"{"microphones":[]}"#).unwrap();
        let (chains, bytes) = read_microphone_chains(&path, false).unwrap();
        assert_eq!(chains, MicrophoneChains::default());
        assert_eq!(bytes.as_deref(), Some(&br#"{"microphones":[]}"#[..]));

        std::fs::write(&path, vec![b' '; microphone_chains::FILE_LIMIT + 1]).unwrap();
        assert!(matches!(
            read_microphone_chains(&path, false),
            Err(Error::Failed(_))
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
