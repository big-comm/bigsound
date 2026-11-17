//! BigSound daemon: exposes the controls of BigSound's filter graphs over
//! D-Bus (for GUI / CLI clients) and applies per-device tuning profiles to
//! the device the system plays on.
//!
//! Clients talk to it over D-Bus; it reads the outputs with `pactl` and
//! writes WirePlumber's metadata with `pw-metadata`. It holds:
//!
//! - the controls in memory, as the source of truth;
//! - the profiles directory of JSON files;
//! - the events of `pactl -f json subscribe`, BigSound's metadata
//!   appearing as `pw-metadata -l -m` reports it, and what the script tells
//!   of the default sink (`bigsound_core::metadata::LISTENING`), coalesced
//!   for 250 ms into
//!   one reconcile.
//!
//! BigSound's WirePlumber script runs the chain inside every ALSA and
//! Bluetooth sink while processing is on, which the daemon writes into the
//! `bigsound-devices` metadata (see `pipewire.rs`), and is the only writer
//! of the graphs and their controls. The device processed for listening is
//! the default sink, as the system sound menu sets it. The script picks
//! the profile Automático plays on each device from its configuration's
//! rules. Reconciling applies the profile of the default device, the
//! remembered one or the script's pick, and writes the entry of every device
//! the person left something on, the graph and controls the script gives it
//! (`bigsound_core::metadata::choice_entry`): the live ones on the default
//! device, its own profile on the others, and what the person said of each
//! output. A device in Som original (`bigsound_core::profiles::ORIGINAL`)
//! gets no graph, or on Bluetooth the
//! limiter alone. An echo canceller's reference stream holds the graph too,
//! with the entry of the device it captures. Voice cleanup choices go to
//! WirePlumber in the same reconcile (see `voice.rs`). Nothing runs while
//! nothing changes.
//!
//! Modules:
//!
//! - `interface`: the D-Bus methods below and the `StateChanged` announcer;
//! - `get_state`: the `GetState` reply;
//! - `service_inner`: the state behind the interface, its locks, and the
//!   changes a client asks for;
//! - `reconcile`: PipeWire brought in line after events;
//! - `presets`: the requests on the user presets;
//! - `heads`: storing a SOFA file and building its sets in a confined
//!   child;
//! - `pulse`, `pipewire`, `voice`, `command`: the outputs as Pulse reports
//!   them, PipeWire's nodes and metadata, the microphone app's voice filter,
//!   and the bounded runs of these tools;
//! - `faults`: the watch on the plugin fault files; `notify`, the desktop
//!   notification when a module fails, whose click opens the window.
//!
//! Controls, profiles, presets, adjustments, head models, the state files
//! and the entries the daemon writes are `bigsound-core`'s.
//!
//! D-Bus interface (com.bigcommunity.BigSound1):
//! ```text
//!   GetState() → a{sv}           → everything a client shows, in one reply
//!                                  (keys in `get_state.rs`); whether the
//!                                  system plays what it shows:
//!                                  configuration_loaded b, pipewire_error s,
//!                                  failed_modules as
//!   signal StateChanged          → GetState would answer differently now
//!   Set(name, value)             → controls, into the device's entry; the
//!                                  angle (bighrtf:azimuth, :elevation)
//!                                  loads the graphs again; refused while
//!                                  the device plays Som original
//!   Get(name) → value            → control read
//!   List() → Vec<name>           → all parameters
//!   ListProfiles() → Vec<name>   → all profile names
//!   GetProfile(name) → JSON      → describe a profile
//!   ApplyProfile(name)           → apply a profile by name: the person's
//!                                  choice for the device in use;
//!                                  "original" is Som original, no graph
//!   UseAutomatic()               → the device in use plays what Automático picks
//!   SaveProfile(name)            → snapshot current controls as a user preset
//!   RenameProfile(old, new)      → rename a user preset
//!   ImportProfile(json) → name   → add a preset from a file's contents
//!   DeleteProfile(name)          → remove a user preset from disk; the device
//!                                  playing it takes its target's profile
//!   SetDeviceKind(device, kind)  → "headphone": Automático takes the output
//!                                  for one; "recording": for one recorded
//!                                  or streamed with, Som original; "": for
//!                                  what it declares
//!   DismissKindPrompt(device)    → stop asking what the output is
//!   SetEnabled(bool)             → turn processing on/off
//!   SetVoiceCleanup(serial, bool)→ clean one playing stream, this session
//!   SetVoiceProgram(name, bool)  → clean a program's streams from now on
//!   SetVoiceSetting(name, value) → the filter's model, intensity, channels
//!   SetHeadModel(id)             → the HRTF head model of the device in
//!                                  use: "Neumann KU100", "KEMAR" or
//!                                  "sofa:<sha256>" of a SOFA file loaded
//!   LoadHeadModel(path) → id     → store a SOFA file, build its impulse
//!                                  responses and play them
//!   GetHeadModelFile(id) → fd    → the SOFA file of a loaded head model
//!   ImportProfileFile(fd) → name → ImportProfile for a file, which may
//!                                  carry a SOFA file
//!   ExportProfileFile(name, preset_name, fd)
//!                                → write the preset file of a profile, or
//!                                  for "" of the settings in use, named
//!                                  preset_name ("" for a profile), SOFA
//!                                  file included, into a regular file
//!   property ActiveProfile
//! ```

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

