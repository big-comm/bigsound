//! The window's calls on the session bus: the BigSound daemon's voice
//! cleanup and its building of head models from SOFA files, the two things
//! only the daemon does, and systemd's restart of WirePlumber. Every call is
//! async and awaited on the GTK main context; zbus's helper thread does the
//! socket I/O. A call to the daemon starts it through D-Bus activation when
//! it is not running.
use serde::Deserialize;
use std::future::poll_fn;
use std::pin::Pin;
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const INTERFACE: &str = "com.bigcommunity.BigSound1";

/// The voice cleanup part of the daemon's `GetState` reply. Keys this
/// build does not know are ignored; missing ones keep their default.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, zbus::Type)]
#[zbus(signature = "dict")]
#[serde(default)]
pub struct Voice {
    /// `missing`, `not-loaded`, `unavailable`, `off`, `starting` or
    /// `running`; "" until the daemon answers.
    #[serde(with = "zbus::as_variant")]
    pub voice: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_error: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_model: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_intensity: u32,
    #[serde(with = "zbus::as_variant")]
    pub voice_channels: String,
    #[serde(with = "zbus::as_variant")]
    pub voice_streams: Vec<VoiceStream>,
    #[serde(with = "zbus::as_variant")]
    pub voice_programs: Vec<String>,
}

/// A program playing, as `GetState` lists it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, zbus::Type)]
pub struct VoiceStream {
    pub serial: u64,
    pub program: String,
    pub application: String,
    pub icon: String,
    pub title: String,
    pub cleaned: bool,
}

/// A write of Voz.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceCommand {
    /// Clean a playing stream, by `object.serial`, or stop.
    Stream(u64, bool),
    /// Clean every stream of a program from now on, or stop.
    Program(String, bool),
    /// A setting of the filter and its value.
    Setting(&'static str, String),
}

impl VoiceCommand {
    /// What a later write of the same slider replaces.
    pub fn slider(&self) -> Option<&str> {
        match self {
            VoiceCommand::Setting(name, _) => Some(name),
            _ => None,
        }
    }
}

/// A proxy of the daemon on the session bus. Its first call starts the
/// daemon through D-Bus activation if it is not running.
pub async fn daemon() -> zbus::Result<Proxy<'static>> {
    let conn = Connection::session().await?;
    zbus::proxy::Builder::<Proxy<'static>>::new(&conn)
        .destination(SERVICE)
        .path(PATH)
        .interface(INTERFACE)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// The daemon's voice cleanup now.
pub async fn voice(proxy: &Proxy<'_>) -> zbus::Result<Voice> {
    proxy.call("GetState", &()).await
}

pub async fn run(proxy: &Proxy<'_>, command: VoiceCommand) -> zbus::Result<()> {
    match command {
        VoiceCommand::Stream(serial, on) => proxy.call("SetVoiceCleanup", &(serial, on)).await,
        VoiceCommand::Program(program, remembered) => {
            proxy.call("SetVoiceProgram", &(program, remembered)).await
        }
        VoiceCommand::Setting(name, value) => proxy.call("SetVoiceSetting", &(name, value)).await,
    }
}

/// Have the daemon make the SOFA file at `path` a head model, building its
/// impulse responses, and play it on the device in use; its id.
pub async fn load_head_model(path: &str) -> zbus::Result<String> {
    daemon().await?.call("LoadHeadModel", &(path,)).await
}

/// Have the daemon add the preset the file open at `file` holds, whose SOFA
/// file is not loaded here: it loads it, building its impulse responses.
/// The name the preset took.
pub async fn import_profile_file(file: zbus::OwnedFd) -> zbus::Result<String> {
    daemon().await?.call("ImportProfileFile", &(file,)).await
}

/// The command that restarts WirePlumber, which [`restart_wireplumber`]
/// runs through systemd.
pub const RESTART_WIREPLUMBER: &str = "systemctl --user restart wireplumber.service";

/// Restart the person's WirePlumber, which loads BigSound's configuration,
/// through their systemd user manager: nothing privileged. systemd queues
/// the restart: WirePlumber runs again a moment later.
pub async fn restart_wireplumber() -> zbus::Result<()> {
    Connection::session()
        .await?
        .call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "RestartUnit",
            &("wireplumber.service", "replace"),
        )
        .await?;
    Ok(())
}

pub async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}
