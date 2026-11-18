//! systemd unit helpers for the output loader and the level daemon.
//!
//! Routine setting changes do not restart the system audio stack because
//! that would interrupt every live stream whenever the user drags a slider.
//! The microphones' own filters run in each microphone's converter, from the
//! entries BigSound's script reads (`pipeline::capture`); the layout here is:
//!
//! - **Output control values** update the running graph via
//!   [`crate::services::pipewire::apply_live`]. No service restart, no audio
//!   glitch.
//! - **Echo cancellation** is BigSound's script's: WirePlumber loads the
//!   canceller as the `echo-cancel` entry asks (`pipeline::capture`).
//! - **Output filter lifecycle** starts and stops
//!   `biglinux-microphone-output.service`, which holds the `output-biglinux`
//!   sink and the chain behind it. A new chain shape reloads the chain alone,
//!   so streams playing into the sink stay connected.
//!
//! The output unit runs `biglinux-microphone-pwloader`, a client of the
//! main PipeWire daemon.
//!
//! We never restart `wireplumber.service`. A stale drop-in in
//! `~/.config/wireplumber/wireplumber.conf.d/` is fine: WirePlumber
//! reads it on its next natural start-up, and live metadata covers the
//! interactive case.

use std::io;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};

use log::debug;

/// The loader unit this module starts, restarts and stops. Shared with
/// `diagnostics`, the startup health probe and `cli repair`, which all name
/// it.
pub const OUTPUT_UNIT: &str = "biglinux-microphone-output.service";

/// Start the output loader. Idempotent. Clears `failed` state first.
pub fn start_output_service() -> io::Result<()> {
    let _ = run_systemctl(["--user", "reset-failed", OUTPUT_UNIT]);
    run_systemctl(["--user", "start", OUTPUT_UNIT])?;
    debug!("pipewire: {OUTPUT_UNIT} started");
    Ok(())
}

/// Restart the output loader — used whenever the on-disk
/// `output.args` has changed and the running instance must pick it up.
pub fn restart_output_service() -> io::Result<()> {
    let _ = run_systemctl(["--user", "reset-failed", OUTPUT_UNIT]);
    run_systemctl(["--user", "restart", OUTPUT_UNIT])?;
    debug!("pipewire: {OUTPUT_UNIT} restarted");
    Ok(())
}

/// Rebuild the output chain from `output.args` behind a sink that stays.
pub fn reload_output_service() -> io::Result<()> {
    run_systemctl(["--user", "reload", OUTPUT_UNIT])?;
    debug!("pipewire: {OUTPUT_UNIT} reloaded");
    Ok(())
}

/// Stop the output loader so its sink disappears from the graph.
/// WirePlumber moves the streams that played into it to the default device.
pub fn stop_output_service() -> io::Result<()> {
    run_systemctl(["--user", "stop", OUTPUT_UNIT])?;
    debug!("pipewire: {OUTPUT_UNIT} stopped");
    Ok(())
}

/// A unit that follows a single setting rather than the shape of the graph.
///
/// The loader unit above is reconciled against what is actually present in the
/// PipeWire graph, and other steps wait on it. This one is not observed and
/// nothing waits on it: it runs exactly while its feature is on, which is what
/// keeps it out of a session where the user never enabled it.
pub const AGC_UNIT: &str = "biglinux-microphone-agc.service";

/// Bring `unit` to `running`. Idempotent — systemd treats a `start` on a running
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
