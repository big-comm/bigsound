//! Every change the command line and the window make to the person's
//! state. Each function changes [`Files`] as they were read under the lock,
//! given the profiles there and `runtime`, the entries of the
//! [`METADATA`](crate::metadata::METADATA) metadata as read when acting
//! (`None` while WirePlumber does not run BigSound's configuration): the
//! caller runs it inside [`crate::state_files::write`] and publishes the
//! mirror it leaves (see [`crate::metadata::mirror_writes`]).

use crate::adjustments::{Output, SYNC_MS, TOGETHER_LIMIT, valid_output_name};
use crate::controls::{AZIMUTH, DEPTH, ELEVATION, control_value, depth_controls, with_defaults};
use crate::correction::{Corrections, Headphone};
use crate::head_model::{HeadModel, Hrtf};
use crate::metadata::{Entries, Listening, choice_entry, entry_key};
use crate::presets::{
    PRESETS_LIMIT, after_deleting, check_preset_name, new_preset_path, parse_preset, preset_file,
    unique_name,
};
use crate::profiles::{
    ORIGINAL, PROFILE_VERSION, Profile, adjustment, corrected_base, original_profile, playing,
};
use crate::state_files::{Files, VOICE_PROGRAMS_LIMIT, user_profiles_dir, valid_voice_program};
use crate::{Error, heads};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Every profile by name, bundled ones and user presets (see
/// [`crate::profiles::load_profiles`]).
pub type Profiles = HashMap<String, Profile>;

/// What the device in use plays.
#[derive(Clone, Debug)]
pub struct Playing {
    /// Its key, as `listening` names it and the files remember it.
    pub key: String,
    /// The profile it plays, with every control and the head model as it
    /// plays them.
    pub profile: Profile,
    /// The person chose `profile`; `false` while it plays what Automatic
    /// picks.
    pub chosen: bool,
}

/// What the device `listening` tells of plays, as `files` remember it (see
/// [`playing`]); `None` without one.
pub fn playing_now(
    files: &Files,
    profiles: &Profiles,
    listening: Option<&Listening>,
) -> Option<Playing> {
    let listening = listening?;
    let entry = files.adjustments.get(&listening.key);
    let (mut profile, chosen) = playing(profiles, entry, listening.automatic.as_deref())?;
    profile.params = with_defaults(&profile.params);
    Some(Playing {
        key: listening.key.clone(),
        profile,
        chosen,
    })
}

/// What the device in use plays, or why there is none to change:
/// [`Error::NotLoaded`] without BigSound's runtime metadata,
/// [`Error::NoDevice`] while it tells of no device.
///
/// # Errors
///
/// Those above.
pub fn in_use(
    files: &Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
) -> Result<Playing, Error> {
    let runtime = runtime.ok_or(Error::NotLoaded)?;
    playing_now(files, profiles, Listening::told(runtime).as_ref()).ok_or(Error::NoDevice)
}

/// `model`, or the first model when it is a SOFA file whose sets are not
/// built: choosing it builds them (see [`head_model`]), and so does `bigsound
/// sync`; rendering an entry does not. What a device's entry plays.
pub fn playable(model: &HeadModel) -> HeadModel {
    match model {
        HeadModel::Own { sofa } if !heads::has_sets(&sofa.sha256) => {
            crate::redact::warn(&format!(
                "head model '{}' has no impulse responses built yet; its device plays \
                 the first model until it is chosen again or WirePlumber restarts, \
                 which builds them",
                sofa.name
            ));
            HeadModel::default()
        }
        model => model.clone(),
    }
}

/// Remember that the device in use plays `played`, chosen or not.
fn remember(
    files: &mut Files,
    profiles: &Profiles,
    key: &str,
    played: &Profile,
    chosen: bool,
) -> Result<(), Error> {
    let base = profiles
        .get(&played.name)
        .ok_or_else(|| Error::Failed(format!("profile '{}' is gone", played.name)))?;
    let corrections = files
        .adjustments
        .get(key)
        .map(|entry| entry.corrections.clone())
        .unwrap_or_default();
    let base = corrected_base(base, &corrections);
    files
        .adjustments
        .remember(adjustment(key, played, &base, chosen));
    Ok(())
}

/// Refuse a change of the controls, head model or a preset of them while
/// `now` plays Original sound, which has nothing to adjust.
fn check_tunable(now: &Playing, what: &str) -> Result<(), Error> {
    if now.profile.name == ORIGINAL {
        return Err(Error::Refused(format!(
            "the device in use plays the original sound (Som original), which has {what}; \
             choose another optimization first"
        )));
    }
    Ok(())
}

/// Turn processing on or off.
pub fn set_enabled(files: &mut Files, enabled: bool) {
    files.enabled = enabled;
}

/// Remember `program` for Voice, or forget it: every stream of the program
/// plays through the filter, now and after a login (see [`crate::voice`]).
///
/// # Errors
///
/// [`Error::Refused`] for a name a program cannot have (see
/// [`valid_voice_program`]); [`Error::LimitsExceeded`] for a new program
/// past [`VOICE_PROGRAMS_LIMIT`].
pub fn remember_voice_program(
    files: &mut Files,
    program: &str,
    remembered: bool,
) -> Result<(), Error> {
    if !valid_voice_program(program) {
        return Err(Error::Refused(
            "a program name is 1 to 256 bytes without control characters".into(),
        ));
    }
    let programs = &mut files.voice_programs;
    if !remembered {
        programs.remove(program);
        return Ok(());
    }
    if !programs.contains(program) && programs.len() >= VOICE_PROGRAMS_LIMIT {
        return Err(Error::LimitsExceeded(format!(
            "at most {VOICE_PROGRAMS_LIMIT} programs are remembered"
        )));
    }
    programs.insert(program.to_owned());
    Ok(())
}

/// What `now` plays once control `name` (or the depth alias) is `value`.
///
/// # Errors
///
/// [`Error::Refused`] in Original sound, and for an unknown control or a
/// value outside its range.
pub fn tuned(now: &Playing, name: &str, value: f64) -> Result<Profile, Error> {
    check_tunable(now, "nothing to adjust")?;
    let controls = if name == DEPTH {
        depth_controls(value, &now.profile.params).ok_or_else(|| {
            Error::Refused("depth is 0 (off), 1 (Suave), 2 (Natural) or 3 (Intensa)".into())
        })?
    } else {
        let value = control_value(name, value).ok_or_else(|| {
            Error::Refused(format!(
                "unknown parameter or value outside its finite range: '{name}'"
            ))
        })?;
        HashMap::from([(name.to_string(), value)])
    };
    let mut played = now.profile.clone();
    played.params.extend(controls);
    Ok(played)
}

/// Set each control of `controls` in order (`depth` included) on the
/// device in use; an angle loads its graph again.
///
/// # Errors
///
/// Those of [`in_use`] and [`tuned`].
pub fn set_controls(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    controls: &[(&str, f64)],
) -> Result<(), Error> {
    let mut now = in_use(files, profiles, runtime)?;
    for (name, value) in controls {
        now.profile = tuned(&now, name, *value)?;
    }
    remember(files, profiles, &now.key, &now.profile, now.chosen)
}

/// Head model `id`, with its impulse responses built: a SOFA file stored
/// before the grid has them built now (see [`heads::ensure_sets`]), which
/// blocks while they build.
///
/// # Errors
///
/// [`Error::Refused`] for an id that names no model; those of
/// [`heads::ensure_sets`].
pub fn head_model(id: &str) -> Result<HeadModel, Error> {
    let model = HeadModel::from_id(id).ok_or_else(|| {
        Error::Refused(format!(
            "a head model is \"Neumann KU100\", \"KEMAR\" or a SOFA file loaded, not '{id}'"
        ))
    })?;
    if let HeadModel::Own { sofa } = &model {
        heads::ensure_sets(&sofa.sha256)?;
    }
    Ok(model)
}

/// Play head model `model` (see [`head_model`]) on the device in use; its
/// graph loads again.
///
/// # Errors
///
/// Those of [`in_use`], and [`Error::Refused`] in Original sound.
pub fn set_head_model(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    model: HeadModel,
) -> Result<(), Error> {
    let now = in_use(files, profiles, runtime)?;
    check_tunable(&now, "nothing to adjust")?;
    let mut played = now.profile;
    played.hrtf.model = model;
    remember(files, profiles, &now.key, &played, now.chosen)
}

/// Play profile `name` on the device in use, as the person's choice.
///
/// # Errors
///
/// Those of [`in_use`], and [`Error::Refused`] for a profile that is not
/// there.
pub fn apply_profile(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    name: &str,
) -> Result<(), Error> {
    let now = in_use(files, profiles, runtime)?;
    let mut played = profiles
        .get(name)
        .cloned()
        .ok_or_else(|| Error::Refused(format!("no such profile '{name}'")))?;
    played.params = with_defaults(&played.params);
    remember(files, profiles, &now.key, &played, true)
}

/// The device in use plays what Automatic picks, without the controls
/// changed on it.
///
/// # Errors
///
/// Those of [`in_use`], and [`Error::Failed`] while `processing.lua` names
/// no pick, or names one that is gone.
pub fn use_automatic(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
) -> Result<(), Error> {
    let now = in_use(files, profiles, runtime)?;
    let listening = runtime.and_then(Listening::told);
    let automatic = listening.and_then(|told| told.automatic).ok_or_else(|| {
        Error::Failed(
            "BigSound's WirePlumber script has not picked a profile for the device in use; \
             is its configuration loaded?"
                .into(),
        )
    })?;
    let mut played = profiles
        .get(&automatic)
        .cloned()
        .ok_or_else(|| Error::Failed(format!("profile '{automatic}' is gone")))?;
    played.params = with_defaults(&played.params);
    remember(files, profiles, &now.key, &played, false)
}

/// Change the corrections of device `device`, or of the device in use when
/// `None`, as `change` does. Returns the device's key.
///
/// # Errors
///
/// Those of [`in_use`] without `device`, and of `change`;
/// [`Error::Refused`] for a device that is neither in use nor remembered,
/// and for a correction left playing on a device in Original sound, which
/// plays none.
pub fn correct(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    device: Option<&str>,
    change: impl FnOnce(&mut Corrections) -> Result<(), Error>,
) -> Result<String, Error> {
    let (key, now) = match device {
        None => {
            let now = in_use(files, profiles, runtime)?;
            (now.key.clone(), Some(now))
        }
        Some(device) => {
            let now = in_use(files, profiles, runtime).ok();
            (device.to_string(), now.filter(|now| now.key == device))
        }
    };
    let mut corrections = files
        .adjustments
        .get(&key)
        .map(|entry| entry.corrections.clone())
        .unwrap_or_default();
    change(&mut corrections)?;
    if let Some(now) = &now {
        if corrections.channels().is_some() {
            check_tunable(now, "no correction")?;
        }
        remember(files, profiles, &now.key, &now.profile, now.chosen)?;
    }
    if files.adjustments.get(&key).is_none() {
        if corrections.is_empty() {
            return Ok(key);
        }
        return Err(Error::Refused(format!(
            "'{}' is neither the output in use nor one BigSound remembers; play sound \
             through it and run this again",
            crate::state::printable(&key)
        )));
    }
    files.adjustments.correct(&key, corrections);
    Ok(key)
}

/// The key of the device in use and the entry it plays while the hearing
/// test plays its tones: every module neutral, as in Original sound, at the
/// angle and with the head model `model` it plays, so its graph stays
/// loaded; its headphone correction as it plays and no hearing correction,
/// so each tone reaches one ear as the headphones play it.
///
/// # Errors
///
/// Those of [`in_use`]; [`Error::Refused`] in Original sound, which plays no
/// correction.
pub fn hearing_test_entry(
    files: &Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    model: Option<HeadModel>,
) -> Result<(String, serde_json::Value), Error> {
    let now = in_use(files, profiles, runtime)?;
    check_tunable(&now, "no correction")?;
    let mut controls = with_defaults(&original_profile().params);
    for name in [AZIMUTH, ELEVATION] {
        controls.insert(name.to_string(), now.profile.params[name]);
    }
    let model = model.unwrap_or_else(|| now.profile.hrtf.model.clone());
    let mut corrections = files
        .adjustments
        .get(&now.key)
        .map(|entry| entry.corrections.clone())
        .unwrap_or_default();
    corrections.hearing = None;
    let entry = choice_entry(
        &now.profile.name,
        now.chosen,
        &model,
        &controls,
        &corrections,
    );
    Ok((entry_key(&now.key), entry))
}

/// The headphone correction `corrections` hold.
///
/// # Errors
///
/// [`Error::Refused`] when they hold none.
pub fn headphone_of(corrections: &mut Corrections) -> Result<&mut Headphone, Error> {
    corrections
        .headphone
        .as_mut()
        .ok_or_else(|| Error::Refused("there is no headphone correction; import one first".into()))
}

/// Record what the person said of output `device`.
///
/// # Errors
///
/// [`Error::Refused`] for a name that is no output's.
pub fn answer(
    files: &mut Files,
    device: &str,
    answer: impl FnOnce(&mut Output),
) -> Result<(), Error> {
    if !valid_output_name(device) {
        return Err(Error::Refused(
            "an output name is 1 to 256 bytes without control characters".into(),
        ));
    }
    let mut output = files.adjustments.output(device);
    answer(&mut output);
    files.adjustments.set_output(output);
    Ok(())
}

/// Play on `outputs`, by `node.name`, at once; on the output in use alone
/// for an empty list.
///
/// # Errors
///
/// [`Error::Refused`] for one output, a name repeated or one no output
/// can have; [`Error::LimitsExceeded`] past [`TOGETHER_LIMIT`].
pub fn play_together(files: &mut Files, outputs: &[String]) -> Result<(), Error> {
    if outputs.len() == 1 {
        return Err(Error::Refused(
            "name two outputs or more, or none to play on the output in use alone".into(),
        ));
    }
    if outputs.len() > TOGETHER_LIMIT {
        return Err(Error::LimitsExceeded(format!(
            "at most {TOGETHER_LIMIT} outputs play at once"
        )));
    }
    for (i, name) in outputs.iter().enumerate() {
        if !valid_output_name(name) {
            return Err(Error::Refused(
                "an output name is 1 to 256 bytes without control characters".into(),
            ));
        }
        if outputs[..i].contains(name) {
            return Err(Error::Refused(format!("'{name}' is named twice")));
        }
    }
    files.adjustments.multi_output.outputs = outputs.to_vec();
    Ok(())
}

/// Play the outputs other than the one in use `ms` later, earlier when
/// negative, than they would in time.
///
/// # Errors
///
/// [`Error::Refused`] outside [`SYNC_MS`].
pub fn set_sync(files: &mut Files, ms: i32) -> Result<(), Error> {
    if !SYNC_MS.contains(&ms) {
        return Err(Error::Refused(format!(
            "the sync moves {} to {} ms",
            SYNC_MS.start(),
            SYNC_MS.end()
        )));
    }
    files.adjustments.multi_output.sync_ms = ms;
    Ok(())
}

/// User preset `name` and its file, or why there is none.
fn preset(profiles: &Profiles, name: &str) -> Result<(Profile, PathBuf), Error> {
    match profiles.get(name) {
        Some(
            profile @ Profile {
                preset: Some(path), ..
            },
        ) => Ok((profile.clone(), path.clone())),
        Some(_) => Err(Error::Refused(format!(
            "'{name}' is a bundled profile, not a user preset"
        ))),
        None => Err(Error::Refused(format!("no user preset '{name}'"))),
    }
}

/// A file for a new preset `name`, within the number kept.
fn new_preset(profiles: &Profiles, name: &str) -> Result<PathBuf, Error> {
    let presets = profiles.values().filter(|profile| profile.preset.is_some());
    if presets.count() >= PRESETS_LIMIT {
        return Err(Error::LimitsExceeded(format!(
            "at most {PRESETS_LIMIT} presets are kept"
        )));
    }
    let dir = user_profiles_dir();
    new_preset_path(&dir, name)
        .map_err(|e| Error::Failed(format!("listing {}: {e}", dir.display())))
}

/// Write `profile` as a user preset at `path`.
fn save_preset(files: &mut Files, profile: &Profile, path: &Path) -> Result<(), Error> {
    let json = serde_json::to_string_pretty(profile).map_err(|e| Error::Failed(e.to_string()))?;
    files.save_preset(path, &json)
}

/// The controls and head model the device in use plays, as a preset named
/// `name` whose base is the target of the profile in use, else of
/// Automatic's pick.
fn snapshot(
    now: &Playing,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    name: &str,
) -> Result<Profile, Error> {
    check_tunable(now, "no settings to save")?;
    let automatic = runtime
        .and_then(Listening::told)
        .and_then(|told| told.automatic);
    let base = [Some(now.profile.name.as_str()), automatic.as_deref()]
        .into_iter()
        .flatten()
        .find_map(|name| profiles.get(name)?.base)
        .ok_or_else(|| Error::Failed("the profile in use names no target to save".into()))?;
    Ok(Profile {
        name: name.to_string(),
        description: "User-saved profile".to_string(),
        base: Some(base),
        params: now.profile.params.clone(),
        hrtf: Hrtf {
            model: now.profile.hrtf.model.clone(),
        },
        version: PROFILE_VERSION,
        preset: None,
    })
}

/// Save the settings in use as user preset `name`, over the preset of that
/// name if there is one.
///
/// # Errors
///
/// [`Error::Refused`] for a name a preset cannot take, a bundled profile's
/// name and in Original sound; those of [`in_use`]; the limit of presets
/// kept; and writing the file.
pub fn save_profile(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    name: &str,
) -> Result<(), Error> {
    check_preset_name(name)?;
    let now = in_use(files, profiles, runtime)?;
    let path = if profiles.contains_key(name) {
        preset(profiles, name)?.1
    } else {
        new_preset(profiles, name)?
    };
    let profile = snapshot(&now, profiles, runtime, name)?;
    save_preset(files, &profile, &path)
}

/// Rename user preset `old` in its own file; the devices that play it
/// follow.
///
/// # Errors
///
/// [`Error::Refused`] for a name a preset cannot take, one a profile has,
/// and an `old` that is no user preset; writing the file.
pub fn rename_profile(
    files: &mut Files,
    profiles: &Profiles,
    old: &str,
    new: &str,
) -> Result<(), Error> {
    check_preset_name(new)?;
    let (mut profile, path) = preset(profiles, old)?;
    if old == new {
        return Ok(());
    }
    if profiles.contains_key(new) {
        return Err(Error::Refused(format!("a profile named '{new}' exists")));
    }
    profile.name = new.to_string();
    save_preset(files, &profile, &path)?;
    files.adjustments.rename_profile(old, new);
    Ok(())
}

/// The profile preset file `json` brings, for [`import_profile`]. A SOFA
/// file the preset carries is stored and its sets built (see
/// [`heads::add`]), which blocks while they build; one it only names must
/// be stored here.
///
/// # Errors
///
/// [`Error::Refused`] when `json` is no preset (see [`parse_preset`]) or
/// names a SOFA file neither in it nor stored here; those of
/// [`heads::add`].
pub fn imported_profile(json: &str) -> Result<Profile, Error> {
    let (mut profile, sofa_file) = parse_preset(json).map_err(Error::Refused)?;
    if let HeadModel::Own { sofa } = &profile.hrtf.model {
        let stored = match sofa_file {
            Some(bytes) => heads::add(&sofa.name, &bytes)?,
            None => heads::find(&sofa.sha256).ok_or_else(|| {
                Error::Refused(format!(
                    "the SOFA file '{}' is neither in the preset nor on this computer",
                    sofa.name
                ))
            })?,
        };
        profile.hrtf.model = HeadModel::Own { sofa: stored };
    }
    Ok(profile)
}

/// Add `profile` (see [`imported_profile`]) as a user preset, under its
/// name or the first free `name (2)`, `name (3)`...; the name it took.
///
/// # Errors
///
/// The limit of presets kept, and writing the file.
pub fn import_profile(
    files: &mut Files,
    profiles: &Profiles,
    mut profile: Profile,
) -> Result<String, Error> {
    profile.name = unique_name(&profile.name, |name| profiles.contains_key(name));
    let path = new_preset(profiles, &profile.name)?;
    save_preset(files, &profile, &path)?;
    Ok(profile.name)
}

/// Remove user preset `name`. When the device in use plays it, the device
/// first takes what [`after_deleting`] picks, in the same change.
///
/// # Errors
///
/// [`Error::Refused`] for a name that is no user preset; removing the file.
pub fn delete_profile(
    files: &mut Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    name: &str,
) -> Result<(), Error> {
    let (preset, path) = preset(profiles, name)?;
    let listening = runtime.and_then(Listening::told);
    let now = playing_now(files, profiles, listening.as_ref());
    if let Some(now) = now.filter(|now| now.profile.name == name) {
        let automatic = listening
            .as_ref()
            .and_then(|told| told.automatic.as_deref());
        let (mut next, chosen) = after_deleting(profiles, &preset, automatic.unwrap_or(""))
            .ok_or_else(|| Error::Failed("no profile is left to play instead".into()))?;
        next.params = with_defaults(&next.params);
        remember(files, profiles, &now.key, &next, chosen)?;
    }
    files.remove_preset(&path)
}

/// The preset file of profile `name`, its SOFA file included.
///
/// # Errors
///
/// [`Error::Refused`] for a profile that is not there; reading its SOFA
/// file.
pub fn export_profile(profiles: &Profiles, name: &str) -> Result<String, Error> {
    let profile = profiles
        .get(name)
        .ok_or_else(|| Error::Refused(format!("no such profile '{name}'")))?;
    preset_text(profile)
}

/// The preset file of the settings in use, named `preset_name`, its SOFA
/// file included.
///
/// # Errors
///
/// [`Error::Refused`] for a name a preset cannot take and in Original sound;
/// those of [`in_use`]; reading the SOFA file.
pub fn export_current(
    files: &Files,
    profiles: &Profiles,
    runtime: Option<&Entries>,
    preset_name: &str,
) -> Result<String, Error> {
    check_preset_name(preset_name)?;
    let now = in_use(files, profiles, runtime)?;
    preset_text(&snapshot(&now, profiles, runtime, preset_name)?)
}

/// The preset file of `profile`, with the SOFA file of its head model.
fn preset_text(profile: &Profile) -> Result<String, Error> {
    let sofa_file =
        match &profile.hrtf.model {
            HeadModel::Own { sofa } => {
                let opened = heads::open(&sofa.sha256);
                let bytes = opened.and_then(|file| {
                    big_os_kit::file_io::read_bounded_from(file, heads::FILE_LIMIT as u64)
                        .map_err(Into::into)
                });
                Some(bytes.map_err(|e| {
                    Error::Failed(format!("reading head model {}: {e}", sofa.sha256))
                })?)
            }
            HeadModel::Bundled(_) => None,
        };
    preset_file(profile, sofa_file.as_deref()).map_err(|e| Error::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjustments::Adjustments;
    use crate::correction::{Filter, FilterKind};

    const KEY: &str = "alsa_output.pci::analog-output-headphones";

    fn headphone() -> Headphone {
        Headphone {
            name: "HD 600".into(),
            preamp_db: -6.2,
            filters: vec![Filter {
                kind: FilterKind::LowShelf,
                freq_hz: 105.0,
                q: 0.7,
                gain_db: 5.5,
            }],
            off: false,
        }
    }

    fn runtime() -> Entries {
        let listening =
            serde_json::json!({ "key": KEY, "automatic": "Headphones", "graph": "chain" });
        [(
            crate::metadata::LISTENING.to_string(),
            listening.to_string(),
        )]
        .into()
    }

    fn import(
        files: &mut Files,
        device: Option<&str>,
        headphone: Option<Headphone>,
    ) -> Result<String, Error> {
        let profiles = crate::profiles::bundled_profiles();
        correct(files, &profiles, Some(&runtime()), device, |corrections| {
            corrections.headphone = headphone;
            Ok(())
        })
    }

    /// Importing on the device in use remembers it with the correction and
    /// turns its profile's curve off; turned off or removed, the curve
    /// plays again.
    #[test]
    fn correction_follows_the_device_in_use() {
        let profiles = crate::profiles::bundled_profiles();
        let runtime = runtime();
        let empty = (true, Adjustments::default());
        let mut files = Files::changed_to(empty.clone(), empty);
        let low = |files: &Files| {
            let now = in_use(files, &profiles, Some(&runtime)).unwrap();
            now.profile.params["bigeq:low"]
        };
        assert_eq!(low(&files), -3.0);
        assert_eq!(import(&mut files, None, Some(headphone())).unwrap(), KEY);
        let entry = files.adjustments.get(KEY).unwrap();
        assert_eq!(entry.corrections.headphone, Some(headphone()));
        assert!(entry.changes.is_empty());
        assert_eq!(low(&files), 0.0);
        let switch = |files: &mut Files, on: bool| {
            correct(files, &profiles, Some(&runtime), None, |corrections| {
                headphone_of(corrections)?.off = !on;
                Ok(())
            })
        };
        switch(&mut files, false).unwrap();
        assert_eq!(low(&files), -3.0);
        switch(&mut files, true).unwrap();
        assert_eq!(low(&files), 0.0);
        import(&mut files, Some(KEY), None).unwrap();
        assert!(files.adjustments.get(KEY).unwrap().corrections.is_empty());
        assert_eq!(low(&files), -3.0);
        assert!(matches!(switch(&mut files, true), Err(Error::Refused(_))));
        // A device neither in use nor remembered has nothing to correct.
        let other = import(&mut files, Some("bluez_output.AA"), Some(headphone()));
        assert!(matches!(other, Err(Error::Refused(_))));
        // Original sound plays no correction.
        apply_profile(&mut files, &profiles, Some(&runtime), ORIGINAL).unwrap();
        let original = import(&mut files, None, Some(headphone()));
        assert!(matches!(original, Err(Error::Refused(_))));
    }

    /// The tones of the hearing test play through a neutral chain at the
    /// device's angle, with its headphone correction and without its
    /// hearing correction.
    #[test]
    fn hearing_test_plays_neutral_chain() {
        let profiles = crate::profiles::bundled_profiles();
        let runtime = runtime();
        let empty = (true, Adjustments::default());
        let mut files = Files::changed_to(empty.clone(), empty);
        set_controls(&mut files, &profiles, Some(&runtime), &[(AZIMUTH, 60.0)]).unwrap();
        correct(&mut files, &profiles, Some(&runtime), None, |corrections| {
            corrections.headphone = Some(headphone());
            corrections.hearing = Some(crate::correction::Hearing {
                left_db: [-60.0; 6],
                right_db: [-40.0, -60.0, -60.0, -60.0, -60.0, -60.0],
            });
            Ok(())
        })
        .unwrap();
        let (key, entry) = hearing_test_entry(&files, &profiles, Some(&runtime), None).unwrap();
        assert_eq!(key, format!("device.{KEY}"));
        assert_eq!(entry["automatic"], "Headphones");
        assert_eq!(entry["azimuth"], 60.0);
        let params = &entry["params"];
        for (name, neutral) in [
            ("hrtf_l:Gain 1", 1.0),
            ("hrtf_l:Gain 4", 0.0),
            ("bigcross:amount", 0.0),
            ("bigbass_l:mix", 0.0),
            ("bigeq:low", 0.0),
            ("bigloud:amount", 0.0),
            ("correction_l:preamp", -6.2),
            ("correction_r:1 kind", 2.0),
            ("correction_r:2 kind", 0.0),
        ] {
            assert_eq!(params[name], neutral, "{name}");
        }
        apply_profile(&mut files, &profiles, Some(&runtime), ORIGINAL).unwrap();
        let original = hearing_test_entry(&files, &profiles, Some(&runtime), None);
        assert!(matches!(original, Err(Error::Refused(_))));
    }

    /// Two outputs or more play at once, none plays the one in use alone;
    /// what the person cannot mean is refused and changes nothing.
    #[test]
    fn together_takes_two_or_more() {
        let empty = (true, Adjustments::default());
        let mut files = Files::changed_to(empty.clone(), empty);
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        play_together(&mut files, &names(&["a", "b"])).unwrap();
        let many: Vec<String> = (0..=TOGETHER_LIMIT).map(|i| format!("sink{i}")).collect();
        for refused in [names(&["c"]), names(&["c", "c"]), names(&["c", ""]), many] {
            assert!(play_together(&mut files, &refused).is_err(), "{refused:?}");
        }
        for ms in [-201, 201] {
            assert!(
                matches!(set_sync(&mut files, ms), Err(Error::Refused(_))),
                "{ms}"
            );
        }
        set_sync(&mut files, -200).unwrap();
        let together = &files.adjustments.multi_output;
        assert_eq!(
            (together.outputs.clone(), together.sync_ms),
            (names(&["a", "b"]), -200)
        );
        play_together(&mut files, &[]).unwrap();
        assert!(files.adjustments.multi_output.outputs.is_empty());
    }
}
