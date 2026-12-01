//! CLI subcommand integration tests.
//!
//! Exercises the read-only subcommands of `biglinux-microphone-cli`
//! that don't touch the user's PipeWire daemon (`settings`,
//! `status`, `help`). Subcommands that talk to
//! systemd or the live graph are out of scope here: they need a real
//! session bus and are covered by manual / integration runs.
//!
//! Each test runs the binary built by `cargo` with a custom
//! `XDG_CONFIG_HOME` so it never reads or writes the developer's real
//! settings file.

#![cfg(not(miri))]
#![expect(
    clippy::disallowed_methods,
    reason = "tests read only files they made, the repository holds or /proc shows"
)]

use big_os_kit::subprocess::{BigSubprocessOutput, BigSubprocessSpec};

use tempfile::tempdir;

fn cli_path() -> String {
    // `CARGO_BIN_EXE_<name>` is set by Cargo for every test target so
    // we can locate the just-compiled binary regardless of the build
    // profile.
    env!("CARGO_BIN_EXE_biglinux-microphone-cli").to_owned()
}

fn run(args: &[&str], xdg: &std::path::Path) -> BigSubprocessOutput {
    let program = cli_path();
    BigSubprocessSpec::builder()
        .program(program.clone())
        .args(args)
        .env("XDG_CONFIG_HOME", xdg)
        .env_inherit(false)
        .allow_list([program])
        .build()
        .run()
        .expect("failed to spawn cli")
}

#[test]
fn help_subcommand_lists_known_commands() {
    let dir = tempdir().unwrap();
    let out = run(&["help"], dir.path());
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for cmd in ["settings", "apply", "set", "status", "doctor"] {
        assert!(text.contains(cmd), "help missing `{cmd}`:\n{text}");
    }
}

#[test]
fn help_names_every_set_key() {
    let dir = tempdir().unwrap();
    let refused = run(&["set"], dir.path());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    let (_, keys) = stderr.split_once("Keys: ").expect("set lists its keys");
    let help = String::from_utf8_lossy(&run(&["help"], dir.path()).stdout).into_owned();
    let (_, entry) = help.split_once("\n    set <key>").expect("help has set");
    let (entry, _) = entry
        .split_once("\n    status")
        .expect("status follows set");
    let named: Vec<&str> = entry
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .collect();
    for key in keys.trim().split(", ") {
        assert!(named.contains(&key), "set's help misses `{key}`:\n{entry}");
    }
}

/// voice-gate sets the gate of the model the change chooses, whichever
/// order the pairs come in.
#[test]
fn voice_gate_follows_model_in_any_order() {
    let dir = tempdir().unwrap();
    let render = |args: &[&str]| {
        let out = run(&[&["render"], args].concat(), dir.path());
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let model_first = render(&["model", "dpdfnet", "voice-gate", "on"]);
    assert!(
        model_first.contains("\"voice:Voice gate depth (dB)\":40"),
        "{model_first}"
    );
    assert_eq!(
        render(&["voice-gate", "on", "model", "dpdfnet"]),
        model_first
    );
}

/// Without PipeWire several checks fail; the doctor exits 1, as the
/// command's other failures do, never with their count, which could read as
/// one of the statuses 10 to 16.
#[test]
fn doctor_exits_one_on_failures() {
    let dir = tempdir().unwrap();
    let out = run(&["doctor"], dir.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("check(s) failed"), "{stdout}");
    assert_eq!(out.status.code(), Some(1), "{stdout}");
}

/// The routing script WirePlumber would take from the user's data folder,
/// wherever XDG_DATA_HOME puts it, is named.
#[test]
fn doctor_finds_script_override() {
    let dir = tempdir().unwrap();
    let scripts = dir.path().join("data/wireplumber/scripts/biglinux");
    std::fs::create_dir_all(&scripts).unwrap();
    let copy = scripts.join("echo-cancel-routing.lua");
    std::fs::write(&copy, "-- a stale copy\n").unwrap();
    let program = cli_path();
    let out = BigSubprocessSpec::builder()
        .program(program.clone())
        .arg("doctor")
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .env_inherit(false)
        .allow_list([program])
        .build()
        .run()
        .expect("failed to spawn cli");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&copy.display().to_string()), "{stdout}");
}

/// A watch of no time would disarm the probe's timer and run until a
/// signal: it is refused before PipeWire is reached.
#[test]
fn probe_refuses_zero_duration() {
    let program = env!("CARGO_BIN_EXE_biglinux-microphone-probe");
    let out = BigSubprocessSpec::builder()
        .program(program)
        .args(["--duration-ms", "0"])
        .env_inherit(false)
        .allow_list([program])
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .run()
        .expect("failed to spawn the probe");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--duration-ms"), "{stderr}");
}

