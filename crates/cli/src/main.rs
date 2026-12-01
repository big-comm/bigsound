//! The `bigsound` command: it reads and changes BigSound itself, through
//! `bigsound-core` (the files under `~/.config/bigsound`, changed under
//! their lock) and `bigsound-audio` (its PipeWire connection, which reads
//! what `processing.lua` tells and publishes the `bigsound-devices`
//! mirror). No service is asked. This crate owns the arguments, what it
//! prints and the exit status. `bigsound --help` lists the commands,
//! `docs/user/en/command-line.md` documents them. The hidden
//! `build-head-model` is the confined child that builds a head model from
//! a SOFA file, which `bigsound-core` starts (see `bigsound_core::heads`)
//! for this command and for the window.
//!
//! The changes and what the commands show belong to `bigsound-core`
//! (`change`, `state`, `voice`) and `bigsound-audio`
//! (`Sound`), which the window shares. Modules:
//!
//! - `voice`: `bigsound voice`, Voice's remembered programs and the filter
//!   WirePlumber hosts;
//! - `doctor`: `bigsound doctor`, the read-only checks of the WirePlumber
//!   files, the LADSPA plugins, the state and the processed devices'
//!   dropouts (files, `/proc`, `pw-dump`, `pw-top`, `dlopen`);
//! - `notify_faults`: the hidden `notify-faults`, the desktop notification
//!   of failed plugins that `bigsound-faults.path` starts (`data/`).
//!
//! `bigsound sync` is what `bigsound-sync.service` runs at each start of
//! WirePlumber.

mod doctor;
mod notify_faults;
mod voice;

