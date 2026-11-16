// SPDX-License-Identifier: GPL-3.0-or-later
//! Dropping a connection leaves the server. Its own binary, so no other test in
//! this process holds a connection while the client list is read.
//!
//! ```text
//! scripts/audio-session.sh --fixtures cargo test -p bigsound-audio --test hang_up -- --ignored
//! ```

use std::process::Command;
use std::time::{Duration, Instant};

use bigsound_audio::{AudioConnection, AudioEvent, Identity};

const PATIENCE: Duration = Duration::from_secs(10);

const TESTED: Identity = Identity {
    app_id: "org.example.HangUp",
    app_name: "HangUp",
    meter_name: "hang-up.meter",
};

/// Whether the server still lists a client opened by this process, as
/// `pw-dump` reads it from the server.
fn still_connected() -> bool {
    let output = Command::new("pw-dump")
        .output()
        .unwrap_or_else(|error| panic!("pw-dump does not run: {error}"));
    assert!(output.status.success(), "pw-dump failed: {}", output.status);
    String::from_utf8_lossy(&output.stdout)
        .contains(&format!("\"pipewire.sec.pid\": {},", std::process::id()))
}

#[test]
#[ignore = "needs scripts/audio-session.sh"]
fn dropped_connection_leaves_server() {
    assert!(
        std::env::var_os("AUDIO_SESSION_PIPEWIRE_PID").is_some(),
        "not inside scripts/audio-session.sh --fixtures"
    );

    let audio = AudioConnection::spawn(TESTED);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("no graph arrived");
        if let AudioEvent::Graph(graph) = audio.events.recv_timeout(left).expect("no graph arrived")
            && graph.nodes().next().is_some()
        {
            break;
        }
    }
    assert!(still_connected(), "the reading came from somewhere else");
    drop(audio);

    let deadline = Instant::now() + PATIENCE;
    while still_connected() {
        assert!(
            Instant::now() < deadline,
            "still connected {PATIENCE:?} after the drop"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