// Caller-identity note: this daemon registers on the D-Bus session bus,
// whose unix socket lives in /run/user/$UID/bus and is created with
// owner-only permissions. zbus also negotiates the EXTERNAL auth
// mechanism on connect, which verifies peer credentials via SO_PEERCRED.
// Together these mean only processes running as the same UID as the
// daemon can reach our methods, so a redundant UID check inside each
// method would not add real protection.

mod command;
mod faults;
mod get_state;
mod heads;
mod interface;
mod notify;
mod pipewire;
mod presets;
mod pulse;
mod reconcile;
mod service_inner;
mod voice;

use anyhow::{Context, Result};
use bigsound_core::metadata::{DEVICES, LISTENING, METADATA, REVISION};
use bigsound_core::state_files::user_profiles_dir;
use command::{follow_lines, tool, Monitor};
use interface::{announce_changes, BigSoundService};
use service_inner::{lock, ServiceInner};
use std::sync::atomic::AtomicU32;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

const SERVICE_NAME: &str = "com.bigcommunity.BigSound1";
const OBJECT_PATH: &str = "/com/bigcommunity/BigSound1";

/// How long the first reconcile waits for WirePlumber to create BigSound's
/// metadata; later appearances wake a reconcile of their own.
const METADATA_WAIT: Duration = Duration::from_secs(10);

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<()> {
    thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .with_context(|| format!("spawning {name} thread"))?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let [_, flag, sofa, out] = args.as_slice() {
        if flag == heads::BUILD_FLAG {
            std::process::exit(bigsound_core::heads::build(sofa.as_ref(), out.as_ref()));
        }
    }
    // SAFETY: no thread is spawned before this line.
    unsafe { notify::init_i18n() };
    let (wake, wakes) = mpsc::sync_channel(1);
    let (voice_wake, voice_wakes) = mpsc::sync_channel(1);
    let inner = Arc::new(ServiceInner::new(wake, voice_wake));
    eprintln!(
        "bigsound-daemon: loaded {} profile(s); user directory {}",
        lock(&inner.profiles).len(),
        user_profiles_dir().display()
    );
    follow_faults(&inner)?;
    let (events, received) = mpsc::channel();
    // What processing.lua tells of the default sink, among it the profile
    // Automático picks, changes after the daemon's own writes as well as
    // after Pulse events. Its watch stays on the metadata object it found:
    // a new one, once WirePlumber restarts, starts it again.
    let listening = Arc::new(Monitor::default());
    {
        let listening = Arc::clone(&listening);
        let told = events.clone();
        spawn("bigsound-listening", move || {
            follow_lines(
                &listening,
                || {
                    let mut command = tool("pw-metadata");
                    command.args(["-n", METADATA, "-m", "0", LISTENING]);
                    command
                },
                |_| {
                    let _ = told.send(());
                },
            )
        })?;
    }
    // Another program changing the files raises the revision it publishes
    // (see bigsound_core::metadata::REVISION): the daemon holds them again.
    let revision = Arc::new(Monitor::default());
    {
        let revision = Arc::clone(&revision);
        let told = events.clone();
        spawn("bigsound-revision", move || {
            follow_lines(
                &revision,
                || {
                    let mut command = tool("pw-metadata");
                    command.args(["-n", DEVICES, "-m", "0", REVISION]);
                    command
                },
                |_| {
                    let _ = told.send(());
                },
            )
        })?;
    }
    // BigSound's metadata appearing, when WirePlumber starts after the
    // daemon or again, is no Pulse event: the daemon writes it then.
    let appeared = events.clone();
    spawn("bigsound-metadata", move || {
        follow_lines(
            &Monitor::default(),
            || {
                let mut command = tool("pw-metadata");
                command.args(["-l", "-m"]);
                command
            },
            |line| {
                let name = pipewire::found_metadata(line);
                if name.is_some_and(|name| pipewire::OWN_METADATA.contains(&name)) {
                    let _ = appeared.send(());
                }
                if name == Some(METADATA) {
                    listening.restart();
                }
                if name == Some(DEVICES) {
                    revision.restart();
                }
            },
        )
    })?;
    spawn("bigsound-pulse", move || {
        follow_lines(
            &Monitor::default(),
            || {
                let mut command = tool("pactl");
                command.args(["-f", "json", "subscribe"]);
                command
            },
            |line| {
                if line.is_empty() || pulse::relevant_event(line) {
                    let _ = events.send(());
                }
            },
        )
    })?;
    {
        let inner = Arc::clone(&inner);
        spawn("bigsound-events", move || {
            // At login the daemon may start before WirePlumber: its first
            // reconcile waits for the metadata it writes.
            if let Err(e) = pipewire::wait_for_metadata(&pipewire::OWN_METADATA, METADATA_WAIT) {
                eprintln!("bigsound-daemon: {e:#}");
            }
            reconcile::follow_events(&inner, &received)
        })?;
    }
    {
        let inner = Arc::clone(&inner);
        spawn("bigsound-voice", move || {
            voice::drive_voice_filter(&inner, &voice_wakes)
        })?;
    }

    serve(inner, wakes)
}

