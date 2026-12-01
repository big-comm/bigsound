//! Several programs writing the files under `$XDG_CONFIG_HOME/bigsound`
//! at once, as the window and the command line do: each test
//! runs this test binary again as separate processes with their own
//! configuration directory, so the lock is the one between processes.
#![expect(
    clippy::disallowed_methods,
    reason = "the tests of the lock call the writer itself"
)]

use bigsound_core::Error;
use bigsound_core::adjustments::Adjustment;
use bigsound_core::state_files::{Files, Publishing, write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Set in a child: the role test it runs does its work.
const ROLE: &str = "BIGSOUND_WRITER_ROLE";

/// Writes each child makes in [`concurrent_writers_lose_nothing`].
const WRITES: u32 = 200;

/// A new, empty configuration directory for `test`.
fn config_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("writers-{test}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the target directory is writable");
    dir
}

/// This test binary running role test `role` with `dir` as
/// `XDG_CONFIG_HOME`.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs its own binary as the second writer"
)]
fn child(role: &str, dir: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("the test binary has a path"));
    command
        .args(["--exact", role, "--test-threads", "1", "--nocapture"])
        .env(ROLE, "1")
        .env("XDG_CONFIG_HOME", dir)
        .env("XDG_DATA_HOME", dir);
    command
}

fn acting() -> bool {
    std::env::var_os(ROLE).is_some()
}

fn adjustments_file(dir: &Path) -> PathBuf {
    dir.join("bigsound/device-controls.json")
}

/// The count device `counter` holds in `files`.
fn count(files: &Files) -> u32 {
    let entry = files.adjustments.get("counter");
    let count = entry.and_then(|entry| entry.changes.get("count")).copied();
    count.unwrap_or(0.0) as u32
}

/// Raise the count by one, read and written under the lock.
fn increment() -> Result<(), Error> {
    write(
        |files| {
            let next = f64::from(count(files) + 1);
            files.adjustments.remember(Adjustment {
                device: "counter".into(),
                profile: "BigSound".into(),
                changes: [("count".to_string(), next)].into(),
                head_model: None,
                chosen: Some(false),
                ..Default::default()
            });
            Ok(())
        },
        |_, _| Ok(()),
    )
}

#[test]
fn role_increments() {
    if acting() {
        for _ in 0..WRITES {
            increment().unwrap();
        }
    }
}

/// Two processes, each raising one count 200 times, read-modify-write:
/// the count ends at 400.
#[test]
fn concurrent_writers_lose_nothing() {
    if acting() {
        return;
    }
    let dir = config_dir("concurrent");
    let mut writers: Vec<_> = (0..2)
        .map(|_| child("role_increments", &dir).spawn().unwrap())
        .collect();
    for writer in &mut writers {
        assert!(writer.wait().unwrap().success());
    }
    let bytes = std::fs::read(adjustments_file(&dir)).unwrap();
    let adjustments = bigsound_core::adjustments::Adjustments::parse(&bytes).unwrap();
    let count = adjustments.get("counter").unwrap().changes["count"];
    assert_eq!(count, f64::from(2 * WRITES));
}

#[test]
fn role_writes_forever() {
    if acting() {
        // Sixteen devices of every control: a file of tens of kilobytes.
        let controls: Vec<String> = (0..43).map(|n| format!("control:number_{n}")).collect();
        for round in 0..u32::MAX {
            write(
                |files| {
                    for device in 0..16 {
                        files.adjustments.remember(Adjustment {
                            device: format!("device-{device}"),
                            profile: "BigSound".into(),
                            changes: controls
                                .iter()
                                .map(|name| (name.clone(), f64::from(round)))
                                .collect(),
                            head_model: None,
                            chosen: Some(true),
                            ..Default::default()
                        });
                    }
                    Ok(())
                },
                |_, _| Ok(()),
            )
            .unwrap();
        }
    }
}