#[test]
fn unknown_subcommand_exits_with_failure() {
    let dir = tempdir().unwrap();
    let out = run(&["does-not-exist"], dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown command"));
}

#[test]
fn settings_dump_returns_pretty_json() {
    let dir = tempdir().unwrap();
    let out = run(&["settings"], dir.path());
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    // Pretty-printed JSON: at least one newline, opens with a brace.
    assert!(text.starts_with('{'));
    assert!(text.contains('\n'));
    // Field names from the typed model.
    for k in ["noise_reduction", "compressor", "output_filter"] {
        assert!(text.contains(k), "settings dump missing `{k}`:\n{text}");
    }
}

/// The error names the file in the words BigSound's window reads as a
/// damaged file (core's state_files.rs).
#[test]
fn corrupt_settings_reported_and_kept() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("biglinux-microphone/settings.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{broken").unwrap();
    let damaged = format!("error: {} cannot be read (", path.display());
    for args in [&["settings"][..], &["profile", "list"][..], &["apply"][..]] {
        let out = run(args, dir.path());
        // The status the reconcile unit does not restart on.
        assert_eq!(out.status.code(), Some(17), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.starts_with(&damaged), "{args:?}: {stderr}");
        assert!(
            stderr
                .trim_end()
                .ends_with("so nothing was changed: fix the file or move it away"),
            "{args:?}: {stderr}"
        );
    }
    // The doctor names the file it cannot read rather than judge defaults.
    let doctor = run(&["doctor"], dir.path());
    let stdout = String::from_utf8_lossy(&doctor.stdout);
    assert!(
        stdout.contains(&format!("[FAIL] settings readable: {}", path.display())),
        "{stdout}"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{broken");
}

/// `autostart`, the command of the reconcile unit, keeps the status the unit
/// does not restart on, though the mirror it publishes after a reconcile would
/// fail on the same file.
#[test]
fn autostart_damaged_settings_final() {
    let dir = tempdir().unwrap();
    let config = dir.path().join("biglinux-microphone");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"), "{broken").unwrap();
    // Already purged: no `systemctl --user` reaches the session running the test.
    std::fs::write(config.join("legacy-purged-4"), "").unwrap();
    let runtime = dir.path().join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    let program = cli_path();
    let out = BigSubprocessSpec::builder()
        .program(program.clone())
        .arg("autostart")
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("XDG_RUNTIME_DIR", &runtime)
        .env_inherit(false)
        .allow_list([program])
        .build()
        .run()
        .expect("failed to spawn cli");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(17), "{stderr}");
    assert!(!stderr.contains("are saved"), "{stderr}");
}

/// A damaged microphone-chains.json is reported by `microphone show`, so
/// the window says the settings cannot be read instead of showing a chain
/// that follows every microphone; the file stays as it was.
#[test]
fn damaged_chains_reported() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bigsound/microphone-chains.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{broken").unwrap();
    let out = run(&["microphone", "show", "alsa_input.internal"], dir.path());
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("microphone-chains.json"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{broken");
}

#[test]
fn status_prints_one_json_line() {
    let dir = tempdir().unwrap();
    let out = run(&["status"], dir.path());
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim();
    // Plasma applet parses this with JSON.parse; assert the shape.
    assert!(line.starts_with('{') && line.ends_with('}'));
    assert!(line.contains("\"mic_enabled\":"));
    assert!(line.contains("\"output_enabled\":"));
}

/// The microphone's filters run in its own converter: no loader chain is
/// printed for them, and BigSound's mirror holds what they play.
#[test]
fn mic_conf_is_gone() {
    let dir = tempdir().unwrap();
    let out = run(&["mic-conf"], dir.path());
    assert!(!out.status.success());
    let help = String::from_utf8_lossy(&run(&["help"], dir.path()).stdout).into_owned();
    assert!(!help.contains("mic-conf") && !help.contains("voice-changer"));
}

/// The output filter is BigSound's WirePlumber script's: the commands that
/// drove its loader are gone.
#[test]
fn output_loader_commands_are_gone() {
    let dir = tempdir().unwrap();
    for command in [
        "output-filter",
        "output-conf",
        "output-sink-conf",
        "reload",
        "live-update",
        "remove",
    ] {
        assert!(!run(&[command], dir.path()).status.success(), "{command}");
    }
}

/// The high-pass and the volume gate left the microphone: their keys are
/// unknown to `set` and `microphone set`, which change nothing.
#[test]
fn removed_filter_keys_refused() {
    let dir = tempdir().unwrap();
    for key in ["hpf", "gate", "gate-intensity"] {
        for args in [
            vec!["set", key, "on"],
            vec!["microphone", "set", "mic0", key, "on"],
        ] {
            let out = run(&args, dir.path());
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains(&format!("unknown key `{key}`")),
                "{args:?}: {stderr}"
            );
        }
    }
    assert!(
        !dir.path()
            .join("biglinux-microphone/settings.json")
            .exists()
    );
}

#[test]
fn eq_writes_leave_equalizer_off() {
    // The equalizer is off until somebody asks for it. Sending the sliders'
    // current position, which the window does whenever a preset is rendered,
    // must stay a write to `bands`, not a decision to shape the microphone.
    // The value is persisted before the graph is reconciled, and reconciling
    // needs a PipeWire this harness does not have, so read the file rather
    // than the exit status.
    let dir = tempdir().unwrap();
    let saved = |dir: &std::path::Path| -> serde_json::Value {
        let raw = std::fs::read_to_string(dir.join("biglinux-microphone/settings.json"))
            .expect("settings written");
        serde_json::from_str(&raw).expect("valid json")
    };
    for (key, value) in [
        ("mic-eq-bands", "3,0,0,0,0,0,0,0,0,0"),
        ("mic-eq-preset", "voice_boost"),
    ] {
        run(&["set", key, value], dir.path());
        assert_eq!(
            saved(dir.path())["equalizer"]["enabled"],
            false,
            "`set {key}` enabled the equalizer by itself"
        );
    }
    run(&["set", "mic-equalizer", "on"], dir.path());
    assert_eq!(saved(dir.path())["equalizer"]["enabled"], true);
}

#[test]
fn eq_refuses_non_finite_gains() {
    for invalid in ["NaN", "inf", "-inf"] {
        let dir = tempdir().unwrap();
        let value = format!("{invalid},0,0,0,0,0,0,0,0,0");
        let out = run(&["set", "mic-eq-bands", &value], dir.path());
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("finite"));
        assert!(
            !dir.path()
                .join("biglinux-microphone/settings.json")
                .exists()
        );
    }
}

/// `level-range` takes two percentages or `off`, then at most a microphone;
/// a microphone the session lacks is refused before the settings change.
#[test]
fn level_range_words_refused() {
    let dir = tempdir().unwrap();
    // The words are judged before the microphone is looked for; a value
    // may carry the percent sign the usage shows.
    let cases: [(&[&str], &str); 5] = [
        (&["level-range"], "give a low and a high percentage"),
        (
            &["level-range", "90", "210", "mic", "more"],
            "give a low and a high percentage",
        ),
        (
            &["level-range", "off", "qa-nobody"],
            "qa-nobody is no real microphone",
        ),
        (
            &["level-range", "150x", "210", "qa-nobody"],
            "two percentages",
        ),
        (
            &["level-range", "150%", "210%", "qa-nobody"],
            "qa-nobody is no real microphone",
        ),
    ];
    for (args, said) in cases {
        let out = run(args, dir.path());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(said),
            "{args:?}: {stderr}"
        );
    }
    assert!(
        !dir.path()
            .join("biglinux-microphone/settings.json")
            .exists()
    );
}

/// `listen-back` needs a microphone of the session and starts nothing
/// for another.
#[test]
fn listen_back_needs_a_microphone() {
    let dir = tempdir().unwrap();
    let cases: [(&[&str], &str); 2] = [
        (&["listen-back"], "name the microphone"),
        (
            &["listen-back", "qa-nobody"],
            "qa-nobody is no real microphone",
        ),
    ];
    for (args, said) in cases {
        let out = run(args, dir.path());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(said),
            "{args:?}: {stderr}"
        );
    }
}

