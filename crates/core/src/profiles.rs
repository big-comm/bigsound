//! Profiles: named bundles of control values, loaded from the system and
//! user directories, their format versions, and what a device plays.

use crate::adjustments;
use crate::controls::{
    AZIMUTH, ELEVATION, FIXED_RELEASE, HRTF_AMOUNT, HRTF_MODE, LIMITER, PARAMS, control_value,
};
use crate::correction::Corrections;
use crate::head_model::Hrtf;
use crate::redact::warn;
use crate::state_files::{load_state, user_profiles_dir};
use big_bass::control::hrtf;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// What a profile is tuned for. `Studio` is Studio Reference, every module
/// neutral inside the graph; `Original` is Original sound, no graph at all
/// (see [`ORIGINAL`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// A laptop's own speakers.
    Notebook,
    /// Headphones.
    #[serde(rename = "fones")]
    Headphones,
    /// A Bluetooth output.
    Bluetooth,
    /// A TV or monitor over HDMI.
    Tv,
    /// Speakers in general: BigSound's own profile.
    #[serde(rename = "caixas")]
    Speakers,
    /// Studio Reference.
    #[serde(rename = "neutro")]
    Studio,
    /// Original sound.
    Original,
}

impl Target {
    /// The bundled profile tuned for this target.
    pub const fn bundled_profile(self) -> &'static str {
        match self {
            Target::Notebook => "Laptop Speaker",
            Target::Headphones => "Headphones",
            Target::Bluetooth => "Bluetooth",
            Target::Tv => "HDMI / TV",
            Target::Speakers => "BigSound",
            Target::Studio => "Studio Reference",
            Target::Original => ORIGINAL,
        }
    }
}

/// Original sound: the profile of a device whose converter carries no
/// BigSound graph, so it plays the sound as it comes, bit for bit. A
/// Bluetooth output keeps a graph of the limiter alone (see
/// `bigsound.device-caps` in the WirePlumber configuration). Built in
/// rather than read from a file: it holds nothing to tune, and no
/// file may stand for it.
pub const ORIGINAL: &str = "original";

/// Studio Reference as the package installs it: its controls, every module
/// neutral and the limiter off, are the ones Original sound reports.
const STUDIO_REFERENCE: &str = include_str!("../data/profiles/50-studio-reference.json");

/// The Original sound profile (see [`ORIGINAL`]).
pub(crate) fn original_profile() -> Profile {
    let neutral: Profile =
        serde_json::from_str(STUDIO_REFERENCE).expect("the bundled Studio Reference parses");
    Profile {
        name: ORIGINAL.to_string(),
        description: "The original sound: no BigSound graph on the device, so nothing is added \
                      and nothing is delayed. A Bluetooth output keeps only the limiter its \
                      codecs need."
            .to_string(),
        base: Some(Target::Original),
        params: neutral.params,
        hrtf: Hrtf::default(),
        version: PROFILE_VERSION,
        preset: None,
    }
}

/// Profile = a named bundle of parameter values. Which one Automatic plays
/// on a device is the WirePlumber configuration's `bigsound.rules`; the
/// `match_patterns` and `priority` of older files are not read.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    /// The name it is listed and chosen by, unique among profiles.
    pub name: String,
    /// What it is for, in the profile list.
    #[serde(default)]
    pub description: String,
    /// The target the profile is tuned for; a preset's is the one in use
    /// when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Target>,
    /// The value of each public control, by name.
    pub params: HashMap<String, f64>,
    /// Absent in profiles that predate it: the KU100.
    #[serde(default)]
    pub hrtf: Hrtf,
    /// The format a preset was saved in; read as [`PROFILE_VERSION`] for
    /// the other profiles.
    #[serde(default)]
    pub version: u32,
    /// The file of a user preset, which SaveProfile, ImportProfile and
    /// RenameProfile write and DeleteProfile removes; `None` for the others.
    #[serde(skip)]
    pub preset: Option<PathBuf>,
}

/// Version 1: `bigcross:delay_us` is the delay added to the head-shadow
/// filter's own; before, it was the total delay (100..500 µs).
/// Version 2: profiles hold the HRTF mode and the equalizer.
/// Version 3: profiles hold the limiter release.
/// Version 4: profiles hold whether the limiter is on.
/// Version 5: profiles name their target in `base`.
/// Version 6: profiles name their head model in `hrtf`.
/// Version 7: the head model may be a SOFA file, `hrtf.sofa`.
/// Version 8: profiles hold the HRTF amount and the speakers' angle.
pub const PROFILE_VERSION: u32 = 8;

