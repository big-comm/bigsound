//! BigSound CLI — command-line client for the BigSound daemon.
//!
//! Parameters:
//!   bigsound list                          # all parameters
//!   bigsound get   bigloud:amount
//!   bigsound set   bigloud:amount 0.5
//!   bigsound set   bighrtf:mode 2          # HRTF: 0 off, 1 natural, 2 intense
//!   bigsound set   depth 1                 # 0 off, 1 Suave, 2 Natural, 3 Intensa
//!   bigsound set   bigeq:1k 3              # equalizer band gain, -12..12 dB
//!   bigsound show                          # all params + values
//!   bigsound head-model                    # the HRTF head model in use
//!   bigsound head-model KEMAR              # or "Neumann KU100"
//!
//! Profiles:
//!   bigsound profile list                  # all profile names
//!   bigsound profile show <name>           # full JSON of one profile
//!   bigsound profile apply <name>          # play a profile on the device in use
//!   bigsound profile auto                  # play what Automático picks there
//!   bigsound profile save  <name>          # snapshot current cache as a user preset
//!   bigsound profile rename <old> <new>    # rename a user preset
//!   bigsound profile import <file>         # add the preset a file holds
//!   bigsound profile delete <name>         # remove a user preset
//!   bigsound profile active                # which profile was last applied
//!
//! Outputs:
//!   bigsound device headphone <device>     # Automático takes it for a headphone
//!   bigsound device unset <device>         # Automático goes by what it declares
//!   bigsound device dismiss <device>       # stop asking whether it is a headphone
//!
//! Processing on/off:
//!   bigsound status                        # on/off, device processed, profile
//!   bigsound enable                        # process the device in use
//!   bigsound disable                       # play without processing
//!
//! Voice cleanup (needs the BigLinux microphone app):
//!   bigsound voice status                  # the filter and the programs playing
//!   bigsound voice on  <stream>            # clean one stream while it plays
//!   bigsound voice off <stream>
//!   bigsound voice remember <program>      # clean the program's streams from now on
//!   bigsound voice forget   <program>
//!   bigsound voice set model dfn3          # also intensity 0..100, channels stereo|mono
//!
//! Diagnosis:
//!   bigsound doctor                        # read-only checks; exit 1 on a problem

// allow-noisy-log: printing is the interface of the command.

mod doctor;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::process::ExitCode;
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const IFACE: &str = "com.bigcommunity.BigSound1";

#[derive(Parser, Debug)]
#[command(
    name = "bigsound",
    about = "Tune BigSound DSP live; manage device profiles"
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
    Get { name: String },
    /// Write a parameter (e.g. `bigsound set bigloud:amount 0.5`)
    Set {
        name: String,
        #[arg(allow_hyphen_values = true)]
        value: f64,
    },
    /// Print every parameter with its current value
    Show,
    /// Print the HRTF head model, or play another ("Neumann KU100",
    /// "KEMAR", or "sofa:<sha256>" of a SOFA file loaded in the app); the
    /// graph loads again, so the sound pauses for a moment
    HeadModel { name: Option<String> },
    /// Profile management
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// What an output is, for Automático (DEVICE is its node.name)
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
    /// Check the installation, the plugins and the processed device
    /// without changing anything; exits with 1 when a check finds a problem
    Doctor,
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
    /// Clean one playing stream (its number in `voice status`) while it plays
    On { stream: u64 },
    /// Stop cleaning one playing stream
    Off { stream: u64 },
    /// Clean every stream of a program from now on
    Remember { program: String },
    /// Stop cleaning a program's streams
    Forget { program: String },
    /// Set the filter's model (dfn3, dpdfnet), intensity (0..100)
    /// or channels (stereo, mono)
    Set { name: String, value: String },
}

#[derive(Subcommand, Debug)]
enum ProfileCmd {
    /// List all known profile names
    List,
    /// Print a profile's JSON definition
    Show { name: String },
    /// Play a profile on the device in use, as the person's choice
    Apply { name: String },
    /// Play what Automático picks on the device in use
    Auto,
    /// Snapshot the current parameter cache into a user preset
    Save { name: String },
    /// Rename a user preset
    Rename { old: String, new: String },
    /// Add the preset a file holds; prints the name it took
    Import { file: std::path::PathBuf },
    /// Remove a user preset
    Delete { name: String },
    /// Print the name of the last applied profile (auto or manual)
    Active,
}

