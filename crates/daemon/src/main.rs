//! BigSound daemon — exposes the controls of BigSound's filter graphs over
//! D-Bus (for GUI / CLI clients) and applies per-device tuning profiles to
//! the device the system plays on.
//!
//!   client (GUI/CLI)  ── D-Bus ──►  daemon  ── pw-cli / pactl ──►  PipeWire
//!                                     │
//!                                     ├── in-memory controls (source of truth)
//!                                     ├── profiles dir (JSON files)
//!                                     └── events: `pactl -f json subscribe`,
//!                                         coalesced for 250 ms, then one
//!                                         reconcile
//!
//! BigSound's WirePlumber script runs the chain inside every ALSA and
//! Bluetooth sink while the processing node exists (see `pipewire.rs`);
//! processing on creates
//! it, off destroys it. The device processed for listening is the default
//! sink, as the system sound menu sets it. Reconciling keeps the processing
//! node in line with the on/off choice, applies the profile of the default
//! device, and sets every device's graph to its controls: the live ones on
//! the default device, its own profile on the others. An echo canceller's
//! reference stream holds the graph too, with the controls of the device it
//! captures. Voice cleanup choices go to WirePlumber in the same reconcile
//! (see `voice.rs`). Nothing runs while nothing changes.
//!
//! D-Bus interface (com.bigcommunity.BigSound1):
//!   GetState() → a{sv}           → everything a client shows, in one reply
//!   signal StateChanged          → GetState would answer differently now
//!   Set(name, value)             → controls + push to PipeWire
//!   Get(name) → value            → control read
//!   List() → Vec<name>           → all parameters
//!   ListProfiles() → Vec<name>   → all profile names
//!   GetProfile(name) → JSON      → describe a profile
//!   ApplyProfile(name)           → apply a profile by name: the person's
//!                                  choice for the device in use
//!   UseAutomatic()               → the device in use plays what Automático picks
//!   SaveProfile(name)            → snapshot current controls as a user preset
//!   RenameProfile(old, new)      → rename a user preset
//!   ImportProfile(json) → name   → add a preset from a file's contents
//!   DeleteProfile(name)          → remove a user preset from disk
//!   SetDeviceKind(device, kind)  → "headphone": Automático takes the output
//!                                  for one; "": for what it declares
//!   DismissKindPrompt(device)    → stop asking whether it is a headphone
//!   GetEnabled() → bool          → whether BigSound processes system audio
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
//!   property ActiveProfile

// Caller-identity note: this daemon registers on the D-Bus session bus,
// whose unix socket lives in /run/user/$UID/bus and is created with
// owner-only permissions. zbus also negotiates the EXTERNAL auth
// mechanism on connect, which verifies peer credentials via SO_PEERCRED.
// Together these mean only processes running as the same UID as the
// daemon can reach our methods — a redundant UID check inside each
// method would not add real protection. We intentionally rely on this.

mod adjustments;
mod command;
mod faults;
mod heads;
mod hrir;
mod pipewire;
mod pulse;
mod sofa;
mod voice;
use command::tool;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use zbus::interface;
use zbus::object_server::{InterfaceRef, SignalEmitter};

const SERVICE_NAME: &str = "com.bigcommunity.BigSound1";
const OBJECT_PATH: &str = "/com/bigcommunity/BigSound1";

/// Events that arrive together (a device appearing brings several) are
/// handled by one reconcile.
const COALESCE: Duration = Duration::from_millis(250);

/// Public alias → (internal LADSPA control IDs, default value).
///
/// Defaults match the **BigSound** profile (balanced/hi-fi friendly) —
/// same values as `crates/daemon/data/profiles/00-default.json` and the
/// graph in `configs/wireplumber/80-bigsound.conf.in`, which every graph
/// starts from.
const PARAMS: &[(&str, &[&str], f64)] = &[
    (
        "bigbass:target_freq",
        &["bigbass_l:target_freq", "bigbass_r:target_freq"],
        90.0,
    ),
    (
        "bigbass:drive",
        &["bigbass_l:drive", "bigbass_r:drive"],
        0.45,
    ),
    ("bigbass:mix", &["bigbass_l:mix", "bigbass_r:mix"], 0.35),
    (
        "bigbass:cut_dry_lows",
        &["bigbass_l:cut_dry_lows", "bigbass_r:cut_dry_lows"],
        0.0,
    ),
    (
        "bigbass:loudness_db",
        &["bigbass_l:loudness_db", "bigbass_r:loudness_db"],
        2.5,
    ),
    (
        "bigclarity:target_freq",
        &["bigclarity_l:target_freq", "bigclarity_r:target_freq"],
        4000.0,
    ),
    (
        "bigclarity:drive",
        &["bigclarity_l:drive", "bigclarity_r:drive"],
        0.3,
    ),
    (
        "bigclarity:mix",
        &["bigclarity_l:mix", "bigclarity_r:mix"],
        0.2,
    ),
    ("bigspace:width", &["bigspace:width"], 1.2),
    ("bigspace:bass_keep_hz", &["bigspace:bass_keep_hz"], 150.0),
    ("bigspace:mix", &["bigspace:mix"], 1.0),
    ("bigcross:amount", &["bigcross:amount"], 0.0),
    ("bigcross:cutoff_hz", &["bigcross:cutoff_hz"], 700.0),
    ("bigcross:delay_us", &["bigcross:delay_us"], 53.0),
    (HRTF_MODE, &HRTF_GAINS, 2.0),
    ("bigeq:low", &["bigeq:low"], 0.0),
    ("bigeq:300", &["bigeq:300"], 0.0),
    ("bigeq:1k", &["bigeq:1k"], 0.0),
    ("bigeq:3k", &["bigeq:3k"], 0.0),
    ("bigeq:6k", &["bigeq:6k"], 0.0),
    ("bigeq:high", &["bigeq:high"], 0.0),
    ("bigloud:amount", &["bigloud:amount"], 0.4),
    ("bigloud:ceiling_db", &["bigloud:ceiling_db"], -1.0),
    ("bigloud:mix", &["bigloud:mix"], 1.0),
    ("bigloud:release_ms", &["bigloud:release_ms"], 10.0),
    ("bigloud:limiter", &["bigloud:limiter"], 1.0),
];

/// The limiter release every graph played before it was a control: state
/// saved before then keeps it.
const FIXED_RELEASE: (&str, f64) = ("bigloud:release_ms", 50.0);

/// 0 off, 1 natural, 2 intense: which inputs the `hrtf_l` and `hrtf_r`
/// mixers pass.
const HRTF_MODE: &str = "bighrtf:mode";
const HRTF_GAINS: [&str; 10] = [
    "hrtf_l:Gain 1",
    "hrtf_l:Gain 2",
    "hrtf_l:Gain 3",
    "hrtf_l:Gain 4",
    "hrtf_l:Gain 5",
    "hrtf_r:Gain 1",
    "hrtf_r:Gain 2",
    "hrtf_r:Gain 3",
    "hrtf_r:Gain 4",
    "hrtf_r:Gain 5",
];
/// Gains of each mixer's inputs per mode: dry, natural from the left and
/// right speaker, intense from the left and right speaker.
const MODE_GAINS: [[f64; 5]; 3] = [
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 1.0],
];

/// A head model that comes with BigSound, by the name profiles, D-Bus and
/// the WirePlumber configuration use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Bundled {
    /// SADIE II subject D1.
    #[serde(rename = "Neumann KU100")]
    Ku100,
    /// SADIE II subject D2.
    #[serde(rename = "KEMAR")]
    Kemar,
}

impl Bundled {
    const ALL: [Bundled; 2] = [Bundled::Ku100, Bundled::Kemar];

    fn name(self) -> &'static str {
        match self {
            Bundled::Ku100 => "Neumann KU100",
            Bundled::Kemar => "KEMAR",
        }
    }
}

/// The measured head whose impulse responses the HRTF stage plays. Each
/// graph holds one model's; switching loads the graph again (see
/// `pipewire::model_key`). Stored as a bundled model's name or as
/// `{"sofa": {"name": …, "sha256": …}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum HeadModel {
    Bundled(Bundled),
    /// A SOFA file the person loaded (see `heads.rs`).
    Own {
        sofa: heads::Sofa,
    },
}

impl Default for HeadModel {
    fn default() -> Self {
        HeadModel::Bundled(Bundled::Ku100)
    }
}

impl HeadModel {
    /// What SetHeadModel takes and the WirePlumber metadata carries: a
    /// bundled model's name, or `sofa:` and the file's sha256.
    fn id(&self) -> String {
        match self {
            HeadModel::Bundled(model) => model.name().to_string(),
            HeadModel::Own { sofa } => format!("sofa:{}", sofa.sha256),
        }
    }

    /// The model `id` names, when it is bundled or stored.
    fn from_id(id: &str) -> Option<Self> {
        match id.strip_prefix("sofa:") {
            Some(sha256) => heads::find(sha256).map(|sofa| HeadModel::Own { sofa }),
            None => Bundled::ALL
                .into_iter()
                .find(|model| model.name() == id)
                .map(HeadModel::Bundled),
        }
    }

    /// `self` as stored, or the default when it names a SOFA file that is
    /// not; `source` says where it was read.
    fn or_default(self, source: &std::path::Path) -> Self {
        let HeadModel::Own { sofa } = &self else {
            return self;
        };
        match heads::find(&sofa.sha256) {
            Some(sofa) => HeadModel::Own { sofa },
            None => {
                eprintln!(
                    "bigsound-daemon: {}: head model file '{}' ({}) is not in {}; playing the default",
                    source.display(),
                    sofa.name,
                    sofa.sha256,
                    heads::dir().display()
                );
                HeadModel::default()
            }
        }
    }
}

/// A profile's HRTF stage: `{"model": "KEMAR"}`, or a SOFA file the person
/// loaded, `{"sofa": {"name": …, "sha256": …}}`. A preset file also carries
/// that file, base64-encoded, in `sofa.data`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "HrtfFile", into = "HrtfFile")]
struct Hrtf {
    model: HeadModel,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum HrtfFile {
    Model { model: Bundled },
    Sofa { sofa: heads::Sofa },
}

impl From<HrtfFile> for Hrtf {
    fn from(file: HrtfFile) -> Self {
        let model = match file {
            HrtfFile::Model { model } => HeadModel::Bundled(model),
            HrtfFile::Sofa { sofa } => HeadModel::Own { sofa },
        };
        Hrtf { model }
    }
}

impl From<Hrtf> for HrtfFile {
    fn from(hrtf: Hrtf) -> Self {
        match hrtf.model {
            HeadModel::Bundled(model) => HrtfFile::Model { model },
            HeadModel::Own { sofa } => HrtfFile::Sofa { sofa },
        }
    }
}

/// The internal control values that set `public` to a validated `value`.
fn internal_values(public: &str, value: f64) -> Vec<(&'static str, f64)> {
    let internals = resolve_internal(public).unwrap_or_default();
    if public == HRTF_MODE {
        let gains = MODE_GAINS[value as usize];
        internals
            .iter()
            .zip(gains.iter().cycle())
            .map(|(&internal, &gain)| (internal, gain))
            .collect()
    } else {
        internals
            .iter()
            .map(|&internal| (internal, value))
            .collect()
    }
}

/// The mixers step their gains at once, which clicks: a mode change
/// crossfades in this many steps, one every `MODE_STEP` plus a `pw-cli` run.
const MODE_STEPS: u32 = 16;
const MODE_STEP: Duration = Duration::from_millis(15);

/// Push the gains between modes `from` and `to` to `nodes`, without the
/// last step.
fn crossfade_mode(nodes: &[u32], from: f64, to: f64) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let (start, end) = (
        internal_values(HRTF_MODE, from),
        internal_values(HRTF_MODE, to),
    );
    for step in 1..MODE_STEPS {
        let t = f64::from(step) / f64::from(MODE_STEPS);
        let values: Vec<_> = start
            .iter()
            .zip(&end)
            .map(|(&(internal, a), &(_, b))| (internal, a + (b - a) * t))
            .collect();
        for &node in nodes {
            push(node, &values)?;
        }
        thread::sleep(MODE_STEP);
    }
    Ok(())
}

fn resolve_internal(name: &str) -> Option<&'static [&'static str]> {
    PARAMS
        .iter()
        .find(|(public, _, _)| *public == name)
        .map(|(_, internals, _)| *internals)
}

/// Public alias over the crossfeed and the HRTF mode: 0 off, 1 Suave
/// (crossfeed), 2 Natural, 3 Intensa (HRTF modes 1 and 2). Profiles hold
/// the controls it sets, never the alias.
const DEPTH: &str = "depth";

/// Suave's crossfeed amount, cutoff and delay.
const SUAVE: [(&str, f64); 3] = [
    ("bigcross:amount", 0.4),
    ("bigcross:cutoff_hz", 720.0),
    ("bigcross:delay_us", 69.0),
];

/// The controls that set the depth to `value`, or `None` outside 0..=3. The
/// value rounds to a whole depth, as the HRTF mode does.
fn depth_controls(value: f64) -> Option<HashMap<String, f64>> {
    let depth = value.round();
    if !(0.0..=3.0).contains(&depth) {
        return None;
    }
    let mut controls = HashMap::from([
        ("bigcross:amount".to_string(), 0.0),
        (HRTF_MODE.to_string(), (depth - 1.0).max(0.0)),
    ]);
    if depth == 1.0 {
        controls.extend(SUAVE.iter().map(|&(name, value)| (name.to_string(), value)));
    }
    Some(controls)
}

/// The depth `controls` play: an HRTF mode, else Suave while the crossfeed
/// runs.
fn depth(controls: &HashMap<String, f64>) -> f64 {
    match controls[HRTF_MODE] {
        mode if mode > 0.0 => mode + 1.0,
        _ if controls["bigcross:amount"] > 0.0 => 1.0,
        _ => 0.0,
    }
}

/// What a profile is tuned for: the six choices of "Otimizado para".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Target {
    Notebook,
    Fones,
    Bluetooth,
    Tv,
    Caixas,
    Neutro,
}

