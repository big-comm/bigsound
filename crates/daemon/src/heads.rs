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
//! `hrir-intense.wav` instead; [`ensure_sets`] builds its grid the first
//! time a graph needs it. The SOFA file is read by libmysofa in a child process
//! ([`BUILD_FLAG`]) with bounded memory and CPU time, so a file that makes
//! the parser crash or allocate without end is refused instead of taking
//! the daemon down. The child reads the file before libmysofa sees it, then
//! confines itself with Landlock (see `confine.rs`) to writing the sets
//! into the model's directory, which holds nothing else yet: a parser bug
//! cannot reach the person's files. Without Landlock no imported file is
//! parsed; the bundled models need no parsing.

// allow-noisy-log: the builder reports its failure on stderr, which the daemon passes on.

use crate::head_model::Angle;
use crate::{command, confine, hrir, sofa};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The largest SOFA file accepted: SADIE II's 48 kHz sets are 36 MB.
pub const FILE_LIMIT: usize = 64 << 20;
/// The daemon's argument that runs [`build`] in the child.
pub const BUILD_FLAG: &str = "--build-head-model";
const NAME_LIMIT: usize = 255;
const BUILD_TIMEOUT: Duration = Duration::from_secs(120);
const CPU_LIMIT_SECONDS: libc::rlim_t = 60;
const MEMORY_LIMIT_BYTES: libc::rlim_t = 2 << 30;
/// Exit status of the child for a file it refuses.
const REFUSED: i32 = 2;

/// A loaded SOFA file: its file name and the sha256 that keys it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sofa {
    pub name: String,
    pub sha256: String,
}

/// Why a file cannot become a head model.
#[derive(Debug)]
pub enum Error {
    /// The file is not a usable SOFA file.
    Refused(String),
    /// Storing or building failed.
    Failed(String),
}

impl From<Error> for zbus::fdo::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::Refused(why) => zbus::fdo::Error::InvalidArgs(why),
            Error::Failed(why) => zbus::fdo::Error::Failed(why),
        }
    }
}

/// `$XDG_DATA_HOME/bigsound/hrtf`, as `processing.lua` resolves it.
pub fn dir() -> PathBuf {
    crate::state_files::xdg_dir("XDG_DATA_HOME", ".local/share")
        .join("bigsound")
        .join("hrtf")
}

pub fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A file name the list can show: 1 to 255 bytes without control
/// characters or slashes.
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= NAME_LIMIT
        && !name.chars().any(|c| c.is_control() || c == '/')
}

pub fn sha256(bytes: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes)
        .expect("GLib computes SHA-256")
        .to_string()
}

/// The stored model `sha256`, when its directory is complete.
pub fn find(sha256: &str) -> Option<Sofa> {
    if !valid_sha256(sha256) {
        return None;
    }
    let model = dir().join(sha256);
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
pub fn read(path: &Path) -> Result<Vec<u8>, Error> {
    use std::io::ErrorKind;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| Error::Refused(format!("{}: {e}", path.display())))?;
    crate::state_files::read_bounded(file, FILE_LIMIT).map_err(|e| {
        Error::Refused(match e.kind() {
            ErrorKind::InvalidInput => "not a regular file".into(),
            ErrorKind::FileTooLarge => {
                format!("the file is larger than {} MiB", FILE_LIMIT >> 20)
            }
            _ => format!("{}: {e}", path.display()),
        })
    })
}

fn failed(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::Failed(format!("{what} {}: {e}", path.display()))
}

