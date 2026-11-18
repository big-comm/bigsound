//! `bigsound voice`: Voz by the command itself, through `bigsound_core`'s
//! `voice` and `voice_filter`. A program remembered or forgotten goes into
//! the files and the mirror under their lock, and the same command turns
//! the BigLinux microphone app's filter on or off (see
//! `voice_filter::remember`). Choices per playing stream are the window's.

// allow-noisy-log: printing is the interface of the command.

use crate::{connect, VoiceCmd};
use anyhow::Result;
use bigsound_core::metadata::DEVICES;
use bigsound_core::sound::Sound;
use bigsound_core::state::printable;
use bigsound_core::state_files::Files;
use bigsound_core::voice;
use bigsound_core::voice_filter::{self, Filter, Readiness, Unusable};
use std::process::ExitCode;

/// What to install when the microphone app lacks voice cleanup.
pub const INSTALL: &str =
    "needs the BigLinux microphone app with voice cleanup: install or update \
                       biglinux-noise-reduction-pipewire";

pub fn run(cmd: VoiceCmd) -> Result<ExitCode> {
    match cmd {
        VoiceCmd::Status => {
            let sound = connect()?;
            print_voice(&sound, &voice_filter::status(), &Files::read()?);
        }
        VoiceCmd::Remember { program } => {
            let filter = voice_filter::remember(&mut connect()?, &program, true)?;
            return Ok(said_of_filter(
                &format!("remembered '{program}'"),
                &filter,
                true,
            ));
        }
        VoiceCmd::Forget { program } => {
            let filter = voice_filter::remember(&mut connect()?, &program, false)?;
            return Ok(said_of_filter(
                &format!("forgot '{program}'"),
                &filter,
                false,
            ));
        }
        VoiceCmd::Set { name, value } => {
            let setting = voice_filter::setting(&name, &value)?;
            voice_filter::set(&setting)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The exit status of a change that was saved, `done`, given the filter
/// after it: 1, with the reason on stderr, when the filter cannot follow.
/// A filter released while the microphone app is missing has nothing to
/// release.
fn said_of_filter(done: &str, filter: &Filter, wanted: bool) -> ExitCode {
    let why = match filter {
        Ok(_) => return ExitCode::SUCCESS,
        Err(Unusable::Missing(_)) if !wanted => return ExitCode::SUCCESS,
        Err(Unusable::Missing(why)) => format!("voice cleanup {INSTALL} ({why})"),
        Err(Unusable::Failed(why)) => format!("the voice filter did not follow: {why}"),
    };
    eprintln!("bigsound: {done}, but {why}");
    ExitCode::FAILURE
}

fn print_voice(sound: &Sound, filter: &Filter, files: &Files) {
    let graph = sound.graph();
    let shown = match voice_filter::readiness(filter, graph) {
        Readiness::NotLoaded => "BigSound's WirePlumber configuration is not loaded: restart \
                                 WirePlumber (systemctl --user restart wireplumber.service)"
            .to_string(),
        Readiness::Missing(why) => format!("{INSTALL} ({})", printable(&why)),
        Readiness::Failed(why) => format!("unavailable: {}", printable(&why)),
        Readiness::Starting => "starting".to_string(),
        Readiness::Running => "running".to_string(),
        Readiness::Off => "off".to_string(),
    };
    println!("filter: {shown}");
    if let Ok(status) = filter {
        println!(
            "settings: model {}, intensity {}, {}",
            printable(&status.model),
            status.intensity,
            printable(&status.channels)
        );
    }
    let mut streams: Vec<_> = graph
        .nodes()
        .filter_map(|node| Some((node.serial?, voice::program(node)?, node)))
        .collect();
    streams.sort_by_key(|(serial, _, _)| *serial);
    for (serial, program, node) in streams {
        let cleaned = voice::cleaned(node, sound.runtime_entries(), graph.metadata(DEVICES));
        println!(
            "stream {serial}: {} {} \"{}\" (program \"{}\")",
            if cleaned { "cleaned" } else { "plain  " },
            printable(node.app_name.as_deref().unwrap_or(program)),
            printable(node.media_name.as_deref().unwrap_or_default()),
            printable(program)
        );
    }
    for program in &files.voice_programs {
        println!("remembered: {}", printable(program));
    }
}
