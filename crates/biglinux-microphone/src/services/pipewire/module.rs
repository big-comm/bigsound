//! The level daemon's systemd unit. The microphones' filters, the echo
//! canceller and the Voice filter are BigSound's WirePlumber script's, from the
//! entries the microphone app publishes (`pipeline::capture`): no unit here
//! runs them, and setting changes restart nothing.

use std::io;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};

use log::debug;

/// A unit that follows a single setting: it runs exactly while its feature
/// is on, which keeps it out of a session where the user never enabled it.
pub const AGC_UNIT: &str = "biglinux-microphone-agc.service";

/// Bring `unit` to `running`. Idempotent: systemd treats a `start` on a running
/// unit and a `stop` on a stopped one as no-ops.
pub fn set_unit_running(unit: &str, running: bool) -> io::Result<()> {
    if running {
        let _ = run_systemctl(["--user", "reset-failed", unit]);
        run_systemctl(["--user", "start", unit])?;
    } else {
        run_systemctl(["--user", "stop", unit])?;
    }
    debug!(
        "pipewire: {unit} {}",
        if running { "started" } else { "stopped" }
    );
    Ok(())
}

fn run_systemctl<const N: usize>(args: [&str; N]) -> io::Result<()> {
    let output = BigSubprocessSpec::builder()
        .program("/usr/bin/systemctl")
        .args(args)
        .stdout(BigSubprocessOutputMode::Null)
        .allow_list(["/usr/bin/systemctl"])
        .unix_process_group(true)
        .build()
        .run()
        .map_err(io::Error::other)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "systemctl {args:?} exited with {:?}",
            output.status.code()
        )))
    }
}
