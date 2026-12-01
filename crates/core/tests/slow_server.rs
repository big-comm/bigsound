//! `Sound::connect` against a PipeWire that answers late, within the time
//! it waits: the private one `scripts/audio-session.sh` starts, never the
//! machine's, stopped for a while.
//!
//! ```text
//! scripts/audio-session.sh cargo test -p bigsound-core --test slow_server -- --ignored
//! ```

use bigsound_audio::Identity;
use bigsound_core::sound::Sound;
use std::time::Duration;

const TESTED: Identity = Identity {
    app_id: "org.example.SlowServer",
    app_name: "SlowServer",
    meter_name: "slow-server.meter",
};

/// How long the server stays stopped: past the 2 s a busy machine was
/// seen to need more than, within the time a command waits.
const STOPPED: Duration = Duration::from_secs(3);

#[test]
#[ignore = "needs scripts/audio-session.sh"]
fn late_server_still_connects() {
    let pid: libc::pid_t = std::env::var("AUDIO_SESSION_PIPEWIRE_PID")
        .expect("not inside scripts/audio-session.sh")
        .parse()
        .expect("a process id");
    // SAFETY: kill(2) with integer arguments reads no memory.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let resume = std::thread::spawn(move || {
        std::thread::sleep(STOPPED);
        // SAFETY: as above.
        unsafe { libc::kill(pid, libc::SIGCONT) }
    });
    let connected = Sound::connect(TESTED);
    assert_eq!(resume.join().expect("the resuming thread"), 0);
    assert!(connected.is_ok(), "{:?}", connected.err());
}
