//! The exit statuses `docs/usuario/linha-de-comando.md` lists: 0 when the
//! command did what it asked, 1 when the daemon did not answer, 2 for a
//! command typed wrong.

use std::process::{Command, Output};

/// `bigsound args` on a session bus that does not exist, so no daemon
/// answers.
fn without_daemon(args: &[&str]) -> Output {
    let bus = concat!("unix:path=", env!("CARGO_TARGET_TMPDIR"), "/no-such-bus");
    Command::new(env!("CARGO_BIN_EXE_bigsound"))
        .args(args)
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .output()
        .expect("running bigsound")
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
        let output = without_daemon(args);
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
    let output = without_daemon(&["show"]);
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(!output.stderr.is_empty(), "{output:?}");
}