use anyhow::{Context, Result};
use big_os_kit::storage;
use biglinux_microphone::services::mirror::publish_mirror_with;
use bigsound_audio::Identity;
use bigsound_core::change;
use bigsound_core::controls::{DEPTH, PARAMS, resolve_internal};
use bigsound_core::correction::{Corrections, FilterKind, Headphone};
use bigsound_core::equalizer_apo;
use bigsound_core::faults;
use bigsound_core::head_model::HeadModel;
use bigsound_core::heads;
use bigsound_core::presets::read_preset_file;
use bigsound_core::profiles::{ORIGINAL, load_profiles};
use bigsound_core::redact;
use bigsound_core::sound::Sound;
use bigsound_core::state::State;
use bigsound_core::state_files::Files;
use clap::{ArgGroup, Parser, Subcommand};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "bigsound",
    about = "Control BigSound: turn processing on or off, tune its controls, \
             play profiles and save presets, tell Automatic what an output is, \
             clean voices in chosen programs, and check the installation with doctor"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// List every public parameter
    List,
    /// Print one parameter's current value
    Get {
        /// Parameter, as `bigsound list` prints it (bigloud:amount, depth...)
        name: String,
    },
    /// Write a parameter (e.g. `bigsound set bigloud:amount 0.5`)
    Set {
        /// Parameter, as `bigsound list` prints it
        name: String,
        /// New value, a number inside the parameter's range
        #[arg(allow_hyphen_values = true)]
        value: f64,
    },
    /// Print every parameter with its current value
    Show,
    /// Print the HRTF head model, or play another; the graph loads again,
    /// so the sound pauses for a moment
    #[command(args_conflicts_with_subcommands = true)]
    HeadModel {
        #[command(subcommand)]
        cmd: Option<HeadModelCmd>,
        /// "Neumann KU100", "KEMAR", or "sofa:" and the SHA-256 of a SOFA
        /// file loaded
        name: Option<String>,
    },
    /// Profiles and presets: play, save, rename, import, export, delete
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// What an output is, for Automatic
    Device {
        #[command(subcommand)]
        cmd: DeviceCmd,
    },
    /// Play on several outputs at once, or on the output in use alone
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Outputs {
        #[command(subcommand)]
        cmd: Option<OutputsCmd>,
        /// Two outputs or more, each by node.name as `bigsound status`
        /// prints it in brackets; the output in use plays too
        #[arg(required = true, num_args = 2..)]
        names: Vec<String>,
    },
    /// Correct your headphones with the file autoeq.app exports for their
    /// model (ParametricEQ.txt, Equalizer APO format)
    HeadphoneCorrection {
        #[command(subcommand)]
        cmd: HeadphoneCorrectionCmd,
    },
    /// Show whether processing is on, the device it processes and the profile
    Status,
    /// Turn processing on: the device in use plays through BigSound
    Enable,
    /// Turn processing off: the device plays without BigSound
    Disable,
    /// Check the installation, the plugins and the processed devices, with
    /// their dropouts and DSP load, without changing anything; exits with 1
    /// when a check finds a problem
    Doctor {
        /// Print one JSON object, each check with a stable id, its status
        /// and its values, instead of the lines
        #[arg(long)]
        json: bool,
    },
    /// Load again the plugins that failed: forget the faults marked, so the
    /// devices get their graphs back; prints each plugin forgotten
    ResetFaults,
    /// Publish the saved settings to WirePlumber again, as each start of
    /// WirePlumber does
    Sync,
    /// Voice cleanup: remembered programs play through the noise filter
    /// WirePlumber hosts (single tabs are chosen in the window)
    Voice {
        #[command(subcommand)]
        cmd: VoiceCmd,
    },
    /// Internal: the desktop notification of failed plugins, which
    /// bigsound-faults.path starts; it exits once no fault stands
    #[command(hide = true)]
    NotifyFaults,
    /// Internal: the child that builds a head model's impulse responses
    #[command(name = heads::BUILD_COMMAND, hide = true)]
    BuildHeadModel {
        /// The SOFA file, which this reads before it confines itself
        sofa: PathBuf,
        /// The new, empty directory the sets go into, the only one it may
        /// write in
        out: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum HeadModelCmd {
    /// Store a SOFA file of your head's measurements, build its impulse
    /// responses and play it on the device in use; prints its id
    Load {
        /// SOFA file (AES69, SimpleFreeFieldHRIR), up to 64 MiB
        file: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub enum VoiceCmd {
    /// Show the filter, the programs playing and the remembered programs
    Status,
    /// Clean every stream of a program from now on, and turn the filter on;
    /// exits with 1 when the filter cannot follow, the program remembered
    /// all the same
    Remember {
        /// The program, as `voice status` prints it
        program: String,
    },
    /// Stop cleaning a program's streams
    Forget {
        /// The program, as `voice status` prints it
        program: String,
    },
    /// Change a setting of the filter
    Set {
        /// model, intensity or channels
        name: String,
        /// dfn3 or dpdfnet for model, 0..100 for intensity, stereo or mono
        /// for channels
        value: String,
    },
}

#[derive(Subcommand, Debug)]
enum ProfileCmd {
    /// List all known profile names
    List,
    /// Print a profile's JSON definition
    Show {
        /// Profile or preset, as `profile list` prints it
        name: String,
    },
    /// Play a profile on the device in use, as the person's choice
    Apply {
        /// Profile or preset, as `profile list` prints it
        name: String,
    },
    /// Play what Automatic picks on the device in use
    Auto,
    /// Save the settings in use as a preset, without choosing it for the
    /// device in use (`profile apply` does)
    Save {
        /// Name of the new preset; an existing preset of that name is replaced
        name: String,
    },
    /// Rename a user preset
    Rename {
        /// The preset's name now
        old: String,
        /// Its new name
        new: String,
    },
    /// Add the preset a file holds; prints the name it took
    Import {
        /// Preset file, as `profile export` or the app writes it
        file: PathBuf,
    },
    /// Write a profile, or the settings in use, into a preset file, its
    /// SOFA file included, for `profile import` here or elsewhere
    #[command(
        allow_missing_positional = true,
        group(ArgGroup::new("source").required(true).args(["name", "current"]))
    )]
    Export {
        /// Profile or preset to export, as `profile list` prints it
        name: Option<String>,
        /// Export the settings in use instead of a named profile
        #[arg(long)]
        current: bool,
        /// The preset's name in the file, with --current
        #[arg(
            long = "name",
            value_name = "NAME",
            conflicts_with = "name",
            default_value = CURRENT_SETTINGS
        )]
        preset_name: String,
        /// Preset file to create
        file: PathBuf,
        /// Replace FILE when it exists
        #[arg(long)]
        force: bool,
    },
    /// Remove a user preset
    Delete {
        /// The preset, as `profile list` prints it; bundled profiles stay
        name: String,
    },
    /// Print the name of the last applied profile (auto or manual)
    Active,
}