/// Let clients know when a plugin fault file comes or goes.
fn follow_faults(inner: &Arc<ServiceInner>) -> Result<()> {
    let Some(dir) = bigsound_core::faults::dir() else {
        return Ok(());
    };
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.recursive(true).create(&dir) {
        Ok(()) => {
            let inner = Arc::clone(inner);
            spawn("bigsound-faults", move || {
                if let Err(e) = faults::follow(&dir, || inner.changed()) {
                    eprintln!("bigsound-daemon: plugin faults show up late: {e:#}");
                }
            })?;
        }
        Err(e) => eprintln!("bigsound-daemon: creating {}: {e}", dir.display()),
    }
    Ok(())
}

/// Serve the interface on the session bus and announce its changes; this
/// thread drives the connection for as long as the daemon runs.
fn serve(inner: Arc<ServiceInner>, wakes: mpsc::Receiver<()>) -> Result<()> {
    let service = BigSoundService {
        inner: Arc::clone(&inner),
    };
    zbus::block_on(async {
        let conn = zbus::connection::Builder::session()
            .name(SERVICE_NAME)
            .serve_at(OBJECT_PATH, service)
            .build()
            .await
            .context("registering on session bus")?;
        eprintln!("bigsound-daemon: serving {SERVICE_NAME} on {OBJECT_PATH}");
        let iface = conn
            .object_server()
            .interface::<_, BigSoundService>(OBJECT_PATH)
            .await?;
        let (failures, failed) = mpsc::channel();
        spawn("bigsound-announce", move || {
            announce_changes(&inner, &iface, &wakes, &failures)
        })?;
        let shown = Arc::new(AtomicU32::new(0));
        {
            let conn = conn.clone();
            let shown = Arc::clone(&shown);
            spawn("bigsound-notify", move || {
                notify::notify_failures(&conn, &failed, &shown)
            })?;
        }
        if let Err(e) = notify::open_window_on_click(&conn, &shown).await {
            eprintln!("bigsound-daemon: a click on a notification opens nothing: {e}");
        }
        std::future::pending::<Result<()>>().await
    })
}