/// A writer killed at any moment leaves the file whole: 40 kills, each
/// after a little while of writing, and the file parses after every one.
#[test]
fn killed_writer_leaves_valid_file() {
    if acting() {
        return;
    }
    let dir = config_dir("killed");
    let file = adjustments_file(&dir);
    for kill in 0..40u64 {
        let mut writer = child("role_writes_forever", &dir).spawn().unwrap();
        // A loaded machine starts the writer late: kill it once it wrote.
        while !file.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30 + kill * 7 % 50));
        writer.kill().unwrap();
        writer.wait().unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let parsed = bigsound_core::adjustments::Adjustments::parse(&bytes);
        assert!(parsed.is_ok(), "after kill {kill}: {parsed:?}");
    }
    // What a writer killed between creating its temporary file and the
    // rename leaves goes with the next write once a minute old; a live
    // writer's stays. 4194304 is past the largest pid Linux hands out.
    let beside = |pid: u32| dir.join(format!("bigsound/.device-controls.json.tmp.{pid}.0"));
    let (dead, live) = (beside(4_194_304), beside(std::process::id()));
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(600);
    for path in [&dead, &live] {
        std::fs::write(path, "{").unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(long_ago).unwrap();
    }
    assert!(child("role_writes_once", &dir).status().unwrap().success());
    assert_eq!((dead.exists(), live.exists()), (false, true));
}

#[test]
fn role_writes_once() {
    if acting() {
        let written = increment();
        println!(
            "result: {}",
            written.map_or_else(|e| format!("{e:?}"), |()| "ok".into())
        );
    }
}

/// A file of a newer version than this build knows is refused, and nothing
/// is written; a file without a version reads as the current one.
#[test]
fn newer_version_refused() {
    if acting() {
        return;
    }
    for (file, newer) in [
        ("device-controls.json", r#"{"version": 99, "devices": []}"#),
        (
            "voice-programs.json",
            r#"{"version": 2, "programs": ["firefox"]}"#,
        ),
    ] {
        let dir = config_dir("newer");
        let path = dir.join("bigsound").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, newer).unwrap();
        let output = child("role_writes_once", &dir).output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(said.contains("result: Newer {"), "{file}: {said}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer, "{file}");
        if file != "device-controls.json" {
            assert!(!adjustments_file(&dir).exists(), "{file}");
        }
    }
    let dir = config_dir("unversioned");
    let path = dir.join("bigsound/voice-programs.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"["firefox"]"#).unwrap();
    let output = child("role_writes_once", &dir).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("result: ok"));
}

/// A file that does not parse is refused by a writer, which would
/// otherwise save its default over every entry the file holds.
#[test]
fn malformed_file_refused() {
    if acting() {
        return;
    }
    for (file, malformed) in [
        ("device-controls.json", r#"{"version": 3, "devices": 5}"#),
        ("voice-programs.json", "{"),
        (
            "microphone-chains.json",
            r#"{"version": 1, "microphones": []}"#,
        ),
    ] {
        let dir = config_dir("malformed");
        let path = dir.join("bigsound").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, malformed).unwrap();
        let output = child("role_writes_once", &dir).output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            said.contains("result: Failed(") && said.contains(file),
            "{file}: {said}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed, "{file}");
        if file != "device-controls.json" {
            assert!(!adjustments_file(&dir).exists(), "{file}");
        }
    }
}

#[test]
fn role_fails_to_publish() {
    if acting() {
        let dir = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap());
        let preset = dir.join("bigsound/profiles/99-user-mine.json");
        let failed = write(
            |files| {
                files.enabled = false;
                files.save_preset(&preset, r#"{"name": "Mine", "params": {}}"#)?;
                Ok(())
            },
            |files, publishing| {
                // The mirror is rendered again from the files put back.
                println!("published {publishing:?} enabled={}", files.enabled);
                match publishing {
                    Publishing::Change => Err(Error::Failed("injected".into())),
                    Publishing::Restore => Ok(()),
                }
            },
        );
        println!("result: {failed:?}");
    }
}

/// A change whose mirror cannot be published leaves every file as it was:
/// the on/off choice still on, no preset written.
#[test]
fn failed_publish_undoes_files() {
    if acting() {
        return;
    }
    let dir = config_dir("failed-publish");
    std::fs::create_dir_all(dir.join("bigsound/profiles")).unwrap();
    std::fs::write(dir.join("bigsound/enabled"), "1\n").unwrap();
    let output = child("role_fails_to_publish", &dir).output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("result: Err(Failed(\"injected\"))"), "{said}");
    assert!(
        said.contains("published Change enabled=false")
            && said.contains("published Restore enabled=true"),
        "{said}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("bigsound/enabled")).unwrap(),
        "1\n"
    );
    assert!(!dir.join("bigsound/profiles/99-user-mine.json").exists());
}
