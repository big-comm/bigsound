//! The `bigsound` command: a client of `bigsound-daemon` over the D-Bus
//! session bus (`com.bigcommunity.BigSound1`). The daemon owns the
//! controls, profiles, presets, devices and voice cleanup; this crate owns
//! the arguments, what it prints and the exit status. `bigsound --help`
//! lists the commands, `docs/usuario/linha-de-comando.md` documents them.
//!
//! Modules:
//!
//! - `doctor`: `bigsound doctor`, the read-only checks of the WirePlumber
//!   files, the LADSPA plugins, what the daemon reports and the processed
//!   devices' dropouts; the only part that looks past the daemon (files,
//!   `/proc`, `pw-dump`, `pw-top`, `dlopen`).

// allow-noisy-log: printing is the interface of the command.

mod doctor;

use anyhow::{Context, Result};
use clap::{ArgGroup, Parser, Subcommand};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const IFACE: &str = "com.bigcommunity.BigSound1";

#[derive(Parser, Debug)]
#[command(
    name = "bigsound",
    about = "Control BigSound: turn processing on or off, tune its controls, \
             play profiles and save presets, tell Automático what an output is, \
             clean voices in chosen programs, and check the installation with doctor"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// List every public parameter the daemon exposes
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
    HeadModel {
        /// "Neumann KU100", "KEMAR", or "sofa:" and the SHA-256 of a SOFA
        /// file loaded in the app
        name: Option<String>,
    },
    /// Profiles and presets: play, save, rename, import, export, delete
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// What an output is, for Automático
    Device {
        #[command(subcommand)]
        cmd: DeviceCmd,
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
    /// Voice cleanup: chosen programs and tabs play through the BigLinux
    /// microphone app's noise filter
    Voice {
        #[command(subcommand)]
        cmd: VoiceCmd,
    },
}