#[derive(Subcommand, Debug)]
enum DeviceCmd {
    /// Automatic takes the output for a headphone
    Headphone {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
    /// Automatic takes the output for one you record or stream with, and
    /// plays the original sound on it, without BigSound
    Recording {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
    /// Automatic takes the output for what it declares
    Unset {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
    /// Stop asking what the output is (a headphone, or used to record)
    Dismiss {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
}

#[derive(Subcommand, Debug)]
enum OutputsCmd {
    /// Play on the output in use alone
    Single,
    /// Play the outputs besides the one in use later, or earlier for a
    /// negative value, by -200 to 200 ms
    Sync {
        #[arg(allow_hyphen_values = true)]
        ms: i32,
    },
    /// Print the outputs played on at once and the sync
    Show,
}

#[derive(Subcommand, Debug)]
enum HeadphoneCorrectionCmd {
    /// Play the correction in an Equalizer APO file on the output in use,
    /// or on DEVICE; the profile's own equalizer curve stops playing there
    Import {
        /// The ParametricEQ.txt file
        file: PathBuf,
        /// The output's key, as `bigsound status` prints it in brackets:
        /// the output in use or one BigSound remembers
        device: Option<String>,
    },
    /// Play the correction kept for the output in use, or for DEVICE, again
    On {
        /// The output's key, as `bigsound status` prints it in brackets
        device: Option<String>,
    },
    /// Stop playing the correction of the output in use, or of DEVICE,
    /// and keep it
    Off {
        /// The output's key, as `bigsound status` prints it in brackets
        device: Option<String>,
    },
    /// Forget the correction of the output in use, or of DEVICE
    Remove {
        /// The output's key, as `bigsound status` prints it in brackets
        device: Option<String>,
    },
    /// Print the correction of the output in use
    Show,
}

/// Restore the default SIGPIPE disposition so that piping into `head`, `less`,
/// etc. terminates the process silently with status 141 instead of panicking
/// inside `println!`. Rust ignores SIGPIPE by default, which turns broken-pipe
/// writes into `io::ErrorKind::BrokenPipe`; the `print*!` macros then panic.
#[cfg(unix)]
fn reset_sigpipe() {
    // SAFETY: `SIG_DFL` installs no handler, so no Rust code runs on the signal.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

/// How the command names its connections; it makes no node of its own.
const CLI: Identity = Identity {
    app_id: "com.bigcommunity.BigSound",
    app_name: "bigsound",
    meter_name: "bigsound-cli.meter",
};

/// A connection to BigSound's state through PipeWire.
fn connect() -> Result<Sound> {
    Ok(Sound::connect(CLI)?)
}

fn main() -> ExitCode {
    reset_sigpipe();
    run(Cli::parse().cmd).unwrap_or_else(|e| {
        redact::warn(&format!("{e:#}"));
        ExitCode::FAILURE
    })
}

fn run(cmd: Cmd) -> Result<ExitCode> {
    match cmd {
        Cmd::Doctor { json } => return Ok(doctor::run(json)),
        Cmd::Voice { cmd } => voice::run(cmd)?,
        Cmd::Sync => {
            // The Voice filter's sink is named in the language of the
            // session, as the microphone app's command line names it.
            // SAFETY: no other thread exists yet.
            unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcMessages, "") };
            return sync();
        }
        Cmd::NotifyFaults => notify_faults::run(CLI)?,
        Cmd::ResetFaults => reset_faults()?,
        Cmd::List => {
            for name in PARAMS.iter().map(|(name, _, _)| *name).chain([DEPTH]) {
                println!("{name}");
            }
        }
        Cmd::Profile { cmd } => profile(cmd)?,
        Cmd::Status => print_status(&mut std::io::stdout().lock(), &read_state()?)?,
        Cmd::Show => print_parameters(&read_state()?.parameters),
        Cmd::Get { name } => print_parameter(&name)?,
        Cmd::BuildHeadModel { sofa, out } => {
            let status = heads::build(&sofa, &out);
            return Ok(ExitCode::from(u8::try_from(status).unwrap_or(1)));
        }
        Cmd::HeadModel { cmd, name } => head_model(cmd, name)?,
        Cmd::Set { name, value } => connect()?.change(|files, profiles, runtime| {
            change::set_controls(files, profiles, runtime, &[(&name, value)])
        })?,
        Cmd::Enable => set_enabled(true)?,
        Cmd::Disable => set_enabled(false)?,
        Cmd::Device { cmd } => device(cmd)?,
        Cmd::Outputs { cmd, names } => outputs(cmd, &names)?,
        Cmd::HeadphoneCorrection { cmd } => headphone_correction(cmd)?,
    }
    Ok(ExitCode::SUCCESS)
}

/// The source the microphone app's filter was before it ran inside each
/// microphone.
const RETIRED_SOURCE: &str = "mic-biglinux";

/// How long `sync` waits for WirePlumber, started a moment before it, to
/// create BigSound's metadata, and for each answer after: at boot PipeWire
/// loads every device's graph at once and answers in more than 10 s.
const SYNC_PATIENCE: Duration = Duration::from_secs(30);

/// `sync`, run by `bigsound-sync.service` at each start of WirePlumber:
/// render the mirror and the microphone app's entries again, then build the
/// sets the stored head models lack and render the mirror once more.
fn sync() -> Result<ExitCode> {
    let mut sound = Sound::connect_within(CLI, SYNC_PATIENCE)?;
    sound.change(|_, _, _| Ok(()))?;
    let microphones = publish_mirror_with(&mut sound);
    // The microphone app's own filter source is gone: a default naming it
    // would leave WirePlumber picking a microphone by priority alone.
    if let Err(e) = sound.forget_default("default.configured.audio.source", RETIRED_SOURCE) {
        redact::warn(&format!(
            "the default microphone still names {RETIRED_SOURCE}: {e}"
        ));
    }
    // A package that adds a voicing leaves the stored models without its
    // sets: the graph WirePlumber restored for a device playing one cannot
    // load, and the mirror above has it play the first model. Once the sets
    // are built, the mirror names the model again and its graph loads.
    let missing: Vec<_> = heads::list()
        .into_iter()
        .filter(|sofa| !heads::has_sets(&sofa.sha256))
        .collect();
    for sofa in &missing {
        if let Err(e) = heads::ensure_sets(&sofa.sha256) {
            redact::warn(&format!(
                "head model '{}' keeps playing as the first model: {e}",
                sofa.name
            ));
        }
    }
    if !missing.is_empty() {
        sound.change(|_, _, _| Ok(()))?;
    }
    if let Err(e) = microphones {
        redact::warn(&format!(
            "the microphones and the Voice filter do not follow their settings: {e}"
        ));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// `reset-faults`: remove every fault mark from the mirror, under the
/// files' lock, and print the plugin of each.
fn reset_faults() -> Result<()> {
    for label in faults::reset(&mut connect()?)? {
        println!("{label}");
    }
    Ok(())
}

/// What the commands show, read now.
fn read_state() -> Result<State> {
    Ok(connect()?.state()?)
}

fn print_status(out: &mut impl Write, state: &State) -> std::io::Result<()> {
    writeln!(
        out,
        "processing: {}",
        if state.enabled { "on" } else { "off" }
    )?;
    if !state.configuration_loaded {
        writeln!(
            out,
            "device: none (WirePlumber has not loaded BigSound's configuration; \
             run systemctl --user restart wireplumber.service)"
        )?;
    } else if state.device.is_empty() {
        writeln!(
            out,
            "device: none (the system output is not a sound card or Bluetooth device)"
        )?;
    } else {
        writeln!(
            out,
            "device: {} [{}]",
            state.device_description, state.device
        )?;
    }
    if state.enabled && !state.device.is_empty() {
        print_graph(out, state)?;
    }
    for fault in &state.faults {
        writeln!(out, "{}", faults::describe(fault))?;
    }
    for (key, microphone) in &state.microphones {
        let held = match (&microphone.fault, &microphone.model) {
            (Some(label), _) => format!("no filters: {}", faults::describe_mark(label)),
            (None, Some(model)) => format!(
                "filtered, {}",
                bigsound_core::metadata::describe_model(model)
            ),
            (None, _) => "no filters (original)".to_owned(),
        };
        let held = match &microphone.fallback {
            Some(word) => format!(
                "{held}, without only my voice: {}",
                bigsound_core::metadata::describe_fallback(word)
            ),
            None => held,
        };
        writeln!(
            out,
            "microphone {}: {held}",
            bigsound_core::state::printable(key)
        )?;
    }
    if let Some(told) = &state.voice_filter {
        let readiness = bigsound_core::voice::Readiness::told(Some(told.clone()), false);
        writeln!(out, "voice cleanup: {}", voice::shown(&readiness))?;
    }
    if state.profile_modified {
        writeln!(out, "profile: {} (adjusted)", state.profile)?;
    } else {
        writeln!(out, "profile: {}", state.profile)?;
    }
    if !state.auto_profile.is_empty() {
        if state.chosen {
            writeln!(
                out,
                "choice: chosen; automatic would play {}",
                state.auto_profile
            )?;
        } else {
            writeln!(out, "choice: automatic")?;
        }
    }
    if state.asks_headphones {
        writeln!(
            out,
            "kind: taken for a speaker; if it is a headphone, run \
             bigsound device headphone {}",
            state.device
        )?;
    }
    if state.asks_recording {
        writeln!(
            out,
            "kind: if you record or stream with it, run bigsound device recording {} \
             to play its original sound",
            state.device
        )?;
    }
    Ok(())
}

/// Whether the processed device's graph has run, and its limiter.
fn print_graph(out: &mut impl Write, state: &State) -> std::io::Result<()> {
    if let Some(label) = &state.device_fault {
        writeln!(out, "graph: kept out: {}", faults::describe_mark(label))?;
        return Ok(());
    }
    // A graph reports its controls once it has run.
    let graph = if state.profile == ORIGINAL && state.device_bluetooth {
        "the limiter alone (Original sound keeps it on Bluetooth)"
    } else if state.profile == ORIGINAL {
        "none (Original sound: the sound plays as it comes)"
    } else if state.live {
        "live"
    } else {
        "not seen running yet"
    };
    writeln!(out, "graph: {graph}")?;
    if state.profile == ORIGINAL && !state.device_bluetooth {
        return Ok(());
    }
    let held = state.parameters.get("bigloud:ceiling_db") != Some(&state.ceiling_db)
        || state
            .parameters
            .get("bigloud:limiter")
            .is_some_and(|&on| on < 0.5)
            && state.limiter;
    writeln!(
        out,
        "limiter: {}{}",
        if state.limiter {
            format!("on, ceiling {:.1} dB", state.ceiling_db)
        } else {
            "off".to_string()
        },
        if held {
            " (held there for Bluetooth: its codecs clip above)"
        } else {
            ""
        }
    )?;
    Ok(())
}

fn set_enabled(enable: bool) -> Result<()> {
    connect()?.change(|files, _, _| {
        change::set_enabled(files, enable);
        Ok(())
    })?;
    println!("processing {}", if enable { "on" } else { "off" });
    Ok(())
}

/// The value of parameter `name`.
fn print_parameter(name: &str) -> Result<()> {
    if name != DEPTH && resolve_internal(name).is_none() {
        anyhow::bail!("unknown parameter '{name}'");
    }
    let state = read_state()?;
    let value = state.parameters.get(name);
    println!(
        "{}",
        value.with_context(|| format!("'{name}' has no value"))?
    );
    Ok(())
}

/// Every parameter and its value, by name.
fn print_parameters(parameters: &HashMap<String, f64>) {
    let sorted: BTreeMap<&String, &f64> = parameters.iter().collect();
    let width = sorted.keys().map(|name| name.len()).max().unwrap_or(0);
    for (name, value) in sorted {
        println!("  {name:<width$}  =  {value}");
    }
}

/// `head-model`: print the one playing, play `name`, or load a SOFA file.
fn head_model(cmd: Option<HeadModelCmd>, name: Option<String>) -> Result<()> {
    match (cmd, name) {
        (Some(HeadModelCmd::Load { file }), _) => {
            // Stored and built before the change, which holds the files'
            // lock: the model stays listed even when it cannot play now.
            let model = HeadModel::Own {
                sofa: heads::load(&file)?,
            };
            let id = model.id();
            connect()?.change(|files, profiles, runtime| {
                change::set_head_model(files, profiles, runtime, model)
            })?;
            println!("{id}");
        }
        (None, None) => println!("{}", read_state()?.head_model),
        (None, Some(name)) => {
            let model = change::head_model(&name)?;
            connect()?.change(|files, profiles, runtime| {
                change::set_head_model(files, profiles, runtime, model)
            })?;
        }
    }
    Ok(())
}

fn device(cmd: DeviceCmd) -> Result<()> {
    let (device, answer): (String, fn(&mut bigsound_core::adjustments::Output)) = match cmd {
        DeviceCmd::Headphone { device } => (device, |output| {
            output.headphone = true;
            output.recording = false;
        }),
        DeviceCmd::Recording { device } => (device, |output| {
            output.headphone = false;
            output.recording = true;
        }),
        DeviceCmd::Unset { device } => (device, |output| {
            output.headphone = false;
            output.recording = false;
        }),
        DeviceCmd::Dismiss { device } => (device, |output| output.dismissed = true),
    };
    connect()?.change(|files, _, _| change::answer(files, &device, answer))?;
    Ok(())
}

/// `outputs`: play on `names` at once, on the output in use alone, move
/// the others in time, or print what plays.
fn outputs(cmd: Option<OutputsCmd>, names: &[String]) -> Result<()> {
    match cmd {
        None => connect()?.change(|files, _, _| change::play_together(files, names))?,
        Some(OutputsCmd::Single) => {
            connect()?.change(|files, _, _| change::play_together(files, &[]))?
        }
        Some(OutputsCmd::Sync { ms }) => {
            connect()?.change(|files, _, _| change::set_sync(files, ms))?
        }
        Some(OutputsCmd::Show) => {
            let together = Files::read()?.adjustments.multi_output;
            let listening = bigsound_core::sound::read_runtime(CLI)?
                .as_ref()
                .and_then(bigsound_core::metadata::Listening::told);
            if together.outputs.is_empty() {
                println!("playing on: the output in use alone");
            } else {
                println!("playing on: {}", together.outputs.join(", "));
                let unnamed = listening
                    .filter(|listening| !together.outputs.iter().any(|name| listening.is_of(name)));
                if let Some(listening) = unnamed {
                    println!("also playing on the output in use: {}", listening.key);
                }
            }
            println!("sync: {} ms", together.sync_ms);
        }
    }
    Ok(())
}

/// `headphone-correction`: import a correction, turn it on or off, forget
/// it, or print it.
fn headphone_correction(cmd: HeadphoneCorrectionCmd) -> Result<()> {
    type Change = Box<dyn FnOnce(&mut Corrections) -> Result<(), bigsound_core::Error>>;
    let (device, change, done): (Option<String>, Change, &str) = match cmd {
        HeadphoneCorrectionCmd::Show => {
            let state = read_state()?;
            match &state.headphone {
                Some(headphone) => print_headphone(headphone),
                None => println!("headphone correction: none"),
            }
            if let Some(hearing) = &state.hearing {
                let [left, right] = hearing.boosts();
                println!("hearing correction: left {left:?} dB, right {right:?} dB");
            }
            return Ok(());
        }
        HeadphoneCorrectionCmd::Import { file, device } => {
            let headphone = equalizer_apo::read(&file)?;
            print_headphone(&headphone);
            let change = move |corrections: &mut Corrections| {
                corrections.headphone = Some(headphone);
                Ok(())
            };
            (device, Box::new(change), "playing on")
        }
        HeadphoneCorrectionCmd::On { device } => {
            let change = |corrections: &mut Corrections| {
                change::headphone_of(corrections)?.off = false;
                Ok(())
            };
            (device, Box::new(change), "playing on")
        }
        HeadphoneCorrectionCmd::Off { device } => {
            let change = |corrections: &mut Corrections| {
                change::headphone_of(corrections)?.off = true;
                Ok(())
            };
            (device, Box::new(change), "kept, not playing, on")
        }
        HeadphoneCorrectionCmd::Remove { device } => {
            let change = |corrections: &mut Corrections| {
                corrections.headphone = None;
                Ok(())
            };
            (device, Box::new(change), "removed from")
        }
    };
    let key = connect()?.change(|files, profiles, runtime| {
        change::correct(files, profiles, runtime, device.as_deref(), change)
    })?;
    println!(
        "headphone correction {done} {}",
        bigsound_core::state::printable(&key)
    );
    Ok(())
}

/// A headphone correction's name, preamp and filters.
fn print_headphone(headphone: &Headphone) {
    let off = if headphone.off { " (off)" } else { "" };
    println!(
        "headphone correction: {}{off}",
        bigsound_core::state::printable(&headphone.name)
    );
    println!("preamp: {} dB", headphone.preamp_db);
    for (number, filter) in headphone.filters.iter().enumerate() {
        let kind = match filter.kind {
            FilterKind::Peaking => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
        };
        println!(
            "filter {}: {kind} {} Hz, {} dB, Q {}",
            number + 1,
            filter.freq_hz,
            filter.gain_db,
            filter.q
        );
    }
}

fn profile(cmd: ProfileCmd) -> Result<()> {
    match cmd {
        ProfileCmd::List => {
            let mut names: Vec<String> = load_profiles().into_keys().collect();
            names.sort();
            for name in names {
                println!("{name}");
            }
        }
        ProfileCmd::Show { name } => show_profile(&name)?,
        ProfileCmd::Apply { name } => {
            connect()?.change(|files, profiles, runtime| {
                change::apply_profile(files, profiles, runtime, &name)
            })?;
            println!("applied profile '{name}'");
        }
        ProfileCmd::Auto => {
            connect()?.change(change::use_automatic)?;
            println!("playing what Automatic picks");
        }
        ProfileCmd::Rename { old, new } => {
            connect()?
                .change(|files, profiles, _| change::rename_profile(files, profiles, &old, &new))?;
            println!("renamed user preset '{old}' to '{new}'");
        }
        ProfileCmd::Import { file } => import(&file)?,
        ProfileCmd::Export {
            name,
            preset_name,
            file,
            force,
            ..
        } => export(name.as_deref(), &preset_name, &file, force)?,
        ProfileCmd::Active => println!("{}", read_state()?.profile),
        ProfileCmd::Save { name } => {
            connect()?.change(|files, profiles, runtime| {
                change::save_profile(files, profiles, runtime, &name)
            })?;
            println!(
                "saved preset '{name}' from the settings in use; not applied: \
                 run bigsound profile apply '{name}' to choose it for this device"
            );
        }
        ProfileCmd::Delete { name } => {
            connect()?.change(|files, profiles, runtime| {
                change::delete_profile(files, profiles, runtime, &name)
            })?;
            println!("deleted user preset '{name}'");
        }
    }
    Ok(())
}

/// Profile `name` as JSON.
fn show_profile(name: &str) -> Result<()> {
    let profiles = load_profiles();
    let profile = profiles
        .get(name)
        .with_context(|| format!("no such profile '{name}'"))?;
    println!("{}", serde_json::to_string_pretty(profile)?);
    Ok(())
}

/// Store the preset in `file` as a user preset, and print the name it got.
fn import(file: &Path) -> Result<()> {
    let json = read_preset_file(file)?;
    let profile = change::imported_profile(&json)?;
    let name =
        connect()?.change(|files, profiles, _| change::import_profile(files, profiles, profile))?;
    println!("{name}");
    Ok(())
}

/// `profile export`: profile `name`, or for `None` (--current) the
/// settings in use named `preset_name`, into `file`.
fn export(name: Option<&str>, preset_name: &str, file: &Path, force: bool) -> Result<()> {
    let what = match name {
        Some(name) => format!("profile '{name}'"),
        None => format!("the settings in use as '{preset_name}'"),
    };
    export_preset_file(name, preset_name, file, force)?;
    println!("exported {what} to {}", file.display());
    Ok(())
}

/// The preset name `profile export --current` gives the settings in use
/// without `--name`.
const CURRENT_SETTINGS: &str = "Current settings";

/// Save the preset file of profile `name`, or of the settings in use named
/// `preset_name`, at `file`, which must not exist unless `force`.
fn export_preset_file(
    name: Option<&str>,
    preset_name: &str,
    file: &Path,
    force: bool,
) -> Result<()> {
    save_export(file, force, || match name {
        Some(name) => Ok(change::export_profile(&load_profiles(), name)?),
        None => Ok(change::export_current(
            &Files::read()?,
            &load_profiles(),
            connect()?.runtime_entries(),
            preset_name,
        )?),
    })
}

/// Save the preset `json` makes at `file` as a document the person saved,
/// on disk before it returns: a new file, or with `force` one that replaces
/// the file there, or the file a link there names.
fn save_export(file: &Path, force: bool, json: impl FnOnce() -> Result<String>) -> Result<()> {
    let exists = || anyhow::anyhow!("{} exists; pass --force to replace it", file.display());
    // Refused before the preset is made, which asks PipeWire; the save
    // refuses one made meanwhile too.
    if !force && file.symlink_metadata().is_ok() {
        return Err(exists());
    }
    let json = json()?;
    let saved = if force {
        storage::atomic_save_document(file, json.as_bytes())
    } else {
        storage::atomic_create_document(file, json.as_bytes())
    };
    match saved {
        Err(e) if !force && e.kind() == std::io::ErrorKind::AlreadyExists => Err(exists()),
        saved => saved.with_context(|| format!("saving {}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While WirePlumber has not loaded BigSound's configuration, the status
    /// says so and how to load it, as the doctor does, rather than blame the
    /// output.
    #[test]
    fn status_names_unloaded_configuration() {
        let status = |loaded| {
            let state = State {
                enabled: true,
                configuration_loaded: loaded,
                profile: "BigSound".into(),
                ..State::default()
            };
            let mut out = Vec::new();
            print_status(&mut out, &state).unwrap();
            String::from_utf8(out).unwrap()
        };
        let unloaded = status(false);
        assert!(
            unloaded.contains("systemctl --user restart wireplumber.service"),
            "{unloaded}"
        );
        assert!(!unloaded.contains("not a sound card"), "{unloaded}");
        assert!(status(true).contains("not a sound card"));
    }

    /// A microphone's line names its noise model and Only my voice apart,
    /// one row per graph the microphone app names.
    #[test]
    fn status_words_each_capture_graph() {
        for (model, said) in [
            ("dfn3", "filtered, noise model dfn3"),
            ("dpdfnet", "filtered, noise model dpdfnet"),
            ("voxlock", "filtered, only my voice"),
            (
                "dfn3-voxlock",
                "filtered, noise model dfn3, then only my voice",
            ),
            (
                "dpdfnet-voxlock",
                "filtered, noise model dpdfnet, then only my voice",
            ),
        ] {
            let microphone = bigsound_core::metadata::Capturing {
                graph: "voice".into(),
                model: Some(model.into()),
                ..Default::default()
            };
            let state = State {
                configuration_loaded: true,
                microphones: [("alsa_input.usb".to_owned(), microphone)].into(),
                ..State::default()
            };
            let mut out = Vec::new();
            print_status(&mut out, &state).unwrap();
            let out = String::from_utf8(out).unwrap();
            assert!(
                out.contains(&format!("microphone alsa_input.usb: {said}\n")),
                "{model}: {out}"
            );
        }
    }

    /// Without `--force` a file or link already at the path stays as it
    /// was; with it the file is replaced, and a link keeps naming it.
    #[test]
    fn export_refuses_existing_entries_unless_forced() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let existing = dir.join("existing.bigsound.json");
        std::fs::write(&existing, "kept").unwrap();
        let link = dir.join("link.bigsound.json");
        std::os::unix::fs::symlink(&existing, &link).unwrap();
        let dangling = dir.join("dangling.bigsound.json");
        std::os::unix::fs::symlink(dir.join("absent"), &dangling).unwrap();
        for path in [&existing, &link, &dangling] {
            let error = save_export(path, false, || Ok("{}".into())).unwrap_err();
            assert!(
                error.to_string().contains("pass --force"),
                "{path:?}: {error:#}"
            );
        }
        let read = |path: &Path| big_os_kit::file_io::read_bounded(path, 4).unwrap();
        assert_eq!(read(&existing), b"kept");
        assert!(!dir.join("absent").exists());
        let new = dir.join("new.bigsound.json");
        save_export(&new, false, || Ok("{}".into())).unwrap();
        assert_eq!(read(&new), b"{}");
        save_export(&link, true, || Ok("{}".into())).unwrap();
        assert_eq!(read(&existing), b"{}");
        assert!(link.is_symlink());
    }

    #[test]
    fn head_model_takes_name_or_load() {
        let parse =
            |args: &[&str]| Cli::try_parse_from([&["bigsound", "head-model"], args].concat());
        let Cmd::HeadModel { cmd, name } = parse(&["KEMAR"]).unwrap().cmd else {
            panic!("not head-model");
        };
        assert!(cmd.is_none());
        assert_eq!(name.as_deref(), Some("KEMAR"));
        let Cmd::HeadModel {
            cmd: Some(HeadModelCmd::Load { file }),
            name: None,
        } = parse(&["load", "minha cabeça.sofa"]).unwrap().cmd
        else {
            panic!("not a load");
        };
        assert_eq!(file, PathBuf::from("minha cabeça.sofa"));
        assert!(parse(&["load"]).is_err(), "load takes a file");
        assert!(parse(&["KEMAR", "extra"]).is_err());
        // The builder runs as a child only: the help does not offer it.
        let help = <Cli as clap::CommandFactory>::command().render_help();
        assert!(!help.to_string().contains(heads::BUILD_COMMAND), "{help}");
    }

    #[test]
    fn export_takes_name_or_current() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from([&["bigsound", "profile", "export"], args].concat())
        };
        let Cmd::Profile {
            cmd:
                ProfileCmd::Export {
                    name,
                    current,
                    file,
                    force,
                    ..
                },
        } = parse(&["Rock", "rock.json"]).unwrap().cmd
        else {
            panic!("not an export");
        };
        assert_eq!(
            (name.as_deref(), current, file, force),
            (Some("Rock"), false, "rock.json".into(), false)
        );
        let current = |args: &[&str]| {
            let Cmd::Profile {
                cmd:
                    ProfileCmd::Export {
                        name,
                        current,
                        preset_name,
                        ..
                    },
            } = parse(args).unwrap().cmd
            else {
                panic!("not an export");
            };
            (name, current, preset_name)
        };
        assert_eq!(
            current(&["--current", "now.json", "--force"]),
            (None, true, CURRENT_SETTINGS.to_string())
        );
        assert_eq!(
            current(&["--current", "--name", "Meu som", "now.json"]),
            (None, true, "Meu som".to_string())
        );
        assert!(
            parse(&["now.json"]).is_err(),
            "a file alone names no profile"
        );
        assert!(parse(&["--current", "Rock", "rock.json"]).is_err());
        assert!(
            parse(&["--name", "Meu som", "Rock", "rock.json"]).is_err(),
            "a profile keeps its own name"
        );
    }
}