/// The exit statuses a caller tells apart: a refusal keeps its own and
/// publishes nothing; a change saved without a PipeWire to publish into
/// (none in this harness) is 16; the settings' lock held elsewhere is 15,
/// and nothing changed.
#[test]
fn set_exit_statuses() {
    let dir = tempdir().unwrap();
    let settings = dir.path().join("biglinux-microphone/settings.json");
    let out = run(&["set", "mic-intensity", "140"], dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("saved"), "{stderr}");
    assert!(!settings.exists());

    let out = run(&["set", "mic", "on"], dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(16), "{stderr}");
    assert!(settings.exists());

    let before = std::fs::read(&settings).unwrap();
    let lock = std::fs::File::open(settings.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    let out = run(&["set", "mic", "off"], dir.path());
    assert_eq!(
        out.status.code(),
        Some(15),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read(&settings).unwrap(), before);

    // Every command that writes the settings tells the held lock apart.
    let program = cli_path();
    let busy = |args: &[&str]| {
        BigSubprocessSpec::builder()
            .program(program.clone())
            .args(args)
            .env("XDG_CONFIG_HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .env_inherit(false)
            .allow_list([program.clone()])
            .build()
            .run()
            .expect("failed to spawn cli")
    };
    for args in [
        &["profile", "save", "Studio"][..],
        &["voice-print", "delete"][..],
    ] {
        let out = busy(args);
        assert_eq!(
            out.status.code(),
            Some(15),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(std::fs::read(&settings).unwrap(), before);
}

/// "Studio A" and "Studio-A" share a key: the second is refused, and the
/// first label saved again updates its scenario.
#[test]
fn scenario_label_collision_refused() {
    let dir = tempdir().unwrap();
    // Saved (16: without PipeWire to publish to).
    let saved_code = |args: &[&str]| run(args, dir.path()).status.code();
    let saved = run(&["profile", "save", "Studio A"], dir.path());
    assert_eq!(
        saved.status.code(),
        Some(16),
        "{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    let other = run(&["profile", "save", "Studio-A"], dir.path());
    let stderr = String::from_utf8_lossy(&other.stderr);
    assert_eq!(other.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Studio A"), "{stderr}");
    assert_eq!(saved_code(&["profile", "save", "Studio A"]), Some(16));
}
