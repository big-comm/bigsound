//! The exit statuses `docs/usuario/linha-de-comando.md` lists: 0 when the
//! command did what it asked, 1 when the daemon did not answer or the
//! doctor found a problem, 2 for a command typed wrong.

use std::process::{Command, Output};

/// `bigsound args` on a session bus and a runtime directory where no
/// daemon and no PipeWire answer.
fn without_daemon(args: &[&str]) -> Command {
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
    let cases: [(&[&str], i32); 4] = [
        (&["--help"], 0),
        (&["show"], 1),
        (&["status"], 1),
        (&["set", "bigloud:amount", "loud"], 2),
    ];
    for (args, expected) in cases {
        let output = run(&mut without_daemon(args));
        assert_eq!(
            output.status.code(),
            Some(expected),
            "bigsound {args:?}: stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn show_without_daemon_prints_nothing() {
    let output = run(&mut without_daemon(&["show"]));
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(!output.stderr.is_empty(), "{output:?}");
}

#[test]
fn doctor_reports_unset_home() {
    let output = run(without_daemon(&["doctor"])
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
