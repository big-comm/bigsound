//! Head models from SOFA files the person loads. Each lives in
//! `$XDG_DATA_HOME/bigsound/hrtf/<sha256>/`, named by the file's sha256 so a
//! file loaded twice is kept once:
//!
//!   head.sofa                      the file as loaded
//!   name                           its file name, as the head model list
//!                                  shows it
//!   hrir-az47-el0-natural.wav ...  the Natural and Intense sets at every
//!   hrir-az47-el0-intense.wav ...  angle of the grid (see `hrir.rs`), which
//!                                  `processing.lua` loads for a model
//!                                  named `sofa:<sha256>`
//!
//! A model's directory is complete or absent: it is built beside and renamed
//! into place. A model stored before the grid holds `hrir-natural.wav` and
//! `hrir-intense.wav` instead; [`ensure_sets`] builds its grid. The SOFA file
//! is read by libmysofa in a child process, the `bigsound` command run with
//! [`BUILD_COMMAND`], which runs [`build`] with bounded memory and CPU time,
//! so a file that makes the parser crash or allocate without end is refused
//! instead of taking its parent down; the parent kills it after two
//! minutes. The child reads the file before libmysofa sees
//! it, then confines itself with Landlock (see `confine.rs`) to writing the
//! sets into a new directory beside the models, which holds nothing else
//! yet: a parser bug cannot reach the person's files. Without Landlock no
//! imported file is parsed; the bundled models need no parsing. This child
//! is the one program bigsound-core starts.

use crate::head_model::Angle;
use crate::{Error, confine, hrir, sofa};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The largest SOFA file accepted: SADIE II's 48 kHz sets are 36 MB.
pub const FILE_LIMIT: usize = 64 << 20;
const NAME_LIMIT: usize = 255;
const CPU_LIMIT_SECONDS: libc::rlim_t = 60;
const MEMORY_LIMIT_BYTES: libc::rlim_t = 2 << 30;
/// Exit status of [`build`] for a file it refuses.
pub const REFUSED: i32 = 2;
/// The `bigsound` subcommand that runs [`build`]: internal, hidden from
/// its help. Its arguments are the SOFA file and the output directory.
pub const BUILD_COMMAND: &str = "build-head-model";
/// How long the builder may run before it is killed and the file refused;
/// SADIE II's 36 MB files take about 2.5 s.
const BUILD_TIMEOUT: Duration = Duration::from_secs(120);
/// How much of what the builder says on stderr is kept; the rest is read
/// and dropped, so it never blocks on a full pipe.
const SAID_LIMIT: u64 = 64 * 1024;
/// How often the parent looks whether the builder has exited.
const BUILD_POLL: Duration = Duration::from_millis(20);

/// A loaded SOFA file: its file name and the sha256 that keys it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sofa {
    /// Its file name, as the head model list shows it.
    pub name: String,
    /// The SHA-256 of its contents, in lowercase hex.
    pub sha256: String,
}

/// `$XDG_DATA_HOME/bigsound/hrtf`, as `processing.lua` resolves it.
pub fn dir() -> PathBuf {
    big_os_kit::settings::data_home()
        .join("bigsound")
        .join("hrtf")
}

/// Whether `text` is a SHA-256 in lowercase hex, as models are keyed.
pub fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A file name the list can show: 1 to 255 bytes without control
/// characters or slashes.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= NAME_LIMIT
        && !name.chars().any(|c| c.is_control() || c == '/')
}

/// The SHA-256 of `bytes`, in lowercase hex.
///
/// # Panics
///
/// When GLib cannot compute SHA-256, which it always can.
pub fn sha256(bytes: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes)
        .expect("GLib computes SHA-256")
        .to_string()
}

/// The stored model `sha256`, when its directory is complete.
pub fn find(sha256: &str) -> Option<Sofa> {
    find_in(&dir(), sha256)
}