/// Profile = a named bundle of parameter values plus a list of regex
/// patterns matched against a device's text (see [`pulse::match_text`]).
/// A device takes the matching profile with the highest `priority`; equal
/// priorities go by name.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Profile {
    name: String,
    #[serde(default)]
    description: String,
    /// The target the profile is tuned for; a preset's is the one in use
    /// when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<Target>,
    /// Empty list = profile is never auto-applied (manual only).
    #[serde(default)]
    match_patterns: Vec<String>,
    /// The bundled device profiles rank below 0, so a profile that leaves
    /// this out wins over them where both match.
    #[serde(default)]
    priority: i32,
    params: HashMap<String, f64>,
    /// Absent in profiles that predate it: the KU100.
    #[serde(default)]
    hrtf: Hrtf,
    /// The format a preset was saved in; read as [`PROFILE_VERSION`] for
    /// the other profiles.
    #[serde(default)]
    version: u32,
    /// The file of a user preset, which SaveProfile, ImportProfile and
    /// RenameProfile write and DeleteProfile removes; `None` for the others.
    #[serde(skip)]
    preset: Option<PathBuf>,
}

/// Version 1: `bigcross:delay_us` is the delay added to the head-shadow
/// filter's own; before, it was the total delay (100..500 µs).
/// Version 2: profiles hold the HRTF mode and the equalizer.
/// Version 3: profiles hold the limiter release.
/// Version 4: profiles hold whether the limiter is on.
/// Version 5: profiles name their target in `base`.
/// Version 6: profiles name their head model in `hrtf`.
/// Version 7: the head model may be a SOFA file, `hrtf.sofa`.
const PROFILE_VERSION: u32 = 7;

/// Read a total crossfeed delay as the delay the filter does not already
/// give: the one-pole low-pass at `cutoff_hz` delays by 1/(2π·fc).
fn migrate_crossfeed_delay(profile: &mut Profile) {
    let cutoff = profile
        .params
        .get("bigcross:cutoff_hz")
        .copied()
        .unwrap_or(700.0);
    if let Some(delay) = profile.params.get_mut("bigcross:delay_us") {
        let filter = 1e6 / (2.0 * std::f64::consts::PI * cutoff);
        *delay = (*delay - filter).round().clamp(0.0, 300.0);
    }
}

/// Profiles saved before version 2 play without HRTF and with a flat
/// equalizer, as they did.
fn migrate_spatial_defaults(profile: &mut Profile) {
    profile.params.entry(HRTF_MODE.to_string()).or_insert(0.0);
    for (name, _, default) in PARAMS {
        if name.starts_with("bigeq:") {
            profile.params.entry(name.to_string()).or_insert(*default);
        }
    }
}

/// Bring a profile SaveProfile wrote to [`PROFILE_VERSION`].
fn migrate_saved_profile(profile: &mut Profile) {
    if profile.version < 1 {
        migrate_crossfeed_delay(profile);
    }
    if profile.version < 2 {
        migrate_spatial_defaults(profile);
    }
    if profile.version < 3 {
        let (name, release) = FIXED_RELEASE;
        profile.params.entry(name.to_string()).or_insert(release);
    }
    if profile.version < 4 {
        profile
            .params
            .entry("bigloud:limiter".to_string())
            .or_insert(1.0);
    }
    // The target in use was not recorded: the general one.
    if profile.version < 5 {
        profile.base = profile.base.or(Some(Target::Caixas));
    }
    profile.version = PROFILE_VERSION;
}

/// `$XDG_CONFIG_HOME` (or `~/.config`) — the root under which all of
/// BigSound's per-user state lives.
fn config_base() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            PathBuf::from(home).join(".config")
        })
}

fn user_profiles_dir() -> PathBuf {
    config_base().join("bigsound").join("profiles")
}

/// "0" = processing turned off by the user; absent/anything else = on.
fn enabled_state_path() -> PathBuf {
    config_base().join("bigsound").join("enabled")
}

/// The controls adjusted per listening device (see `adjustments.rs`).
fn adjustments_path() -> PathBuf {
    config_base().join("bigsound").join("device-controls.json")
}

fn load_adjustments() -> adjustments::Adjustments {
    let path = adjustments_path();
    match read_regular_file(&path, 256 * 1024) {
        Ok(bytes) => match adjustments::Adjustments::parse(&bytes) {
            Ok(mut adjustments) => {
                adjustments.map_head_models(|model| model.or_default(&path));
                adjustments
            }
            Err(e) => {
                eprintln!("bigsound-daemon: ignoring {}: {e}", path.display());
                adjustments::Adjustments::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => adjustments::Adjustments::default(),
        Err(e) => {
            eprintln!("bigsound-daemon: ignoring {}: {e}", path.display());
            adjustments::Adjustments::default()
        }
    }
}

/// Write the adjustments once the controls have been still for a second:
/// a slider drag is one write, not one per step.
fn save_adjustments_later(inner: &ServiceInner, requests: &Receiver<()>) {
    const STILL: Duration = Duration::from_secs(1);
    while requests.recv().is_ok() {
        while let Ok(()) = requests.recv_timeout(STILL) {}
        let json = inner
            .adjustments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_json();
        let path = adjustments_path();
        let saved = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| atomic_write(&path, json.as_bytes(), false));
        if let Err(e) = saved {
            eprintln!("bigsound-daemon: saving {}: {e}", path.display());
        }
    }
}

/// The controls in `cache` that `profile` sets differently or not at all.
fn changes_from(cache: &HashMap<String, f64>, profile: &Profile) -> BTreeMap<String, f64> {
    cache
        .iter()
        .filter(|(name, value)| profile.params.get(*name) != Some(*value))
        .map(|(name, value)| (name.clone(), *value))
        .collect()
}

/// The programs whose streams voice cleanup takes, a JSON list.
fn voice_programs_path() -> PathBuf {
    config_base().join("bigsound").join("voice-programs.json")
}

fn load_voice_programs() -> BTreeSet<String> {
    let path = voice_programs_path();
    let programs = read_regular_file(&path, 64 * 1024)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            serde_json::from_slice::<BTreeSet<String>>(&bytes).map_err(anyhow::Error::from)
        });
    match programs {
        Ok(programs) => programs
            .into_iter()
            .filter(|program| voice::valid_program(program))
            .take(voice::PROGRAMS_LIMIT)
            .collect(),
        Err(e) => {
            if !e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                eprintln!("bigsound-daemon: ignoring {}: {e}", path.display());
            }
            BTreeSet::new()
        }
    }
}

fn save_voice_programs(programs: &BTreeSet<String>) -> Result<()> {
    let path = voice_programs_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(&path, serde_json::to_string(programs)?.as_bytes(), false)
        .with_context(|| format!("writing {}", path.display()))
}

fn load_enabled() -> bool {
    read_regular_file(&enabled_state_path(), 16)
        .map(|bytes| String::from_utf8_lossy(&bytes).trim() != "0")
        .unwrap_or(true)
}

fn save_enabled(enabled: bool) -> Result<()> {
    let path = enabled_state_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(&path, if enabled { b"1\n" } else { b"0\n" }, false)
        .context("persisting on/off state")
}

/// Bounded, non-blocking read of a regular file; do not follow symlinks.
fn read_regular_file(path: &std::path::Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(std::io::Error::other("not a bounded regular file"));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(std::io::Error::other("file exceeds limit"));
    }
    Ok(bytes)
}

const SYSTEM_PROFILES_DIR: &str = "/usr/share/bigsound/profiles";

/// Where SaveProfile writes new user-saved profiles.
fn profiles_dir() -> PathBuf {
    user_profiles_dir()
}

/// Parameter ranges match the LADSPA controls, keeping the cache and DSP consistent.
fn parameter_range(name: &str) -> Option<(f64, f64)> {
    Some(match name {
        "bigbass:target_freq" => (40.0, 300.0),
        "bigbass:loudness_db" => (-12.0, 12.0),
        "bigclarity:target_freq" => (1500.0, 8000.0),
        "bigspace:width" => (0.0, 2.0),
        "bigspace:bass_keep_hz" => (40.0, 400.0),
        "bigcross:cutoff_hz" => (400.0, 1500.0),
        "bigcross:delay_us" => (0.0, 300.0),
        "bigloud:ceiling_db" => (-12.0, 0.0),
        "bigloud:release_ms" => (5.0, 200.0),
        HRTF_MODE => (0.0, 2.0),
        _ if name.starts_with("bigeq:") && resolve_internal(name).is_some() => (-12.0, 12.0),
        _ if resolve_internal(name).is_some() => (0.0, 1.0),
        _ => return None,
    })
}

/// The value a control takes, or `None` outside its finite range. The HRTF
/// mode rounds to a whole mode.
fn control_value(name: &str, value: f64) -> Option<f64> {
    // Adding 0.0 turns a rounded -0.0 into 0.0.
    let value = if name == HRTF_MODE {
        value.round() + 0.0
    } else {
        value
    };
    (value.is_finite()
        && parameter_range(name).is_some_and(|(low, high)| (low..=high).contains(&value)))
    .then_some(value)
}

fn valid_display_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

/// Characters in a preset name.
const PRESET_NAME_LIMIT: usize = 64;

/// A preset name is any text of 1..=64 characters without control
/// characters or surrounding spaces; its file takes a [`slug`] of it.
fn valid_preset_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= PRESET_NAME_LIMIT
        && !name.chars().any(char::is_control)
}

/// The file-name form of a preset name: lowercase letters and digits, a
/// dash for each run of anything else, at most 64 bytes. No path
/// separator or dot survives.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if slug.len() + c.len_utf8() > 64 {
            break;
        }
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    match slug.trim_end_matches('-') {
        "" => "preset".to_string(),
        slug => slug.to_string(),
    }
}

/// A file for a new preset `name` in `dir` that no file takes:
/// `99-user-<slug>.json`, else with `-2`, `-3`...
fn new_preset_path(dir: &std::path::Path, name: &str) -> std::io::Result<PathBuf> {
    let slug = slug(name);
    for n in 1..=1024 {
        let path = match n {
            1 => dir.join(format!("99-user-{slug}.json")),
            n => dir.join(format!("99-user-{slug}-{n}.json")),
        };
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Err(std::io::Error::other(format!(
        "1024 preset files start with 99-user-{slug}"
    )))
}

/// `name`, else `name (2)`, `name (3)`... the first that `taken` refuses,
/// shortened to stay a valid preset name.
fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let stem: String = name
                .chars()
                .take(PRESET_NAME_LIMIT - suffix.len())
                .collect();
            format!("{}{suffix}", stem.trim_end())
        })
        .find(|candidate| !taken(candidate))
        .expect("a free name among the numbers")
}

/// Write beside the destination and rename: crashes cannot leave a torn
/// file. `durable` also flushes it to disk before returning, for files the
/// user saved; program state (choices, history, adjustments) skips that
/// and may lose its last change in a crash.
fn atomic_write(path: &std::path::Path, data: &[u8], durable: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(data)?;
        if durable {
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        if durable {
            std::fs::File::open(path.parent().unwrap_or(std::path::Path::new(".")))?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Drop any `params` key that doesn't appear in the canonical PARAMS
/// list, and reject keys that obviously look hostile (control chars,
/// excessively long). Loaded profiles can come from anywhere on disk —
/// validating them up front means a malformed or malicious file just
/// becomes a no-op instead of triggering odd behaviour later in the
/// chain. Drops are logged so the user sees why a key was ignored, and
/// returned.
fn sanitise_profile(profile: &mut Profile, source: &std::path::Path) -> Vec<String> {
    let mut dropped = Vec::new();
    profile.params.retain(|k, v| {
        let value = (!k.is_empty() && k.len() <= 64 && k.chars().all(|c| c.is_ascii_graphic()))
            .then(|| control_value(k, *v))
            .flatten();
        match value {
            Some(value) => *v = value,
            None => {
                eprintln!(
                    "bigsound-daemon: dropping unknown/malformed param {:?} from {}",
                    k,
                    source.display()
                );
                dropped.push(k.clone());
            }
        }
        value.is_some()
    });
    dropped.sort();
    dropped
}

/// Load every profile (`*.json`) found in the system-wide path
/// (/usr/share/bigsound/profiles/) and the user path
/// (~/.config/bigsound/profiles/), with the user path winning for
/// duplicate names. Result map is keyed by the in-file `name` field.
fn load_profiles() -> HashMap<String, Profile> {
    let mut map = HashMap::new();

    // System profiles first (so user copies override them on conflict).
    for source in [PathBuf::from(SYSTEM_PROFILES_DIR), user_profiles_dir()] {
        let Ok(entries) = std::fs::read_dir(&source) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .take(1024)
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        paths.sort();
        for path in paths {
            let Ok(bytes) = read_regular_file(&path, 65536) else {
                continue;
            };
            match serde_json::from_slice::<Profile>(&bytes) {
                Ok(mut p) => {
                    if !valid_display_name(&p.name) {
                        continue;
                    }
                    let saved_by_user = source == user_profiles_dir()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("99-user-"));
                    if saved_by_user {
                        migrate_saved_profile(&mut p);
                        p.preset = Some(path.clone());
                    } else {
                        p.version = PROFILE_VERSION;
                    }
                    sanitise_profile(&mut p, &path);
                    p.hrtf.model = p.hrtf.model.or_default(&path);
                    map.insert(p.name.clone(), p);
                }
                Err(e) => eprintln!("bigsound-daemon: ignoring {}: {e}", path.display()),
            }
        }
    }
    map
}

fn find_matching_profile<'a>(
    profiles: &'a HashMap<String, Profile>,
    text: &str,
) -> Option<&'a Profile> {
    profiles
        .values()
        .filter(|profile| {
            profile
                .match_patterns
                .iter()
                .any(|pattern| Regex::new(pattern).is_ok_and(|re| re.is_match(text)))
        })
        .min_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.name.cmp(&b.name))
        })
}