/// The azimuth HRTF `mode` played at before the angle was a control:
/// Natural's 30° or Intense's 47°; `None` while the stage is off.
pub(crate) fn legacy_azimuth(mode: f64) -> Option<f64> {
    if mode == 1.0 {
        Some(hrtf::NATURAL_AZIMUTH)
    } else if mode == 2.0 {
        Some(hrtf::INTENSE_AZIMUTH)
    } else {
        None
    }
}

/// Profiles saved before version 8 play the whole HRTF path with the
/// speakers where their voicing had them, on the horizon.
pub(crate) fn migrate_hrtf_angle(profile: &mut Profile) {
    let mode = profile.params.get(HRTF_MODE).copied().unwrap_or(0.0);
    let azimuth = legacy_azimuth(mode).unwrap_or(hrtf::AZIMUTH.default);
    for (name, value) in [(AZIMUTH, azimuth), (ELEVATION, 0.0), (HRTF_AMOUNT, 1.0)] {
        profile.params.entry(name.to_string()).or_insert(value);
    }
}

/// Read a total crossfeed delay as the delay the filter does not already
/// give: the one-pole low-pass at `cutoff_hz` delays by 1/(2π·fc).
pub(crate) fn migrate_crossfeed_delay(profile: &mut Profile) {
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
pub(crate) fn migrate_spatial_defaults(profile: &mut Profile) {
    profile.params.entry(HRTF_MODE.to_string()).or_insert(0.0);
    for (name, _, control) in PARAMS {
        if name.starts_with("bigeq:") {
            profile
                .params
                .entry(name.to_string())
                .or_insert(control.default);
        }
    }
}

/// Bring a profile SaveProfile wrote to [`PROFILE_VERSION`].
pub(crate) fn migrate_saved_profile(profile: &mut Profile) {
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
        profile.params.entry(LIMITER.to_string()).or_insert(1.0);
    }
    // The target in use was not recorded: the general one.
    if profile.version < 5 {
        profile.base = profile.base.or(Some(Target::Speakers));
    }
    if profile.version < 8 {
        migrate_hrtf_angle(profile);
    }
    profile.version = PROFILE_VERSION;
}

/// The controls in `cache` that `profile` sets differently or not at all.
pub fn changes_from(cache: &HashMap<String, f64>, profile: &Profile) -> BTreeMap<String, f64> {
    cache
        .iter()
        .filter(|(name, value)| profile.params.get(*name) != Some(*value))
        .map(|(name, value)| (name.clone(), *value))
        .collect()
}

pub(crate) const SYSTEM_PROFILES_DIR: &str = "/usr/share/bigsound/profiles";

/// The largest profile file read; a preset file adds its SOFA file to it.
pub(crate) const PROFILE_FILE_LIMIT: usize = 64 * 1024;

/// Profile files read from one directory; the others are left out, which
/// is logged.
pub(crate) const DIRECTORY_LIMIT: usize = 1024;

/// The longest profile name listed, in bytes: 64 characters of four bytes,
/// the most a save writes (see [`crate::presets::check_preset_name`]).
const NAME_BYTES_LIMIT: usize = 256;

/// Whether a profile file's `name` is listed: every name a save or rename
/// writes, and the names older releases and hand-written files hold, which
/// may be longer or keep surrounding spaces.
pub(crate) fn listable_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= NAME_BYTES_LIMIT && !name.chars().any(char::is_control)
}

