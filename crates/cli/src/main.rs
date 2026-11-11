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
//!   bigsound status                        # on/off, device processed, profile
//!   bigsound enable                        # process the device in use
//!   bigsound disable                       # play without processing
//!
//! Diagnosis:
//!   bigsound doctor                        # read-only checks; exit 1 on a problem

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
    /// Profile management
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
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
    device: String,
    #[serde(default, with = "zbus::as_variant")]
    device_description: String,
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
    }
    Ok(())
}