#[derive(Subcommand, Debug)]
enum VoiceCmd {
    /// Show the filter, the programs playing and the remembered programs
    Status,
    /// Clean one playing stream while it plays
    On {
        /// The stream's number, as `voice status` prints it
        stream: u64,
    },
    /// Stop cleaning one playing stream
    Off {
        /// The stream's number, as `voice status` prints it
        stream: u64,
    },
    /// Clean every stream of a program from now on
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
    /// Play what Automático picks on the device in use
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
    /// Automático takes the output for a headphone
    Headphone {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
    /// Automático takes the output for one you record or stream with, and
    /// plays the original sound on it, without BigSound
    Recording {
        /// The output's node.name, as `bigsound status` prints it in brackets
        device: String,
    },
    /// Automático takes the output for what it declares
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

/// The part of the daemon's `GetState` reply this client shows.
#[derive(serde::Deserialize, zbus::Type)]
#[cfg_attr(test, derive(Default))]
#[zbus(signature = "dict")]
struct State {
    #[serde(default, with = "zbus::as_variant")]
    enabled: bool,
    #[serde(default, with = "zbus::as_variant")]
    profile: String,
    #[serde(default, with = "zbus::as_variant")]
    profile_modified: bool,
    #[serde(default, with = "zbus::as_variant")]
    mode: String,
    #[serde(default, with = "zbus::as_variant")]
    auto_profile: String,
    #[serde(default, with = "zbus::as_variant")]
    device: String,
    #[serde(default, with = "zbus::as_variant")]
    device_description: String,
    #[serde(default, with = "zbus::as_variant")]
    device_bluetooth: bool,
    #[serde(default, with = "zbus::as_variant")]
    asks_headphones: bool,
    #[serde(default, with = "zbus::as_variant")]
    asks_recording: bool,
    #[serde(default, with = "zbus::as_variant")]
    live: bool,
    #[serde(default, with = "zbus::as_variant")]
    mismatched_controls: Vec<String>,
    /// None from a daemon older than this client, which does not say.
    #[serde(default, with = "zbus::as_variant::optional")]
    configuration_loaded: Option<bool>,
    #[serde(default, with = "zbus::as_variant")]
    pipewire_error: String,
    #[serde(default, with = "zbus::as_variant")]
    faults: Vec<String>,
    #[serde(default, with = "zbus::as_variant")]
    failed_modules: Vec<String>,
    #[serde(default, with = "zbus::as_variant")]
    limiter: bool,
    #[serde(default, with = "zbus::as_variant")]
    ceiling_db: f64,
    #[serde(default, with = "zbus::as_variant")]
    parameters: HashMap<String, f64>,
    #[serde(default, with = "zbus::as_variant")]
    head_model: String,
    #[serde(default, with = "zbus::as_variant")]
    voice: String,
    #[serde(default, with = "zbus::as_variant")]
    voice_error: String,
    #[serde(default, with = "zbus::as_variant")]
    voice_model: String,
    #[serde(default, with = "zbus::as_variant")]
    voice_intensity: u32,
    #[serde(default, with = "zbus::as_variant")]
    voice_channels: String,
    /// serial, program, application, icon, title, cleaned
    #[serde(default, with = "zbus::as_variant")]
    voice_streams: Vec<(u64, String, String, String, String, bool)>,
    #[serde(default, with = "zbus::as_variant")]
    voice_programs: Vec<String>,
}

fn print_voice(state: &State) {
    let filter = match state.voice.as_str() {
        "missing" => "needs the BigLinux microphone app with voice cleanup: install or update \
                      biglinux-noise-reduction-pipewire"
            .to_string(),
        "not-loaded" => "BigSound's WirePlumber configuration is not loaded: restart WirePlumber \
                         (systemctl --user restart wireplumber.service)"
            .to_string(),
        "unavailable" => format!("unavailable: {}", state.voice_error),
        "starting" => "starting".to_string(),
        "running" => "running".to_string(),
        _ => "off (nothing chosen)".to_string(),
    };
    println!("filter: {filter}");
    if !matches!(state.voice.as_str(), "missing" | "not-loaded") {
        println!(
            "settings: model {}, intensity {}, {}",
            state.voice_model, state.voice_intensity, state.voice_channels
        );
    }
    for (serial, program, application, _, title, cleaned) in &state.voice_streams {
        let name = if application.is_empty() {
            program
        } else {
            application
        };
        println!(
            "stream {serial}: {} {name} \"{title}\" (program \"{program}\")",
            if *cleaned { "cleaned" } else { "plain  " }
        );
    }
    for program in &state.voice_programs {
        println!("remembered: {program}");
    }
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

fn main() -> Result<ExitCode> {
    reset_sigpipe();
    zbus::block_on(run(Cli::parse().cmd))
}

async fn run(cmd: Cmd) -> Result<ExitCode> {
    match cmd {
        Cmd::Doctor { json } => return Ok(doctor::run(json).await),
        Cmd::Status => print_status(&state().await?),
        Cmd::Enable => set_enabled(true).await?,
        Cmd::Disable => set_enabled(false).await?,
        Cmd::List => {
            for name in call::<_, Vec<String>>("List", &()).await? {
                println!("{name}");
            }
        }
        Cmd::Get { name } => println!("{}", call::<_, f64>("Get", &(name,)).await?),
        Cmd::Set { name, value } => call("Set", &(name, value)).await?,
        Cmd::Show => print_parameters(&state().await?.parameters),
        Cmd::HeadModel { name: None } => println!("{}", state().await?.head_model),
        Cmd::HeadModel { name: Some(name) } => call("SetHeadModel", &(name,)).await?,
        Cmd::Profile { cmd } => profile(cmd).await?,
        Cmd::Device { cmd } => device(cmd).await?,
        Cmd::Voice { cmd } => voice(cmd).await?,
    }
    Ok(ExitCode::SUCCESS)
}

async fn proxy() -> Result<Proxy<'static>> {
    let conn = Connection::session()
        .await
        .context("connecting to D-Bus session bus")?;
    Proxy::new(&conn, SERVICE, PATH, IFACE)
        .await
        .context("creating proxy — is bigsound-daemon running?")
}

/// The daemon's reply to `method`; an error names the method and carries
/// the daemon's reason.
async fn call<B, R>(method: &'static str, body: &B) -> Result<R>
where
    B: serde::Serialize + zbus::DynamicType,
    R: for<'d> zbus::wire::DynamicDeserialize<'d>,
{
    proxy()
        .await?
        .call(method, body)
        .await
        .with_context(|| format!("calling {method}"))
}

/// The daemon's state, as `GetState` answers.
async fn state() -> Result<State> {
    proxy()
        .await?
        .call("GetState", &())
        .await
        .context("calling GetState — is bigsound-daemon running?")
}

fn print_status(state: &State) {
    println!("processing: {}", if state.enabled { "on" } else { "off" });
    if state.device.is_empty() {
        println!("device: none (the system output is not a sound card or Bluetooth device)");
    } else {
        println!("device: {} [{}]", state.device_description, state.device);
    }
    if state.enabled && !state.device.is_empty() {
        print_graph(state);
    }
    for fault in &state.faults {
        println!(
            "fault: {fault} failed and passes its audio through unprocessed; \
             turn processing off and on to reload it"
        );
    }
    if state.profile_modified {
        println!("profile: {} (adjusted)", state.profile);
    } else {
        println!("profile: {}", state.profile);
    }
    if !state.auto_profile.is_empty() {
        if state.mode == "escolher" {
            println!(
                "choice: chosen; automatic would play {}",
                state.auto_profile
            );
        } else {
            println!("choice: automatic");
        }
    }
    if state.asks_headphones {
        println!(
            "kind: taken for a speaker; if it is a headphone, run \
             bigsound device headphone {}",
            state.device
        );
    }
    if state.asks_recording {
        println!(
            "kind: if you record or stream with it, run bigsound device recording {} \
             to play its original sound",
            state.device
        );
    }
}

/// The daemon's Som original profile: the device plays without BigSound's
/// graph, or on Bluetooth with its limiter alone.
const ORIGINAL: &str = "original";

/// Whether the processed device's graph has run, and its limiter.
fn print_graph(state: &State) {
    // A graph reports its controls once it has run.
    let graph = if state.profile == ORIGINAL && state.device_bluetooth {
        "the limiter alone (Som original keeps it on Bluetooth)"
    } else if state.profile == ORIGINAL {
        "none (Som original: the sound plays as it comes)"
    } else if state.live {
        "live"
    } else {
        "not seen running yet"
    };
    println!("graph: {graph}");
    if state.profile == ORIGINAL && !state.device_bluetooth {
        return;
    }
    let held = state.parameters.get("bigloud:ceiling_db") != Some(&state.ceiling_db)
        || state
            .parameters
            .get("bigloud:limiter")
            .is_some_and(|&on| on < 0.5)
            && state.limiter;
    println!(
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
    );
}

async fn set_enabled(enable: bool) -> Result<()> {
    call::<_, ()>("SetEnabled", &(enable,)).await?;
    println!("processing {}", if enable { "on" } else { "off" });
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

async fn voice(cmd: VoiceCmd) -> Result<()> {
    match cmd {
        VoiceCmd::Status => print_voice(&state().await?),
        VoiceCmd::On { stream } => call("SetVoiceCleanup", &(stream, true)).await?,
        VoiceCmd::Off { stream } => call("SetVoiceCleanup", &(stream, false)).await?,
        VoiceCmd::Remember { program } => call("SetVoiceProgram", &(program, true)).await?,
        VoiceCmd::Forget { program } => call("SetVoiceProgram", &(program, false)).await?,
        VoiceCmd::Set { name, value } => call("SetVoiceSetting", &(name, value)).await?,
    }
    Ok(())
}

async fn device(cmd: DeviceCmd) -> Result<()> {
    match cmd {
        DeviceCmd::Headphone { device } => call("SetDeviceKind", &(device, "headphone")).await,
        DeviceCmd::Recording { device } => call("SetDeviceKind", &(device, "recording")).await,
        DeviceCmd::Unset { device } => call("SetDeviceKind", &(device, "")).await,
        DeviceCmd::Dismiss { device } => call("DismissKindPrompt", &(device,)).await,
    }
}

async fn profile(cmd: ProfileCmd) -> Result<()> {
    match cmd {
        ProfileCmd::List => {
            for name in call::<_, Vec<String>>("ListProfiles", &()).await? {
                println!("{name}");
            }
        }
        ProfileCmd::Show { name } => {
            println!("{}", call::<_, String>("GetProfile", &(name,)).await?);
        }
        ProfileCmd::Apply { name } => {
            call::<_, ()>("ApplyProfile", &(&name,)).await?;
            println!("applied profile '{name}'");
        }
        ProfileCmd::Auto => {
            call::<_, ()>("UseAutomatic", &()).await?;
            println!("playing what Automático picks");
        }
        ProfileCmd::Rename { old, new } => {
            call::<_, ()>("RenameProfile", &(&old, &new)).await?;
            println!("renamed user preset '{old}' to '{new}'");
        }
        ProfileCmd::Import { file } => {
            // The daemon reads the file: a SOFA file in it can be larger
            // than a D-Bus message.
            let opened =
                File::open(&file).with_context(|| format!("opening {}", file.display()))?;
            let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened));
            println!("{}", call::<_, String>("ImportProfileFile", &(fd,)).await?);
        }
        ProfileCmd::Export {
            name,
            preset_name,
            file,
            force,
            ..
        } => export(name.as_deref(), &preset_name, &file, force).await?,
        ProfileCmd::Active => print_active_profile().await?,
        ProfileCmd::Save { name } => {
            call::<_, ()>("SaveProfile", &(&name,)).await?;
            println!(
                "saved preset '{name}' from the settings in use; not applied: \
                 run bigsound profile apply '{name}' to choose it for this device"
            );
        }
        ProfileCmd::Delete { name } => {
            call::<_, ()>("DeleteProfile", &(&name,)).await?;
            println!("deleted user preset '{name}'");
        }
    }
    Ok(())
}

async fn print_active_profile() -> Result<()> {
    let active: String = proxy()
        .await?
        .get_property("ActiveProfile")
        .await
        .context("reading ActiveProfile property")?;
    if active.is_empty() {
        println!("(no profile applied yet)");
    } else {
        println!("{active}");
    }
    Ok(())
}

/// The mode of an exported preset file: a preset holds no secret and is
/// made to be shared, like any document the person saves.
const EXPORT_MODE: u32 = 0o644;

/// A new file at `path`. `create_new` refuses any entry already there, a
/// symlink included, so the export never writes through one.
fn create_export_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(EXPORT_MODE)
        .open(path)
}

/// `profile export`: profile `name`, or for `None` (--current) the
/// settings in use named `preset_name`, into `file`.
async fn export(name: Option<&str>, preset_name: &str, file: &Path, force: bool) -> Result<()> {
    let (what, name, preset_name) = match name {
        Some(name) => (format!("profile '{name}'"), name, ""),
        None => (
            format!("the settings in use as '{preset_name}'"),
            "",
            preset_name,
        ),
    };
    export_preset_file(name, preset_name, file, force).await?;
    println!("exported {what} to {}", file.display());
    Ok(())
}

/// The preset name `profile export --current` gives the settings in use
/// without `--name`.
const CURRENT_SETTINGS: &str = "Current settings";

/// Have the daemon write the preset file of profile `name`, or for "" of
/// the settings in use named `preset_name`, into `file`, which must not
/// exist unless `force`. With `force` the daemon writes a new file beside
/// it, which then replaces `file` in one rename, so a failure keeps the
/// old one whole. A failure removes the file this created.
async fn export_preset_file(name: &str, preset_name: &str, file: &Path, force: bool) -> Result<()> {
    let written = if force {
        file.with_added_extension(format!("{}.tmp", std::process::id()))
    } else {
        file.to_path_buf()
    };
    let opened = match create_export_file(&written) {
        Ok(opened) => opened,
        Err(e) if !force && e.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!("{} exists; pass --force to replace it", file.display())
        }
        Err(e) => return Err(e).with_context(|| format!("creating {}", written.display())),
    };
    let result = write_export(name, preset_name, &opened)
        .await
        .and_then(|()| {
            if force {
                std::fs::rename(&written, file)
                    .with_context(|| format!("replacing {}", file.display()))
            } else {
                Ok(())
            }
        });
    if result.is_err() {
        if let Err(e) = std::fs::remove_file(&written) {
            eprintln!("bigsound: removing {}: {e}", written.display());
        }
    }
    result
}

