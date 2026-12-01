//! The exit statuses `docs/user/en/command-line.md` lists: 0 when the
//! command did what it asked, 1 when PipeWire did not answer or the doctor
//! found a problem, 2 for a command typed wrong.

use std::process::{Command, Output};

/// `bigsound args` on a session bus and a runtime directory where no
/// PipeWire answers.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the command itself, which waits for nothing"
)]
fn alone(args: &[&str]) -> Command {
    let scratch = env!("CARGO_TARGET_TMPDIR");
    let mut command = Command::new(env!("CARGO_BIN_EXE_bigsound"));
    command
        .args(args)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={scratch}/no-such-bus"),
        )
        .env("XDG_RUNTIME_DIR", scratch)
        .env_remove("PIPEWIRE_RUNTIME_DIR")
        .env_remove("PIPEWIRE_REMOTE");
    command
}

fn run(command: &mut Command) -> Output {
    command.output().expect("running bigsound")
}

#[test]
fn statuses_follow_the_table() {
    let cases: [(&[&str], i32); 6] = [
        (&["--help"], 0),
        (&["show"], 1),
        (&["status"], 1),
        (&["set", "bigloud:amount", "loud"], 2),
        (&["profile", "export", "out.bigsound.json"], 2),
        (
            &[
                "profile",
                "export",
                "--current",
                "Rock",
                "out.bigsound.json",
            ],
            2,
        ),
    ];
    for (args, expected) in cases {
        let output = run(&mut alone(args));
        assert_eq!(
            output.status.code(),
            Some(expected),
            "bigsound {args:?}: stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Without PipeWire a command prints nothing on stdout and says why on
/// stderr: no server answers.
#[test]
fn show_without_pipewire_prints_nothing() {
    let output = run(&mut alone(&["show"]));
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not running"), "{stderr}");
}

/// The refusal comes before PipeWire is asked, so it holds without it.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the test reads the file it wrote"
)]
fn export_keeps_existing_file() {
    let file = concat!(env!("CARGO_TARGET_TMPDIR"), "/existing.bigsound.json");
    std::fs::write(file, "kept").unwrap();
    let output = run(&mut alone(&["profile", "export", "--current", file]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--force"), "{stderr}");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "kept");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn doctor_reports_unset_home() {
    let output = run(alone(&["doctor"])
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("problem  HOME, XDG_CONFIG_HOME, XDG_DATA_HOME"),
        "{stdout}"
    );
}