/// [`find`] among the models stored in `models`.
fn find_in(models: &Path, sha256: &str) -> Option<Sofa> {
    if !valid_sha256(sha256) {
        return None;
    }
    let model = models.join(sha256);
    let stored = model.join("head.sofa").is_file();
    let name = crate::state_files::read_regular_file(&model.join("name"), NAME_LIMIT).ok()?;
    let name = String::from_utf8(name).ok()?;
    (stored && valid_name(&name)).then(|| Sofa {
        name,
        sha256: sha256.to_string(),
    })
}

/// The stored models, by name.
pub fn list() -> Vec<Sofa> {
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut models: Vec<Sofa> = entries
        .take(1024)
        .filter_map(|entry| find(entry.ok()?.file_name().to_str()?))
        .collect();
    sort(&mut models);
    models
}

/// The order the head model list shows: by name.
pub fn sort(models: &mut [Sofa]) {
    models.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.sha256.cmp(&b.sha256)));
}

/// The SOFA file of stored model `sha256`, open for reading.
///
/// # Errors
///
/// When `sha256` is not one, the file is missing or a link, or is not a
/// regular file.
pub fn open(sha256: &str) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    if !valid_sha256(sha256) {
        return Err(std::io::Error::other("not a sha256"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir().join(sha256).join("head.sofa"))?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Read the file the person chose at `path`, following links, without
/// blocking on a FIFO or reading more than [`FILE_LIMIT`].
///
/// # Errors
///
/// [`Error::Refused`] when it cannot be opened, is not a regular file, is
/// past the limit or cannot be read.
pub fn read(path: &Path) -> Result<Vec<u8>, Error> {
    use std::io::ErrorKind;
    let file = crate::state_files::open_regular(path)
        .map_err(|e| Error::Refused(format!("{}: {e}", path.display())))?;
    crate::state_files::read_bounded(file, FILE_LIMIT).map_err(|e| {
        Error::Refused(match e.kind() {
            ErrorKind::InvalidInput => "not a regular file".into(),
            ErrorKind::FileTooLarge => too_large(),
            _ => format!("{}: {e}", path.display()),
        })
    })
}

/// Refuse a file name the list cannot show, or a file past [`FILE_LIMIT`].
///
/// # Errors
///
/// [`Error::Refused`] naming which.
pub fn check_addable(name: &str, bytes: &[u8]) -> Result<(), Error> {
    if !valid_name(name) {
        return Err(Error::Refused(format!(
            "a file name is 1 to {NAME_LIMIT} bytes without control characters"
        )));
    }
    if bytes.len() > FILE_LIMIT {
        return Err(Error::Refused(too_large()));
    }
    Ok(())
}

/// The refusal of a SOFA file past [`FILE_LIMIT`].
fn too_large() -> String {
    format!("the file is larger than {} MiB", FILE_LIMIT >> 20)
}

/// The child's work: read SOFA file `sofa`, confine itself to writing in
/// `out`, and write the Natural and Intense sets of every angle of the
/// grid there: about 2.5 s for SADIE II's 36 MB files. Exits 0,
/// [`REFUSED`] for a file it cannot use, 1 when it cannot confine itself
/// or writing fails. It limits and confines the whole process that calls
/// it, for good: only a child started for it may.
#[expect(
    clippy::disallowed_macros,
    reason = "kept: the confined builder tells its parent why on stderr, which the parent reads"
)]
pub fn build(sofa: &Path, out: &Path) -> i32 {
    for (resource, limit) in [
        (libc::RLIMIT_CPU, CPU_LIMIT_SECONDS),
        (libc::RLIMIT_AS, MEMORY_LIMIT_BYTES),
    ] {
        let limit = libc::rlimit {
            rlim_cur: limit,
            rlim_max: limit,
        };
        // SAFETY: setrlimit reads the struct, which lives through the call.
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            eprintln!("limiting the builder: {}", std::io::Error::last_os_error());
            return 1;
        }
    }
    let bytes = match crate::state_files::read_regular_file(sofa, FILE_LIMIT) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("{e}");
            return REFUSED;
        }
    };
    // Refused rather than parsed unconfined: the file comes from outside.
    if let Err(e) = confine::confine_writes_to(out) {
        eprintln!("the SOFA reader cannot be confined: {e}");
        return 1;
    }
    let angles: Vec<Angle> = Angle::grid().collect();
    let sets = match sets(&bytes, &angles) {
        Ok(sets) => sets,
        Err(why) => {
            eprintln!("{why}");
            return REFUSED;
        }
    };
    for (angle, voicings) in angles.iter().zip(&sets) {
        for (voicing, paths) in VOICINGS.iter().zip(voicings) {
            let path = out.join(set_file(*angle, voicing));
            if let Err(e) = std::fs::write(&path, hrir::wav(paths)) {
                eprintln!("writing {}: {e}", path.display());
                return 1;
            }
        }
    }
    0
}