/// `ExportProfileFile` into `opened`, on disk before it returns.
async fn write_export(name: &str, preset_name: &str, opened: &File) -> Result<()> {
    let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened.try_clone()?));
    call::<_, ()>("ExportProfileFile", &(name, preset_name, fd)).await?;
    opened.sync_all().context("writing the preset file to disk")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file or symlink already at the path stays as it was: the export
    /// creates only a new file.
    #[test]
    fn export_refuses_existing_entries() {
        let dir = std::env::temp_dir().join(format!("bigsound-export-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let existing = dir.join("existing.bigsound.json");
        std::fs::write(&existing, "kept").unwrap();
        let link = dir.join("link.bigsound.json");
        std::os::unix::fs::symlink(&existing, &link).unwrap();
        let dangling = dir.join("dangling.bigsound.json");
        std::os::unix::fs::symlink(dir.join("absent"), &dangling).unwrap();
        for path in [&existing, &link, &dangling] {
            let error = create_export_file(path).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{path:?}");
        }
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "kept");
        assert!(!dir.join("absent").exists());
        let new = dir.join("new.bigsound.json");
        create_export_file(&new).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&new.metadata().unwrap().permissions());
        assert_eq!(mode & 0o777 & !EXPORT_MODE, 0, "mode {mode:o}");
        std::fs::remove_dir_all(dir).unwrap();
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
