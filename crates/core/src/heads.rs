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
//! `hrir-intense.wav` instead; the program that plays it builds its grid the
//! first time a graph needs it. The SOFA file is read by libmysofa in a child
//! process that runs [`build`] with bounded memory and CPU time, so a file that
//! makes the parser crash or allocate without end is refused instead of taking
//! its parent down. The child reads the file before libmysofa sees it, then
//! confines itself with Landlock (see `confine.rs`) to writing the sets
//! into the model's directory, which holds nothing else yet: a parser bug
//! cannot reach the person's files. Without Landlock no imported file is
//! parsed; the bundled models need no parsing.

// allow-noisy-log: the builder reports its failure on stderr, which the daemon passes on.

use crate::head_model::Angle;
use crate::{confine, hrir, sofa, Error};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The largest SOFA file accepted: SADIE II's 48 kHz sets are 36 MB.
pub const FILE_LIMIT: usize = 64 << 20;
const NAME_LIMIT: usize = 255;
const CPU_LIMIT_SECONDS: libc::rlim_t = 60;
const MEMORY_LIMIT_BYTES: libc::rlim_t = 2 << 30;
/// Exit status of [`build`] for a file it refuses.
pub const REFUSED: i32 = 2;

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
    crate::state_files::xdg_dir("XDG_DATA_HOME", ".local/share")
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
        return Err(Error::Refused(format!(
            "the file is larger than {} MiB",
            FILE_LIMIT >> 20
        )));
    }
    Ok(())
}

/// The child's work: read SOFA file `sofa`, confine itself to writing in
/// `out`, and write the Natural and Intense sets of every angle of the
/// grid there: about 2.5 s for SADIE II's 36 MB files. Exits 0,
/// [`REFUSED`] for a file it cannot use, 1 when it cannot confine itself
/// or writing fails. It limits and confines the whole process that calls
/// it, for good: only a child started for it may.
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