/// What Automático plays on `sink`: the profile matching it, taken for a
/// headphone when the person said it is one, else BigSound.
fn automatic_profile<'a>(
    profiles: &'a HashMap<String, Profile>,
    sink: &pulse::Sink,
    headphone: bool,
) -> Option<&'a Profile> {
    find_matching_profile(profiles, &pulse::match_text(sink, headphone))
        .or_else(|| profiles.get("BigSound"))
}

/// What a device remembered as `entry` plays, and whether the person chose
/// it: the profile chosen with the controls they changed, or `automatic`
/// with the controls changed on it. A chosen profile that is gone, or
/// changes made on an automatic choice that is no longer Automático's,
/// leave `automatic` as it is.
fn restore(
    profiles: &HashMap<String, Profile>,
    entry: Option<&adjustments::Adjustment>,
    automatic: &Profile,
) -> (Profile, bool) {
    let Some(entry) = entry else {
        return (automatic.clone(), false);
    };
    let chosen = entry.chosen.unwrap_or(entry.profile != automatic.name);
    let base = if chosen {
        profiles.get(&entry.profile)
    } else {
        (entry.profile == automatic.name).then_some(automatic)
    };
    let Some(base) = base else {
        return (automatic.clone(), false);
    };
    let mut profile = base.clone();
    for (name, &value) in &entry.changes {
        if let Some(value) = control_value(name, value) {
            profile.params.insert(name.clone(), value);
        }
    }
    if let Some(model) = &entry.head_model {
        profile.hrtf.model = model.clone();
    }
    (profile, chosen)
}

/// What a device plays (see [`ServiceInner::choice_for`]).
struct Choice {
    profile: Profile,
    /// The person chose `profile`.
    chosen: bool,
    /// The name of what Automático picks for the device.
    automatic: String,
}

/// Bluetooth codecs clip a full-scale signal: SBC and aptX above 0 and
/// -0.5 dBTP, AAC above -1.5 dBTP.
const BLUETOOTH_CEILING_DB: f64 = -1.5;