/// The voicings of the sets, in the order they are built.
pub const VOICINGS: [&str; 2] = ["natural", "intense"];

/// The file of a model's `voicing` set at `angle`, as `processing.lua`
/// names it: `hrir-az47-el0-intense.wav`.
pub fn set_file(angle: Angle, voicing: &str) -> String {
    format!("hrir-{}-{voicing}.wav", angle.stem())
}

/// The set files of every angle of the grid in both voicings: what a
/// stored model's directory holds once its sets are built.
pub fn grid_files() -> Vec<String> {
    Angle::grid()
        .flat_map(|angle| VOICINGS.map(|voicing| set_file(angle, voicing)))
        .collect()
}

/// Whether stored model `sha256` holds every file of [`grid_files`]; a
/// model stored before the grid holds none of them.
pub fn has_sets(sha256: &str) -> bool {
    let model = dir().join(sha256);
    valid_sha256(sha256) && grid_files().iter().all(|file| model.join(file).is_file())
}

/// The `bigsound` executable that builds the sets (see [`crate::tool::beside`]).
///
/// # Errors
///
/// Those of [`crate::tool::beside`].
pub fn builder() -> Result<PathBuf, Error> {
    crate::tool::beside("bigsound")
}

/// Store the SOFA file the person chose at `path` (see [`read`]) under
/// its file name and build its sets (see [`add`]); the model.
///
/// # Errors
///
/// Those of [`read`] and [`add`], and [`Error::Refused`] for a path
/// without a file name.
pub fn load(path: &Path) -> Result<Sofa, Error> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| Error::Refused(format!("{} names no file", path.display())))?;
    add(&name, &read(path)?)
}

/// Store SOFA file `bytes` named `name` and build its sets in a child (see
/// the module), unless a model of the same content is stored; the model
/// either way. Blocks while the child builds. A refusal or failure leaves
/// nothing behind.
///
/// # Errors
///
/// Those of [`check_addable`]; [`Error::Refused`] for a file the builder
/// refuses, crashes on or takes past two minutes to read;
/// [`Error::Failed`] when the builder cannot run or writing fails.
pub fn add(name: &str, bytes: &[u8]) -> Result<Sofa, Error> {
    store(&dir(), &builder()?, BUILD_TIMEOUT, name, bytes)
}

/// Build the sets of stored model `sha256` that its directory lacks: a
/// model stored before the grid has none of them. They are built beside
/// and moved in; the sets of the former layout go. Blocks while the child
/// builds.
///
/// # Errors
///
/// [`Error::Refused`] for a text that is no sha256, and those of [`add`].
pub fn ensure_sets(sha256: &str) -> Result<(), Error> {
    if !valid_sha256(sha256) {
        return Err(Error::Refused(format!("'{sha256}' is no sha256")));
    }
    if has_sets(sha256) {
        return Ok(());
    }
    rebuild(&dir(), &builder()?, BUILD_TIMEOUT, sha256)
}

fn failed(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::Failed(format!("{what} {}: {e}", path.display()))
}

