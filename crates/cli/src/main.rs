//! BigSound CLI: command-line client for the BigSound daemon.
//!
//! ```text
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
//! ```

// allow-noisy-log: printing is the interface of the command.

mod doctor;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::collections::{BTreeMap, HashMap};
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
    /// "KEMAR", or "sofa:" and the SHA-256 of a SOFA file loaded in the
    /// app); the graph loads again, so the sound pauses for a moment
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
    /// Save the settings in use as a preset, without choosing it for the
    /// device in use (`profile apply` does)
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
    asks_headphones: bool,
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
        Cmd::Doctor => return Ok(doctor::run().await),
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
}

/// Whether the processed device's graph has run, and its limiter.
fn print_graph(state: &State) {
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
            let opened = std::fs::File::open(&file)
                .with_context(|| format!("opening {}", file.display()))?;
            let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened));
            println!("{}", call::<_, String>("ImportProfileFile", &(fd,)).await?);
        }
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
        ProfileCmd::Active => {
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
        }
    }
    Ok(())
}