/// Drop any `params` key that doesn't appear in the canonical PARAMS
/// list, and reject keys that obviously look hostile (control chars,
/// excessively long). Loaded profiles can come from anywhere on disk,
/// validating them up front means a malformed or malicious file just
/// becomes a no-op instead of triggering odd behavior later in the
/// chain. Drops are logged so the user sees why a key was ignored, and
/// returned.
pub(crate) fn sanitize_profile(profile: &mut Profile, source: &std::path::Path) -> Vec<String> {
    let mut dropped = Vec::new();
    profile.params.retain(|k, v| {
        let value = (!k.is_empty() && k.len() <= 64 && k.chars().all(|c| c.is_ascii_graphic()))
            .then(|| control_value(k, *v))
            .flatten();
        match value {
            Some(value) => *v = value,
            None => {
                warn(&format!(
                    "dropping unknown/malformed param {k:?} from {}",
                    source.display()
                ));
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
pub fn load_profiles() -> HashMap<String, Profile> {
    let mut map = HashMap::new();

    // System profiles first (so user copies override them on conflict).
    let user_dir = user_profiles_dir();
    for source in [PathBuf::from(SYSTEM_PROFILES_DIR), user_dir.clone()] {
        for path in profile_files(&source) {
            let read = load_state(&path, PROFILE_FILE_LIMIT, |bytes| {
                serde_json::from_slice::<Profile>(bytes)
            });
            let Some(mut p) = read else {
                continue;
            };
            if !listable_name(&p.name) {
                warn(&format!(
                    "ignoring {}: its name is empty or only spaces, longer than {NAME_BYTES_LIMIT} bytes \
                     or has control characters",
                    path.display()
                ));
                continue;
            }
            let saved_by_user = source == user_dir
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
            sanitize_profile(&mut p, &path);
            p.hrtf.model = p.hrtf.model.or_default(&path);
            map.insert(p.name.clone(), p);
        }
    }
    // Last, so no file takes the name of the device without a graph.
    map.insert(ORIGINAL.to_string(), original_profile());
    map
}

/// The `*.json` files in `dir`, by name, at most [`DIRECTORY_LIMIT`].
fn profile_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            warn(&format!("listing {}: {e}", dir.display()));
            return Vec::new();
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    paths.sort();
    if paths.len() > DIRECTORY_LIMIT {
        warn(&format!(
            "{}: reading the first {DIRECTORY_LIMIT} of {} profiles",
            dir.display(),
            paths.len()
        ));
        paths.truncate(DIRECTORY_LIMIT);
    }
    paths
}

/// `base` as a device with `corrections` plays it: while a headphone
/// correction is on, without the profile's own equalizer curve, so the
/// headphones are not corrected twice. The controls the person changed on
/// the device go over it.
pub(crate) fn corrected_base(base: &Profile, corrections: &Corrections) -> Profile {
    let mut profile = base.clone();
    if corrections.headphone_playing().is_some() {
        for (name, _, control) in PARAMS {
            if name.starts_with("bigeq:") {
                profile.params.insert((*name).to_string(), control.default);
            }
        }
    }
    profile
}

/// What a device remembered as `entry` plays, and whether the person chose
/// it: the profile chosen with the controls they changed, or `automatic`
/// with the controls changed on it, each as its corrections have it (see
/// `corrected_base`). A chosen profile that is gone, or changes made on
/// an automatic choice other than Automatic's current one, leave
/// `automatic` as it is.
pub fn restore(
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
        return (corrected_base(automatic, &entry.corrections), false);
    };
    let mut profile = corrected_base(base, &entry.corrections);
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

/// What the device remembered as `entry` plays, and whether the person
/// chose it (see [`restore`]), with `automatic` the profile Automatic
/// picks for it as `processing.lua` tells it. Until the script names one,
/// the pick is taken to be the profile Automatic played there last, else
/// BigSound. `None` when not even BigSound is there.
pub fn playing(
    profiles: &HashMap<String, Profile>,
    entry: Option<&adjustments::Adjustment>,
    automatic: Option<&str>,
) -> Option<(Profile, bool)> {
    let last = entry
        .filter(|entry| entry.chosen != Some(true))
        .map(|entry| entry.profile.as_str());
    let automatic = automatic
        .or(last)
        .and_then(|name| profiles.get(name))
        .or_else(|| profiles.get(Target::Speakers.bundled_profile()))?;
    Some(restore(profiles, entry, automatic))
}

/// What device `device` remembers when it plays `played`, the profile
/// `base` with the controls and head model it plays now, `chosen` by the
/// person or not: only what differs from `base` (see [`changes_from`]).
pub fn adjustment(
    device: &str,
    played: &Profile,
    base: &Profile,
    chosen: bool,
) -> adjustments::Adjustment {
    let model = &played.hrtf.model;
    adjustments::Adjustment {
        device: device.to_string(),
        profile: base.name.clone(),
        changes: changes_from(&played.params, base),
        head_model: (*model != base.hrtf.model).then(|| model.clone()),
        chosen: Some(chosen),
        corrections: crate::correction::Corrections::default(),
    }
}

/// The profiles in `data/profiles`, as the package installs them, and Original
/// original.
#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "kept: the profiles the repository holds, for tests"
)]
pub(crate) fn bundled_profiles() -> HashMap<String, Profile> {
    std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/data/profiles"))
        .unwrap()
        .map(|entry| {
            let profile: Profile =
                serde_json::from_slice(&std::fs::read(entry.unwrap().path()).unwrap()).unwrap();
            (profile.name.clone(), profile)
        })
        .chain([(ORIGINAL.to_string(), original_profile())])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::depth;
    use crate::head_model::KEMAR;

    /// The first files of a directory by name, up to the limit; the rest
    /// are left out.
    #[test]
    fn profile_files_bounded_per_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let name = |n: usize| format!("{n:04}.json");
        for n in 0..=DIRECTORY_LIMIT {
            std::fs::write(dir.join(name(n)), b"{}").unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let read = profile_files(dir);
        assert_eq!(read.len(), DIRECTORY_LIMIT);
        assert_eq!(read.first(), Some(&dir.join(name(0))));
        assert_eq!(read.last(), Some(&dir.join(name(DIRECTORY_LIMIT - 1))));
    }

    #[test]
    fn bundled_profiles_and_defaults_obey_control_ranges() {
        for (name, _, control) in PARAMS {
            assert_eq!(
                control_value(name, control.default),
                Some(control.default),
                "{name}"
            );
        }
        for profile in bundled_profiles().into_values() {
            assert!(listable_name(&profile.name));
            assert_eq!(profile.params.len(), PARAMS.len());
            for (name, value) in &profile.params {
                assert_eq!(
                    control_value(name, *value),
                    Some(*value),
                    "{}: {name}",
                    profile.name
                );
            }
            if profile.name == "BigSound" {
                for (name, _, control) in PARAMS {
                    assert_eq!(profile.params[*name], control.default, "{name}");
                }
            }
        }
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
                (Some(Target::Speakers), "BigSound"),
                (Some(Target::Bluetooth), "Bluetooth"),
                (Some(Target::Tv), "HDMI / TV"),
                (Some(Target::Headphones), "Headphones"),
                (Some(Target::Notebook), "Laptop Speaker"),
                (Some(Target::Studio), "Studio Reference"),
                (Some(Target::Original), "original"),
            ]
        );
        for profile in profiles.values() {
            let wanted = if matches!(profile.base, Some(Target::Studio | Target::Original)) {
                0.0
            } else {
                2.0
            };
            assert_eq!(depth(&profile.params), wanted, "{}", profile.name);
            let base = profile.base.unwrap();
            assert_eq!(base.bundled_profile(), profile.name, "{base:?}");
        }
    }

    fn profile(name: &str, version: u32, params: &[(&str, f64)]) -> Profile {
        Profile {
            name: name.into(),
            description: String::new(),
            base: None,
            params: params.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
            hrtf: Hrtf::default(),
            version,
            preset: None,
        }
    }

    /// Choices saved before Original sound keep meaning what they meant: a
    /// device the person set to Studio Reference plays Studio Reference, in
    /// the graph; Original sound is a choice of its own.
    #[test]
    fn saved_neutral_choice_stays_studio_reference() {
        let profiles = bundled_profiles();
        let automatic = &profiles["BigSound"];
        let saved = br#"{"version": 3, "devices": [
            {"device": "alsa_output.usb-Interface-00.analog-stereo",
             "profile": "Studio Reference", "changes": {}, "chosen": true},
            {"device": "alsa_output.pci-0000_00_1f.3.analog-stereo",
             "profile": "Studio Reference", "changes": {"bigeq:1k": 2.0}},
            {"device": "bluez_output.AA_BB.1", "profile": "original", "changes": {},
             "chosen": true}]}"#;
        let saved = adjustments::Adjustments::parse(saved).unwrap();
        for (device, expected) in [
            (
                "alsa_output.usb-Interface-00.analog-stereo",
                "Studio Reference",
            ),
            (
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
                "Studio Reference",
            ),
            ("bluez_output.AA_BB.1", ORIGINAL),
        ] {
            let (profile, chosen) = restore(&profiles, saved.get(device), automatic);
            assert_eq!(
                (profile.name.as_str(), chosen),
                (expected, true),
                "{device}"
            );
        }
        let neutral = &profiles["Studio Reference"].params;
        assert_eq!(&profiles[ORIGINAL].params, neutral);
        assert_eq!(profiles[ORIGINAL].params[LIMITER], 0.0);
    }

    #[test]
    fn restore_drops_invalid_saved_changes() {
        let profiles = bundled_profiles();
        let automatic = &profiles["BigSound"];
        let entry = adjustments::Adjustment {
            device: "alsa_output.usb".into(),
            profile: "BigSound".into(),
            changes: [
                ("bigbass:mix".to_string(), 0.05),
                // The range of the release is 5..=200 ms.
                ("bigloud:release_ms".to_string(), 500.0),
                ("bigeq:low".to_string(), f64::NAN),
                ("bigloud:mystery".to_string(), 1.0),
            ]
            .into(),
            head_model: None,
            chosen: Some(false),
            ..Default::default()
        };
        let (profile, chosen) = restore(&profiles, Some(&entry), automatic);
        assert!(!chosen);
        let mut wanted = automatic.params.clone();
        wanted.insert("bigbass:mix".into(), 0.05);
        assert_eq!(profile.params, wanted);
    }

    /// While a headphone correction is on, the profile plays without its
    /// equalizer curve; a band the person set on the device still plays.
    #[test]
    fn headphone_correction_turns_curve_off() {
        use crate::correction::{Corrections, Headphone};
        let profiles = bundled_profiles();
        let headphones = &profiles["Headphones"];
        let mut entry = adjustments::Adjustment {
            device: "alsa_output.pci::analog-output-headphones".into(),
            profile: "Headphones".into(),
            changes: [("bigeq:1k".to_string(), -2.0)].into(),
            chosen: Some(false),
            ..Default::default()
        };
        let bands = |profile: &Profile| {
            [
                "bigeq:low",
                "bigeq:300",
                "bigeq:1k",
                "bigeq:3k",
                "bigeq:6k",
                "bigeq:high",
            ]
            .map(|band| profile.params[band])
        };
        let (curve, _) = restore(&profiles, Some(&entry), headphones);
        assert_eq!(bands(&curve), [-3.0, 2.0, -2.0, 1.5, 0.0, 0.0]);
        entry.corrections = Corrections {
            headphone: Some(Headphone {
                name: "HD 600".into(),
                preamp_db: -6.0,
                filters: Vec::new(),
                off: false,
            }),
            hearing: None,
        };
        let (corrected, _) = restore(&profiles, Some(&entry), headphones);
        assert_eq!(bands(&corrected), [0.0, 0.0, -2.0, 0.0, 0.0, 0.0]);
        // What the device remembers from what it plays keeps only the
        // person's band.
        let base = corrected_base(headphones, &entry.corrections);
        let remembered = adjustment(&entry.device, &corrected, &base, false);
        assert_eq!(remembered.changes, entry.changes);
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
            ..Default::default()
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
            // Automatic with the person's changes.
            (
                Some(entry("Bluetooth", Some(false))),
                ("Bluetooth", 0.05, false),
            ),
            // Changes made on what Automatic picked before: not carried over.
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
    fn loading_drops_invalid_controls() {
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
        let dropped = sanitize_profile(&mut profile, std::path::Path::new("fixture.json"));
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
        assert_eq!(current.params["bigloud:release_ms"], 10.0);
        assert!(!current.params.contains_key("bigloud:limiter"));
    }

    /// A version 7 preset, from before the amount and the angle, plays as
    /// it did: Natural at 30°, Intense at 47°, on the horizon, the whole
    /// HRTF path. A version 8 one keeps what it states.
    #[test]
    fn version_seven_profile_keeps_its_sound() {
        let text = |mode: f64| {
            format!(
                r#"{{"name": "Mine", "version": 7, "base": "fones",
                    "params": {{"bighrtf:mode": {mode}, "bigloud:amount": 0.7}}}}"#
            )
        };
        for (mode, azimuth) in [(0.0, 47.0), (1.0, 30.0), (2.0, 47.0)] {
            let mut old: Profile = serde_json::from_str(&text(mode)).unwrap();
            migrate_saved_profile(&mut old);
            assert_eq!(old.version, PROFILE_VERSION);
            let hrtf: Vec<f64> = [HRTF_MODE, HRTF_AMOUNT, AZIMUTH, ELEVATION]
                .iter()
                .map(|name| old.params[*name])
                .collect();
            assert_eq!(hrtf, [mode, 1.0, azimuth, 0.0], "mode {mode}");
            assert_eq!(old.params["bigloud:amount"], 0.7);
        }
        let mut current = profile(
            "Mine",
            8,
            &[(HRTF_MODE, 1.0), (HRTF_AMOUNT, 0.5), (AZIMUTH, 60.0)],
        );
        migrate_saved_profile(&mut current);
        assert_eq!(current.params.len(), 3);
        assert_eq!(current.params[AZIMUTH], 60.0);
    }

    #[test]
    fn saved_profile_gains_a_base() {
        let mut old = profile("Mine", 4, &[]);
        migrate_saved_profile(&mut old);
        assert_eq!(
            (old.base, old.version),
            (Some(Target::Speakers), PROFILE_VERSION)
        );
        let mut current = Profile {
            base: Some(Target::Headphones),
            ..profile("Mine", 5, &[])
        };
        migrate_saved_profile(&mut current);
        assert_eq!(current.base, Some(Target::Headphones));
        // Written and read back, a preset keeps its name and base.
        let json = serde_json::to_string(&current).unwrap();
        assert!(json.contains("\"base\":\"fones\"") && !json.contains("preset"));
        let read: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!((read.name, read.base), (current.name, current.base));
    }
}
