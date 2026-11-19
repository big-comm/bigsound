//! `bigsound voice`: Voz by the command itself, through `bigsound_core`'s
//! `voice`. A program remembered or forgotten goes into the files and the
//! mirror under their lock, and WirePlumber loads or unloads the filter as
//! it reads the mirror; the filter's settings go through the microphone
//! app's command line. Choices per playing stream are the window's.

// allow-noisy-log: printing is the interface of the command.

use crate::{connect, VoiceCmd};
use anyhow::Result;
use bigsound_core::change;
use bigsound_core::faults::describe_mark;
use bigsound_core::metadata::{VoiceFilter, DEVICES};
use bigsound_core::sound::Sound;
use bigsound_core::state::printable;
use bigsound_core::state_files::Files;
use bigsound_core::voice::{self, Readiness};

pub fn run(cmd: VoiceCmd) -> Result<()> {
    match cmd {
        VoiceCmd::Status => print_voice(&connect()?, &Files::read()?),
        VoiceCmd::Remember { program } => connect()?.change(|files, _, _| {
            change::remember_voice_program(files, &program, true)
        })?,
        VoiceCmd::Forget { program } => connect()?.change(|files, _, _| {
            change::remember_voice_program(files, &program, false)
        })?,
        VoiceCmd::Set { name, value } => voice::set_setting(&name, &value)?,
    }
    Ok(())
}

fn print_voice(sound: &Sound, files: &Files) {
    let graph = sound.graph();
    let devices = graph.metadata(DEVICES);
    let mut streams: Vec<_> = graph
        .nodes()
        .filter_map(|node| Some((node.serial?, voice::program(node)?, node)))
        .collect();
    streams.sort_by_key(|(serial, _, _)| *serial);
    let cleaned = |node| voice::cleaned(node, sound.runtime_entries(), devices);
    let chosen = !files.voice_programs.is_empty() || streams.iter().any(|(_, _, node)| cleaned(node));
    let shown = shown(&voice::readiness(graph, chosen));
    println!("filter: {shown}");
    if let Some(settings) = devices.and_then(VoiceFilter::told) {
        println!(
            "settings: model {}, intensity {}, {}",
            printable(&settings.model),
            settings.intensity,
            printable(&settings.channels)
        );
    }
    for (serial, program, node) in streams {
        println!(
            "stream {serial}: {} {} \"{}\" (program \"{}\")",
            if cleaned(node) { "cleaned" } else { "plain  " },
            printable(node.app_name.as_deref().unwrap_or(program)),
            printable(node.media_name.as_deref().unwrap_or_default()),
            printable(program)
        );
    }
    for program in &files.voice_programs {
        println!("remembered: {}", printable(program));
    }
}

/// What Voz can do, as the command says it.
pub fn shown(readiness: &Readiness) -> String {
    match readiness {
        Readiness::NotLoaded => "BigSound's WirePlumber configuration is not loaded: restart \
                                 WirePlumber (systemctl --user restart wireplumber.service)"
            .to_string(),
        Readiness::Running => "running".to_string(),
        Readiness::Starting => "starting".to_string(),
        Readiness::Idle => "off, nothing chosen".to_string(),
        Readiness::Off => "off, switched off in the BigLinux microphone app".to_string(),
        Readiness::Fault(label) => format!(
            "refused: {} (bigsound reset-faults tries again)",
            describe_mark(label)
        ),
        Readiness::Failed => "failed to load: restart WirePlumber \
                              (systemctl --user restart wireplumber.service)"
            .to_string(),
    }
}