/// The internal `values` a device's graph takes: on Bluetooth the limiter
/// stays on and its ceiling at most at [`BLUETOOTH_CEILING_DB`].
fn device_values(
    mut values: Vec<(&'static str, f64)>,
    bluetooth: bool,
) -> Vec<(&'static str, f64)> {
    if bluetooth {
        for (name, value) in &mut values {
            match *name {
                "bigloud:ceiling_db" => *value = value.min(BLUETOOTH_CEILING_DB),
                "bigloud:limiter" => *value = 1.0,
                _ => {}
            }
        }
    }
    values
}

/// One PipeWire update for the complete control transaction.
fn control_pod(values: &[(&str, f64)]) -> Result<String> {
    use std::fmt::Write;
    let mut pod = String::from("{ params = [ ");
    for &(internal, value) in values {
        if !value.is_finite() || !PARAMS.iter().any(|(_, names, _)| names.contains(&internal)) {
            bail!("invalid internal control or non-finite value");
        }
        write!(&mut pod, "\"{internal}\" {value} ")?;
    }
    pod.push_str("] }");
    Ok(pod)
}

fn push(node: u32, values: &[(&str, f64)]) -> Result<()> {
    pipewire::set_controls(node, &control_pod(values)?)
}

/// The internal control values of every control in `controls`.
fn all_values(controls: &HashMap<String, f64>) -> Vec<(&'static str, f64)> {
    let mut values = Vec::new();
    for (public, _, _) in PARAMS {
        if let Some(&value) = controls.get(*public) {
            values.extend(internal_values(public, value));
        }
    }
    values
}

/// Whether a graph reporting `live` controls needs `wanted`: it reports
/// none yet, or one differs beyond the f32 the plugins store.
fn needs_push(live: Option<&HashMap<String, f64>>, wanted: &[(&str, f64)]) -> bool {
    let Some(live) = live else { return true };
    wanted.iter().any(|&(name, value)| {
        live.get(name)
            .is_none_or(|live| (live - value).abs() > 1e-5 * value.abs().max(1.0))
    })
}

/// The controls every graph starts from, with `params` over them.
fn with_defaults(params: &HashMap<String, f64>) -> HashMap<String, f64> {
    let mut controls: HashMap<String, f64> = PARAMS
        .iter()
        .map(|(name, _, default)| (name.to_string(), *default))
        .collect();
    controls.extend(params.iter().map(|(name, value)| (name.clone(), *value)));
    controls
}

/// BigSound's WirePlumber script gives the devices their graphs right after
/// the processing node appears. A graph reports its controls once it runs, so this waits
/// for those of the devices playing; the others take their controls before
/// they first run.
fn wait_for_graphs(graph: &pulse::Graph) -> Result<pipewire::Nodes> {
    const SETTLE: Duration = Duration::from_millis(200);
    const LIMIT: Duration = Duration::from_secs(2);
    let playing: Vec<u32> = graph
        .devices()
        .filter(|sink| sink.state == "RUNNING")
        .filter_map(pulse::Sink::node_id)
        .collect();
    let deadline = Instant::now() + LIMIT;
    thread::sleep(SETTLE);
    loop {
        let nodes = pipewire::read()?;
        if Instant::now() >= deadline
            || playing.iter().all(|node| nodes.controls.contains_key(node))
        {
            return Ok(nodes);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Name the head model of each graph in `models` (by `object.serial`) in
/// BigSound's metadata, and wait for `processing.lua` to load the graphs
/// whose model changed. Those start from the template's controls; the
/// serials of those it loaded are returned, and `nodes` becomes what
/// `pw-dump` shows then. Entries of graphs that are gone are removed.
fn load_head_models(nodes: &mut pipewire::Nodes, models: &[(u64, HeadModel)]) -> Result<Vec<u64>> {
    const LIMIT: Duration = Duration::from_secs(2);
    // Without the metadata BigSound's configuration is not loaded, and
    // nothing can carry a model.
    let Some(entries) = &nodes.metadata else {
        return Ok(Vec::new());
    };
    let mut changed = Vec::new();
    for (serial, model) in models {
        let key = pipewire::model_key(*serial);
        let id = (*model != HeadModel::default()).then(|| model.id());
        if entries.get(&key) != id.as_ref() {
            pipewire::set_entry(&key, id.as_deref())?;
            changed.push((*serial, model.id()));
        }
    }
    let wanted: BTreeSet<String> = models
        .iter()
        .map(|&(serial, _)| pipewire::model_key(serial))
        .collect();
    for key in entries.keys() {
        if key.starts_with(pipewire::MODEL_PREFIX) && !wanted.contains(key) {
            pipewire::set_entry(key, None)?;
        }
    }
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + LIMIT;
    loop {
        *nodes = pipewire::read()?;
        let loaded = |(serial, id): &(u64, String)| {
            nodes
                .metadata
                .as_ref()
                .and_then(|entries| entries.get(&pipewire::loaded_key(*serial)))
                == Some(id)
        };
        if changed.iter().all(loaded) {
            return Ok(changed.iter().map(|&(serial, _)| serial).collect());
        }
        if Instant::now() >= deadline {
            bail!("WirePlumber did not load the graphs with their head model within {LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// The device an echo canceller `reference` captures, else the default
/// device, whose sound it hears once something records.
fn captured_device<'a>(
    graph: &'a pulse::Graph,
    reference: &pipewire::Reference,
) -> Option<&'a pulse::Sink> {
    reference
        .source
        .and_then(|source| graph.devices().find(|sink| sink.node_id() == Some(source)))
        .or_else(|| graph.default_device())
}

/// The default sink, when it is a device.
#[derive(Clone, Debug, Default, PartialEq)]
struct Device {
    node: u32,
    name: String,
    description: String,
    /// Its graph reports BigSound's controls: it has run with processing on.
    live: bool,
    /// A BlueZ output, whose limiter [`device_values`] keeps on.
    bluetooth: bool,
    /// It declares a headphone or headset form factor.
    declares_headphone: bool,
    /// The profile Automático picks for it.
    automatic: String,
    /// Echo canceller references capturing this device, or capturing
    /// nothing yet: they play its controls.
    references: Vec<u32>,
}

/// Voice cleanup (see `voice.rs`).
#[derive(Default)]
struct Voice {
    /// Choices made per playing stream this session, by `object.serial`.
    choices: HashMap<u64, bool>,
    /// Programs whose streams are cleaned. Persisted.
    programs: BTreeSet<String>,
    /// The programs playing, from the last reconcile.
    streams: Vec<pulse::Stream>,
    /// The filter sink is in the graph.
    sink: bool,
    /// WirePlumber created BigSound's metadata: its configuration is loaded.
    hooked: bool,
    /// What the microphone app reported last; `None` when it has none to
    /// offer (see [`voice::status`]).
    filter: Option<voice::Filter>,
    /// The command line [`Voice::filter`] came from (see [`voice::cli_stamp`]);
    /// outer `None` until it has been asked.
    checked: Option<Option<(u64, u64, i64)>>,
    /// The last filter request that failed, and why. Not tried again until
    /// a choice changes.
    failure: Option<(bool, String)>,
    /// A choice changed: ask for the filter even when it is requested
    /// already, since its unit may have stopped restarting a crashed sink.
    ask_again: bool,
}

impl Voice {
    /// The filter runs while a program is remembered or a playing stream
    /// is chosen.
    fn wanted(&self) -> bool {
        !self.programs.is_empty()
            || self
                .streams
                .iter()
                .any(|stream| voice::cleaned(stream, &self.choices, &self.programs))
    }
}

/// Lock order: `updates` before `cache`, `head_model` or `voice`; `presets`
/// before `profiles`. Every other lock is held alone, briefly.
struct ServiceInner {
    /// Serializes everything that changes PipeWire: control writes, the
    /// processing switch and reconciles.
    updates: Mutex<()>,
    cache: Mutex<HashMap<String, f64>>,
    /// The head model of the listening device's graph, beside `cache`.
    head_model: Mutex<HeadModel>,
    /// The SOFA files stored (see `heads.rs`), by name.
    own_models: Mutex<Vec<heads::Sofa>>,
    profiles: Mutex<HashMap<String, Profile>>,
    /// Serializes changes to the user presets' files.
    presets: Mutex<()>,
    active_profile: Mutex<Option<String>>,
    /// The person chose the active profile for the listening device;
    /// `false` while it plays what Automático picks. Set with
    /// `active_profile`, under `updates`.
    chosen: AtomicBool,
    /// The device whose profile was last applied (see [`pulse::device_id`]).
    listening_device: Mutex<Option<String>>,
    /// The default sink when it is a device, from the last reconcile.
    device: Mutex<Option<Device>>,
    /// Whether BigSound processes system audio. Persisted.
    enabled: AtomicBool,
    /// Wakes the thread that announces state changes; holds at most one
    /// pending wake-up.
    changes: SyncSender<()>,
    /// Controls the user adjusted per listening device. Persisted.
    adjustments: Mutex<adjustments::Adjustments>,
    /// Asks for the adjustments to be written; holds at most one request.
    save_adjustments: SyncSender<()>,
    voice: Mutex<Voice>,
    /// Wakes the thread that turns the voice filter on and off; holds at
    /// most one wake-up.
    voice_wake: SyncSender<()>,
}

impl ServiceInner {
    fn new(
        changes: SyncSender<()>,
        save_adjustments: SyncSender<()>,
        voice_wake: SyncSender<()>,
    ) -> Self {
        Self {
            updates: Mutex::new(()),
            cache: Mutex::new(with_defaults(&HashMap::new())),
            head_model: Mutex::new(HeadModel::default()),
            own_models: Mutex::new(heads::list()),
            profiles: Mutex::new(load_profiles()),
            presets: Mutex::new(()),
            // PARAMS holds the BigSound profile's values.
            active_profile: Mutex::new(Some("BigSound".to_string())),
            chosen: AtomicBool::new(false),
            listening_device: Mutex::new(None),
            device: Mutex::new(None),
            enabled: AtomicBool::new(load_enabled()),
            changes,
            adjustments: Mutex::new(load_adjustments()),
            save_adjustments,
            voice: Mutex::new(Voice {
                programs: load_voice_programs(),
                // Until the first reconcile reads the metadata.
                hooked: true,
                ..Voice::default()
            }),
            voice_wake,
        }
    }

    /// Let clients know the state may have changed; the announcing thread
    /// compares it with what it announced last.
    fn changed(&self) {
        // Full: a wake-up is already pending and will see this change too.
        let _ = self.changes.try_send(());
    }

    /// The nodes whose graphs play the controls, and whether they play on
    /// a Bluetooth output: the default device and the echo canceller
    /// references capturing it, while processing is on.
    fn processed_nodes(&self) -> Option<(Vec<u32>, bool)> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        self.device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|device| {
                let mut nodes = vec![device.node];
                nodes.extend(&device.references);
                (nodes, device.bluetooth)
            })
    }

    /// After a change made by the person: remember for the device listened
    /// on the profile, whether they chose it, and the controls that differ
    /// from it.
    fn remember_adjustment(&self) {
        let Some(device) = self
            .listening_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        let Some(profile) = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let model = self
            .head_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some((changes, head_model)) = self
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&profile)
            .map(|base| {
                (
                    changes_from(&cache, base),
                    (model != base.hrtf.model).then_some(model),
                )
            })
        else {
            return;
        };
        let changed = self
            .adjustments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remember(adjustments::Adjustment {
                device,
                profile,
                changes,
                head_model,
                chosen: Some(self.chosen.load(Ordering::Acquire)),
            });
        if changed {
            self.persist_adjustments();
        }
    }

    fn persist_adjustments(&self) {
        // Full: a write is already pending and will include this.
        let _ = self.save_adjustments.try_send(());
    }

    fn state(&self) -> State {
        let profile = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let mut parameters = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let head_model = self
            .head_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (profiles, user_profiles, profile_modified) = {
            let profiles = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
            let mut names: Vec<String> = profiles.keys().cloned().collect();
            names.sort();
            let mut presets: Vec<String> = profiles
                .values()
                .filter(|profile| profile.preset.is_some())
                .map(|profile| profile.name.clone())
                .collect();
            presets.sort();
            let modified = profiles.get(&profile).is_some_and(|base| {
                !changes_from(&parameters, base).is_empty() || head_model != base.hrtf.model
            });
            (names, presets, modified)
        };
        parameters.insert(DEPTH.to_string(), depth(&parameters));
        let device = self
            .device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let output = self
            .adjustments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .output(&device.name);
        let asks_headphones = device.bluetooth
            && !device.declares_headphone
            && !output.headphone
            && !output.dismissed;
        let enabled = self.enabled.load(Ordering::Acquire);
        let held = device_values(
            vec![
                ("bigloud:limiter", parameters["bigloud:limiter"]),
                ("bigloud:ceiling_db", parameters["bigloud:ceiling_db"]),
            ],
            enabled && device.bluetooth,
        );
        let faults = faults::dir()
            .map(|dir| faults::read(&dir).0)
            .unwrap_or_default();
        let voice = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        let (voice_state, voice_error) = if voice.checked.is_some() && voice.filter.is_none() {
            ("missing", String::new())
        } else if !voice.hooked {
            ("not-loaded", String::new())
        } else if let Some((_, why)) = &voice.failure {
            ("unavailable", why.clone())
        } else if voice.sink {
            ("running", String::new())
        } else if voice.wanted() {
            ("starting", String::new())
        } else {
            ("off", String::new())
        };
        let filter = voice.filter.clone();
        let voice_streams = voice
            .streams
            .iter()
            .filter_map(|stream| {
                Some(VoiceStream {
                    serial: stream.serial()?,
                    program: stream.program().to_string(),
                    application: stream.application().to_string(),
                    icon: stream.icon().to_string(),
                    title: stream.title().to_string(),
                    cleaned: voice::cleaned(stream, &voice.choices, &voice.programs),
                })
            })
            .collect();
        let voice_programs = voice.programs.iter().cloned().collect();
        drop(voice);
        State {
            enabled,
            faults,
            limiter: held[0].1 > 0.5,
            ceiling_db: held[1].1,
            profile,
            profile_modified,
            mode: if self.chosen.load(Ordering::Acquire) {
                "escolher"
            } else {
                "auto"
            }
            .to_string(),
            auto_profile: device.automatic,
            profiles,
            user_profiles,
            parameters,
            head_model: head_model.id(),
            head_models: Bundled::ALL
                .iter()
                .map(|model| (model.name().to_string(), model.name().to_string()))
                .chain(
                    self.own_models
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .map(|sofa| {
                            (
                                HeadModel::Own { sofa: sofa.clone() }.id(),
                                sofa.name.clone(),
                            )
                        }),
                )
                .collect(),
            device: device.name,
            device_description: device.description,
            device_bluetooth: device.bluetooth,
            asks_headphones,
            live: device.live,
            voice: voice_state.to_string(),
            voice_error,
            voice_model: filter.as_ref().map(|f| f.model.clone()).unwrap_or_default(),
            voice_intensity: filter.as_ref().map_or(0, |f| f.intensity),
            voice_channels: filter.map(|f| f.channels).unwrap_or_default(),
            voice_streams,
            voice_programs,
        }
    }

    /// Bring PipeWire in line with the daemon after events: the processing
    /// node with the on/off choice, the controls with the profile of the
    /// default device, and every device's graph with its controls.
    fn reconcile(&self) -> Result<()> {
        let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
        let graph = pulse::read().context("reading the outputs")?;
        let mut nodes = pipewire::read()?;
        let enabled = self.enabled.load(Ordering::Acquire);
        if enabled && nodes.processing == 0 {
            pipewire::start_processing().context("turning processing on")?;
            eprintln!("bigsound-daemon: processing on");
            nodes = wait_for_graphs(&graph)?;
        } else if !enabled && nodes.processing > 0 {
            for _ in 0..nodes.processing {
                pipewire::stop_processing().context("turning processing off")?;
            }
            eprintln!("bigsound-daemon: processing off");
            nodes.processing = 0;
            nodes.controls.clear();
        }
        let default = graph.default_device();
        match default {
            Some(sink) => self.follow_listening_device(sink),
            // Controls changed now belong to no device; the next device
            // listened on takes its own.
            None => {
                *self
                    .listening_device
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None
            }
        }
        if enabled {
            self.push_graphs(&graph, &mut nodes);
        }
        let device = default.and_then(|sink| {
            let node = sink.node_id()?;
            Some(Device {
                node,
                name: sink.name.clone(),
                description: sink.description().to_string(),
                live: nodes.controls.contains_key(&node),
                bluetooth: sink.is_bluetooth(),
                declares_headphone: pulse::declares_headphone(sink),
                automatic: self
                    .choice_for(sink)
                    .map(|choice| choice.automatic)
                    .unwrap_or_default(),
                references: nodes
                    .references
                    .iter()
                    .filter(|reference| {
                        captured_device(&graph, reference).and_then(pulse::Sink::node_id)
                            == Some(node)
                    })
                    .map(|reference| reference.node)
                    .collect(),
            })
        });
        *self.device.lock().unwrap_or_else(|e| e.into_inner()) = device;
        self.follow_voice(&graph, &nodes);
        self.changed();
        Ok(())
    }

    /// Give each graph its head model and its controls where it holds
    /// others or none yet: the live ones on the default device, the
    /// device's own profile on the rest, so an application playing on one
    /// directly hears that device's tuning. An echo canceller reference
    /// takes those of the device it captures. `nodes` becomes what
    /// `pw-dump` shows once the graphs loaded with another model are back.
    fn push_graphs(&self, graph: &pulse::Graph, nodes: &mut pipewire::Nodes) {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let live_model = self
            .head_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let default = graph.default_device().and_then(pulse::Sink::node_id);
        let devices = graph
            .devices()
            .filter_map(|sink| Some((sink.node_id()?, sink.serial(), sink)));
        let references = nodes.references.iter().filter_map(|reference| {
            Some((
                reference.node,
                reference.serial,
                captured_device(graph, reference)?,
            ))
        });
        let mut graphs = Vec::new();
        for (node, serial, sink) in devices.chain(references) {
            let (values, model) = if sink.node_id() == default {
                (all_values(&cache), live_model.clone())
            } else {
                match self.choice_for(sink) {
                    Some(choice) => (
                        all_values(&with_defaults(&choice.profile.params)),
                        choice.profile.hrtf.model,
                    ),
                    None => continue,
                }
            };
            graphs.push((
                node,
                serial,
                sink,
                device_values(values, sink.is_bluetooth()),
                model,
            ));
        }
        let models: Vec<(u64, HeadModel)> = graphs
            .iter()
            .filter_map(|(_, serial, _, _, model)| Some(((*serial)?, model.clone())))
            .collect();
        let reloaded = load_head_models(nodes, &models).unwrap_or_else(|e| {
            eprintln!("bigsound-daemon: loading head models: {e:#}");
            Vec::new()
        });
        for (node, serial, sink, values, _) in graphs {
            let reloaded = serial.is_some_and(|serial| reloaded.contains(&serial));
            if reloaded || needs_push(nodes.controls.get(&node), &values) {
                if let Err(e) = push(node, &values) {
                    eprintln!(
                        "bigsound-daemon: setting the controls of node {node} ('{}'): {e:#}",
                        sink.name
                    );
                }
            }
        }
    }

    /// Carry the voice cleanup choices to WirePlumber and wake the thread
    /// that turns the filter on and off.
    fn follow_voice(&self, graph: &pulse::Graph, nodes: &pipewire::Nodes) {
        // Missing from pw-dump while empty; the marker tells whether
        // WirePlumber created it.
        let current = nodes.metadata.clone().or_else(|| {
            pipewire::set_entry(pipewire::MARKER, Some("1"))
                .is_ok()
                .then(BTreeMap::new)
        });
        let wanted = {
            let mut voice = self.voice.lock().unwrap_or_else(|e| e.into_inner());
            let playing: BTreeSet<u64> = graph
                .streams
                .iter()
                .filter_map(pulse::Stream::serial)
                .collect();
            voice.choices.retain(|serial, _| playing.contains(serial));
            voice.streams = graph.streams.clone();
            voice.sink = graph
                .sinks
                .iter()
                .any(|sink| sink.name == voice::FILTER_SINK);
            voice.hooked = current.is_some();
            voice::entries(&voice.streams, &voice.choices, &voice.programs)
        };
        if let Some(current) = &current {
            let stale = current
                .keys()
                .filter(|key| key.starts_with("voice.") && !wanted.contains_key(*key));
            let changes = wanted
                .iter()
                .filter(|(key, value)| current.get(*key) != Some(value))
                .map(|(key, value)| (key, Some(value.as_str())))
                .chain(stale.map(|key| (key, None)));
            for (key, value) in changes {
                if let Err(e) = pipewire::set_entry(key, value) {
                    eprintln!("bigsound-daemon: voice cleanup choice '{key}': {e:#}");
                }
            }
        }
        // Full: a wake-up is already pending and will see this too.
        let _ = self.voice_wake.try_send(());
    }

    /// What `sink` plays with: what the person left it with, else what
    /// Automático picks (see [`restore`]).
    fn choice_for(&self, sink: &pulse::Sink) -> Option<Choice> {
        let (entry, headphone) = {
            let adjustments = self.adjustments.lock().unwrap_or_else(|e| e.into_inner());
            (
                adjustments.get(&pulse::device_id(sink)).cloned(),
                adjustments.output(&sink.name).headphone,
            )
        };
        let profiles = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
        let automatic = automatic_profile(&profiles, sink, headphone)?;
        let (profile, chosen) = restore(&profiles, entry.as_ref(), automatic);
        Some(Choice {
            profile,
            chosen,
            automatic: automatic.name.clone(),
        })
    }

    /// Take the profile of the default device when it changes. The new
    /// device's graph already holds that profile, so nothing crossfades.
    fn follow_listening_device(&self, sink: &pulse::Sink) {
        let device = pulse::device_id(sink);
        {
            let mut last = self
                .listening_device
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if last.as_deref() == Some(device.as_str()) {
                return;
            }
            eprintln!("bigsound-daemon: listening device {:?} → '{device}'", *last);
            *last = Some(device);
        }
        let Some(choice) = self.choice_for(sink) else {
            eprintln!("bigsound-daemon: no profile matched and no BigSound fallback found");
            return;
        };
        eprintln!(
            "bigsound-daemon: applying profile '{}' for '{}'{}",
            choice.profile.name,
            pulse::device_id(sink),
            if choice.chosen { ", as chosen" } else { "" }
        );
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(choice.profile.params);
        *self.head_model.lock().unwrap_or_else(|e| e.into_inner()) = choice.profile.hrtf.model;
        *self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(choice.profile.name);
        self.chosen.store(choice.chosen, Ordering::Release);
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.enabled.store(enabled, Ordering::Release);
        save_enabled(enabled)?;
        self.reconcile()
    }

    /// Set `params` over the controls of the processed graphs, crossfading
    /// an HRTF mode change, and keep them once PipeWire took them. Callers
    /// hold `updates`.
    fn apply_controls(&self, params: &HashMap<String, f64>) -> Result<()> {
        let previous = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut snapshot = previous.clone();
        for (k, v) in params {
            snapshot.insert(k.clone(), *v);
        }
        // Commit the visible state only after PipeWire accepts the update.
        if let Some((nodes, bluetooth)) = self.processed_nodes() {
            crossfade_mode(&nodes, previous[HRTF_MODE], snapshot[HRTF_MODE])?;
            let values = device_values(all_values(&snapshot), bluetooth);
            for node in nodes {
                push(node, &values)?;
            }
        }
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        Ok(())
    }

    /// Play `profile`; `chosen` when the person chose it rather than
    /// Automático.
    fn apply_profile_inner(&self, profile: &Profile, chosen: bool) -> Result<()> {
        {
            let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
            self.apply_controls(&profile.params)?;
            *self
                .active_profile
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(profile.name.clone());
            self.chosen.store(chosen, Ordering::Release);
        }
        self.set_head_model(profile.hrtf.model.clone())
    }

    /// Play `model` on the listening device. Its graphs load again with
    /// the model's impulse responses, then take their controls back.
    fn set_head_model(&self, model: HeadModel) -> Result<()> {
        let mut current = self.head_model.lock().unwrap_or_else(|e| e.into_inner());
        if *current == model {
            return Ok(());
        }
        *current = model;
        drop(current);
        self.reconcile()
    }

    /// Store the SOFA file at `path`, build its impulse responses and play
    /// them on the listening device; the model's id.
    fn load_head_model(&self, path: &std::path::Path) -> zbus::fdo::Result<String> {
        if !path.is_absolute() {
            return Err(zbus::fdo::Error::InvalidArgs(
                "the SOFA file's path must be absolute".into(),
            ));
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sofa = heads::read(path)
            .and_then(|bytes| heads::add(&name, &bytes))
            .map_err(|e| {
                let e = zbus::fdo::Error::from(e);
                eprintln!("bigsound-daemon: loading {}: {e}", path.display());
                e
            })?;
        self.store_model(&sofa);
        let model = HeadModel::Own { sofa };
        let id = model.id();
        self.set_head_model(model)
            .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))?;
        Ok(id)
    }

    /// List stored model `sofa` among the head models.
    fn store_model(&self, sofa: &heads::Sofa) {
        let mut models = self.own_models.lock().unwrap_or_else(|e| e.into_inner());
        if !models.contains(sofa) {
            models.push(sofa.clone());
            heads::sort(&mut models);
        }
    }

    fn set_control(&self, name: &str, value: f64) -> zbus::fdo::Result<()> {
        let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
        if name == DEPTH {
            let controls = depth_controls(value).ok_or_else(|| {
                zbus::fdo::Error::InvalidArgs(
                    "depth is 0 (off), 1 (Suave), 2 (Natural) or 3 (Intensa)".into(),
                )
            })?;
            return self
                .apply_controls(&controls)
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")));
        }
        let value = control_value(name, value).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter or value outside its finite range: '{name}'"
            ))
        })?;
        if let Some((nodes, bluetooth)) = self.processed_nodes() {
            let failed = |e: anyhow::Error| zbus::fdo::Error::Failed(format!("{e:#}"));
            if name == HRTF_MODE {
                let previous = self.cache.lock().unwrap_or_else(|e| e.into_inner())[name];
                crossfade_mode(&nodes, previous, value).map_err(failed)?;
            }
            let values = device_values(internal_values(name, value), bluetooth);
            for node in nodes {
                push(node, &values).map_err(failed)?;
            }
        }
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), value);
        Ok(())
    }

    fn apply_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        let profile = {
            let profiles = self
                .profiles
                .lock()
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            profiles
                .get(name)
                .cloned()
                .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such profile '{name}'")))?
        };
        self.apply_profile_inner(&profile, true)
            .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
    }

    /// The device in use plays what Automático picks, without the controls
    /// changed on it.
    fn use_automatic(&self) -> zbus::fdo::Result<()> {
        let automatic = self
            .device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|device| device.automatic.clone())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                zbus::fdo::Error::Failed("no sound card or Bluetooth device is in use".into())
            })?;
        let profile = self
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&automatic)
            .cloned()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("profile '{automatic}' is gone")))?;
        self.apply_profile_inner(&profile, false)
            .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
    }

    /// When Automático picks another profile for the device in use, play it
    /// there, unless the person chose one.
    fn follow_automatic(&self) -> zbus::fdo::Result<()> {
        let automatic = self
            .device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|device| device.automatic.clone())
            .unwrap_or_default();
        let active = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.chosen.load(Ordering::Acquire)
            || automatic.is_empty()
            || active.as_deref() == Some(automatic.as_str())
        {
            return Ok(());
        }
        self.use_automatic()?;
        self.remember_adjustment();
        Ok(())
    }

    /// Record what the person said about an output.
    fn answer(&self, device: &str, answer: impl FnOnce(&mut adjustments::Output)) {
        let changed = {
            let mut adjustments = self.adjustments.lock().unwrap_or_else(|e| e.into_inner());
            let mut output = adjustments.output(device);
            answer(&mut output);
            adjustments.set_output(output)
        };
        if changed {
            self.persist_adjustments();
        }
    }

    /// The target of the profile in use, else of Automático's pick.
    fn target_in_use(&self) -> Option<Target> {
        let active = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let automatic = self
            .device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|device| device.automatic.clone())
            .unwrap_or_default();
        let profiles = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
        [active, automatic]
            .iter()
            .find_map(|name| profiles.get(name)?.base)
    }

    /// The user preset `name` and its file, or why there is none.
    fn preset(&self, name: &str) -> zbus::fdo::Result<(Profile, PathBuf)> {
        match self
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
        {
            Some(
                profile @ Profile {
                    preset: Some(path), ..
                },
            ) => Ok((profile.clone(), path.clone())),
            Some(_) => Err(zbus::fdo::Error::InvalidArgs(format!(
                "'{name}' is a bundled profile, not a user preset"
            ))),
            None => Err(zbus::fdo::Error::InvalidArgs(format!(
                "no user preset '{name}'"
            ))),
        }
    }

    /// Write `profile` as a user preset, over the file at `path` or into a
    /// new one, and add it to the profiles. Callers hold `presets`.
    fn write_preset(&self, mut profile: Profile, path: Option<PathBuf>) -> zbus::fdo::Result<()> {
        let failed = |what: &str, path: &std::path::Path, e: std::io::Error| {
            zbus::fdo::Error::Failed(format!("{what} {}: {e}", path.display()))
        };
        let path = match path {
            Some(path) => path,
            None => {
                let dir = profiles_dir();
                std::fs::create_dir_all(&dir).map_err(|e| failed("creating", &dir, e))?;
                new_preset_path(&dir, &profile.name).map_err(|e| failed("listing", &dir, e))?
            }
        };
        let json = serde_json::to_string_pretty(&profile)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        atomic_write(&path, json.as_bytes(), true).map_err(|e| failed("writing", &path, e))?;
        profile.preset = Some(path);
        self.profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(profile.name.clone(), profile);
        Ok(())
    }

    /// Snapshot the controls as user preset `name`, over the preset of that
    /// name if there is one, with the target in use as its base.
    fn save_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        check_preset_name(name)?;
        let _presets = self.presets.lock().unwrap_or_else(|e| e.into_inner());
        let path = if self.profile_exists(name) {
            Some(self.preset(name)?.1)
        } else {
            None
        };
        let base = self.target_in_use().ok_or_else(|| {
            zbus::fdo::Error::Failed("the profile in use names no target to save".into())
        })?;
        let params = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let profile = Profile {
            name: name.to_string(),
            description: "User-saved profile".to_string(),
            base: Some(base),
            match_patterns: Vec::new(),
            priority: 0,
            params,
            hrtf: Hrtf {
                model: self
                    .head_model
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            },
            version: PROFILE_VERSION,
            preset: None,
        };
        self.write_preset(profile, path)
    }

    fn profile_exists(&self, name: &str) -> bool {
        self.profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(name)
    }

    /// Rename user preset `old` in its own file, which one rename replaces:
    /// a crash leaves the old name or the new one.
    fn rename_profile(&self, old: &str, new: &str) -> zbus::fdo::Result<()> {
        check_preset_name(new)?;
        let _presets = self.presets.lock().unwrap_or_else(|e| e.into_inner());
        let (mut profile, path) = self.preset(old)?;
        if old == new {
            return Ok(());
        }
        if self.profile_exists(new) {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "a profile named '{new}' exists"
            )));
        }
        profile.name = new.to_string();
        self.write_preset(profile, Some(path))?;
        self.profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(old);
        let renamed = self
            .adjustments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rename_profile(old, new);
        if renamed {
            self.persist_adjustments();
        }
        let mut active = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active.as_deref() == Some(old) {
            *active = Some(new.to_string());
        }
        Ok(())
    }

    /// Add the preset a file holds (see [`parse_preset`]), under its name
    /// or the first free `name (2)`, `name (3)`..., and return the name it
    /// took.
    fn import_profile(&self, json: &str) -> zbus::fdo::Result<String> {
        let (mut profile, sofa_file) = parse_preset(json).map_err(zbus::fdo::Error::InvalidArgs)?;
        if let HeadModel::Own { sofa } = &profile.hrtf.model {
            let stored = match sofa_file {
                Some(bytes) => heads::add(&sofa.name, &bytes)?,
                None => heads::find(&sofa.sha256).ok_or_else(|| {
                    zbus::fdo::Error::InvalidArgs(format!(
                        "the SOFA file '{}' is neither in the preset nor on this computer",
                        sofa.name
                    ))
                })?,
            };
            self.store_model(&stored);
            profile.hrtf.model = HeadModel::Own { sofa: stored };
        }
        let _presets = self.presets.lock().unwrap_or_else(|e| e.into_inner());
        profile.name = unique_name(&profile.name, |name| self.profile_exists(name));
        let name = profile.name.clone();
        self.write_preset(profile, None)?;
        Ok(name)
    }

    fn delete_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        let _presets = self.presets.lock().unwrap_or_else(|e| e.into_inner());
        let (_, path) = self.preset(name)?;
        std::fs::remove_file(&path)
            .map_err(|e| zbus::fdo::Error::Failed(format!("removing {}: {e}", path.display())))?;
        self.profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        Ok(())
    }
}

