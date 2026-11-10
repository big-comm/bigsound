//! BigSound CLI — command-line client for the BigSound daemon.
//!
//! Parameters:
//!   bigsound list                          # all parameters
//!   bigsound get   bigloud:amount
//!   bigsound set   bigloud:amount 0.5
//!   bigsound set   bighrtf:mode 2          # HRTF: 0 off, 1 natural, 2 intense
//!   bigsound set   bigeq:1k 3              # equalizer band gain, -12..12 dB
//!   bigsound show                          # all params + values
//!
//! Profiles:
//!   bigsound profile list                  # all profile names
//!   bigsound profile show <name>           # full JSON of one profile
//!   bigsound profile apply <name>          # write profile params to current cache
//!   bigsound profile save  <name>          # snapshot current cache as a user profile
//!   bigsound profile delete <name>         # remove a user-saved profile
//!   bigsound profile active                # which profile was last applied
//!
//! Processing on/off:
//!   bigsound status                        # engine, on/off, output device, profile
//!   bigsound enable                        # process system audio
//!   bigsound disable                       # play directly on the device
//!
//! Audio engine (bigsound-filter-chain.service):
//!   bigsound engine start                  # start it, clearing a failure
//!
//! Output device:
//!   bigsound output list                   # sinks BigSound can play through
//!   bigsound output show                   # current choice ("" = automatic)
//!   bigsound output set <node.name>        # pin DSP output to one sink
//!   bigsound output auto                   # back to automatic routing

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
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
    /// Profile management
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// Show the engine state, whether processing is on, the output device and the profile
    Status,
    /// The audio engine that runs the DSP chain
    Engine {
        #[command(subcommand)]
        cmd: EngineCmd,
    },
    /// Turn processing on: BigSound becomes the system output
    Enable,
    /// Turn processing off: sound plays directly on the output device
    Disable,
    /// Output device routing (which real sink BigSound plays through)
    Output {
        #[command(subcommand)]
        cmd: OutputCmd,
    },
}

#[derive(Subcommand, Debug)]
enum ProfileCmd {
    /// List all known profile names
    List,
    /// Print a profile's JSON definition
    Show { name: String },
    /// Apply a profile's params to the live DSP
    Apply { name: String },
    /// Snapshot the current parameter cache into a new user profile
    Save { name: String },
    /// Remove a user-saved profile
    Delete { name: String },
    /// Print the name of the last applied profile (auto or manual)
    Active,
}

#[derive(Subcommand, Debug)]
enum EngineCmd {
    /// Start bigsound-filter-chain.service, clearing an earlier failure
    Start,
}

#[derive(Subcommand, Debug)]
enum OutputCmd {
    /// List real sinks BigSound can play through (★ marks the current one)
    List,
    /// Print the selected output device ("(automatic)" if unset)
    Show,
    /// Route BigSound's DSP output to a sink (its node.name, from `list`)
    Set { name: String },
    /// Return to automatic routing (last output selected in the system sound menu)
    Auto,
}

/// The part of the daemon's `GetState` reply this client shows.
#[derive(serde::Deserialize, zbus::Type)]
#[zbus(signature = "dict")]
struct State {
    #[serde(default, with = "zbus::as_variant")]
    profile_modified: bool,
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

fn main() -> Result<()> {
    reset_sigpipe();
    let cli = Cli::parse();
    zbus::block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    let conn = Connection::session()
        .await
        .context("connecting to D-Bus session bus")?;
    let proxy = Proxy::new(&conn, SERVICE, PATH, IFACE)
        .await
        .context("creating proxy — is bigsound-daemon running?")?;

    match cli.cmd {
        Cmd::Status => {
            let engine: String = proxy
                .get_property("Engine")
                .await
                .context("reading Engine")?;
            let detail: String = proxy
                .get_property("EngineDetail")
                .await
                .context("reading EngineDetail")?;
            if detail.is_empty() {
                println!("engine: {engine}");
            } else {
                println!("engine: {engine} ({detail})");
            }
            let enabled: bool = proxy
                .call("GetEnabled", &())
                .await
                .context("calling GetEnabled")?;
            let output: String = proxy
                .call("GetOutputDevice", &())
                .await
                .context("calling GetOutputDevice")?;
            let profile: String = proxy
                .get_property("ActiveProfile")
                .await
                .context("reading ActiveProfile")?;
            println!("processing: {}", if enabled { "on" } else { "off" });
            if output.is_empty() {
                println!("output: automatic (last selected or connected device)");
            } else {
                println!("output: {output} (fixed)");
            }
            let state: State = proxy
                .call("GetState", &())
                .await
                .context("calling GetState")?;
            if state.profile_modified {
                println!("profile: {profile} (adjusted)");
            } else {
                println!("profile: {profile}");
            }
        }
        Cmd::Engine {
            cmd: EngineCmd::Start,
        } => {
            proxy
                .call::<_, _, ()>("StartEngine", &())
                .await
                .context("calling StartEngine")?;
            println!("starting the audio engine");
        }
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
        Cmd::Show => {
            let names: Vec<String> = proxy.call("List", &()).await.context("calling List")?;
            let width = names.iter().map(|s| s.len()).max().unwrap_or(0);
            for n in names {
                let v: f64 = proxy.call("Get", &(n.as_str(),)).await.unwrap_or(f64::NAN);
                println!("  {n:<width$}  =  {v}", width = width);
            }
        }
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
                println!("deleted user profile '{name}'");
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
        Cmd::Output { cmd } => match cmd {
            OutputCmd::List => {
                let devices: Vec<(String, String)> = proxy
                    .call("ListOutputDevices", &())
                    .await
                    .context("calling ListOutputDevices")?;
                let current: String = proxy
                    .call("GetOutputDevice", &())
                    .await
                    .context("calling GetOutputDevice")?;
                let marker = if current.is_empty() { "★" } else { " " };
                println!("{marker} (automatic — last selected output)");
                for (name, desc) in devices {
                    let marker = if name == current { "★" } else { " " };
                    println!("{marker} {desc}  [{name}]");
                }
            }
            OutputCmd::Show => {
                let current: String = proxy
                    .call("GetOutputDevice", &())
                    .await
                    .context("calling GetOutputDevice")?;
                if current.is_empty() {
                    println!("(automatic)");
                } else {
                    println!("{current}");
                }
            }
            OutputCmd::Set { name } => {
                proxy
                    .call::<_, _, ()>("SetOutputDevice", &(name.as_str(),))
                    .await
                    .with_context(|| format!("SetOutputDevice({name})"))?;
                println!("routing BigSound output to '{name}'");
            }
            OutputCmd::Auto => {
                proxy
                    .call::<_, _, ()>("SetOutputDevice", &("",))
                    .await
                    .context("SetOutputDevice(auto)")?;
                println!("routing set to automatic (last selected output)");
            }
        },
    }
    Ok(())
}
