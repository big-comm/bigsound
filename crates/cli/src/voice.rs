//! `bigsound voice`: voice cleanup, which `bigsound-daemon` drives over the
//! D-Bus session bus (`com.bigcommunity.BigSound1`): it keeps the choices
//! per playing stream and turns the BigLinux microphone app's filter on and
//! off while one is wanted.

// allow-noisy-log: printing is the interface of the command.

use crate::VoiceCmd;
use anyhow::{Context, Result};
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const IFACE: &str = "com.bigcommunity.BigSound1";

/// The part of the daemon's `GetState` reply `voice status` shows.
#[derive(serde::Deserialize, zbus::Type)]
#[zbus(signature = "dict")]
struct Voice {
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

pub fn run(cmd: VoiceCmd) -> Result<()> {
    zbus::block_on(async {
        match cmd {
            VoiceCmd::Status => print_voice(&call::<_, Voice>("GetState", &()).await?),
            VoiceCmd::On { stream } => call("SetVoiceCleanup", &(stream, true)).await?,
            VoiceCmd::Off { stream } => call("SetVoiceCleanup", &(stream, false)).await?,
            VoiceCmd::Remember { program } => call("SetVoiceProgram", &(program, true)).await?,
            VoiceCmd::Forget { program } => call("SetVoiceProgram", &(program, false)).await?,
            VoiceCmd::Set { name, value } => call("SetVoiceSetting", &(name, value)).await?,
        }
        Ok(())
    })
}

/// The daemon's reply to `method`; an error names the method and carries
/// the daemon's reason.
async fn call<B, R>(method: &'static str, body: &B) -> Result<R>
where
    B: serde::Serialize + zbus::DynamicType,
    R: for<'d> zbus::wire::DynamicDeserialize<'d>,
{
    let conn = Connection::session()
        .await
        .context("connecting to D-Bus session bus")?;
    let proxy = Proxy::new(&conn, SERVICE, PATH, IFACE)
        .await
        .context("creating proxy — is bigsound-daemon running?")?;
    proxy
        .call(method, body)
        .await
        .with_context(|| format!("calling {method} — is bigsound-daemon running?"))
}

fn print_voice(state: &Voice) {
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
