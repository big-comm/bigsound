//! A preset name `bigsound` lets a preset be saved or renamed under is one
//! `bigsound profile list` reads back; a name an older release or a person
//! wrote, longer or with spaces around it, is listed too, and one with a
//! control character is not.

use bigsound_core::presets::{check_preset_name, new_preset_path};
use bigsound_core::profiles::Profile;
use std::path::Path;
use std::process::Command;

/// A preset named `name`, as a save writes it.
fn preset(name: &str) -> String {
    let mut profile: Profile =
        serde_json::from_str(include_str!("../../core/data/profiles/00-default.json"))
            .expect("the bundled profile parses");
    profile.name = name.to_owned();
    serde_json::to_string_pretty(&profile).expect("a profile serializes")
}

/// The profiles `bigsound profile list` reads with `config_home` as
/// `XDG_CONFIG_HOME`.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the command itself, which reads only files"
)]
fn listed(config_home: &Path) -> Vec<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_bigsound"))
        .args(["profile", "list"])
        .env("XDG_CONFIG_HOME", config_home)
        .output()
        .expect("running bigsound");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .expect("names are UTF-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Names of 64 characters in scripts of one to four bytes each, as the
/// window's entry takes them, names a save refuses but a file may hold, and
/// names no profile file may hold.
#[test]
fn saved_names_are_listed() {
    let config_home = tempfile::tempdir().unwrap();
    let dir = config_home.path().join("bigsound/profiles");
    std::fs::create_dir_all(&dir).unwrap();
    let saved = [
        "a".repeat(64),
        "é".repeat(64),
        "音".repeat(43),
        "音".repeat(64),
        "🎧".repeat(33),
        "🎧".repeat(64),
    ];
    let written_elsewhere = ["x".repeat(65), " padded".to_owned()];
    let refused = ["tab\there".to_owned(), "   ".to_owned()];
    for name in saved.iter().chain(&written_elsewhere).chain(&refused) {
        let path = new_preset_path(&dir, name).unwrap();
        std::fs::write(path, preset(name)).unwrap();
    }
    let listed = listed(config_home.path());
    for name in &saved {
        assert!(check_preset_name(name).is_ok(), "{name}");
        assert!(listed.contains(name), "{name} not in {listed:?}");
    }
    for name in &written_elsewhere {
        assert!(check_preset_name(name).is_err(), "{name}");
        assert!(listed.contains(name), "{name:?} not in {listed:?}");
    }
    for name in &refused {
        assert!(!listed.contains(name), "{name:?} in {listed:?}");
    }
}
