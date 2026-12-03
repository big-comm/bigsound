//! `voice-print`: the voice VoxLock keeps, and whether Only my voice can be
//! turned on on this computer.

use std::io::Write;
use std::process::ExitCode;

use biglinux_microphone::services::voice_print::{self, recording};
use serde_json::{Value, json};

use super::{exit_with, exit_with_error};

/// `voice-print show|record <microphone>|delete`.
pub(super) fn voice_print(verb: Option<&str>, args: &[String]) -> ExitCode {
    match (verb, args) {
        (Some("show"), []) => show(),
        (Some("record"), [microphone]) => record(microphone),
        (Some("delete"), []) => match voice_print::delete() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => exit_with(
                super::exit_code_of(&error),
                &format!("voice-print delete: {error}"),
            ),
        },
        _ => exit_with_error("voice-print: use show, record <microphone> or delete"),
    }
}

/// One line of `record`'s progress. A reader that went away is no reason
/// to stop before the microphones play their filters again, so a failed
/// write is let go: its closed input ends the recording.
fn step(line: &Value) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

/// Record the voice from `microphone`, a line of JSON per step on standard
/// output: `preparing`, `listening` twice a second of audio, then `saved`
/// or `failed` with its `cause`.
fn record(microphone: &str) -> ExitCode {
    step(&json!({ "step": "preparing" }));
    let mut listening = |progress: recording::Progress| {
        let mut line = serde_json::to_value(progress).unwrap_or_default();
        line["step"] = "listening".into();
        step(&line);
    };
    match recording::record(microphone, super::catch_termination(), &mut listening) {
        Ok(recording::Ended::Saved(voice)) => {
            step(&json!({ "step": "saved", "voice_seconds": voice }));
            ExitCode::SUCCESS
        }
        Ok(ended) => {
            let cause = ended.cause().unwrap_or_default();
            let mut line = json!({ "step": "failed", "cause": cause });
            if let recording::Ended::TooShort(voice) = ended {
                line["voice_seconds"] = voice.into();
            }
            step(&line);
            super::exit_with(
                ended.exit_code(),
                &format!("voice-print record: {cause}: the voice is as it was"),
            )
        }
        Err(error) => {
            step(&json!({ "step": "failed", "cause": "error", "message": error }));
            exit_with_error(&format!("voice-print record: {error}"))
        }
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