/// A new, empty directory in `models`, for the sets of model `sha256`
/// while they are built. Its name starts with a dot, which [`list`] skips.
fn building_dir(models: &Path, sha256: &str) -> Result<PathBuf, Error> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .recursive(true)
        .create(models)
        .map_err(|e| failed("creating", models, e))?;
    let building = models.join(format!(
        ".{sha256}.{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    builder
        .recursive(false)
        .create(&building)
        .map_err(|e| failed("creating", &building, e))?;
    Ok(building)
}

/// [`add`] into `models`, the sets built by `builder` within `timeout`.
fn store(
    models: &Path,
    builder: &Path,
    timeout: Duration,
    name: &str,
    bytes: &[u8],
) -> Result<Sofa, Error> {
    check_addable(name, bytes)?;
    let sha256 = sha256(bytes);
    if let Some(stored) = find_in(models, &sha256) {
        return Ok(stored);
    }
    let building = building_dir(models, &sha256)?;
    // The builder may write anywhere in `building`, so the SOFA file it
    // reads waits beside it and moves in once the sets are built.
    let input = building.with_added_extension("sofa");
    let result = (|| {
        std::fs::write(&input, bytes).map_err(|e| failed("writing", &input, e))?;
        build_in_child(builder, &input, &building, timeout)?;
        let sofa = building.join("head.sofa");
        big_os_kit::file_io::rename(&input, &sofa).map_err(|e| failed("storing", &sofa, e))?;
        let named = building.join("name");
        std::fs::write(&named, name).map_err(|e| failed("writing", &named, e))?;
        let model = models.join(&sha256);
        match big_os_kit::file_io::rename(&building, &model) {
            Ok(()) => Ok(()),
            // Loaded at the same time by another program, which won.
            Err(_) if find_in(models, &sha256).is_some() => Ok(()),
            Err(e) => Err(failed("storing", &model, e)),
        }
    })();
    // What is left is a part of a model; the failure to report is the
    // building's own.
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_dir_all(&building);
    result?;
    find_in(models, &sha256)
        .ok_or_else(|| Error::Failed(format!("{sha256} is incomplete after building")))
}

/// [`ensure_sets`] for model `sha256` stored in `models`, which lacks them.
fn rebuild(models: &Path, builder: &Path, timeout: Duration, sha256: &str) -> Result<(), Error> {
    let model = models.join(sha256);
    let building = building_dir(models, sha256)?;
    let result = (|| {
        build_in_child(builder, &model.join("head.sofa"), &building, timeout)?;
        for file in grid_files() {
            let (from, to) = (building.join(&file), model.join(&file));
            big_os_kit::file_io::rename(&from, &to).map_err(|e| failed("storing", &to, e))?;
        }
        for former in ["hrir-natural.wav", "hrir-intense.wav"] {
            let _ = std::fs::remove_file(model.join(former));
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&building);
    result
}

/// Run [`build`] on `sofa` into `out` in a child (see [`spawn_builder`]),
/// killed with its process group once `timeout` passes; what it said of a
/// refusal or failure becomes the error.
fn build_in_child(builder: &Path, sofa: &Path, out: &Path, timeout: Duration) -> Result<(), Error> {
    let mut child = spawn_builder(builder, sofa, out)?;
    let said = read_said(child.stderr.take().expect("stderr is piped"));
    let Some(status) = wait_within(&mut child, timeout)? else {
        return Err(Error::Refused("the file takes too long to read".into()));
    };
    // Its stderr closes as it exits, unless something it started holds it.
    let said = said
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    // Its last line, without control characters: it reaches a terminal.
    let said: String = String::from_utf8_lossy(&said)
        .lines()
        .last()
        .unwrap_or_default()
        .chars()
        .take(512)
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect();
    match status.code() {
        Some(0) => Ok(()),
        Some(REFUSED) => Err(Error::Refused(said)),
        Some(_) => Err(Error::Failed(said)),
        // Killed: a crash in the parser, or past its memory or CPU limit.
        None => Err(Error::Refused(
            "the file is damaged or too large to read".into(),
        )),
    }
}

/// Start `builder` with [`BUILD_COMMAND`], `sofa` and `out`: in a process
/// group of its own, holding no descriptor of this process but its
/// standard streams, its stderr piped. Only paths this module made reach
/// its arguments.
fn spawn_builder(builder: &Path, sofa: &Path, out: &Path) -> Result<std::process::Child, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the owner the ban names: the head model builder is the one program \
                  bigsound-core starts"
    )]
    let mut command = std::process::Command::new(builder);
    command
        .arg(BUILD_COMMAND)
        .arg(sofa)
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: the closure runs in the child between fork and exec, where
    // only async-signal-safe calls are allowed: close_range is a system
    // call that touches only the child's descriptor table, and
    // `last_os_error` reads errno without allocating. Marking the
    // descriptors close-on-exec instead of closing them keeps the pipe on
    // which the standard library reports a failed exec.
    unsafe {
        command.pre_exec(|| {
            let flags = libc::CLOSE_RANGE_CLOEXEC as libc::c_int;
            if libc::close_range(3, libc::c_uint::MAX, flags) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    command.spawn().map_err(|e| {
        Error::Failed(format!(
            "running the head model builder {}: {e}",
            builder.display()
        ))
    })
}

/// The first [`SAID_LIMIT`] bytes of `stderr` once it closes, read on a
/// thread that drops the rest, so the builder never blocks on a full pipe.
fn read_said(mut stderr: std::process::ChildStderr) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (said_tx, said_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = stderr.by_ref().take(SAID_LIMIT).read_to_end(&mut said);
        let _ = said_tx.send(said);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
    });
    said_rx
}

/// `child`'s exit status, or `None` once `timeout` passes, when it is
/// killed with its process group and reaped.
fn wait_within(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<Option<std::process::ExitStatus>, Error> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(status)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(BUILD_POLL),
            Ok(None) => break,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Failed(format!(
                    "waiting for the head model builder: {e}"
                )));
            }
        }
    }
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: kill reads no memory. The child leads its own process
        // group and is not reaped yet (try_wait saw it running), so its pid
        // still names that group, which this kills with anything the
        // builder started.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.wait();
    Ok(None)
}

