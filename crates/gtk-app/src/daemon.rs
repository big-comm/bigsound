//! The daemon's D-Bus API as the app uses it, and the one call to systemd:
//! restarting WirePlumber, which loads BigSound's configuration. Every call
//! is async and is awaited on the GTK main context; zbus's helper thread
//! does the socket I/O, so GTK never waits for the daemon or for audio
//! writes.
use serde::Deserialize;
use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::Pin;
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const INTERFACE: &str = "com.bigcommunity.BigSound1";

/// The daemon's `GetState` reply. Keys this build does not know are
/// ignored; missing ones keep their default.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, zbus::Type)]
#[zbus(signature = "dict")]
#[serde(default)]
pub struct State {
    #[serde(with = "zbus::as_variant")]
    pub enabled: bool,
    #[serde(with = "zbus::as_variant")]
    pub profile: String,
    #[serde(with = "zbus::as_variant")]
    pub profile_modified: bool,
    /// `escolher` when the person chose `profile` for the device in use,
    /// `auto` while it plays what Automático picks.
    #[serde(with = "zbus::as_variant")]
    pub mode: String,
    /// What Automático picks for the device in use, whatever the person
    /// chose; "" without a device.
    #[serde(with = "zbus::as_variant")]
    pub auto_profile: String,
    /// Bundled profiles and user presets.
    #[serde(with = "zbus::as_variant")]
    pub profiles: Vec<String>,
    #[serde(with = "zbus::as_variant")]
    pub user_profiles: Vec<String>,
    /// The controls, and `depth`: 0 off, 1 Suave, 2 Natural, 3 Intensa.
    #[serde(with = "zbus::as_variant")]
    pub parameters: HashMap<String, f64>,
    /// The HRTF head model's id: `Neumann KU100`, `KEMAR` or
    /// `sofa:<sha256>`.
    #[serde(with = "zbus::as_variant")]
    pub head_model: String,
    /// Every head model's id and name: the bundled ones, then the SOFA
    /// files loaded, by file name.
    #[serde(with = "zbus::as_variant")]
    pub head_models: Vec<(String, String)>,
    /// `node.name` of the default sink when it is a sound card or
    /// Bluetooth device, else "".
    #[serde(with = "zbus::as_variant")]
    pub device: String,
    #[serde(with = "zbus::as_variant")]
    pub device_description: String,
    #[serde(with = "zbus::as_variant")]
    pub device_bluetooth: bool,
    /// Ask whether the Bluetooth device in use is a headphone.
    #[serde(with = "zbus::as_variant")]
    pub asks_headphones: bool,
    /// Ask whether the person records or streams with the USB device in
    /// use, which then plays Som original.
    #[serde(with = "zbus::as_variant")]
    pub asks_recording: bool,
    /// The modules (`bigloud`, `bigeq`...) of the plugin instances that
    /// failed and pass their audio through unprocessed, in any device's
    /// graph: the daemon cannot tell which.
    #[serde(with = "zbus::as_variant")]
    pub failed_modules: Vec<String>,
    /// Why the last change did not reach PipeWire; empty once one does.
    /// `enabled` stays what the person chose.
    #[serde(with = "zbus::as_variant")]
    pub pipewire_error: String,
    /// The graph of the device in use has run with BigSound's controls: a
    /// graph starts with the first sound the device plays.
    #[serde(with = "zbus::as_variant")]
    pub live: bool,
    /// The controls the graph of the device in use holds otherwise than
    /// `parameters`: an angle of the HRTF until the graph loaded with it
    /// plays.
    #[serde(with = "zbus::as_variant")]
    pub mismatched_controls: Vec<String>,
    /// Voice cleanup: `missing`, `not-loaded`, `unavailable`, `off`,
    /// `starting` or `running`.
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

/// The kinds `SetDeviceKind` takes: an output Automático treats as a
/// headphone, or as one the person records or streams with, which plays
/// Som original.
pub const HEADPHONE: &str = "headphone";
pub const RECORDING: &str = "recording";

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Set(&'static str, f64),
    HeadModel(String),
    Profile(String),
    Automatic,
    SaveProfile(String),
    RenameProfile(String, String),
    DeleteProfile(String),
    /// An output's `node.name`, and what Automático takes it for:
    /// [`HEADPHONE`] or [`RECORDING`].
    DeviceKind(String, &'static str),
    DismissKindPrompt(String),
    Enabled(bool),
    VoiceStream(u64, bool),
    VoiceProgram(String, bool),
    VoiceSetting(&'static str, String),
}

impl Command {
    /// What a later write of the same slider replaces.
    fn slider(&self) -> Option<&str> {
        match self {
            Command::Set(name, _) | Command::VoiceSetting(name, _) => Some(name),
            _ => None,
        }
    }
}

/// Coalesce only consecutive slider writes. Other writes are ordering
/// barriers, so a drag cannot migrate across a profile change.
pub fn coalesce(commands: Vec<Command>) -> Vec<(Vec<Command>, usize)> {
    let mut jobs = Vec::new();
    let mut sets: Vec<Command> = Vec::new();
    let mut count = 0;
    for command in commands {
        if let Some(name) = command.slider() {
            count += 1;
            if let Some(index) = sets.iter().position(|item| item.slider() == Some(name)) {
                sets[index] = command;
            } else {
                sets.push(command);
            }
        } else {
            if count != 0 {
                jobs.push((std::mem::take(&mut sets), count));
                count = 0;
            }
            jobs.push((vec![command], 1));
        }
    }
    if count != 0 {
        jobs.push((sets, count));
    }
    jobs
}

/// A proxy on the session bus. Its first call starts the daemon through
/// D-Bus activation if it is not running.
pub async fn connect() -> zbus::Result<Proxy<'static>> {
    let conn = Connection::session().await?;
    zbus::proxy::Builder::<Proxy<'static>>::new(&conn)
        .destination(SERVICE)
        .path(PATH)
        .interface(INTERFACE)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

pub async fn state(proxy: &Proxy<'_>) -> zbus::Result<State> {
    proxy.call("GetState", &()).await
}

pub async fn run(proxy: &Proxy<'_>, command: Command) -> zbus::Result<()> {
    match command {
        Command::Set(name, value) => proxy.call("Set", &(name, value)).await,
        Command::HeadModel(name) => proxy.call("SetHeadModel", &(name,)).await,
        Command::Profile(name) => proxy.call("ApplyProfile", &(name,)).await,
        Command::Automatic => proxy.call("UseAutomatic", &()).await,
        Command::SaveProfile(name) => proxy.call("SaveProfile", &(name,)).await,
        Command::RenameProfile(old, new) => proxy.call("RenameProfile", &(old, new)).await,
        Command::DeleteProfile(name) => proxy.call("DeleteProfile", &(name,)).await,
        Command::DeviceKind(device, kind) => proxy.call("SetDeviceKind", &(device, kind)).await,
        Command::DismissKindPrompt(device) => proxy.call("DismissKindPrompt", &(device,)).await,
        Command::Enabled(enabled) => proxy.call("SetEnabled", &(enabled,)).await,
        Command::VoiceStream(serial, on) => proxy.call("SetVoiceCleanup", &(serial, on)).await,
        Command::VoiceProgram(program, remembered) => {
            proxy.call("SetVoiceProgram", &(program, remembered)).await
        }
        Command::VoiceSetting(name, value) => proxy.call("SetVoiceSetting", &(name, value)).await,
    }
}

/// Make the SOFA file at `path` a head model and play it; its id.
pub async fn load_head_model(proxy: &Proxy<'_>, path: &str) -> zbus::Result<String> {
    proxy.call("LoadHeadModel", &(path,)).await
}

/// Write the preset file of `name`, or for "" of the settings in use named
/// `preset_name` ("" for a profile), with the SOFA file its head model
/// names, into the regular file open at `file`.
pub async fn export_profile_file(
    proxy: &Proxy<'_>,
    name: &str,
    preset_name: &str,
    file: zbus::OwnedFd,
) -> zbus::Result<()> {
    proxy
        .call("ExportProfileFile", &(name, preset_name, file))
        .await
}

/// Add the preset the file open at `file` holds; the name it took.
pub async fn import_profile_file(proxy: &Proxy<'_>, file: zbus::OwnedFd) -> zbus::Result<String> {
    proxy.call("ImportProfileFile", &(file,)).await
}

/// A profile as JSON, with its `base` target and the values `Restaurar`
/// returns to.
pub async fn profile(proxy: &Proxy<'_>, name: &str) -> zbus::Result<String> {
    proxy.call("GetProfile", &(name,)).await
}

/// The command that restarts WirePlumber, which [`restart_wireplumber`]
/// runs through systemd.
pub const RESTART_WIREPLUMBER: &str = "systemctl --user restart wireplumber.service";

/// Restart the person's WirePlumber, which loads BigSound's configuration,
/// through their systemd user manager: nothing privileged.
pub async fn restart_wireplumber(connection: &Connection) -> zbus::Result<()> {
    connection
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_burst_coalesces_to_latest_values() {
        let jobs = coalesce(vec![
            Command::Set("bass", 0.1),
            Command::Set("clarity", 0.2),
            Command::Set("bass", 0.9),
        ]);
        assert_eq!(
            jobs,
            vec![(
                vec![Command::Set("bass", 0.9), Command::Set("clarity", 0.2)],
                3
            )]
        );
    }

    #[test]
    fn profile_and_switch_are_ordering_barriers() {
        let jobs = coalesce(vec![
            Command::Set("bass", 0.1),
            Command::Set("bass", 0.2),
            Command::Profile("Cinema".into()),
            Command::Set("bass", 0.8),
            Command::Enabled(false),
            Command::Set("bass", 0.9),
        ]);
        assert_eq!(jobs.len(), 5);
        assert_eq!(jobs[0], (vec![Command::Set("bass", 0.2)], 2));
        assert_eq!(jobs[1], (vec![Command::Profile("Cinema".into())], 1));
        assert_eq!(jobs[2], (vec![Command::Set("bass", 0.8)], 1));
        assert_eq!(jobs[3], (vec![Command::Enabled(false)], 1));
        assert_eq!(jobs[4], (vec![Command::Set("bass", 0.9)], 1));
    }

    #[test]
    fn filter_intensity_drag_coalesces() {
        let intensity = |value: &str| Command::VoiceSetting("intensity", value.into());
        let jobs = coalesce(vec![
            intensity("40"),
            Command::Set("bass", 0.1),
            intensity("55"),
            Command::VoiceStream(7, true),
            intensity("60"),
        ]);
        assert_eq!(
            jobs,
            vec![
                (vec![intensity("55"), Command::Set("bass", 0.1)], 3),
                (vec![Command::VoiceStream(7, true)], 1),
                (vec![intensity("60")], 1),
            ]
        );
    }
}