fn check_preset_name(name: &str) -> zbus::fdo::Result<()> {
    if valid_preset_name(name) {
        Ok(())
    } else {
        Err(zbus::fdo::Error::InvalidArgs(preset_name_rule()))
    }
}

fn preset_name_rule() -> String {
    format!(
        "a preset name is 1 to {PRESET_NAME_LIMIT} characters, without control characters \
         or spaces at either end"
    )
}

/// The most a preset file holds: 64 KiB, and a SOFA file in base64.
const PRESET_FILE_LIMIT: usize = 65536 + heads::FILE_LIMIT.div_ceil(3) * 4;

/// The text of the preset file a client opened, a regular file; one that
/// is too long is cut one byte past [`PRESET_FILE_LIMIT`], which
/// [`parse_preset`] refuses.
fn read_preset_file(file: std::fs::File) -> zbus::fdo::Result<String> {
    use std::io::Read;
    let refused = |why: String| zbus::fdo::Error::InvalidArgs(why);
    if !file
        .metadata()
        .map_err(|e| refused(e.to_string()))?
        .is_file()
    {
        return Err(refused("a preset is read from a regular file".into()));
    }
    let mut json = String::new();
    file.take(PRESET_FILE_LIMIT as u64 + 1)
        .read_to_string(&mut json)
        .map_err(|e| refused(format!("not a BigSound preset: {e}")))?;
    Ok(json)
}

/// The preset a file holds and the SOFA file it carries, brought to
/// [`PROFILE_VERSION`], or why it is refused: a newer format, an invalid
/// name or description, no target, a control unknown, out of range or
/// missing, or a SOFA file that does not match its sha256. A preset never
/// matches devices by itself.
fn parse_preset(json: &str) -> Result<(Profile, Option<Vec<u8>>), String> {
    if json.len() > PRESET_FILE_LIMIT {
        return Err(format!(
            "a preset file holds at most 64 KiB and a SOFA file of at most {} MiB",
            heads::FILE_LIMIT >> 20
        ));
    }
    let not_preset = |e: serde_json::Error| format!("not a BigSound preset: {e}");
    let mut value: serde_json::Value = serde_json::from_str(json).map_err(not_preset)?;
    let data = match value
        .pointer_mut("/hrtf/sofa")
        .and_then(|sofa| sofa.as_object_mut())
    {
        Some(sofa) => match sofa.remove("data") {
            Some(serde_json::Value::String(data)) => Some(data),
            Some(_) => return Err("the SOFA file in 'hrtf.sofa.data' is not base64 text".into()),
            None => None,
        },
        None => None,
    };
    if json.len() - data.as_ref().map_or(0, String::len) > 65536 {
        return Err("a preset file holds at most 64 KiB besides its SOFA file".into());
    }
    let imported: Profile = serde_json::from_value(value).map_err(not_preset)?;
    let sofa_file = match &imported.hrtf.model {
        HeadModel::Own { sofa } => {
            if !heads::valid_name(&sofa.name) || !heads::valid_sha256(&sofa.sha256) {
                return Err("the SOFA file's name or sha256 in 'hrtf.sofa' is invalid".into());
            }
            let bytes = data.map(|data| glib::base64_decode(&data));
            if bytes.as_ref().is_some_and(|bytes| {
                bytes.len() > heads::FILE_LIMIT || heads::sha256(bytes) != sofa.sha256
            }) {
                return Err("the SOFA file in the preset does not match its sha256".into());
            }
            bytes
        }
        HeadModel::Bundled(_) => None,
    };
    if imported.version > PROFILE_VERSION {
        return Err(format!(
            "the preset is in version {} of the format, from a newer BigSound",
            imported.version
        ));
    }
    if !valid_preset_name(&imported.name) {
        return Err(preset_name_rule());
    }
    if imported.description.chars().count() > 1024
        || imported.description.chars().any(char::is_control)
    {
        return Err(
            "the description is longer than 1024 characters or has control characters".into(),
        );
    }
    let mut profile = Profile {
        match_patterns: Vec::new(),
        priority: 0,
        preset: None,
        ..imported
    };
    migrate_saved_profile(&mut profile);
    if profile.base.is_none() {
        return Err("the preset names no target in 'base'".into());
    }
    let dropped = sanitise_profile(&mut profile, std::path::Path::new("the imported preset"));
    if !dropped.is_empty() {
        return Err(format!(
            "unknown controls or values out of range: {}",
            dropped.join(", ")
        ));
    }
    let missing: Vec<&str> = PARAMS
        .iter()
        .map(|(name, _, _)| *name)
        .filter(|name| !profile.params.contains_key(*name))
        .collect();
    if !missing.is_empty() {
        return Err(format!("missing controls: {}", missing.join(", ")));
    }
    Ok((profile, sofa_file))
}

/// An output's `node.name`, as SetDeviceKind and DismissKindPrompt take it.
fn check_output_name(name: &str) -> zbus::fdo::Result<()> {
    if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(zbus::fdo::Error::InvalidArgs(
            "an output name is 1 to 256 bytes without control characters".into(),
        ))
    }
}

#[derive(Clone)]
struct BigSoundService {
    inner: Arc<ServiceInner>,
}

/// Run blocking work (subprocesses, file writes) on zruntime's pool, so the
/// thread serving D-Bus keeps answering other calls meanwhile, then let
/// clients know what changed.
async fn offload<T: Send + 'static>(
    inner: &Arc<ServiceInner>,
    work: impl FnOnce(&ServiceInner) -> T + Send + 'static,
) -> T {
    let inner = Arc::clone(inner);
    zruntime::unblock(move || {
        let result = work(&inner);
        inner.changed();
        result
    })
    .await
}