/// The Natural and Intense sets of SOFA file `bytes` with the speaker pair
/// at each of `angles`, in that order.
///
/// # Errors
///
/// Why the file gives no usable sets: libmysofa refuses it, it lacks
/// measurements near an angle, or they are silent or not finite.
pub(crate) fn sets(bytes: &[u8], angles: &[Angle]) -> Result<Vec<[hrir::Paths; 2]>, String> {
    let sofa = sofa::Sofa::open(bytes)?;
    let pair = |angle: Angle| -> Result<hrir::Paths, String> {
        let [left_ll, left_lr] = sofa.ears(angle.azimuth, angle.elevation)?;
        let [right_rl, right_rr] = sofa.ears(360.0 - angle.azimuth, angle.elevation)?;
        Ok(hrir::aligned([left_ll, right_rl, left_lr, right_rr]))
    };
    let measured = angles
        .iter()
        .map(|&angle| pair(angle))
        .collect::<Result<Vec<_>, _>>()?;
    drop(sofa);
    if measured.iter().flatten().flatten().all(|x| *x == 0.0) {
        return Err("the file's measurements in front of the head are silent".into());
    }
    let mut builder = hrir::Builder::new();
    let sets: Vec<[hrir::Paths; 2]> = measured
        .iter()
        .map(|pair| [builder.natural(pair), builder.intense(pair)])
        .collect();
    if sets
        .iter()
        .flatten()
        .flatten()
        .flatten()
        .any(|x| !x.is_finite())
    {
        return Err("the file's measurements give no usable response".into());
    }
    Ok(sets)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    /// The four paths of a WAV file `hrir::wav` writes.
    fn read_wav(path: &Path) -> hrir::Paths {
        let bytes = std::fs::read(path).unwrap();
        let samples_start = bytes
            .windows(4)
            .position(|chunk| chunk == b"data")
            .expect("a data chunk")
            + 8;
        let mut paths: hrir::Paths = Default::default();
        for (k, sample) in bytes[samples_start..].as_chunks::<4>().0.iter().enumerate() {
            paths[k % 4].push(f64::from(f32::from_le_bytes(*sample)));
        }
        paths
    }

    /// Oracle: a model is keyed by a SHA-256 in lowercase hex, 64 digits
    /// (FIPS 180-4); its key is joined to the models' directory, so
    /// anything else, a path above all, finds nothing.
    #[test]
    fn model_keys_are_sha256_hex() {
        let models = std::env::temp_dir().join(format!("bigsound-keys-{}", std::process::id()));
        let key = "a1".repeat(32);
        std::fs::create_dir_all(models.join(&key)).unwrap();
        std::fs::write(models.join(&key).join("head.sofa"), b"sofa").unwrap();
        std::fs::write(models.join(&key).join("name"), b"mine.sofa").unwrap();
        assert!(valid_sha256(&key));
        assert_eq!(
            find_in(&models, &key).map(|sofa| sofa.name),
            Some("mine.sofa".into())
        );
        let nested = format!("{key}/../{key}");
        for bad in [
            "",
            "../../etc",
            &"A1".repeat(32),
            &key[1..],
            &format!("{key}0"),
            &nested,
        ] {
            assert!(!valid_sha256(bad), "{bad}");
            assert_eq!(find_in(&models, bad), None, "{bad}");
        }
        std::fs::remove_dir_all(models).unwrap();
    }

    #[test]
    fn addable_files_are_bounded_and_named() {
        let big = vec![0_u8; FILE_LIMIT + 1];
        for name in ["minha cabeça.sofa", "..", &"x".repeat(NAME_LIMIT)] {
            assert!(check_addable(name, &big[..FILE_LIMIT]).is_ok(), "{name}");
        }
        assert!(check_addable("head.sofa", &big).is_err(), "past the limit");
        for name in [
            "",
            "  ",
            "a/b",
            "a\nb",
            "tab\t",
            &"x".repeat(NAME_LIMIT + 1),
        ] {
            assert!(check_addable(name, b"sofa").is_err(), "{name:?}");
        }
    }

    /// The sets built from the SADIE II files make-hrir.py builds the
    /// bundled ones from match those files at every angle of the grid,
    /// moved to the same dry delay. The SOFA files are 36 MB each and stay
    /// out of the repository: run with `--include-ignored` and
    /// `BIGSOUND_SADIE_DIR` naming the folder that holds them.
    #[test]
    #[ignore = "needs the SADIE II D1 and D2 48 kHz SOFA files in BIGSOUND_SADIE_DIR"]
    #[expect(clippy::disallowed_macros, reason = "kept: a test reports its margins")]
    fn sadie_sets_match_bundled() {
        let dir = PathBuf::from(
            std::env::var_os("BIGSOUND_SADIE_DIR")
                .expect("BIGSOUND_SADIE_DIR names the folder with the SADIE II SOFA files"),
        );
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/hrir");
        let angles: Vec<Angle> = Angle::grid().collect();
        let mut builder = hrir::Builder::new();
        for subject in ["d1", "d2"] {
            let file = dir.join(format!(
                "{}_48K_24bit_256tap_FIR_SOFA.sofa",
                subject.to_uppercase()
            ));
            let bytes = std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let started = std::time::Instant::now();
            let built = sets(&bytes, &angles).unwrap();
            eprintln!(
                "{subject}: {} sets built in {:.1} s",
                2 * built.len(),
                started.elapsed().as_secs_f64()
            );
            let (mut worst_db, mut worst_bands_db) = (f64::NEG_INFINITY, 0.0f64);
            for (angle, voicings) in angles.iter().zip(&built) {
                for (voicing, paths) in VOICINGS.iter().zip(voicings) {
                    let name = format!("sadie-{subject}-{}-{voicing}.wav", angle.stem());
                    let reference = read_wav(&bundled.join(&name));
                    let peak = reference
                        .iter()
                        .flatten()
                        .fold(0.0f64, |m, x| m.max(x.abs()));
                    let mut difference = 0.0f64;
                    for (path, expected) in paths.iter().zip(&reference) {
                        assert_eq!(path.len(), expected.len(), "{name} length");
                        for (x, y) in path.iter().zip(expected) {
                            difference = difference.max((x - y).abs());
                        }
                    }
                    let difference_db = 20.0 * (difference / peak).log10();
                    let bands_db = builder.band_deviation(paths, &reference);
                    assert!(difference_db < -120.0, "{name}: {difference_db} dB");
                    assert!(bands_db < 0.001, "{name}: {bands_db} dB");
                    worst_db = worst_db.max(difference_db);
                    worst_bands_db = worst_bands_db.max(bands_db);
                }
            }
            eprintln!(
                "{subject}: largest difference {worst_db:.1} dB re peak, mono and side within \
                 {worst_bands_db:.5} dB (1/3 octave, 30 Hz-16 kHz)"
            );
        }
    }

    #[test]
    fn damaged_files_are_refused() {
        let angles: Vec<Angle> = Angle::grid().collect();
        for bytes in [&b""[..], b"not a SOFA file", b"\x89HDF\r\n\x1a\n\0\0\0\0"] {
            assert!(sets(bytes, &angles).is_err(), "{bytes:?}");
        }
    }

    /// A scratch directory for one test, removed when it ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bigsound-{test}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn chosen_file_must_be_bounded_regular() {
        let scratch = Scratch::new("heads-read-test");
        let dir = &scratch.0;
        let sized = |name: &str, len: usize| {
            let path = dir.join(name);
            std::fs::File::create(&path)
                .unwrap()
                .set_len(len as u64)
                .unwrap();
            path
        };
        let fifo = dir.join("fifo");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `fifo_name` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let at_limit = sized("at-limit.sofa", FILE_LIMIT);
        let link = dir.join("link.sofa");
        std::os::unix::fs::symlink(&at_limit, &link).unwrap();
        // The person chose the path: a link to a file is followed.
        for accepted in [&at_limit, &link] {
            assert_eq!(
                read(accepted).unwrap().len(),
                FILE_LIMIT,
                "{}",
                accepted.display()
            );
        }
        for refused in [
            fifo,
            dir.clone(),
            sized("over-limit.sofa", FILE_LIMIT + 1),
            dir.join("missing.sofa"),
        ] {
            let result = read(&refused);
            assert!(
                matches!(result, Err(Error::Refused(_))),
                "{}: {result:?}",
                refused.display()
            );
        }
    }

    /// A builder that is no `bigsound`: a shell script `name` in `dir`
    /// running `body` with the arguments [`build_in_child`] gives, `$3`
    /// the output directory.
    fn fake_builder(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = dir.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&path)
            .unwrap();
        file.write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
            .unwrap();
        path
    }

    /// The entries of `dir`, by name; none when it is missing.
    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// What a builder that ends by itself is given: far past its end, so a
    /// loaded machine cannot turn its outcome into a timeout.
    const TIMEOUT: Duration = Duration::from_secs(30);
    /// What the stalling builder is given before it is killed.
    const STALL_TIMEOUT: Duration = Duration::from_millis(500);
    const BYTES: &[u8] = b"a SOFA file";
    /// What a stand-in builder writes before it ends: part of a set.
    const PARTIAL: &str = r#"printf part > "$3/hrir-az47-el0-natural.wav""#;

    /// Stand-in builders, made one after the other in one test: a script
    /// written while another thread forks can be busy when it runs.
    #[test]
    fn builder_outcome_reported_and_cleaned() {
        let scratch = Scratch::new("heads-builder-test");
        let models = scratch.0.join("hrtf");
        failed_builds_leave_nothing(&scratch.0, &models);
        let refuses = scratch.0.join("refuses");
        built_model_whole_and_rebuilt(&scratch.0, &models, &refuses);
    }

    /// A builder that refuses, fails, crashes or stalls after writing part
    /// of a set leaves nothing in `models`, and what happened is reported.
    /// Leaves the refusing builder at `scripts/refuses`.
    fn failed_builds_leave_nothing(scripts: &Path, models: &Path) {
        let partial = PARTIAL;
        let sleep_pid = scripts.join("sleep.pid");
        let cases = [
            (
                "refuses",
                format!("{partial}; echo 'not a SOFA file' >&2; exit 2"),
                Error::Refused("not a SOFA file".into()),
                TIMEOUT,
            ),
            (
                "fails",
                format!("{partial}; echo 'disk full' >&2; exit 1"),
                Error::Failed("disk full".into()),
                TIMEOUT,
            ),
            (
                "crashes",
                format!("{partial}; kill -SEGV $$"),
                Error::Refused("the file is damaged or too large to read".into()),
                TIMEOUT,
            ),
            (
                "stalls",
                format!(
                    "{partial}; sleep 30 & echo $! > '{}'; wait",
                    sleep_pid.display()
                ),
                Error::Refused("the file takes too long to read".into()),
                STALL_TIMEOUT,
            ),
        ];
        for (name, body, expected, timeout) in cases {
            let builder = fake_builder(scripts, name, &body);
            let started = Instant::now();
            let result = store(models, &builder, timeout, "head.sofa", BYTES);
            assert_eq!(
                format!("{result:?}"),
                format!("{:?}", Err::<Sofa, _>(expected))
            );
            assert!(started.elapsed() < Duration::from_secs(5), "{name}");
            assert_eq!(entries(models), Vec::<String>::new(), "{name} left a part");
        }
        // What the stalled builder started is killed with it; the kill lands
        // before the process has gone, so give it a moment to exit.
        let pid = std::fs::read_to_string(&sleep_pid).unwrap();
        let gone = || {
            std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
                .map_or(true, |stat| stat.contains(") Z"))
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gone() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(gone(), "sleep {} outlived the builder", pid.trim());
    }

    /// A builder that succeeds leaves the model whole in `models`, stored
    /// once; a model stored before the grid gets its sets moved in, and
    /// keeps its former ones while `refuses` refuses to build them.
    fn built_model_whole_and_rebuilt(scripts: &Path, models: &Path, refuses: &Path) {
        let builds = fake_builder(scripts, "builds", &format!("{PARTIAL}; exit 0"));
        let sofa = store(models, &builds, TIMEOUT, "minha cabeça.sofa", BYTES).unwrap();
        assert_eq!(
            sofa,
            Sofa {
                name: "minha cabeça.sofa".into(),
                sha256: sha256(BYTES),
            }
        );
        assert_eq!(entries(models), std::slice::from_ref(&sofa.sha256));
        let model = models.join(&sofa.sha256);
        assert_eq!(
            entries(&model),
            ["head.sofa", "hrir-az47-el0-natural.wav", "name"]
        );
        assert_eq!(std::fs::read(model.join("head.sofa")).unwrap(), BYTES);
        // Stored once: the same content again runs no builder.
        assert_eq!(
            store(models, refuses, TIMEOUT, "again.sofa", BYTES).unwrap(),
            sofa
        );

        // A model stored before the grid: its sets are built beside and
        // moved in, the former ones go.
        std::fs::remove_file(model.join("hrir-az47-el0-natural.wav")).unwrap();
        for former in ["hrir-natural.wav", "hrir-intense.wav"] {
            std::fs::write(model.join(former), b"RIFF").unwrap();
        }
        let grid: Vec<String> = grid_files()
            .iter()
            .map(|file| format!(r#": > "$3/{file}""#))
            .collect();
        let grid_builder = fake_builder(scripts, "grid", &grid.join("\n"));
        assert!(matches!(
            rebuild(models, refuses, TIMEOUT, &sofa.sha256),
            Err(Error::Refused(_))
        ));
        assert_eq!(entries(models), std::slice::from_ref(&sofa.sha256));
        rebuild(models, &grid_builder, TIMEOUT, &sofa.sha256).unwrap();
        let mut expected: Vec<String> = grid_files();
        expected.extend(["head.sofa".into(), "name".into()]);
        expected.sort();
        assert_eq!(entries(&model), expected);
        assert_eq!(entries(models), [sofa.sha256]);
    }
}
