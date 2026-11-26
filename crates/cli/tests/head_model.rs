//! `bigsound head-model load` on files that are no SOFA file the builder
//! can use: each is refused with the loader's own reason, nothing crashes,
//! and the models directory holds nothing afterwards. The builder is this
//! build's `bigsound`, found beside the running one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The largest SOFA file accepted, as `docs/user/en/profiles.md`
/// states it: 64 MiB.
const FILE_LIMIT: u64 = 64 << 20;

/// `bigsound head-model load path`, its data folder `data_home`, on a session
/// bus and a runtime directory where no PipeWire answers.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the command itself, which waits for nothing"
)]
fn load(data_home: &Path, path: &Path) -> Output {
    let scratch = env!("CARGO_TARGET_TMPDIR");
    Command::new(env!("CARGO_BIN_EXE_bigsound"))
        .args(["head-model", "load"])
        .arg(path)
        .env("XDG_DATA_HOME", data_home)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={scratch}/no-such-bus"),
        )
        .env("XDG_RUNTIME_DIR", scratch)
        .env_remove("PIPEWIRE_RUNTIME_DIR")
        .env_remove("PIPEWIRE_REMOTE")
        .output()
        .expect("running bigsound")
}

fn mkfifo(path: &Path) {
    let name =
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).expect("a path has no NUL");
    // SAFETY: `name` is a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

#[test]
fn hostile_files_are_refused() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("head-model-hostile");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let data_home = scratch.join("data");
    let at = |name: &str| scratch.join(name);

    let oversize = at("oversize.sofa");
    std::fs::File::create(&oversize)
        .unwrap()
        .set_len(FILE_LIMIT + 1)
        .unwrap();
    let garbage = at("garbage.sofa");
    std::fs::write(&garbage, (0..=255u8).cycle().take(4096).collect::<Vec<_>>()).unwrap();
    // An HDF5 signature, as a SOFA file starts, and nothing after it.
    let truncated = at("truncated.sofa");
    let mut hdf5 = b"\x89HDF\r\n\x1a\n".to_vec();
    hdf5.resize(4096, 0);
    std::fs::write(&truncated, hdf5).unwrap();
    let fifo = at("fifo.sofa");
    mkfifo(&fifo);
    let to_fifo = at("to-fifo.sofa");
    std::os::unix::fs::symlink(&fifo, &to_fifo).unwrap();
    let dangling = at("dangling.sofa");
    std::os::unix::fs::symlink(at("absent.sofa"), &dangling).unwrap();
    let folder = at("folder.sofa");
    std::fs::create_dir(&folder).unwrap();

    // What each refusal says: the size limit, libmysofa's refusal (or,
    // where the kernel has no Landlock, that the reader cannot be
    // confined), that it is no regular file, or the path that is missing.
    let cases: [(&Path, &str); 7] = [
        (&oversize, "larger than 64 MiB"),
        (&garbage, "SOFA"),
        (&truncated, "SOFA"),
        (&fifo, "not a regular file"),
        (&to_fifo, "not a regular file"),
        (&dangling, "dangling.sofa"),
        (&folder, "not a regular file"),
    ];
    for (path, said) in cases {
        let output = load(&data_home, path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}: {stderr}",
            path.display()
        );
        assert!(stderr.contains(said), "{}: {stderr}", path.display());
        assert!(!stderr.contains("panicked"), "{}: {stderr}", path.display());
        assert!(output.stdout.is_empty(), "{}: {output:?}", path.display());
        let models = data_home.join("bigsound/hrtf");
        let left: Vec<_> = std::fs::read_dir(&models)
            .map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{}: {left:?} left", path.display());
    }
    std::fs::remove_dir_all(scratch).unwrap();
}

/// The builder parses a SOFA file only once it is confined: when it cannot
/// confine itself (here the folder to confine it to is a file) it stops
/// with status 1 before libmysofa reads the file.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the builder itself, which waits for nothing"
)]
fn unconfined_builder_refuses() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("head-model-unconfined");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let sofa = scratch.join("head.sofa");
    std::fs::write(&sofa, b"not a SOFA file").unwrap();
    let out = scratch.join("out");
    std::fs::write(&out, b"").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_bigsound"))
        .arg(bigsound_core::heads::BUILD_COMMAND)
        .arg(&sofa)
        .arg(&out)
        .output()
        .expect("running bigsound");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot be confined"), "{stderr}");
    std::fs::remove_dir_all(scratch).unwrap();
}
