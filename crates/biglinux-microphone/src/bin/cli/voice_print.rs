//! `voice-print`: the voice VoxLock keeps, and whether VoxLock can be
//! chosen on this computer.

use std::process::ExitCode;

use biglinux_microphone::services::voice_print;

use super::exit_with_error;

/// `voice-print show`.
pub(super) fn voice_print(verb: Option<&str>, args: &[String]) -> ExitCode {
    match (verb, args) {
        (Some("show"), []) => show(),
        _ => exit_with_error("voice-print: use show"),
    }
}

/// Print [`voice_print::Standing`] as one JSON object.
fn show() -> ExitCode {
    match serde_json::to_string(&voice_print::standing()) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&format!("voice-print show: {error}")),
    }
}
