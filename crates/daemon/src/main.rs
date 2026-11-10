//! BigSound daemon — exposes the live filter-chain controls of BigSound
//! over D-Bus (for GUI / CLI clients) and auto-applies per-device tuning
//! profiles when the listening device changes.
//!
//!   client (GUI/CLI)  ── D-Bus ──►  daemon  ── pw-cli / pactl ──►  PipeWire
//!                                     │
//!                                     ├── in-memory controls (source of truth)
//!                                     ├── profiles dir (JSON files)
//!                                     ├── systemd: bigsound-filter-chain.service
//!                                     └── events: `pactl -f json subscribe` and
//!                                         `pw-metadata --monitor`, coalesced
//!                                         for 250 ms, then one reconcile
//!
//! Reconciling finds the BigSound node (pushing the controls to a new
//! one), follows Bluetooth arrivals and sound-menu choices, keeps
//! `BigSound.output` on the chosen device and applies the profile of the
//! device being listened on. Nothing runs while nothing changes.
//!
//! D-Bus interface (com.bigcommunity.BigSound1):
//!   GetState() → a{sv}           → everything a client shows, in one reply
//!   signal StateChanged          → GetState would answer differently now
//!   Set(name, value)             → controls + push to PipeWire
//!   Get(name) → value            → control read
//!   List() → Vec<name>           → all parameters
//!   ListProfiles() → Vec<name>   → all profile names
//!   GetProfile(name) → JSON      → describe a profile
//!   ApplyProfile(name)           → apply a profile by name
//!   SaveProfile(name)            → snapshot current controls as a named profile
//!   DeleteProfile(name)          → remove a profile from disk
//!   ListOutputDevices() → Vec<(name, description)>  → real sinks to route to
//!   GetOutputDevice() → name     → chosen output sink ("" = automatic)
//!   SetOutputDevice(name)        → pin BigSound.output to a sink ("" = auto)
//!   GetEnabled() → bool          → whether BigSound processes system audio
//!   SetEnabled(bool)             → turn processing on/off
//!   StartEngine()                → start bigsound-filter-chain.service
//!   properties Engine, EngineDetail, NodeId, ActiveProfile
//!
//! While enabled and the engine runs, BigSound stays the system output:
//! choosing a speaker or headphones in the desktop sound menu routes
//! BigSound's processed audio there instead of bypassing it, and a Bluetooth
//! output that connects takes over automatically. Automatic routing follows
//! those choices (see `routing.rs`), falling back to WirePlumber priority
//! when none of the remembered outputs is connected. Choosing "BigSound
//! (DSP)" in the sound menu turns processing back on.

// Caller-identity note: this daemon registers on the D-Bus session bus,
// whose unix socket lives in /run/user/$UID/bus and is created with
// owner-only permissions. zbus also negotiates the EXTERNAL auth
// mechanism on connect, which verifies peer credentials via SO_PEERCRED.
// Together these mean only processes running as the same UID as the
// daemon can reach our methods — a redundant UID check inside each
// method would not add real protection. We intentionally rely on this.

mod adjustments;
mod command;
mod engine;
mod pulse;
mod routing;
use command::{tool, BoundedCommand};
use engine::Engine;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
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
/// filter-chain config template. Keeping these three sources in sync is
/// what makes `bigsound show` on a fresh install report numbers that
/// match what PipeWire is actually doing.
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
    (HRTF_MODE, &HRTF_GAINS, 0.0),
    ("bigeq:low", &["eq_low_l:Gain", "eq_low_r:Gain"], 0.0),
    ("bigeq:300", &["eq_300_l:Gain", "eq_300_r:Gain"], 0.0),
    ("bigeq:1k", &["eq_1k_l:Gain", "eq_1k_r:Gain"], 0.0),
    ("bigeq:3k", &["eq_3k_l:Gain", "eq_3k_r:Gain"], 0.0),
    ("bigeq:6k", &["eq_6k_l:Gain", "eq_6k_r:Gain"], 0.0),
    ("bigeq:high", &["eq_high_l:Gain", "eq_high_r:Gain"], 0.0),
    ("bigloud:amount", &["bigloud:amount"], 0.4),
    ("bigloud:ceiling_db", &["bigloud:ceiling_db"], -1.0),
    ("bigloud:mix", &["bigloud:mix"], 1.0),
];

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

/// Push the gains between modes `from` and `to`, without the last step.
fn crossfade_mode(node_id_atom: &AtomicU32, from: f64, to: f64) -> Result<()> {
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
        push_with_refresh(node_id_atom, &values)?;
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

/// Profile = a named bundle of parameter values plus a list of regex
/// patterns matched against the system default-sink name. When the
/// default sink changes, the daemon picks the first profile (in lexical
/// profile-name order) whose match patterns hit, and applies its params.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Profile {
    name: String,
    #[serde(default)]
    description: String,
    /// Empty list = profile is never auto-applied (manual only).
    #[serde(default)]
    match_patterns: Vec<String>,
    params: HashMap<String, f64>,
    /// [`PROFILE_VERSION`] when SaveProfile wrote it; 0 for older saves and
    /// for the bundled profiles.
    #[serde(default)]
    version: u32,
}

/// Version 1: `bigcross:delay_us` is the delay added to the head-shadow
/// filter's own; before, it was the total delay (100..500 µs).
/// Version 2: profiles hold the HRTF mode and the equalizer.
const PROFILE_VERSION: u32 = 2;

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
    for (name, _, default) in PARAMS {
        if name.starts_with("bighrtf:") || name.starts_with("bigeq:") {
            profile.params.entry(name.to_string()).or_insert(*default);
        }
    }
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

/// File holding the user's chosen output device (the real sink BigSound
/// plays through). Empty/absent = automatic.
fn output_device_state_path() -> PathBuf {
    config_base().join("bigsound").join("output-device")
}

/// Physical outputs the user selected as the system output, most recent
/// first; Automatic routes through the newest connected one.
fn output_history_path() -> PathBuf {
    config_base().join("bigsound").join("output-history")
}

/// WirePlumber's record of past default-output choices, read once to seed
/// the history when BigSound has none yet.
fn wireplumber_state_path() -> PathBuf {
    std::env::var("XDG_STATE_HOME")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            PathBuf::from(home).join(".local").join("state")
        })
        .join("wireplumber")
        .join("default-nodes")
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
        Ok(bytes) => adjustments::Adjustments::parse(&bytes).unwrap_or_else(|e| {
            eprintln!("bigsound-daemon: ignoring {}: {e}", path.display());
            adjustments::Adjustments::default()
        }),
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

