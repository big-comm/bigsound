//! Storing the SOFA files the person loads as head models, and building
//! their sets in a confined child process (see [`bigsound_core::heads`]).

use crate::command;
use bigsound_core::head_model::Angle;
use bigsound_core::heads::{
    check_addable, dir, find, set_file, sha256, valid_sha256, Sofa, REFUSED, VOICINGS,
};
use bigsound_core::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The daemon's argument that runs [`bigsound_core::heads::build`] in the
/// child.
pub const BUILD_FLAG: &str = "--build-head-model";
const BUILD_TIMEOUT: Duration = Duration::from_secs(120);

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

/// Run [`bigsound_core::heads::build`] on `sofa` into `out` in a child
/// process.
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
