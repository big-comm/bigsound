//! systemd unit helpers for the AEC and output loaders.
//!
//! Routine setting changes do not restart the system audio stack because
//! that would interrupt every live stream whenever the user drags a slider.
//! The microphones' own filters run in each microphone's converter, from the
//! entries BigSound's script reads (`pipeline::capture`); the layout here is:
//!
//! - **Output control values** update the running graph via
//!   [`crate::services::pipewire::apply_live`]. No service restart, no audio
//!   glitch.
//! - **AEC lifecycle** toggles `biglinux-microphone-aec.service` alone; its
//!   `echo-cancel-source` is the smart filter of the microphone it captures,
//!   and BigSound's script moves that microphone's graph into it.
//! - **Output filter lifecycle** starts and stops
//!   `biglinux-microphone-output.service`, which holds the `output-biglinux`
//!   sink and the chain behind it. A new chain shape reloads the chain alone,
//!   so streams playing into the sink stay connected.
//!
//! Every unit runs the same `biglinux-microphone-pwloader` binary, a
//! client of the main PipeWire daemon.
//!
//! We never restart `wireplumber.service`. A stale drop-in in
//! `~/.config/wireplumber/wireplumber.conf.d/` is fine: WirePlumber
//! reads it on its next natural start-up, and live metadata covers the
//! interactive case.

use std::io;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};

use log::debug;

/// The loader units this module starts, restarts and stops. Shared with
/// `diagnostics`, the startup health probe and `cli repair`, which all name
/// the same units.
pub const AEC_UNIT: &str = "biglinux-microphone-aec.service";
pub const OUTPUT_UNIT: &str = "biglinux-microphone-output.service";

/// Restart the AEC loader. Only the `echo-cancel-source` virtual
/// source briefly disappears from the graph, and its recorders with it go
/// back to the microphone. Clears `failed` state first so a crash-loop
/// cannot block the restart.
pub fn restart_aec_service() -> io::Result<()> {
    let _ = run_systemctl(["--user", "reset-failed", AEC_UNIT]);
    run_systemctl(["--user", "restart", AEC_UNIT])?;
    debug!("pipewire: {AEC_UNIT} restarted");
    Ok(())
}

/// Start the AEC loader if it isn't already running.
pub fn start_aec_service() -> io::Result<()> {
    let _ = run_systemctl(["--user", "reset-failed", AEC_UNIT]);
    run_systemctl(["--user", "start", AEC_UNIT])?;
    debug!("pipewire: {AEC_UNIT} started");
    Ok(())
}

/// Stop the AEC loader. The `echo-cancel-source` virtual source
/// disappears from the graph; its recorders record from the microphone
/// again, whose graph BigSound's script loads back into it.
pub fn stop_aec_service() -> io::Result<()> {
    run_systemctl(["--user", "stop", AEC_UNIT])?;
    debug!("pipewire: {AEC_UNIT} stopped");
    Ok(())
}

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

/// Units that follow a single setting rather than the shape of the graph.
///
/// The loader units above are reconciled against what is actually present in the
/// PipeWire graph, and other steps wait on them. These two are not observed and
/// nothing waits on them: they run exactly while their feature is on, which is
/// what keeps them out of a session where the user never enabled it.
pub const AGC_UNIT: &str = "biglinux-microphone-agc.service";
pub const ROUTE_UNIT: &str = "biglinux-microphone-route.service";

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