/// Make `sink` the system output, as the desktop sound menu does.
fn set_default_sink(sink: &str) -> Result<()> {
    let output = tool("pactl")
        .args(["set-default-sink", sink])
        .bounded_output()
        .context("running pactl set-default-sink")?;
    if !output.status.success() {
        bail!(
            "pactl set-default-sink {sink} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// The output the user last chose in the sound menu, from PipeWire metadata.
fn configured_default_sink() -> Option<String> {
    let output = tool("pw-metadata")
        .args(["-n", "default", "0", "default.configured.audio.sink"])
        .bounded_output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(routing::configured_sink_from_metadata_line)
}

fn load_output_history() -> Vec<String> {
    if let Ok(bytes) = read_regular_file(&output_history_path(), 64 * 1024) {
        return routing::parse_history_file(&String::from_utf8_lossy(&bytes));
    }
    read_regular_file(&wireplumber_state_path(), 64 * 1024)
        .map(|bytes| routing::history_from_wireplumber_state(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

fn save_output_history(history: &[String]) -> Result<()> {
    let path = output_history_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(
        &path,
        routing::format_history_file(history).as_bytes(),
        false,
    )
    .context("persisting output history")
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

/// Load the persisted output-device choice. `None` = automatic.
fn load_output_device() -> Option<String> {
    let s = String::from_utf8(read_regular_file(&output_device_state_path(), 256).ok()?).ok()?;
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Persist the output-device choice, reporting errors. `None` writes an empty
/// file meaning "automatic".
fn save_output_device(target: &Option<String>) -> Result<()> {
    let path = output_device_state_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(&path, target.as_deref().unwrap_or("").as_bytes(), false)
        .context("persisting output choice")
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

fn valid_profile_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ')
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
/// chain. Drops are logged so the user sees why a key was ignored.
fn sanitise_profile(profile: &mut Profile, source: &std::path::Path) {
    profile.params.retain(|k, v| {
        let value = (!k.is_empty() && k.len() <= 64 && k.chars().all(|c| c.is_ascii_graphic()))
            .then(|| control_value(k, *v))
            .flatten();
        match value {
            Some(value) => *v = value,
            None => eprintln!(
                "bigsound-daemon: dropping unknown/malformed param {:?} from {}",
                k,
                source.display()
            ),
        }
        value.is_some()
    });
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
                    let saved_by_user = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("99-user-"));
                    if saved_by_user {
                        if p.version < 1 {
                            migrate_crossfeed_delay(&mut p);
                        }
                        if p.version < 2 {
                            migrate_spatial_defaults(&mut p);
                        }
                        p.version = PROFILE_VERSION;
                    }
                    sanitise_profile(&mut p, &path);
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
    sink_name: &str,
) -> Option<&'a Profile> {
    // Iterate in alphabetical order of profile name so behaviour is
    // deterministic regardless of HashMap iteration order. The numeric
    // filenames are only used when loading; this lookup orders display names.
    let mut names: Vec<&String> = profiles.keys().collect();
    names.sort();
    for name in names {
        let profile = &profiles[name];
        for pat in &profile.match_patterns {
            if let Ok(re) = Regex::new(pat) {
                if re.is_match(sink_name) {
                    return Some(profile);
                }
            }
        }
    }
    None
}

/// The BigSound node's runtime id, from a fresh sink list.
fn discover_bigsound_node_id() -> Result<u32> {
    pulse::read_sinks()?
        .iter()
        .find(|sink| sink.name == "BigSound")
        .and_then(pulse::Sink::node_id)
        .with_context(|| {
            format!(
                "BigSound node not found — is {} running? (bigsound status)",
                engine::UNIT
            )
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct NodeTarget {
    id: u32,
    serial: u32,
}

impl NodeTarget {
    fn of(sink: &pulse::Sink) -> Option<Self> {
        Some(Self {
            id: sink.node_id()?,
            serial: sink.index,
        })
    }
}

/// Move the already-live playback stream immediately. PipeWire metadata pins
/// guide WirePlumber when a stream is linked, but changing metadata alone does
/// not reliably detach an existing link. The Pulse compatibility API exposes
/// PipeWire's `object.serial` as the sink-input index, so this performs the
/// same move users make in pavucontrol/wiremix.
fn move_output_stream(out_serial: u32, sink_name: &str) -> Result<()> {
    let output = tool("pactl")
        .args(["move-sink-input", &out_serial.to_string(), sink_name])
        .bounded_output()
        .context("running pactl move-sink-input")?;
    if !output.status.success() {
        bail!(
            "pactl move-sink-input failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// Pin (or clear) the real sink that `BigSound.output` feeds, by writing
/// `target.object` into PipeWire's `default` metadata — the same lever
/// `wpctl` / `pavucontrol` use to move a stream. `Some(serial)` forces the
/// DSP output to that sink regardless of session priority, so a freshly
/// plugged high-priority USB gadget (e.g. a microphone that also exposes a
/// playback endpoint) can't steal the routing. `None` deletes the pin and
/// lets WirePlumber auto-route by priority again.
fn set_output_target(out_id: u32, target_serial: Option<u32>) -> Result<()> {
    for update in output_target_metadata(target_serial) {
        set_metadata(
            out_id,
            update.key,
            update.value.as_deref(),
            update.value_type,
        )?;
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
struct MetadataUpdate {
    key: &'static str,
    value: Option<String>,
    value_type: &'static str,
}

fn output_target_metadata(target_serial: Option<u32>) -> [MetadataUpdate; 2] {
    [
        MetadataUpdate {
            key: "target.object",
            value: target_serial.map(|serial| serial.to_string()),
            value_type: "Spa:Id",
        },
        // target.object takes precedence, but an older target.node may still
        // point elsewhere after a previous move. Removing it also ensures
        // Automatic has no legacy pin left behind.
        MetadataUpdate {
            key: "target.node",
            value: None,
            value_type: "Spa:Id",
        },
    ]
}

fn set_metadata(out_id: u32, key: &str, value: Option<&str>, value_type: &str) -> Result<()> {
    let mut cmd = tool("pw-metadata");
    cmd.args(["-n", "default"]);
    match value {
        Some(value) => {
            cmd.arg(out_id.to_string())
                .arg(key)
                .arg(value)
                .arg(value_type);
        }
        None => {
            cmd.arg("-d").arg(out_id.to_string()).arg(key);
        }
    }
    let output = cmd.bounded_output().context("running pw-metadata")?;
    if !output.status.success() {
        bail!(
            "pw-metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// One PipeWire update for the complete stereo control transaction.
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

fn push_internal_values(node_id: u32, values: &[(&str, f64)]) -> Result<()> {
    let pod = control_pod(values)?;
    let output = tool("pw-cli")
        .args(["set-param", &node_id.to_string(), "Props", &pod])
        .bounded_output()
        .context("running pw-cli set-param")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || stderr.contains("Error:") || stdout.contains("Error:") {
        bail!(
            "pw-cli set-param failed: {}",
            if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            }
        );
    }
    Ok(())
}

fn push_with_refresh(node_id_atom: &AtomicU32, values: &[(&str, f64)]) -> Result<()> {
    let nid = node_id_atom.load(Ordering::Acquire);
    // Id 0 is the PipeWire core, never the BigSound node.
    let pushed = if nid == 0 {
        Err(anyhow::anyhow!("the BigSound node is not known yet"))
    } else {
        push_internal_values(nid, values)
    };
    match pushed {
        Ok(()) => Ok(()),
        Err(e) => match discover_bigsound_node_id() {
            Ok(fresh) if fresh != nid => {
                node_id_atom.store(fresh, Ordering::Release);
                push_internal_values(fresh, values)
            }
            Ok(_) => Err(e),
            Err(missing) => Err(missing),
        },
    }
}

// pw-cli 1.0.x builds set-param PODs in a fixed 1024-byte buffer.
// Sixteen known name/value pairs fit with header/alignment overhead. Keep
// each public control's stereo aliases in the same batch.
const MAX_CONTROLS_PER_BATCH: usize = 16;

fn cached_control_batches(cache: &HashMap<String, f64>) -> Vec<Vec<(&'static str, f64)>> {
    let mut batches = Vec::new();
    let mut values = Vec::new();
    for (public, internals, _) in PARAMS {
        if let Some(&value) = cache.get(*public) {
            if values.len() + internals.len() > MAX_CONTROLS_PER_BATCH {
                batches.push(std::mem::take(&mut values));
            }
            values.extend(internal_values(public, value));
        }
    }
    if !values.is_empty() {
        batches.push(values);
    }
    batches
}

fn push_cache_to_pipewire(node_id_atom: &AtomicU32, cache: &HashMap<String, f64>) -> Result<()> {
    for values in cached_control_batches(cache) {
        push_with_refresh(node_id_atom, &values)?;
    }
    Ok(())
}

/// Lock order: `updates` before `cache`, `routing` before `output_device`
/// and `output_history`. Every other lock is held alone, briefly.
struct ServiceInner {
    /// Serialize control changes and pushes, including retries.
    updates: Mutex<()>,
    /// Runtime id and serial of the BigSound sink; 0 while it is missing.
    node_id: AtomicU32,
    node_serial: AtomicU32,
    cache: Mutex<HashMap<String, f64>>,
    /// A push failed after the controls changed, so PipeWire may hold other
    /// values than `cache`; the next reconcile pushes them again.
    retry_push: AtomicBool,
    profiles: Mutex<HashMap<String, Profile>>,
    active_profile: Mutex<Option<String>>,
    /// The device whose profile was last applied (see [`pulse::device_id`]).
    listening_device: Mutex<Option<String>>,
    /// Real sinks BigSound can play through, from the last reconcile.
    devices: Mutex<Vec<(String, String)>>,
    /// Last resolved id of the `BigSound.output` playback stream (the node
    /// we pin `target.object` on). Re-resolved when an engine restart
    /// hands it a fresh id. 0 = unknown.
    output_node_id: AtomicU32,
    /// The real sink the user chose to route BigSound through. `None` =
    /// automatic. Persisted to disk.
    output_device: Mutex<Option<String>>,
    /// Physical sinks the user selected as system output, newest first.
    /// Automatic routes through the newest connected one. Persisted.
    output_history: Mutex<Vec<String>>,
    /// Whether Automatic left a `target.object` pin on `BigSound.output`
    /// that must be cleared once no remembered sink is connected.
    auto_pinned: AtomicBool,
    /// Output last reported as disconnected, so the daemon says so once
    /// instead of on every event until it returns.
    missing_output: Mutex<Option<String>>,
    /// Serializes routing changes from D-Bus and the event thread.
    routing: Mutex<()>,
    /// Whether BigSound processes system audio. While on, BigSound is kept
    /// as the system output. Persisted.
    enabled: AtomicBool,
    /// Notices Bluetooth outputs connecting, from successive sink lists.
    arrivals: Mutex<routing::ArrivalTracker>,
    started: Instant,
    /// The engine unit's state, as systemd last reported it.
    engine: Mutex<engine::Status>,
    /// Wakes the thread that announces state changes; holds at most one
    /// pending wake-up.
    changes: SyncSender<()>,
    /// Controls the user adjusted per listening device. Persisted.
    adjustments: Mutex<adjustments::Adjustments>,
    /// Asks for the adjustments to be written; holds at most one request.
    save_adjustments: SyncSender<()>,
}

impl ServiceInner {
    /// The node ids stay 0 until a reconcile finds the sink.
    fn new(changes: SyncSender<()>, save_adjustments: SyncSender<()>) -> Self {
        let mut cache = HashMap::with_capacity(PARAMS.len());
        for (name, _, default) in PARAMS {
            cache.insert((*name).to_string(), *default);
        }
        Self {
            updates: Mutex::new(()),
            node_id: AtomicU32::new(0),
            node_serial: AtomicU32::new(0),
            cache: Mutex::new(cache),
            retry_push: AtomicBool::new(false),
            profiles: Mutex::new(load_profiles()),
            // PARAMS holds the BigSound profile's values.
            active_profile: Mutex::new(Some("BigSound".to_string())),
            listening_device: Mutex::new(None),
            devices: Mutex::new(Vec::new()),
            output_node_id: AtomicU32::new(0),
            output_device: Mutex::new(load_output_device()),
            output_history: Mutex::new(load_output_history()),
            // A previous daemon run may have left an automatic pin behind;
            // assume one exists so the first check clears it if unneeded.
            auto_pinned: AtomicBool::new(true),
            missing_output: Mutex::new(None),
            routing: Mutex::new(()),
            enabled: AtomicBool::new(load_enabled()),
            arrivals: Mutex::new(routing::ArrivalTracker::default()),
            started: Instant::now(),
            engine: Mutex::new(engine::Status::new(Engine::Starting, "")),
            changes,
            adjustments: Mutex::new(load_adjustments()),
            save_adjustments,
        }
    }

    /// Let clients know the state may have changed; the announcing thread
    /// compares it with what it announced last.
    fn changed(&self) {
        // Full: a wake-up is already pending and will see this change too.
        let _ = self.changes.try_send(());
    }

    /// After a control change made by the user: remember the profile and
    /// the controls that differ from it for the device listened on.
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
        let Some(changes) = self
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&profile)
            .map(|base| changes_from(&cache, base))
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
            });
        if changed {
            // Full: a write is already pending and will include this.
            let _ = self.save_adjustments.try_send(());
        }
    }

    fn state(&self) -> State {
        let engine = self
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let profile = self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let parameters = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (profiles, profile_modified) = {
            let profiles = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
            let mut names: Vec<String> = profiles.keys().cloned().collect();
            names.sort();
            let modified = profiles
                .get(&profile)
                .is_some_and(|base| !changes_from(&parameters, base).is_empty());
            (names, modified)
        };
        State {
            engine: engine.engine.as_str().to_string(),
            engine_detail: engine.detail,
            node_id: self.node_id.load(Ordering::Acquire),
            enabled: self.enabled.load(Ordering::Acquire),
            profile,
            profile_modified,
            profiles,
            parameters,
            devices: self
                .devices
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            output: self
                .output_device
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_default(),
        }
    }

    /// BigSound may become the system output: the engine runs and its sink
    /// exists.
    fn engine_ready(&self) -> bool {
        self.engine.lock().unwrap_or_else(|e| e.into_inner()).engine == Engine::Running
            && self.node_id.load(Ordering::Acquire) != 0
    }

    /// Bring the daemon in line with the audio graph after events: find the
    /// BigSound node (pushing the controls to a new one), follow devices,
    /// keep the output routed and apply the listening device's profile.
    fn reconcile(&self) {
        let graph = match pulse::read() {
            Ok(graph) => graph,
            Err(e) => {
                eprintln!("bigsound-daemon: reading the audio graph failed: {e:#}");
                return;
            }
        };
        *self.devices.lock().unwrap_or_else(|e| e.into_inner()) = graph.output_devices();
        let node = graph.sink("BigSound").and_then(NodeTarget::of);
        let known = NodeTarget {
            id: self.node_id.load(Ordering::Acquire),
            serial: self.node_serial.load(Ordering::Acquire),
        };
        let Some(node) = node else {
            if known.id != 0 {
                eprintln!("bigsound-daemon: BigSound node {} is gone", known.id);
                self.node_id.store(0, Ordering::Release);
                self.node_serial.store(0, Ordering::Release);
            }
            self.changed();
            return;
        };
        // An engine restart makes a node with the config's controls, and
        // may hand the old id to an unrelated object.
        if node != known {
            eprintln!(
                "bigsound-daemon: BigSound node {} (serial {}); pushing controls",
                node.id, node.serial
            );
            self.node_id.store(node.id, Ordering::Release);
            self.node_serial.store(node.serial, Ordering::Release);
            self.retry_push.store(true, Ordering::Release);
        }
        if self.retry_push.load(Ordering::Acquire) {
            let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
            let snapshot = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match push_cache_to_pipewire(&self.node_id, &snapshot) {
                Ok(()) => self.retry_push.store(false, Ordering::Release),
                Err(e) => eprintln!("bigsound-daemon: control retry failed: {e:#}"),
            }
        }
        self.follow_devices(&graph);
        if let Err(e) = self.enforce_output_device(false, &graph) {
            eprintln!("bigsound-daemon: enforcing output device failed: {e:#}");
        }
        self.follow_listening_device(&graph);
        self.changed();
    }

    /// Apply the matching profile when the device being listened on
    /// changes: `<sink>::<port>`, matched with its form factor (see
    /// [`pulse::match_text`]), else the BigSound profile.
    fn follow_listening_device(&self, graph: &pulse::Graph) {
        let Some(sink) = graph.listening_sink() else {
            return;
        };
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
            *last = Some(device.clone());
        }
        let text = pulse::match_text(sink);
        let remembered = self
            .adjustments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&device)
            .cloned();
        let profile = {
            let profiles = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
            // What the user left this device with: its profile as it is
            // now, with the controls they changed.
            let restored = remembered.and_then(|adjustment| {
                let mut profile = profiles.get(&adjustment.profile)?.clone();
                for (name, value) in adjustment.changes {
                    if let Some(value) = control_value(&name, value) {
                        profile.params.insert(name, value);
                    }
                }
                Some(profile)
            });
            restored
                .or_else(|| find_matching_profile(&profiles, &text).cloned())
                .or_else(|| profiles.get("BigSound").cloned())
        };
        match profile {
            Some(profile) => {
                eprintln!(
                    "bigsound-daemon: applying profile '{}' for '{text}'",
                    profile.name
                );
                if let Err(e) = self.apply_profile_inner(&profile) {
                    eprintln!("bigsound-daemon: applying profile failed: {e:#}");
                }
            }
            None => eprintln!(
                "bigsound-daemon: no profile matched '{text}' and no BigSound fallback found"
            ),
        }
    }

    /// The user picked `name` in the system sound menu (or `pactl
    /// set-default-sink` / `wpctl set-default`).
    ///
    /// - "BigSound": turn processing on if it was off.
    /// - A device while on: play BigSound through it and keep BigSound as
    ///   the system output, so the choice never bypasses processing. A
    ///   device pinned in the app is replaced by this explicit choice.
    /// - A device while off: remember it for when processing is turned on.
    fn handle_sound_menu_choice(&self, name: &str) {
        if name == "BigSound" {
            if !self.enabled.load(Ordering::Acquire) {
                eprintln!("bigsound-daemon: BigSound selected in the sound menu; processing on");
                if let Err(e) = self.set_enabled(true) {
                    eprintln!("bigsound-daemon: turning processing on failed: {e:#}");
                }
            }
            return;
        }
        if !routing::valid_sink_name(name) {
            return;
        }
        self.record_user_output_choice(name);
        let repinned = {
            let mut pinned = self.output_device.lock().unwrap_or_else(|e| e.into_inner());
            if pinned.is_some() && pinned.as_deref() != Some(name) {
                *pinned = Some(name.to_string());
                Some(pinned.clone())
            } else {
                None
            }
        };
        if let Some(pinned) = repinned {
            eprintln!(
                "bigsound-daemon: fixed output device changed to '{name}' from the sound menu"
            );
            if let Err(e) = save_output_device(&pinned) {
                eprintln!("bigsound-daemon: {e:#}");
            }
        }
        if !self.engine_ready() {
            return;
        }
        // Route first, then take the system output back, so applications
        // move straight onto a BigSound that already plays on the device.
        let routed = pulse::read().and_then(|graph| self.enforce_output_device(false, &graph));
        if let Err(e) = routed {
            eprintln!("bigsound-daemon: following output choice failed: {e:#}");
        }
        if self.enabled.load(Ordering::Acquire) {
            match set_default_sink("BigSound") {
                Ok(()) => eprintln!(
                    "bigsound-daemon: '{name}' chosen in the sound menu; BigSound keeps processing and plays there"
                ),
                Err(e) => eprintln!("bigsound-daemon: keeping BigSound as system output failed: {e:#}"),
            }
        }
    }

    /// Turn processing on (BigSound becomes the system output) or off (the
    /// device BigSound was playing through becomes the system output).
    fn set_enabled(&self, enabled: bool) -> Result<()> {
        if enabled {
            self.enabled.store(true, Ordering::Release);
            save_enabled(true)?;
            if !self.engine_ready() {
                eprintln!("bigsound-daemon: processing on once the audio engine runs");
                return Ok(());
            }
            let routed = pulse::read().and_then(|graph| self.enforce_output_device(true, &graph));
            if let Err(e) = routed {
                eprintln!("bigsound-daemon: routing pending retry: {e:#}");
            }
            set_default_sink("BigSound")?;
            eprintln!("bigsound-daemon: processing on");
        } else {
            let graph = pulse::read()?;
            let device = self
                .desired_output(&graph)
                .or_else(|| graph.sink_behind_output().map(|sink| sink.name.clone()))
                .context("no output device to switch to")?;
            self.enabled.store(false, Ordering::Release);
            save_enabled(false)?;
            set_default_sink(&device)?;
            eprintln!("bigsound-daemon: processing off; system output is '{device}'");
        }
        Ok(())
    }

    /// Automatic switching: a Bluetooth output that just connected becomes
    /// the device BigSound plays through (unless a device is fixed in the
    /// app), and BigSound is restored as the system output if something
    /// else took it while processing is on.
    fn follow_devices(&self, graph: &pulse::Graph) {
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let arrivals = self
            .arrivals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(now, &graph.real_sink_names());
        let pinned = self
            .output_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        for name in arrivals {
            eprintln!("bigsound-daemon: Bluetooth output '{name}' connected");
            if !pinned {
                self.record_user_output_choice(&name);
            }
        }
        if self.enabled.load(Ordering::Acquire)
            && self.engine_ready()
            && graph
                .default_sink
                .as_deref()
                .is_some_and(|name| name != "BigSound")
        {
            match configured_default_sink() {
                // The watcher normally reports a menu choice at once; this
                // catches one made while it was restarting.
                Some(name) if name != "BigSound" => self.handle_sound_menu_choice(&name),
                Some(_) => {}
                // Nothing ever chosen (fresh install): WirePlumber picked a
                // device by priority, and BigSound has none of its own.
                None => match set_default_sink("BigSound") {
                    Ok(()) => eprintln!("bigsound-daemon: BigSound is now the system output"),
                    Err(e) => eprintln!("bigsound-daemon: taking the system output failed: {e:#}"),
                },
            }
        }
    }

    /// The user selected `name` as the system output (desktop sound menu,
    /// `pactl set-default-sink`, `wpctl set-default`). Remember physical
    /// sinks so Automatic can route BigSound through them. Returns whether
    /// the history changed.
    fn record_user_output_choice(&self, name: &str) -> bool {
        let snapshot = {
            let mut history = self
                .output_history
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !routing::remember(&mut history, name, true) {
                return false;
            }
            history.clone()
        };
        eprintln!("bigsound-daemon: '{name}' is now the preferred output");
        if let Err(e) = save_output_history(&snapshot) {
            eprintln!("bigsound-daemon: {e:#}");
        }
        true
    }

    /// The sink BigSound.output should feed: the pinned device, or in
    /// Automatic the most recently chosen connected sink. `None` = let
    /// WirePlumber priority decide.
    fn desired_output(&self, graph: &pulse::Graph) -> Option<String> {
        if let Some(pinned) = self
            .output_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(pinned);
        }
        let history = self
            .output_history
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        routing::pick_auto_output(&history, &graph.real_sink_names()).map(str::to_string)
    }

    /// Route `BigSound.output` to the desired sink (see [`Self::desired_output`]).
    /// The live stream is moved and a `target.object` pin is left behind so
    /// the choice survives engine restarts and suspend→resume. When
    /// Automatic has no remembered sink connected, a pin it left earlier is
    /// cleared and WirePlumber priority applies.
    ///
    /// `force = false` leaves a stream that already feeds the sink alone; a
    /// pin is reasserted if another stream policy moved the playback link.
    /// `force = true` always reapplies the choice.
    fn enforce_output_device(&self, force: bool, graph: &pulse::Graph) -> Result<()> {
        let _routing = self.routing.lock().unwrap_or_else(|e| e.into_inner());
        let pinned = self
            .output_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        let Some(output) = graph.output_stream() else {
            // Its arrival is an event of its own.
            if force {
                bail!("BigSound.output stream not found");
            }
            return Ok(());
        };
        let output_id = output
            .node_id()
            .context("BigSound.output has no object.id")?;
        let Some(sink) = self.desired_output(graph) else {
            if self.auto_pinned.swap(false, Ordering::AcqRel) {
                set_output_target(output_id, None).context("clearing automatic output pin")?;
                eprintln!("bigsound-daemon: no remembered output connected; following WirePlumber priority");
            }
            return Ok(());
        };
        let target = graph.sink(&sink);
        if !force {
            if self.output_node_id.load(Ordering::Acquire) == output_id
                && graph
                    .sink_behind_output()
                    .is_some_and(|behind| behind.name == sink)
            {
                return Ok(());
            }
            // A fixed device that is switched off has nothing to route to:
            // wait for it quietly.
            if target.is_none() {
                let mut missing = self
                    .missing_output
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if routing::newly_missing(&mut missing, &sink) {
                    eprintln!(
                        "bigsound-daemon: output device '{sink}' is not connected; waiting for it"
                    );
                }
                return Ok(());
            }
        }
        let target = target.with_context(|| format!("output device '{sink}' is not connected"))?;
        // Move the current live link first, then leave a native PipeWire
        // metadata pin behind for subsequent reconnects/re-creations.
        move_output_stream(output.index, &sink)
            .with_context(|| format!("moving output to '{sink}'"))?;
        set_output_target(output_id, Some(target.index))
            .with_context(|| format!("pinning output to '{sink}'"))?;
        self.output_node_id.store(output_id, Ordering::Release);
        self.auto_pinned.store(!pinned, Ordering::Release);
        *self
            .missing_output
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        eprintln!(
            "bigsound-daemon: BigSound output routed to '{sink}' ({})",
            if pinned { "pinned" } else { "automatic" }
        );
        Ok(())
    }

    fn apply_profile_inner(&self, profile: &Profile) -> Result<()> {
        let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
        // Recover from a poisoned mutex instead of panicking — a panic
        // in any other handler shouldn't permanently disable the daemon.
        let previous = self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut snapshot = previous.clone();
        for (k, v) in &profile.params {
            snapshot.insert(k.clone(), *v);
        }
        // Commit the visible state only after PipeWire accepts the update.
        // A failed request must not be applied later by a background retry.
        let pushed = crossfade_mode(&self.node_id, previous[HRTF_MODE], snapshot[HRTF_MODE])
            .and_then(|()| push_cache_to_pipewire(&self.node_id, &snapshot));
        if let Err(update_error) = pushed {
            // A later batch can fail after earlier controls changed. Restore
            // the complete confirmed state before rejecting the profile.
            if let Err(rollback_error) = push_cache_to_pipewire(&self.node_id, &previous) {
                // Retry only the previous confirmed cache, never the rejected
                // profile, when the graph becomes available again.
                self.retry_push.store(true, Ordering::Release);
                bail!("profile update failed: {update_error}; restoring previous controls failed: {rollback_error}; confirmed controls will be retried");
            }
            return Err(update_error.context("profile update rejected; previous controls restored"));
        }
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        *self
            .active_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(profile.name.clone());
        Ok(())
    }

    fn set_control(&self, name: &str, value: f64) -> zbus::fdo::Result<()> {
        let _update = self.updates.lock().unwrap_or_else(|e| e.into_inner());
        let value = control_value(name, value).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter or value outside its finite range: '{name}'"
            ))
        })?;
        if name == HRTF_MODE {
            let previous = self.cache.lock().unwrap_or_else(|e| e.into_inner())[name];
            if let Err(e) = crossfade_mode(&self.node_id, previous, value) {
                // The mixers may hold gains between the two modes.
                self.retry_push.store(true, Ordering::Release);
                return Err(zbus::fdo::Error::Failed(e.to_string()));
            }
        }
        push_with_refresh(&self.node_id, &internal_values(name, value))
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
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
        self.apply_profile_inner(&profile)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    fn save_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        // Tight allowlist — alphanumeric, dash, underscore, space — so
        // Unicode lookalikes (∕, /, NUL bytes) can't smuggle in a path
        // separator. Caps profile-name length too so a malicious client
        // can't fill up disk via long filenames.
        let valid_name = valid_profile_name(name);
        if !valid_name {
            return Err(zbus::fdo::Error::InvalidArgs(
                "profile name must be 1..=64 ASCII chars: alphanumeric, '-', '_', or space".into(),
            ));
        }
        let cache = self
            .cache
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let profile = Profile {
            name: name.to_string(),
            description: "User-saved profile".to_string(),
            match_patterns: Vec::new(),
            params: cache.clone(),
            version: PROFILE_VERSION,
        };
        drop(cache);

        let dir = profiles_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| zbus::fdo::Error::Failed(format!("creating {}: {e}", dir.display())))?;
        let path = dir.join(format!("99-user-{name}.json"));
        let json = serde_json::to_string_pretty(&profile)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        atomic_write(&path, json.as_bytes(), true)
            .map_err(|e| zbus::fdo::Error::Failed(format!("writing {}: {e}", path.display())))?;

        // Refresh the in-memory profiles map.
        if let Ok(mut profiles) = self.profiles.lock() {
            profiles.insert(profile.name.clone(), profile);
        }
        Ok(())
    }

    fn delete_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        // Same allowlist as save_profile — defence in depth even though
        // the lookup is constrained to 99-user-<name>.json.
        let valid_name = valid_profile_name(name);
        if !valid_name {
            return Err(zbus::fdo::Error::InvalidArgs(
                "profile name must be 1..=64 ASCII chars: alphanumeric, '-', '_', or space".into(),
            ));
        }
        // Only delete user profiles (the `99-user-*.json` ones we write).
        let path = profiles_dir().join(format!("99-user-{name}.json"));
        if !path.exists() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "no user profile '{name}' (built-in profiles can't be deleted)"
            )));
        }
        std::fs::remove_file(&path)
            .map_err(|e| zbus::fdo::Error::Failed(format!("removing {}: {e}", path.display())))?;
        if let Ok(mut profiles) = self.profiles.lock() {
            profiles.remove(name);
        }
        Ok(())
    }

    fn set_output_device(&self, name: &str) -> zbus::fdo::Result<()> {
        let trimmed = name.trim();
        let new_target: Option<String> = if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("auto")
            || trimmed.eq_ignore_ascii_case("automatic")
        {
            None
        } else {
            // Light validation: a sink node.name is printable ASCII, never
            // our own virtual sink, and bounded so a hostile client can't
            // smuggle control chars into the metadata pod.
            if !routing::valid_sink_name(trimmed) {
                return Err(zbus::fdo::Error::InvalidArgs(format!(
                    "invalid sink name '{name}'"
                )));
            }
            Some(trimmed.to_string())
        };

        let previous_target = {
            let mut output_device = self.output_device.lock().unwrap_or_else(|e| e.into_inner());
            let previous = output_device.clone();
            *output_device = new_target.clone();
            previous
        };

        let apply_result = pulse::read().and_then(|graph| match &new_target {
            Some(_) => self.enforce_output_device(true, &graph),
            None => {
                // Switching to automatic: drop the manual pin, then route to
                // the most recently chosen connected output (if any).
                let out_id = graph
                    .output_stream()
                    .and_then(pulse::SinkInput::node_id)
                    .context("BigSound.output stream not found")?;
                set_output_target(out_id, None)?;
                self.output_node_id.store(out_id, Ordering::Release);
                self.auto_pinned.store(false, Ordering::Release);
                if let Err(e) = self.enforce_output_device(true, &graph) {
                    eprintln!("bigsound-daemon: automatic routing pending retry: {e:#}");
                }
                Ok(())
            }
        });

        if let Err(error) = apply_result {
            *self.output_device.lock().unwrap_or_else(|e| e.into_inner()) = previous_target;
            return Err(zbus::fdo::Error::Failed(error.to_string()));
        }

        save_output_device(&new_target).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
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
    /// The `Engine` property.
    #[serde(with = "zbus::as_variant")]
    engine: String,
    #[serde(with = "zbus::as_variant")]
    engine_detail: String,
    /// The BigSound node's runtime id; 0 while the sink is missing.
    #[serde(with = "zbus::as_variant")]
    node_id: u32,
    #[serde(with = "zbus::as_variant")]
    enabled: bool,
    /// The profile last applied; BigSound at start.
    #[serde(with = "zbus::as_variant")]
    profile: String,
    /// Some controls differ from `profile`.
    #[serde(with = "zbus::as_variant")]
    profile_modified: bool,
    #[serde(with = "zbus::as_variant")]
    profiles: Vec<String>,
    #[serde(with = "zbus::as_variant")]
    parameters: HashMap<String, f64>,
    /// `(node.name, description)` of the sinks BigSound can play through.
    #[serde(with = "zbus::as_variant")]
    devices: Vec<(String, String)>,
    /// The fixed output device; "" for automatic.
    #[serde(with = "zbus::as_variant")]
    output: String,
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

    async fn save_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.save_profile(&name)).await
    }

    async fn delete_profile(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.delete_profile(&name)).await
    }

    /// Choose the real sink BigSound's DSP output feeds. Pass "" / "auto"
    /// to return to automatic routing, or a sink `node.name` to pin it
    /// there (overrides session priority so a high-priority USB gadget
    /// can't steal the routing). The choice is persisted and re-asserted
    /// across filter-chain restarts.
    async fn set_output_device(&self, name: String) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| inner.set_output_device(&name)).await
    }

    /// Turn processing on or off. Off makes the device BigSound was playing
    /// through the system output; on makes BigSound the system output.
    async fn set_enabled(&self, enabled: bool) -> zbus::fdo::Result<()> {
        offload(&self.inner, move |inner| {
            inner
                .set_enabled(enabled)
                .map_err(|e| zbus::fdo::Error::Failed(format!("{e:#}")))
        })
        .await
    }

    fn get(&self, name: &str) -> zbus::fdo::Result<f64> {
        if resolve_internal(name).is_none() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "unknown parameter '{name}'"
            )));
        }
        let cache = self
            .inner
            .cache
            .lock()
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        cache
            .get(name)
            .copied()
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("'{name}' missing from cache")))
    }

    fn list(&self) -> zbus::fdo::Result<Vec<String>> {
        Ok(PARAMS.iter().map(|(name, _, _)| name.to_string()).collect())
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

    /// Real output sinks BigSound can be routed through, as
    /// `(node.name, description)` pairs. The GUI uses `node.name` as the
    /// `SetOutputDevice` argument and shows `description` to the user.
    fn list_output_devices(&self) -> Vec<(String, String)> {
        self.inner
            .devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn get_state(&self) -> State {
        self.inner.state()
    }

    /// `GetState` would answer differently than before this signal.
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The currently chosen output device (`node.name`), or "" for
    /// automatic (last selected connected output, else WirePlumber priority).
    fn get_output_device(&self) -> zbus::fdo::Result<String> {
        Ok(self
            .inner
            .output_device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default())
    }

    /// Whether BigSound processes system audio.
    fn get_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Acquire)
    }

    /// `running`, `starting`, `failed`, `masked` or `missing`: the state of
    /// bigsound-filter-chain.service.
    #[zbus(property)]
    fn engine(&self) -> String {
        self.inner
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            .as_str()
            .to_string()
    }

    /// Why the engine is failed or missing, in systemd's terms.
    #[zbus(property)]
    fn engine_detail(&self) -> String {
        self.inner
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detail
            .clone()
    }

    /// Start bigsound-filter-chain.service, clearing an earlier failure.
    async fn start_engine(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let masked = self
            .inner
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            == Engine::Masked;
        if masked {
            return Err(zbus::fdo::Error::Failed(format!(
                "{} is masked; unmask it with: systemctl --user unmask {}",
                engine::UNIT,
                engine::UNIT
            )));
        }
        engine::start(conn)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(format!("starting {}: {e}", engine::UNIT)))
    }

    #[zbus(property)]
    fn node_id(&self) -> u32 {
        self.inner.node_id.load(Ordering::Acquire)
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

enum Event {
    /// Something in the audio graph or the engine changed.
    Changed,
    /// The user chose this sink in the sound menu.
    MenuChoice(String),
}

/// Handle events in order, coalescing those that arrive together into one
/// reconcile. Menu choices are handled one by one: a quick "speaker, then
/// BigSound" must end on BigSound.
fn follow_events(inner: &ServiceInner, events: &Receiver<Event>) {
    let handle = |event| {
        if let Event::MenuChoice(name) = event {
            inner.handle_sound_menu_choice(&name);
        }
    };
    while let Ok(first) = events.recv() {
        let deadline = Instant::now() + COALESCE;
        handle(first);
        loop {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => handle(event),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        inner.reconcile();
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

/// Announce state changes: `StateChanged` whenever `GetState` would answer
/// differently, and the engine properties when they change.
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
        let engine_changed = last.as_ref().is_none_or(|last| {
            last.engine != state.engine || last.engine_detail != state.engine_detail
        });
        let announced = zbus::block_on(async {
            if engine_changed {
                let service = iface.get().await;
                service.engine_changed(iface.signal_emitter()).await?;
                service
                    .engine_detail_changed(iface.signal_emitter())
                    .await?;
            }
            BigSoundService::state_changed(iface.signal_emitter()).await
        });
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
    let (wake, wakes) = mpsc::sync_channel(1);
    let (save, saves) = mpsc::sync_channel(1);
    let inner = Arc::new(ServiceInner::new(wake, save));
    eprintln!(
        "bigsound-daemon: loaded {} profile(s); user directory {}",
        inner
            .profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        profiles_dir().display()
    );
    let (events, received): (Sender<Event>, _) = mpsc::channel();
    {
        let events = events.clone();
        spawn("bigsound-pulse", move || {
            follow_lines(
                || {
                    let mut command = tool("pactl");
                    command.args(["-f", "json", "subscribe"]);
                    command
                },
                |line| {
                    if line.is_empty() || pulse::relevant_event(line) {
                        let _ = events.send(Event::Changed);
                    }
                },
            )
        })?;
    }
    // The sound-menu choice is metadata, which the Pulse events don't
    // carry. `stdbuf` keeps pw-metadata line-buffered through the pipe.
    {
        let events = events.clone();
        spawn("bigsound-outputs", move || {
            follow_lines(
                || {
                    let mut command = tool("stdbuf");
                    command.args(["-oL", "pw-metadata", "--monitor", "--name", "default"]);
                    command
                },
                |line| {
                    if let Some(name) = routing::configured_sink_from_metadata_line(line) {
                        let _ = events.send(Event::MenuChoice(name));
                    }
                },
            )
        })?;
    }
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

    let service = BigSoundService {
        inner: Arc::clone(&inner),
    };
    // D-Bus is served before the engine runs, so clients can show its state.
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
        {
            let inner = Arc::clone(&inner);
            spawn("bigsound-announce", move || {
                announce_changes(&inner, &iface, &wakes)
            })?;
        }
        inner.changed();
        engine::watch(&conn, |status| {
            eprintln!(
                "bigsound-daemon: audio engine {} {}",
                status.engine.as_str(),
                status.detail
            );
            *inner.engine.lock().unwrap_or_else(|e| e.into_inner()) = status;
            inner.changed();
            let _ = events.send(Event::Changed);
            std::future::ready(())
        })
        .await;
        std::future::pending::<Result<()>>().await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_output_with_object_serial_as_spa_id() {
        let updates = output_target_metadata(Some(901));

        assert_eq!(
            updates,
            [
                MetadataUpdate {
                    key: "target.object",
                    value: Some("901".to_string()),
                    value_type: "Spa:Id"
                },
                MetadataUpdate {
                    key: "target.node",
                    value: None,
                    value_type: "Spa:Id"
                }
            ]
        );
    }

    #[test]
    fn automatic_output_clears_current_and_legacy_targets() {
        let updates = output_target_metadata(None);

        assert!(updates.iter().all(|update| update.value.is_none()));
        assert_eq!(updates[0].key, "target.object");
        assert_eq!(updates[1].key, "target.node");
    }

    #[test]
    fn bundled_profiles_and_defaults_obey_control_ranges() {
        for (name, _, default) in PARAMS {
            assert_eq!(control_value(name, *default), Some(*default), "{name}");
        }
        for entry in
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/data/profiles")).unwrap()
        {
            let profile: Profile =
                serde_json::from_slice(&std::fs::read(entry.unwrap().path()).unwrap()).unwrap();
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

    #[test]
    fn bluetooth_headphones_get_headphone_profile() {
        let profiles: HashMap<String, Profile> =
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/data/profiles"))
                .unwrap()
                .map(|entry| {
                    let profile: Profile =
                        serde_json::from_slice(&std::fs::read(entry.unwrap().path()).unwrap())
                            .unwrap();
                    (profile.name.clone(), profile)
                })
                .collect();
        let matched = |id: &str| find_matching_profile(&profiles, id).map(|p| p.name.as_str());
        assert_eq!(
            matched("headphone@bluez_output.AA_BB.1"),
            Some("Headphones")
        );
        assert_eq!(matched("headset@bluez_output.AA_BB.1"), Some("Headphones"));
        assert_eq!(matched("speaker@bluez_output.AA_BB.1"), Some("Bluetooth"));
        assert_eq!(matched("computer@bluez_output.AA_BB.1"), Some("Bluetooth"));
        assert_eq!(matched("bluez_output.AA_BB.1"), Some("Bluetooth"));
        assert_eq!(
            matched("internal@alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-speaker"),
            Some("Laptop Speaker")
        );
    }

    #[test]
    fn invalid_controls_and_profile_paths_are_rejected() {
        for value in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert_eq!(control_value("bigloud:amount", value), None);
        }
        assert_eq!(control_value("unknown", 0.5), None);
        for name in ["", " ", "../private", "a/b", "a\\b", "a\n", "a∕b"] {
            assert!(!valid_profile_name(name));
        }
        assert!(valid_profile_name("My Mix-2_"));
        assert!(!valid_profile_name(&"a".repeat(65)));
    }

    #[test]
    fn loaded_profile_drops_out_of_range_and_unknown_values() {
        let mut profile = Profile {
            name: "test".into(),
            description: String::new(),
            match_patterns: vec![],
            version: 0,
            params: [
                ("bigbass:mix".into(), 0.2),
                ("bigcross:amount".into(), 99.0),
                ("unknown".into(), 0.3),
                ("bigloud:mix".into(), f64::NAN),
            ]
            .into(),
        };
        sanitise_profile(&mut profile, std::path::Path::new("fixture.json"));
        assert_eq!(profile.params.len(), 1);
        assert_eq!(profile.params["bigbass:mix"], 0.2);
    }

    #[test]
    fn saved_total_crossfeed_delay_becomes_extra_delay() {
        let mut profile = Profile {
            name: "Mine".into(),
            description: String::new(),
            match_patterns: vec![],
            version: 0,
            params: [
                ("bigcross:delay_us".into(), 280.0),
                ("bigcross:cutoff_hz".into(), 700.0),
            ]
            .into(),
        };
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
        assert_eq!(
            internal_values("bigeq:low", -12.0),
            [("eq_low_l:Gain", -12.0), ("eq_low_r:Gain", -12.0)]
        );
        assert_eq!(control_value("bigeq:6k", 12.5), None);
    }

    #[test]
    fn old_saved_profile_plays_dry_and_flat() {
        let mut profile = Profile {
            name: "Mine".into(),
            description: String::new(),
            match_patterns: vec![],
            version: 1,
            params: [("bigloud:amount".into(), 0.7)].into(),
        };
        migrate_spatial_defaults(&mut profile);
        assert_eq!(profile.params.len(), 8);
        assert_eq!(profile.params[HRTF_MODE], 0.0);
        assert_eq!(profile.params["bigeq:high"], 0.0);
        assert_eq!(profile.params["bigloud:amount"], 0.7);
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
    fn profile_batches_fit_legacy_pod_buffer_and_keep_stereo_pairs_together() {
        let cache: HashMap<_, _> = PARAMS
            .iter()
            .map(|(name, _, value)| (name.to_string(), *value))
            .collect();
        let batches = cached_control_batches(&cache);
        assert_eq!(batches.len(), 3);
        assert_eq!(
            batches.iter().map(Vec::len).sum::<usize>(),
            PARAMS
                .iter()
                .map(|(_, internals, _)| internals.len())
                .sum::<usize>()
        );
        for batch in &batches {
            // Conservative SPA object/struct header plus padded String and
            // numeric PODs. Numeric PODs need at most sixteen bytes.
            let encoded_bound = 64
                + batch
                    .iter()
                    .map(|(name, _)| 8 + (name.len() + 1).div_ceil(8) * 8 + 16)
                    .sum::<usize>();
            assert!(encoded_bound <= 1024);
            control_pod(batch).unwrap();
        }
        for (_, internals, _) in PARAMS {
            assert!(batches.iter().any(|batch| internals
                .iter()
                .all(|name| batch.iter().any(|(actual, _)| actual == name))));
        }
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