/// A new, empty directory beside the stored models, for the sets of model
/// `sha256` while they are built.
fn building_dir(sha256: &str) -> Result<PathBuf, Error> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = dir();
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .recursive(true)
        .create(&dir)
        .map_err(|e| failed("creating", &dir, e))?;
    let building = dir.join(format!(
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

/// Store SOFA file `bytes` named `name` and build its sets, unless a model
/// of the same content is stored; the model either way.
pub fn add(name: &str, bytes: &[u8]) -> Result<Sofa, Error> {
    check_addable(name, bytes)?;
    let sha256 = sha256(bytes);
    if let Some(stored) = find(&sha256) {
        return Ok(stored);
    }
    let dir = dir();
    let building = building_dir(&sha256)?;
    // The builder may write anywhere in `building`, so the SOFA file it
    // reads waits beside it and moves in once the sets are built.
    let input = building.with_added_extension("sofa");
    let result = (|| {
        std::fs::write(&input, bytes).map_err(|e| failed("writing", &input, e))?;
        build_in_child(&input, &building)?;
        let sofa = building.join("head.sofa");
        std::fs::rename(&input, &sofa).map_err(|e| failed("storing", &sofa, e))?;
        let named = building.join("name");
        std::fs::write(&named, name).map_err(|e| failed("writing", &named, e))?;
        let model = dir.join(&sha256);
        match std::fs::rename(&building, &model) {
            Ok(()) => Ok(()),
            // Loaded at the same time by another call, which won.
            Err(_) if find(&sha256).is_some() => Ok(()),
            Err(e) => Err(failed("storing", &model, e)),
        }
    })();
    if input.exists() {
        let _ = std::fs::remove_file(&input);
    }
    if building.exists() {
        let _ = std::fs::remove_dir_all(&building);
    }
    result?;
    find(&sha256).ok_or_else(|| Error::Failed(format!("{sha256} is incomplete after building")))
}

/// Build the sets of stored model `sha256` that its directory lacks: a
/// model stored before the grid has none of them. They are built beside
/// and moved in; the sets of the former layout go.
pub fn ensure_sets(sha256: &str) -> Result<(), Error> {
    if !valid_sha256(sha256) {
        return Err(Error::Refused(format!("'{sha256}' is no sha256")));
    }
    let model = dir().join(sha256);
    let files: Vec<String> = Angle::grid()
        .flat_map(|angle| VOICINGS.map(|voicing| set_file(angle, voicing)))
        .collect();
    if files.iter().all(|file| model.join(file).is_file()) {
        return Ok(());
    }
    let building = building_dir(sha256)?;
    let result = (|| {
        build_in_child(&model.join("head.sofa"), &building)?;
        for file in &files {
            let (from, to) = (building.join(file), model.join(file));
            std::fs::rename(&from, &to).map_err(|e| failed("storing", &to, e))?;
        }
        for former in ["hrir-natural.wav", "hrir-intense.wav"] {
            let _ = std::fs::remove_file(model.join(former));
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&building);
    result
}

/// Refuse a file name the list cannot show, or a file past [`FILE_LIMIT`].
fn check_addable(name: &str, bytes: &[u8]) -> Result<(), Error> {
    if !valid_name(name) {
        return Err(Error::Refused(format!(
            "a file name is 1 to {NAME_LIMIT} bytes without control characters"
        )));
    }
    if bytes.len() > FILE_LIMIT {
        return Err(Error::Refused(format!(
            "the file is larger than {} MiB",
            FILE_LIMIT >> 20
        )));
    }
    Ok(())
}

/// Run [`build`] on `sofa` into `out` in a child process.
fn build_in_child(sofa: &Path, out: &Path) -> Result<(), Error> {
    let mut builder = command::program_command("/proc/self/exe");
    builder.arg(BUILD_FLAG).arg(sofa).arg(out);
    let output = command::output(&mut builder, BUILD_TIMEOUT).map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => Error::Refused("the file takes too long to read".into()),
        _ => Error::Failed(format!("running the head model builder: {e}")),
    })?;
    let said = String::from_utf8_lossy(&output.stderr)
        .lines()
        .last()
        .unwrap_or_default()
        .chars()
        .take(512)
        .collect::<String>();
    match output.status.code() {
        Some(0) => Ok(()),
        Some(REFUSED) => Err(Error::Refused(said)),
        Some(_) => Err(Error::Failed(said)),
        // Killed: a crash in the parser, or past its memory or CPU limit.
        None => Err(Error::Refused(
            "the file is damaged or too large to read".into(),
        )),
    }
}

/// The child's work: read SOFA file `sofa`, confine itself to writing in
/// `out`, and write the Natural and Intense sets of every angle of the
/// grid there: about 2.5 s for SADIE II's 36 MB files. Exits 0,
/// [`REFUSED`] for a file it cannot use, 1 when it cannot confine itself
/// or writing fails.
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

/// The voicings of the sets, in the order [`sets`] builds them.
const VOICINGS: [&str; 2] = ["natural", "intense"];

/// The file of a model's `voicing` set at `angle`, as `processing.lua`
/// names it: `hrir-az47-el0-intense.wav`.
fn set_file(angle: Angle, voicing: &str) -> String {
    format!("hrir-{}-{voicing}.wav", angle.stem())
}

/// The Natural and Intense sets of SOFA file `bytes` with the speaker pair
/// at each of `angles`, in that order.
pub fn sets(bytes: &[u8], angles: &[Angle]) -> Result<Vec<[hrir::Paths; 2]>, String> {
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

    /// The sets built from the SADIE II files make-hrir.py builds the
    /// bundled ones from match those files at every angle of the grid,
    /// moved to the same dry delay. The SOFA files are 36 MB each and stay
    /// out of the repository: run with `--include-ignored` and
    /// `BIGSOUND_SADIE_DIR` naming the folder that holds them.
    #[test]
    #[ignore = "needs the SADIE II D1 and D2 48 kHz SOFA files in BIGSOUND_SADIE_DIR"]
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
}