#[derive(Subcommand, Debug)]
enum DeviceCmd {
    /// Automático takes the output for a headphone
    Headphone { device: String },
    /// Automático takes the output for what it declares
    Unset { device: String },
    /// Stop asking whether the output is a headphone
    Dismiss { device: String },
}

/// The part of the daemon's `GetState` reply this client shows.
#[derive(serde::Deserialize, zbus::Type)]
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
    asks_headphones: bool,
    #[serde(default, with = "zbus::as_variant")]
    live: bool,
    #[serde(default, with = "zbus::as_variant")]
    faults: Vec<String>,
    #[serde(default, with = "zbus::as_variant")]
    limiter: bool,
    #[serde(default, with = "zbus::as_variant")]
    ceiling_db: f64,
    #[serde(default, with = "zbus::as_variant")]
    parameters: std::collections::HashMap<String, f64>,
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
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() -> Result<ExitCode> {
    reset_sigpipe();
    let cli = Cli::parse();
    if matches!(cli.cmd, Cmd::Doctor) {
        let problems = zbus::block_on(doctor::run());
        return Ok(if problems == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    zbus::block_on(run(cli))?;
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

/// The daemon's state, as `GetState` answers.
async fn state() -> Result<State> {
    proxy()
        .await?
        .call("GetState", &())
        .await
        .context("calling GetState — is bigsound-daemon running?")
}

async fn run(cli: Cli) -> Result<()> {
    let proxy = proxy().await?;
    match cli.cmd {
        Cmd::Doctor => unreachable!("handled in main"),
        Cmd::Status => {
            let state = state().await?;
            println!("processing: {}", if state.enabled { "on" } else { "off" });
            if state.device.is_empty() {
                println!(
                    "device: none (the system output is not a sound card or Bluetooth device)"
                );
            } else {
                println!("device: {} [{}]", state.device_description, state.device);
            }
            if state.enabled && !state.device.is_empty() {
                // A graph reports its controls once it has run.
                let graph = if state.live {
                    "live"
                } else {
                    "not seen running yet"
                };
                println!("graph: {graph}");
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
        }
        Cmd::Voice { cmd } => match cmd {
            VoiceCmd::Status => print_voice(&state().await?),
            VoiceCmd::On { stream } | VoiceCmd::Off { stream } => {
                let on = matches!(cmd, VoiceCmd::On { .. });
                proxy
                    .call::<_, _, ()>("SetVoiceCleanup", &(stream, on))
                    .await
                    .context("calling SetVoiceCleanup")?;
            }
            VoiceCmd::Remember { ref program } | VoiceCmd::Forget { ref program } => {
                let remembered = matches!(cmd, VoiceCmd::Remember { .. });
                proxy
                    .call::<_, _, ()>("SetVoiceProgram", &(program.as_str(), remembered))
                    .await
                    .context("calling SetVoiceProgram")?;
            }
            VoiceCmd::Set { name, value } => {
                proxy
                    .call::<_, _, ()>("SetVoiceSetting", &(name.as_str(), value.as_str()))
                    .await
                    .context("calling SetVoiceSetting")?;
            }
        },
        Cmd::Enable | Cmd::Disable => {
            let enable = matches!(cli.cmd, Cmd::Enable);
            proxy
                .call::<_, _, ()>("SetEnabled", &(enable,))
                .await
                .context("calling SetEnabled")?;
            println!("processing {}", if enable { "on" } else { "off" });
        }
        Cmd::List => {
            let names: Vec<String> = proxy.call("List", &()).await.context("calling List")?;
            for n in names {
                println!("{n}");
            }
        }
        Cmd::Get { name } => {
            let v: f64 = proxy
                .call("Get", &(name.as_str(),))
                .await
                .with_context(|| format!("Get({name})"))?;
            println!("{v}");
        }
        Cmd::Set { name, value } => {
            proxy
                .call::<_, _, ()>("Set", &(name.as_str(), value))
                .await
                .with_context(|| format!("Set({name}, {value})"))?;
        }
        Cmd::HeadModel { name: None } => println!("{}", state().await?.head_model),
        Cmd::HeadModel { name: Some(name) } => {
            proxy
                .call::<_, _, ()>("SetHeadModel", &(name.as_str(),))
                .await
                .with_context(|| format!("SetHeadModel({name})"))?;
        }
        Cmd::Show => {
            let names: Vec<String> = proxy.call("List", &()).await.context("calling List")?;
            let width = names.iter().map(|s| s.len()).max().unwrap_or(0);
            for n in names {
                let v: f64 = proxy.call("Get", &(n.as_str(),)).await.unwrap_or(f64::NAN);
                println!("  {n:<width$}  =  {v}", width = width);
            }
        }
        Cmd::Device { cmd } => match cmd {
            DeviceCmd::Headphone { ref device } | DeviceCmd::Unset { ref device } => {
                let kind = if matches!(cmd, DeviceCmd::Headphone { .. }) {
                    "headphone"
                } else {
                    ""
                };
                proxy
                    .call::<_, _, ()>("SetDeviceKind", &(device.as_str(), kind))
                    .await
                    .with_context(|| format!("SetDeviceKind({device}, {kind:?})"))?;
            }
            DeviceCmd::Dismiss { device } => {
                proxy
                    .call::<_, _, ()>("DismissKindPrompt", &(device.as_str(),))
                    .await
                    .with_context(|| format!("DismissKindPrompt({device})"))?;
            }
        },
        Cmd::Profile { cmd } => match cmd {
            ProfileCmd::List => {
                let names: Vec<String> = proxy
                    .call("ListProfiles", &())
                    .await
                    .context("calling ListProfiles")?;
                for n in names {
                    println!("{n}");
                }
            }
            ProfileCmd::Show { name } => {
                let json: String = proxy
                    .call("GetProfile", &(name.as_str(),))
                    .await
                    .with_context(|| format!("GetProfile({name})"))?;
                println!("{json}");
            }
            ProfileCmd::Apply { name } => {
                proxy
                    .call::<_, _, ()>("ApplyProfile", &(name.as_str(),))
                    .await
                    .with_context(|| format!("ApplyProfile({name})"))?;
                println!("applied profile '{name}'");
            }
            ProfileCmd::Auto => {
                proxy
                    .call::<_, _, ()>("UseAutomatic", &())
                    .await
                    .context("calling UseAutomatic")?;
                println!("playing what Automático picks");
            }
            ProfileCmd::Rename { old, new } => {
                proxy
                    .call::<_, _, ()>("RenameProfile", &(old.as_str(), new.as_str()))
                    .await
                    .with_context(|| format!("RenameProfile({old}, {new})"))?;
                println!("renamed user preset '{old}' to '{new}'");
            }
            ProfileCmd::Import { file } => {
                // The daemon reads the file: a SOFA file in it can be larger
                // than a D-Bus message.
                let opened = std::fs::File::open(&file)
                    .with_context(|| format!("opening {}", file.display()))?;
                let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened));
                let name: String = proxy
                    .call("ImportProfileFile", &(fd,))
                    .await
                    .with_context(|| format!("ImportProfileFile({})", file.display()))?;
                println!("{name}");
            }
            ProfileCmd::Save { name } => {
                proxy
                    .call::<_, _, ()>("SaveProfile", &(name.as_str(),))
                    .await
                    .with_context(|| format!("SaveProfile({name})"))?;
                println!("saved current params as profile '{name}'");
            }
            ProfileCmd::Delete { name } => {
                proxy
                    .call::<_, _, ()>("DeleteProfile", &(name.as_str(),))
                    .await
                    .with_context(|| format!("DeleteProfile({name})"))?;
                println!("deleted user preset '{name}'");
            }
            ProfileCmd::Active => {
                let v: String = proxy
                    .get_property("ActiveProfile")
                    .await
                    .context("reading ActiveProfile property")?;
                if v.is_empty() {
                    println!("(no profile applied yet)");
                } else {
                    println!("{v}");
                }
            }
        },
    }
    Ok(())
}