/// Everything a client shows, in one `GetState` reply.
#[derive(Clone, Debug, PartialEq, Serialize, zbus::Type)]
#[zbus(signature = "dict")]
struct State {
    #[serde(with = "zbus::as_variant")]
    enabled: bool,
    /// Labels of the plugin instances that failed and pass their audio
    /// through unprocessed until their graph reloads.
    #[serde(with = "zbus::as_variant")]
    faults: Vec<String>,
    /// Whether the processed device's limiter is on and its ceiling: the
    /// controls, or what a Bluetooth device holds them to.
    #[serde(with = "zbus::as_variant")]
    limiter: bool,
    #[serde(with = "zbus::as_variant")]
    ceiling_db: f64,
    /// The profile last applied; BigSound at start.
    #[serde(with = "zbus::as_variant")]
    profile: String,
    /// Some controls differ from `profile`.
    #[serde(with = "zbus::as_variant")]
    profile_modified: bool,
    /// `escolher` when the person chose `profile` for the device in use,
    /// `auto` while it plays what Automático picks.
    #[serde(with = "zbus::as_variant")]
    mode: String,
    /// What Automático picks for the device in use, whatever the person
    /// chose; "" without a device.
    #[serde(with = "zbus::as_variant")]
    auto_profile: String,
    /// Every profile, bundled ones and user presets.
    #[serde(with = "zbus::as_variant")]
    profiles: Vec<String>,
    /// The user presets, which RenameProfile and DeleteProfile take.
    #[serde(with = "zbus::as_variant")]
    user_profiles: Vec<String>,
    /// The controls, and `depth`, the alias Set also takes.
    #[serde(with = "zbus::as_variant")]
    parameters: HashMap<String, f64>,
    /// The HRTF head model, as SetHeadModel takes it.
    #[serde(with = "zbus::as_variant")]
    head_model: String,
    /// Every head model SetHeadModel takes, and its name: the bundled
    /// ones, then the SOFA files loaded, by file name.
    #[serde(with = "zbus::as_variant")]
    head_models: Vec<(String, String)>,
    /// `node.name` of the default sink when it is a device, else "".
    #[serde(with = "zbus::as_variant")]
    device: String,
    #[serde(with = "zbus::as_variant")]
    device_description: String,
    #[serde(with = "zbus::as_variant")]
    device_bluetooth: bool,
    /// The device in use is Bluetooth, does not declare itself a headphone
    /// or headset, and the person neither said it is one nor dismissed the
    /// question.
    #[serde(with = "zbus::as_variant")]
    asks_headphones: bool,
    /// The device's graph reports BigSound's controls: it has run with
    /// processing on.
    #[serde(with = "zbus::as_variant")]
    live: bool,
    /// Voice cleanup: `missing` (no microphone app with the contract),
    /// `not-loaded` (BigSound's WirePlumber configuration is not running),
    /// `unavailable` (a filter request failed: `voice_error`), `off`,
    /// `starting` or `running`.
    #[serde(with = "zbus::as_variant")]
    voice: String,
    #[serde(with = "zbus::as_variant")]
    voice_error: String,
    /// The output filter's settings, as the microphone app reports them.
    #[serde(with = "zbus::as_variant")]
    voice_model: String,
    #[serde(with = "zbus::as_variant")]
    voice_intensity: u32,
    #[serde(with = "zbus::as_variant")]
    voice_channels: String,
    /// The programs playing, oldest first.
    #[serde(with = "zbus::as_variant")]
    voice_streams: Vec<VoiceStream>,
    /// Programs whose streams are cleaned.
    #[serde(with = "zbus::as_variant")]
    voice_programs: Vec<String>,
}

/// A program's playback stream, as GetState lists it.
#[derive(Clone, Debug, PartialEq, Serialize, zbus::Type)]
struct VoiceStream {
    /// `object.serial`, which SetVoiceCleanup takes.
    serial: u64,
    /// What SetVoiceProgram takes for this stream's program; may be empty.
    program: String,
    application: String,
    icon: String,
    /// `media.name`: a browser tab's title, or "Playback" for every
    /// Chromium tab.
    title: String,
    cleaned: bool,
}

#[interface(name = "com.bigcommunity.BigSound1")]
impl BigSoundService {
    async fn set(&self, name: String, value: f64) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.set_control(&name, value)?;
            inner.remember_adjustment();
            Ok(())
        })
        .await
    }

    async fn apply_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.apply_profile(&name)?;
            inner.remember_adjustment();
            Ok(())
        })
        .await
    }

    async fn use_automatic(&self) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner.use_automatic()?;
            inner.remember_adjustment();
            Ok(())
        })
        .await
    }

    /// Play head model `id` (see `head_models` in GetState) on the device
    /// in use; its graph loads again, so the sound pauses for a moment.
    async fn set_head_model(&self, id: String) -> zbus::fdo::Result<()> {
        let model = HeadModel::from_id(&id).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!(
                "a head model is \"Neumann KU100\", \"KEMAR\" or a SOFA file loaded, not '{id}'"
            ))
        })?;
        offload(&self.inner, move |inner| {
            inner
                .set_head_model(model)
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))?;
            inner.remember_adjustment();
            Ok(())
        })
        .await
    }

    /// Make the SOFA file at `path` a head model and play it on the device
    /// in use; its id. Building its impulse responses takes a few seconds
    /// the first time; a file that cannot be used is InvalidArgs.
    async fn load_head_model(&self, path: String) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| {
            let id = inner.load_head_model(std::path::Path::new(&path))?;
            inner.remember_adjustment();
            Ok(id)
        })
        .await
    }

    /// The SOFA file of head model `sofa:<sha256>`, open for reading, for a
    /// preset file: tens of megabytes do not fit a D-Bus message.
    async fn get_head_model_file(&self, id: String) -> zbus::fdo::Result<zbus::OwnedFd> {
        let sha256 = id
            .strip_prefix("sofa:")
            .filter(|sha256| heads::valid_sha256(sha256))
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("'{id}' is no SOFA file")))?
            .to_string();
        zruntime::unblock(move || {
            heads::open(&sha256)
                .map(|file| std::os::fd::OwnedFd::from(file).into())
                .map_err(|e| zbus::fdo::Error::Failed(format!("opening head model {sha256}: {e}")))
        })
        .await
    }

    async fn save_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.save_profile(&name)).await
    }

    async fn rename_profile(&self, old: String, new: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.rename_profile(&old, &new)).await
    }

    async fn import_profile(&self, json: String) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| inner.import_profile(&json)).await
    }

    /// ImportProfile for the preset file open at `file`, which may carry a
    /// SOFA file too large for a D-Bus message.
    async fn import_profile_file(&self, file: zbus::OwnedFd) -> zbus::fdo::Result<String> {
        offload(&self.inner, move |inner| {
            let json = read_preset_file(std::fs::File::from(std::os::fd::OwnedFd::from(file)))?;
            inner.import_profile(&json)
        })
        .await
    }

    async fn delete_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.delete_profile(&name)).await
    }

    /// `headphone`: Automático takes output `device` (a `node.name`) for a
    /// headphone; "": for what it declares.
    async fn set_device_kind(&self, device: String, kind: String) -> zbus::fdo::Result<()> {
        let headphone = match kind.as_str() {
            "headphone" => true,
            "" => false,
            _ => {
                return Err(zbus::fdo::Error::InvalidArgs(format!(
                    "a device kind is \"headphone\" or \"\", not '{kind}'"
                )))
            }
        };
        check_output_name(&device)?;
        offload(&self.inner, move |inner| {
            inner.answer(&device, |output| output.headphone = headphone);
            inner
                .reconcile()
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))?;
            inner.follow_automatic()
        })
        .await
    }

    /// Stop asking whether output `device` is a headphone.
    async fn dismiss_kind_prompt(&self, device: String) -> zbus::fdo::Result<()> {
        check_output_name(&device)?;
        offload(&self.inner, move |inner| {
            inner.answer(&device, |output| output.dismissed = true);
            Ok(())
        })
        .await
    }

    /// Turn processing on or off. The system output stays the device the
    /// user chose; on runs BigSound's chain inside it.
    async fn set_enabled(&self, enabled: bool) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner
                .set_enabled(enabled)
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
        })
        .await
    }

    /// Clean one playing stream, by `object.serial`, or stop cleaning it, for
    /// as long as it plays.
    async fn set_voice_cleanup(&self, serial: u64, on: bool) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            {
                let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
                if !voice
                    .streams
                    .iter()
                    .any(|stream| stream.serial() == Some(serial))
                {
                    return Err(zbus::fdo::Error::InvalidArgs(format!(
                        "no playing stream {serial}"
                    )));
                }
                voice.choices.insert(serial, on);
                voice.failure = None;
                voice.ask_again = true;
            }
            inner
                .reconcile()
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
        })
        .await
    }

    /// Clean the streams of `program` from now on, or stop.
    async fn set_voice_program(&self, program: String, remembered: bool) -> zbus::fdo::Result<()> {
        if !voice::valid_program(&program) {
            return Err(zbus::fdo::Error::InvalidArgs(
                "a program name is 1..=256 bytes without control characters".into(),
            ));
        }
        offload(&self.inner, move |inner| {
            let programs = {
                let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
                if remembered
                    && !voice.programs.contains(&program)
                    && voice.programs.len() >= voice::PROGRAMS_LIMIT
                {
                    return Err(zbus::fdo::Error::LimitsExceeded(format!(
                        "at most {} programs are remembered",
                        voice::PROGRAMS_LIMIT
                    )));
                }
                if remembered {
                    voice.programs.insert(program);
                } else {
                    voice.programs.remove(&program);
                }
                voice.failure = None;
                voice.ask_again = true;
                voice.programs.clone()
            };
            let failed = |e: anyhow::Error| zbus::fdo::Error::Failed(format!("{e:#}"));
            save_voice_programs(&programs).map_err(failed)?;
            inner.reconcile().map_err(failed)
        })
        .await
    }

    /// Set the output filter's `model` (`dfn3`, `dpdfnet`),
    /// `intensity` (0..100) or `channels` (`stereo`, `mono`).
    async fn set_voice_setting(&self, name: String, value: String) -> zbus::fdo::Result<()> {
        let setting = voice::setting(&name, &value).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("no filter setting {name} = {value}"))
        })?;
        offload(&self.inner, move |inner| {
            let result = voice::set(&setting);
            let status = voice::status();
            let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
            voice.filter = status.ok();
            drop(voice);
            inner.changed();
            result.map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
        })
        .await
    }

    fn get(&self, name: &str) -> zbus::fdo::Result<f64> {
        if name != DEPTH && resolve_internal(name).is_none() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter '{name}'"
            )));
        }
        let cache = self
            .inner
            .cache
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        if name == DEPTH {
            return Ok(depth(&cache));
        }
        cache
            .get(name)
            .copied()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("'{name}' missing from cache")))
    }

    fn list(&self) -> zbus::fdo::Result<Vec<String>> {
        Ok(PARAMS
            .iter()
            .map(|(name, _, _)| name.to_string())
            .chain([DEPTH.to_string()])
            .collect())
    }

    fn list_profiles(&self) -> zbus::fdo::Result<Vec<String>> {
        let profiles = self
            .inner
            .profiles
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let mut names: Vec<String> = profiles.keys().cloned().collect();
        names.sort();
        Ok(names)
    }

    fn get_profile(&self, name: &str) -> zbus::fdo::Result<String> {
        let profiles = self
            .inner
            .profiles
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let profile = profiles
            .get(name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such profile '{name}'")))?;
        serde_json::to_string_pretty(profile).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    fn get_state(&self) -> State {
        self.inner.state()
    }

    /// `GetState` would answer differently than before this signal.
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Whether BigSound processes system audio.
    fn get_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Acquire)
    }

    #[zbus(property)]
    fn active_profile(&self) -> String {
        self.inner
            .active_profile
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Reconcile after events, once for those that arrive together.
fn follow_events(inner: &ServiceInner, events: &Receiver<()>) {
    // WirePlumber creates BigSound's metadata a moment after it starts, and
    // no Pulse event tells when: a reconcile that misses it looks again
    // after 1, 2, 4 and 8 s.
    const RETRY: Duration = Duration::from_secs(1);
    let mut retry = None;
    loop {
        let event = match retry {
            Some(wait) => events.recv_timeout(wait),
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if event == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        let deadline = Instant::now() + COALESCE;
        loop {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if let Err(e) = inner.reconcile() {
            eprintln!("bigsound-daemon: {e:#}");
        }
        let hooked = inner.voice.lock().unwrap_or_else(|e| e.into_inner()).hooked;
        retry = match retry {
            _ if hooked => None,
            None => Some(RETRY),
            Some(wait) if wait < RETRY * 8 => Some(wait * 2),
            Some(_) => None,
        };
    }
}

/// Turn the voice filter on while it is wanted, and off once it has not been
/// for a while, so a program closing one stream and opening the next does
/// not restart it. The microphone app is asked for its state again when its
/// command line changes (installed, removed or upgraded).
fn drive_voice_filter(inner: &ServiceInner, wakes: &Receiver<()>) {
    const HOLD: Duration = Duration::from_secs(5);
    let mut release_at: Option<Instant> = None;
    loop {
        let woken = match release_at {
            Some(at) => wakes.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => wakes.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        let stamp = voice::cli_stamp();
        let (checked, wanted, filter, failure, missing) = {
            let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
            let missing = std::mem::take(&mut voice.ask_again) && !voice.sink;
            (
                voice.checked == Some(stamp),
                voice.wanted(),
                voice.filter.clone(),
                voice.failure.clone(),
                missing,
            )
        };
        let filter = if checked {
            filter
        } else {
            let filter = match voice::status() {
                Ok(filter) => Some(filter),
                Err(e) => {
                    if stamp.is_some() {
                        eprintln!("bigsound-daemon: no voice cleanup: {e:#}");
                    }
                    None
                }
            };
            let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
            voice.checked = Some(stamp);
            voice.filter = filter.clone();
            voice.failure = None;
            drop(voice);
            inner.changed();
            filter
        };
        let settled = filter
            .is_none_or(|filter| filter.requested == wanted && !(wanted && missing))
            || failure.is_some_and(|(asked, _)| asked == wanted);
        if settled {
            release_at = None;
            continue;
        }
        if !wanted && Instant::now() < *release_at.get_or_insert_with(|| Instant::now() + HOLD) {
            continue;
        }
        release_at = None;
        let result = voice::request(wanted);
        let mut voice = inner.voice.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(filter) => {
                voice.filter = Some(filter);
                voice.failure = None;
            }
            Err(e) => {
                eprintln!("bigsound-daemon: voice cleanup filter: {e:#}");
                voice.failure = Some((wanted, format!("{e:#}")));
            }
        }
        drop(voice);
        inner.changed();
    }
}

/// Run a long-lived monitor and hand each output line to `on_line`,
/// starting it again when it exits (PipeWire restarts take it down). The
/// wait between runs doubles up to 30 s while runs keep ending quickly.
fn follow_lines(mut command: impl FnMut() -> Command, mut on_line: impl FnMut(&str)) {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    const LINE_LIMIT: u64 = 64 * 1024;
    const FIRST_WAIT: Duration = Duration::from_secs(1);
    let mut wait = FIRST_WAIT;
    loop {
        let started = Instant::now();
        let mut command = command();
        match command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                // Events may have been missed while it was not running.
                on_line("");
                let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match reader
                        .by_ref()
                        .take(LINE_LIMIT)
                        .read_until(b'\n', &mut line)
                    {
                        Ok(0) | Err(_) => break,
                        Ok(_) => on_line(&String::from_utf8_lossy(&line)),
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            Err(e) => eprintln!(
                "bigsound-daemon: cannot run {:?}: {e}",
                command.get_program()
            ),
        }
        if started.elapsed() >= Duration::from_secs(30) {
            wait = FIRST_WAIT;
        }
        thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

/// Announce `StateChanged` whenever `GetState` would answer differently.
fn announce_changes(
    inner: &ServiceInner,
    iface: &InterfaceRef<BigSoundService>,
    wakes: &Receiver<()>,
) {
    let mut last: Option<State> = None;
    while wakes.recv().is_ok() {
        let state = inner.state();
        if last.as_ref() == Some(&state) {
            continue;
        }
        let announced = zbus::block_on(BigSoundService::state_changed(iface.signal_emitter()));
        if let Err(e) = announced {
            eprintln!("bigsound-daemon: announcing a state change failed: {e}");
        }
        last = Some(state);
    }
}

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
            std::process::exit(heads::build(sofa.as_ref(), out.as_ref()));
        }
    }
    let (wake, wakes) = mpsc::sync_channel(1);
    let (save, saves) = mpsc::sync_channel(1);
    let (voice_wake, voice_wakes) = mpsc::sync_channel(1);
    let inner = Arc::new(ServiceInner::new(wake, save, voice_wake));
    eprintln!(
        "bigsound-daemon: loaded {} profile(s); user directory {}",
        inner
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        profiles_dir().display()
    );
    if let Some(dir) = faults::dir() {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.recursive(true).create(&dir) {
            Ok(()) => {
                for file in faults::read(&dir).1 {
                    let _ = std::fs::remove_file(file);
                }
                let inner = Arc::clone(&inner);
                spawn("bigsound-faults", move || {
                    if let Err(e) = faults::follow(&dir, || inner.changed()) {
                        eprintln!("bigsound-daemon: plugin faults show up late: {e:#}");
                    }
                })?;
            }
            Err(e) => eprintln!("bigsound-daemon: creating {}: {e}", dir.display()),
        }
    }
    let (events, received) = mpsc::channel();
    spawn("bigsound-pulse", move || {
        follow_lines(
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
        spawn("bigsound-events", move || follow_events(&inner, &received))?;
    }
    {
        let inner = Arc::clone(&inner);
        spawn("bigsound-save", move || {
            save_adjustments_later(&inner, &saves)
        })?;
    }
    {
        let inner = Arc::clone(&inner);
        spawn("bigsound-voice", move || {
            drive_voice_filter(&inner, &voice_wakes)
        })?;
    }

    let service = BigSoundService {
        inner: Arc::clone(&inner),
    };
    // This thread drives the connection for as long as the daemon runs.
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
        spawn("bigsound-announce", move || {
            announce_changes(&inner, &iface, &wakes)
        })?;
        std::future::pending::<Result<()>>().await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KU100: HeadModel = HeadModel::Bundled(Bundled::Ku100);
    const KEMAR: HeadModel = HeadModel::Bundled(Bundled::Kemar);

    #[test]
    fn bundled_profiles_and_defaults_obey_control_ranges() {
        for (name, _, default) in PARAMS {
            assert_eq!(control_value(name, *default), Some(*default), "{name}");
        }
        for profile in bundled_profiles().into_values() {
            assert!(valid_display_name(&profile.name));
            assert_eq!(profile.params.len(), PARAMS.len());
            for (name, value) in &profile.params {
                assert_eq!(
                    control_value(name, *value),
                    Some(*value),
                    "{}: {name}",
                    profile.name
                );
            }
            for pattern in &profile.match_patterns {
                assert!(Regex::new(pattern).is_ok());
            }
            if profile.name == "BigSound" {
                for (name, _, default) in PARAMS {
                    assert_eq!(profile.params[*name], *default);
                }
            }
        }
    }

    fn bundled_profiles() -> HashMap<String, Profile> {
        std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/data/profiles"))
            .unwrap()
            .map(|entry| {
                let profile: Profile =
                    serde_json::from_slice(&std::fs::read(entry.unwrap().path()).unwrap()).unwrap();
                (profile.name.clone(), profile)
            })
            .collect()
    }

    #[test]
    fn bundle_has_one_profile_per_target() {
        let profiles = bundled_profiles();
        let mut targets: Vec<_> = profiles
            .values()
            .map(|profile| (profile.base, profile.name.as_str()))
            .collect();
        targets.sort_by_key(|(_, name)| *name);
        assert_eq!(
            targets,
            [
                (Some(Target::Caixas), "BigSound"),
                (Some(Target::Bluetooth), "Bluetooth"),
                (Some(Target::Tv), "HDMI / TV"),
                (Some(Target::Fones), "Headphones"),
                (Some(Target::Notebook), "Laptop Speaker"),
                (Some(Target::Neutro), "Studio Reference"),
            ]
        );
        for profile in profiles.values() {
            let wanted = if profile.base == Some(Target::Neutro) {
                0.0
            } else {
                3.0
            };
            assert_eq!(depth(&profile.params), wanted, "{}", profile.name);
        }
    }

    fn profile(name: &str, version: u32, params: &[(&str, f64)]) -> Profile {
        Profile {
            name: name.into(),
            description: String::new(),
            base: None,
            match_patterns: vec![],
            priority: 0,
            params: params.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
            hrtf: Hrtf::default(),
            version,
            preset: None,
        }
    }

    fn sink(json: &str) -> pulse::Sink {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn headphone_answer_makes_automatic_pick_headphones() {
        let profiles = bundled_profiles();
        let speaker = sink(
            r#"{"name": "bluez_output.AA_BB.1", "properties": {"device.api": "bluez5",
                "device.form_factor": "speaker"}}"#,
        );
        let bare =
            sink(r#"{"name": "bluez_output.CC_DD.1", "properties": {"device.api": "bluez5"}}"#);
        let usb = sink(r#"{"name": "alsa_output.usb-Generic-00.analog-stereo"}"#);
        for (sink, headphone, expected) in [
            (&speaker, false, "Bluetooth"),
            (&speaker, true, "Headphones"),
            (&bare, false, "Bluetooth"),
            (&bare, true, "Headphones"),
            (&usb, false, "BigSound"),
            (&usb, true, "Headphones"),
        ] {
            let picked = automatic_profile(&profiles, sink, headphone).unwrap();
            assert_eq!(picked.name, expected, "{} {headphone}", sink.name);
        }
    }

    #[test]
    fn device_plays_choice_or_automatic() {
        let profiles = bundled_profiles();
        let automatic = &profiles["Bluetooth"];
        let entry = |profile: &str, chosen| adjustments::Adjustment {
            device: "bluez_output.AA_BB.1".into(),
            profile: profile.into(),
            changes: [("bigbass:mix".to_string(), 0.05)].into(),
            head_model: Some(KEMAR),
            chosen,
        };
        // The head model goes with the changed controls.
        let restored = |entry: Option<adjustments::Adjustment>| {
            let (profile, chosen) = restore(&profiles, entry.as_ref(), automatic);
            let mix = profile.params["bigbass:mix"];
            assert_eq!(profile.hrtf.model == KEMAR, mix == 0.05);
            (profile.name, mix, chosen)
        };
        let plain = automatic.params["bigbass:mix"];
        let cases = [
            (None, ("Bluetooth", plain, false)),
            // Automático with the person's changes.
            (
                Some(entry("Bluetooth", Some(false))),
                ("Bluetooth", 0.05, false),
            ),
            // Changes made on what Automático picked before: not carried over.
            (
                Some(entry("Headphones", Some(false))),
                ("Bluetooth", plain, false),
            ),
            (
                Some(entry("Headphones", Some(true))),
                ("Headphones", 0.05, true),
            ),
            (
                Some(entry("Bluetooth", Some(true))),
                ("Bluetooth", 0.05, true),
            ),
            // A content profile that left the bundle.
            (
                Some(entry("Gaming", Some(true))),
                ("Bluetooth", plain, false),
            ),
            (Some(entry("Gaming", None)), ("Bluetooth", plain, false)),
            // Written before the choice was recorded.
            (Some(entry("Bluetooth", None)), ("Bluetooth", 0.05, false)),
            (Some(entry("Headphones", None)), ("Headphones", 0.05, true)),
        ];
        for (entry, (name, mix, chosen)) in cases {
            let label = format!("{entry:?}");
            assert_eq!(restored(entry), (name.to_string(), mix, chosen), "{label}");
        }
    }

    #[test]
    fn depth_maps_to_crossfeed_and_hrtf() {
        let mut controls = with_defaults(&HashMap::new());
        assert_eq!(depth(&controls), 3.0);
        for (value, mode, amount) in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.4),
            (2.0, 1.0, 0.0),
            (3.0, 2.0, 0.0),
        ] {
            let set = depth_controls(value).unwrap();
            assert_eq!(set[HRTF_MODE], mode, "{value}");
            assert_eq!(set["bigcross:amount"], amount, "{value}");
            controls.extend(set);
            assert_eq!(depth(&controls), value);
        }
        let suave = depth_controls(1.0).unwrap();
        assert_eq!(
            (suave["bigcross:cutoff_hz"], suave["bigcross:delay_us"]),
            (720.0, 69.0)
        );
        assert_eq!(depth_controls(2.6).unwrap()[HRTF_MODE], 2.0);
        for value in [f64::NAN, f64::INFINITY, -0.6, 3.5] {
            assert!(depth_controls(value).is_none(), "{value}");
        }
    }

    #[test]
    fn preset_names_take_any_text() {
        for name in ["Filmes no sofá", "../private", "a/b", "映画", "x"] {
            assert!(valid_preset_name(name), "{name}");
        }
        assert!(valid_preset_name(&"é".repeat(64)));
        for name in ["", " ", " lead", "trail ", "a\nb", "tab\t", "\u{7f}"] {
            assert!(!valid_preset_name(name), "{name:?}");
        }
        assert!(!valid_preset_name(&"é".repeat(65)));
    }

    #[test]
    fn slug_keeps_files_in_the_directory() {
        assert_eq!(slug("Filmes no sofá"), "filmes-no-sofá");
        assert_eq!(slug("../private"), "private");
        assert_eq!(slug("a/b\\c∕d"), "a-b-c-d");
        assert_eq!(slug("★ ★"), "preset");
        assert_eq!(slug("QA Mix"), "qa-mix");
        let long = slug(&"á".repeat(64));
        assert!(long.len() <= 64 && long.chars().all(|c| c == 'á'), "{long}");
    }

    #[test]
    fn clashing_slug_takes_a_number() {
        let dir = std::env::temp_dir().join(format!("bigsound-slug-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let first = new_preset_path(&dir, "QA Mix").unwrap();
        assert_eq!(first, dir.join("99-user-qa-mix.json"));
        std::fs::write(&first, b"{}").unwrap();
        // A dangling link takes its name too.
        std::os::unix::fs::symlink(dir.join("missing"), dir.join("99-user-qa-mix-2.json")).unwrap();
        assert_eq!(
            new_preset_path(&dir, "qa  mix").unwrap(),
            dir.join("99-user-qa-mix-3.json")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clashing_name_takes_a_number() {
        let taken = ["Mine", "Mine (2)", &"x".repeat(64)];
        let free = |name: &str| unique_name(name, |name| taken.contains(&name));
        assert_eq!(free("Other"), "Other");
        assert_eq!(free("Mine"), "Mine (3)");
        let long = free(&"x".repeat(64));
        assert_eq!(long, format!("{} (2)", "x".repeat(60)));
        assert!(valid_preset_name(&long));
    }

    fn preset_json(name: &str, version: u32, base: Option<&str>) -> String {
        let mut value = serde_json::json!({
            "name": name,
            "description": "User-saved profile",
            "params": with_defaults(&HashMap::new()),
            "version": version,
            "match_patterns": ["bluez_output"],
            "priority": 100,
        });
        if let Some(base) = base {
            value["base"] = base.into();
        }
        value.to_string()
    }

    #[test]
    fn import_accepts_complete_presets() {
        let preset = parse_preset(&preset_json("Filmes no sofá", 5, Some("fones")))
            .unwrap()
            .0;
        assert_eq!(preset.name, "Filmes no sofá");
        assert_eq!(preset.base, Some(Target::Fones));
        assert!(preset.match_patterns.is_empty() && preset.priority == 0);
        // Before version 5 the base was not recorded.
        let old = parse_preset(&preset_json("Old", 4, None)).unwrap().0;
        assert_eq!(
            (old.base, old.version),
            (Some(Target::Caixas), PROFILE_VERSION)
        );
    }

    #[test]
    fn head_model_travels_by_name() {
        let old = parse_preset(&preset_json("Old", 5, Some("fones")))
            .unwrap()
            .0;
        assert_eq!(old.hrtf.model, KU100);
        let mut kemar: serde_json::Value =
            serde_json::from_str(&preset_json("Kemar", 6, Some("fones"))).unwrap();
        kemar["hrtf"] = serde_json::json!({"model": "KEMAR"});
        let preset = parse_preset(&kemar.to_string()).unwrap().0;
        assert_eq!(preset.hrtf.model, KEMAR);
        let written = serde_json::to_string(&preset).unwrap();
        assert!(written.contains(r#""hrtf":{"model":"KEMAR"}"#), "{written}");
        kemar["hrtf"]["model"] = "Mine".into();
        assert!(parse_preset(&kemar.to_string()).is_err());
        for model in [KU100, KEMAR] {
            assert_eq!(HeadModel::from_id(&model.id()), Some(model));
        }
    }

    #[test]
    fn sofa_travels_inside_preset() {
        let file = b"stand-in SOFA bytes";
        let sha256 = heads::sha256(file);
        let mut json: serde_json::Value =
            serde_json::from_str(&preset_json("Mine", 7, Some("fones"))).unwrap();
        json["hrtf"] = serde_json::json!({
            "sofa": {"name": "minha-cabeca.sofa", "sha256": sha256, "data": "c3RhbmQtaW4gU09GQSBieXRlcw=="}
        });
        let (preset, embedded) = parse_preset(&json.to_string()).unwrap();
        assert_eq!(embedded.as_deref(), Some(&file[..]));
        let sofa = heads::Sofa {
            name: "minha-cabeca.sofa".into(),
            sha256: sha256.clone(),
        };
        assert_eq!(preset.hrtf.model, HeadModel::Own { sofa: sofa.clone() });
        // Saved locally, the preset names the stored file without it.
        let written = serde_json::to_value(&preset).unwrap();
        assert_eq!(
            written["hrtf"],
            serde_json::json!({"sofa": {"name": "minha-cabeca.sofa", "sha256": sha256}})
        );
        assert_eq!(HeadModel::Own { sofa }.id(), format!("sofa:{sha256}"));
        json["hrtf"]["sofa"]["data"] = "b3RoZXIgYnl0ZXM=".into();
        let error = parse_preset(&json.to_string()).unwrap_err();
        assert!(error.contains("does not match"), "{error}");
        json["hrtf"]["sofa"]["sha256"] = "../../etc".into();
        let error = parse_preset(&json.to_string()).unwrap_err();
        assert!(error.contains("invalid"), "{error}");
    }

    #[test]
    fn adjusted_head_model_reads_old_and_sofa_forms() {
        let old: adjustments::Adjustment =
            serde_json::from_str(r#"{"device": "d", "profile": "p", "head_model": "KEMAR"}"#)
                .unwrap();
        assert_eq!(old.head_model, Some(KEMAR));
        let own = HeadModel::Own {
            sofa: heads::Sofa {
                name: "a.sofa".into(),
                sha256: "0".repeat(64),
            },
        };
        let text = serde_json::to_string(&own).unwrap();
        assert_eq!(serde_json::from_str::<HeadModel>(&text).unwrap(), own);
    }

    #[test]
    fn import_rejects_invalid_presets() {
        let mut out_of_range: serde_json::Value =
            serde_json::from_str(&preset_json("Loud", 5, Some("tv"))).unwrap();
        out_of_range["params"]["bigloud:release_ms"] = 500.0.into();
        let mut missing = out_of_range.clone();
        missing["params"]
            .as_object_mut()
            .unwrap()
            .remove("bigloud:release_ms");
        let mut unknown = missing.clone();
        unknown["params"]["bigloud:mystery"] = 1.0.into();
        for (json, why) in [
            ("[]".to_string(), "not a BigSound preset"),
            (
                preset_json("Next", PROFILE_VERSION + 1, Some("tv")),
                "newer BigSound",
            ),
            (preset_json("No base", 5, None), "no target"),
            (
                preset_json("Car", 5, Some("carro")),
                "not a BigSound preset",
            ),
            (preset_json(" Mine", 5, Some("tv")), "preset name"),
            (preset_json("a\u{0}b", 5, Some("tv")), "preset name"),
            (out_of_range.to_string(), "bigloud:release_ms"),
            (missing.to_string(), "missing controls: bigloud:release_ms"),
            (unknown.to_string(), "bigloud:mystery"),
            (
                " ".repeat(65537) + &preset_json("Big", 5, Some("tv")),
                "64 KiB",
            ),
            (" ".repeat(90 << 20), "64 MiB"),
        ] {
            let error = parse_preset(&json).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn devices_get_their_kind_of_profile() {
        let profiles = bundled_profiles();
        let ucm = "alsa_output.pci-0000_00_1f.3-platform-skl_hda_dsp_generic";
        let pci = "alsa_output.pci-0000_00_1f.3.analog-stereo";
        let usb = "alsa_output.usb-Generic_USB_Audio-00";
        for (text, expected) in [
            (
                "headphone@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Headphones"),
            ),
            (
                "headset@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Headphones"),
            ),
            (
                "speaker@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Bluetooth"),
            ),
            (
                "portable@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Bluetooth"),
            ),
            (
                "hands-free@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Bluetooth"),
            ),
            (
                "unknown@bluez_output.00_1B_66_A1_B2_C3.1",
                Some("Bluetooth"),
            ),
            ("bluez_output.00_1B_66_A1_B2_C3.1", Some("Bluetooth")),
            (
                &format!("internal@{pci}::analog-output-speaker"),
                Some("Laptop Speaker"),
            ),
            (
                &format!("internal@{pci}::analog-output-headphones"),
                Some("Headphones"),
            ),
            (&format!("{pci}::analog-output-lineout"), None),
            (pci, None),
            (
                &format!("internal@{ucm}.HiFi__Speaker__sink::[Out] Speaker"),
                Some("Laptop Speaker"),
            ),
            (
                &format!("internal@{ucm}.HiFi__Headphones__sink::[Out] Headphones"),
                Some("Headphones"),
            ),
            (
                &format!("internal@{ucm}.HiFi__HDMI1__sink::[Out] HDMI1"),
                Some("HDMI / TV"),
            ),
            (
                "alsa_output.pci-0000_01_00.1.hdmi-stereo::hdmi-output-0",
                Some("HDMI / TV"),
            ),
            (
                &format!("headset@{usb}.analog-stereo::analog-output"),
                Some("Headphones"),
            ),
            (
                &format!("{usb}.analog-stereo::usb-gaming-headset-output-stereo"),
                Some("Headphones"),
            ),
            (&format!("speaker@{usb}.analog-stereo::analog-output"), None),
            (&format!("{usb}.iec958-stereo::iec958-stereo-output"), None),
        ] {
            let matched = find_matching_profile(&profiles, text).map(|p| p.name.as_str());
            assert_eq!(matched, expected, "{text}");
        }
    }

    #[test]
    fn higher_priority_profile_wins_a_device() {
        let mut profiles = bundled_profiles();
        let mine = |name: &str, priority| Profile {
            match_patterns: vec!["@bluez_output\\.".into()],
            priority,
            ..profile(name, 0, &[])
        };
        let matched = |profiles: &HashMap<String, Profile>| {
            find_matching_profile(profiles, "headphone@bluez_output.AA_BB.1")
                .map(|p| p.name.clone())
        };
        profiles.insert("Zeta".into(), mine("Zeta", -50));
        assert_eq!(matched(&profiles).as_deref(), Some("Headphones"));
        profiles.insert("Mine".into(), mine("Mine", 0));
        assert_eq!(matched(&profiles).as_deref(), Some("Mine"));
        profiles.insert("Alpha".into(), mine("Alpha", 0));
        assert_eq!(matched(&profiles).as_deref(), Some("Alpha"));
    }

    #[test]
    fn invalid_controls_are_rejected() {
        for value in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert_eq!(control_value("bigloud:amount", value), None);
        }
        assert_eq!(control_value("unknown", 0.5), None);
    }

    #[test]
    fn loaded_profile_drops_out_of_range_and_unknown_values() {
        let mut profile = profile(
            "test",
            0,
            &[
                ("bigbass:mix", 0.2),
                ("bigcross:amount", 99.0),
                ("unknown", 0.3),
                ("bigloud:mix", f64::NAN),
            ],
        );
        let dropped = sanitise_profile(&mut profile, std::path::Path::new("fixture.json"));
        assert_eq!(profile.params.len(), 1);
        assert_eq!(profile.params["bigbass:mix"], 0.2);
        assert_eq!(dropped, ["bigcross:amount", "bigloud:mix", "unknown"]);
    }

    #[test]
    fn saved_total_crossfeed_delay_becomes_extra_delay() {
        let mut profile = profile(
            "Mine",
            0,
            &[("bigcross:delay_us", 280.0), ("bigcross:cutoff_hz", 700.0)],
        );
        migrate_crossfeed_delay(&mut profile);
        assert_eq!(profile.params["bigcross:delay_us"], 53.0);
        // Shorter than the filter's own delay: nothing extra.
        profile.params.insert("bigcross:delay_us".into(), 100.0);
        profile.params.insert("bigcross:cutoff_hz".into(), 1500.0);
        migrate_crossfeed_delay(&mut profile);
        assert_eq!(profile.params["bigcross:delay_us"], 0.0);
    }

    #[test]
    fn hrtf_mode_rounds_to_mixer_gains() {
        assert_eq!(control_value(HRTF_MODE, 1.4), Some(1.0));
        assert_eq!(control_value(HRTF_MODE, 2.6), None);
        assert!(control_value(HRTF_MODE, -0.4).unwrap().is_sign_positive());
        let intense = internal_values(HRTF_MODE, 2.0);
        assert_eq!(intense.len(), 10);
        for (internal, gain) in intense {
            let input = internal.chars().last().unwrap();
            assert_eq!(
                gain,
                if "45".contains(input) { 1.0 } else { 0.0 },
                "{internal}"
            );
        }
        assert_eq!(internal_values("bigeq:low", -12.0), [("bigeq:low", -12.0)]);
        assert_eq!(control_value("bigeq:6k", 12.5), None);
    }

    #[test]
    fn old_saved_profile_plays_dry_and_flat() {
        let mut profile = profile("Mine", 1, &[("bigloud:amount", 0.7)]);
        migrate_spatial_defaults(&mut profile);
        assert_eq!(profile.params.len(), 8);
        assert_eq!(profile.params[HRTF_MODE], 0.0);
        assert_eq!(profile.params["bigeq:high"], 0.0);
        assert_eq!(profile.params["bigloud:amount"], 0.7);
    }

    #[test]
    fn old_saved_profile_keeps_limiter_and_release() {
        let mut old = profile("Mine", 2, &[("bigloud:amount", 0.7)]);
        migrate_saved_profile(&mut old);
        assert_eq!(old.version, PROFILE_VERSION);
        assert_eq!(old.params["bigloud:release_ms"], 50.0);
        assert_eq!(old.params["bigloud:amount"], 0.7);
        assert_eq!(old.params["bigloud:limiter"], 1.0);
        let mut current = profile("Mine", 4, &[("bigloud:release_ms", 10.0)]);
        migrate_saved_profile(&mut current);
        assert_eq!(current.params.len(), 1);
        assert_eq!(current.params["bigloud:release_ms"], 10.0);
    }

    #[test]
    fn saved_profile_gains_a_base() {
        let mut old = profile("Mine", 4, &[]);
        migrate_saved_profile(&mut old);
        assert_eq!(
            (old.base, old.version),
            (Some(Target::Caixas), PROFILE_VERSION)
        );
        let mut current = Profile {
            base: Some(Target::Fones),
            ..profile("Mine", 5, &[])
        };
        migrate_saved_profile(&mut current);
        assert_eq!(current.base, Some(Target::Fones));
        // Written and read back, a preset keeps its name and base.
        let json = serde_json::to_string(&current).unwrap();
        assert!(json.contains("\"base\":\"fones\"") && !json.contains("preset"));
        let read: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!((read.name, read.base), (current.name, current.base));
    }

    #[test]
    fn bluetooth_keeps_its_limiter_under_the_cap() {
        let wanted = vec![
            ("bigloud:ceiling_db", 0.0),
            ("bigloud:limiter", 0.0),
            ("bigloud:amount", 0.5),
        ];
        assert_eq!(device_values(wanted.clone(), false), wanted);
        assert_eq!(
            device_values(wanted, true),
            [
                ("bigloud:ceiling_db", -1.5),
                ("bigloud:limiter", 1.0),
                ("bigloud:amount", 0.5)
            ]
        );
        let lower = vec![("bigloud:ceiling_db", -3.0)];
        assert_eq!(device_values(lower.clone(), true), lower);
    }

    #[test]
    fn control_transaction_contains_both_channels_and_rejects_injection() {
        let pod = control_pod(&[("bigbass_l:mix", 0.2), ("bigbass_r:mix", 0.2)]).unwrap();
        assert_eq!(
            pod,
            "{ params = [ \"bigbass_l:mix\" 0.2 \"bigbass_r:mix\" 0.2 ] }"
        );
        assert!(control_pod(&[("bad\" ] }", 0.2)]).is_err());
        assert!(control_pod(&[("bigbass_l:mix", f64::INFINITY)]).is_err());
    }

    #[test]
    fn graph_needs_push_until_it_matches() {
        let wanted = all_values(&with_defaults(&HashMap::new()));
        assert_eq!(wanted.len(), 43);
        assert!(needs_push(None, &wanted));
        let mut live: HashMap<String, f64> = wanted
            .iter()
            .map(|(name, value)| (name.to_string(), f64::from(*value as f32)))
            .collect();
        assert!(!needs_push(Some(&live), &wanted));
        live.insert("bigbass_r:mix".into(), 0.4);
        assert!(needs_push(Some(&live), &wanted));
        live.remove("bigbass_r:mix");
        assert!(needs_push(Some(&live), &wanted));
    }

    #[test]
    fn persistence_replaces_atomically_and_does_not_follow_destination_symlink() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir =
            std::env::temp_dir().join(format!("bigsound-persistence-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("profile.json");
        let victim = dir.join("unrelated.json");
        std::fs::write(&victim, b"unchanged").unwrap();
        symlink(&victim, &target).unwrap();
        atomic_write(&target, b"first", true).unwrap();
        atomic_write(&target, b"second", false).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
        assert_eq!(std::fs::read(&victim).unwrap(), b"unchanged");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn bounded_file_reads_reject_large_files_and_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("bigsound-read-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("profile.json");
        std::fs::write(&path, b"data").unwrap();
        assert_eq!(read_regular_file(&path, 4).unwrap(), b"data");
        assert!(read_regular_file(&path, 3).is_err());
        let link = dir.join("link.json");
        symlink(&path, &link).unwrap();
        assert!(read_regular_file(&link, 10).is_err());
        assert!(read_regular_file(&dir, 10).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
