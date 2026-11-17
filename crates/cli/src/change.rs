//! The commands that change BigSound: each takes the lock on the files under
//! `~/.config/bigsound`, changes them as the files hold them then, and
//! publishes the `bigsound-devices` mirror through PipeWire before it lets
//! go (see [`bigsound_core::state_files::write`]). `processing.lua` applies
//! what the mirror holds.

// allow-noisy-log: a head model that cannot play is said on stderr.

use crate::sound::Sound;
use crate::state::{no_device, playing_now, Playing};
use anyhow::Result;
use bigsound_core::adjustments::{valid_output_name, Output};
use bigsound_core::controls::{control_value, depth_controls, with_defaults, DEPTH};
use bigsound_core::head_model::{HeadModel, Hrtf};
use bigsound_core::metadata::{mirror_writes, Listening};
use bigsound_core::presets::{
    after_deleting, check_preset_name, new_preset_path, parse_preset, preset_file, unique_name,
    PRESETS_LIMIT,
};
use bigsound_core::profiles::{adjustment, load_profiles, Profile, ORIGINAL, PROFILE_VERSION};
use bigsound_core::state_files::{read_bounded, user_profiles_dir, write, Files};
use bigsound_core::{heads, Error};
use std::collections::HashMap;
use std::path::PathBuf;

type Profiles = HashMap<String, Profile>;

/// Change the files as `change` does, given the profiles there, under the
/// lock, and publish the mirror through `sound` before letting go.
///
/// # Errors
///
/// Those of [`write`]: the files are as they were after one.
fn change<T>(
    sound: &mut Sound,
    change: impl FnOnce(&mut Files, &Profiles) -> Result<T, Error>,
) -> Result<T> {
    let done = write(
        |files| change(files, &load_profiles()),
        |files| {
            let written = sound.devices_now()?;
            // The profiles read again: a preset the change wrote is one.
            let writes = mirror_writes(&written, files, &load_profiles(), playable);
            sound.publish(&writes)
        },
    )?;
    Ok(done)
}

/// `model`, or the first model when it is a SOFA file whose sets are not
/// built: the BigSound window builds them.
fn playable(model: &HeadModel) -> HeadModel {
    match model {
        HeadModel::Own { sofa } if !heads::has_sets(&sofa.sha256) => {
            eprintln!(
                "bigsound: head model '{}' has no impulse responses built yet; its device plays \
                 the first model until the BigSound window builds them",
                sofa.name
            );
            HeadModel::default()
        }
        model => model.clone(),
    }
}

/// What the device in use plays, or the refusal without one.
fn in_use(
    files: &Files,
    profiles: &Profiles,
    listening: Option<&Listening>,
) -> Result<Playing, Error> {
    playing_now(files, profiles, listening).ok_or_else(no_device)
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
    files
        .adjustments
        .remember(adjustment(key, played, base, chosen));
    Ok(())
}

/// Refuse a change of the controls, head model or a preset of them while
/// `now` plays Som original, which has nothing to adjust.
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
pub fn set_enabled(sound: &mut Sound, enabled: bool) -> Result<()> {
    change(sound, |files, _| {
        files.enabled = enabled;
        Ok(())
    })
}

/// Set control `name` (or the depth alias) on the device in use; an angle
/// loads its graph again.
pub fn set_control(sound: &mut Sound, name: &str, value: f64) -> Result<()> {
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let now = in_use(files, profiles, listening.as_ref())?;
        check_tunable(&now, "nothing to adjust")?;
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
        let mut played = now.profile;
        played.params.extend(controls);
        remember(files, profiles, &now.key, &played, now.chosen)
    })
}

/// Play head model `id` on the device in use; its graph loads again.
pub fn set_head_model(sound: &mut Sound, id: &str) -> Result<()> {
    let model = HeadModel::from_id(id).ok_or_else(|| {
        Error::Refused(format!(
            "a head model is \"Neumann KU100\", \"KEMAR\" or a SOFA file loaded, not '{id}'"
        ))
    })?;
    if let HeadModel::Own { sofa } = &model {
        if !heads::has_sets(&sofa.sha256) {
            return Err(Error::Refused(format!(
                "head model '{}' has no impulse responses built yet; choose it once in the \
                 BigSound window, which builds them",
                sofa.name
            ))
            .into());
        }
    }
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let now = in_use(files, profiles, listening.as_ref())?;
        check_tunable(&now, "nothing to adjust")?;
        let mut played = now.profile;
        played.hrtf.model = model;
        remember(files, profiles, &now.key, &played, now.chosen)
    })
}

/// Play profile `name` on the device in use, as the person's choice.
pub fn apply_profile(sound: &mut Sound, name: &str) -> Result<()> {
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let now = in_use(files, profiles, listening.as_ref())?;
        let mut played = profiles
            .get(name)
            .cloned()
            .ok_or_else(|| Error::Refused(format!("no such profile '{name}'")))?;
        played.params = with_defaults(&played.params);
        remember(files, profiles, &now.key, &played, true)
    })
}

/// The device in use plays what Automático picks, without the controls
/// changed on it.
pub fn use_automatic(sound: &mut Sound) -> Result<()> {
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let now = in_use(files, profiles, listening.as_ref())?;
        let automatic = listening
            .as_ref()
            .and_then(|told| told.automatic.as_deref());
        let automatic = automatic.ok_or_else(|| {
            Error::Failed(
                "BigSound's WirePlumber script has not picked a profile for the device in use; \
                 is its configuration loaded?"
                    .into(),
            )
        })?;
        let mut played = profiles
            .get(automatic)
            .cloned()
            .ok_or_else(|| Error::Failed(format!("profile '{automatic}' is gone")))?;
        played.params = with_defaults(&played.params);
        remember(files, profiles, &now.key, &played, false)
    })
}

/// Record what the person said of output `device`.
pub fn answer(sound: &mut Sound, device: &str, answer: impl FnOnce(&mut Output)) -> Result<()> {
    if !valid_output_name(device) {
        return Err(Error::Refused(
            "an output name is 1 to 256 bytes without control characters".into(),
        )
        .into());
    }
    change(sound, |files, _| {
        let mut output = files.adjustments.output(device);
        answer(&mut output);
        files.adjustments.set_output(output);
        Ok(())
    })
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
fn save_preset(files: &mut Files, profile: &Profile, path: &std::path::Path) -> Result<(), Error> {
    let json = serde_json::to_string_pretty(profile).map_err(|e| Error::Failed(e.to_string()))?;
    files.save_preset(path, &json)
}

/// The controls and head model the device in use plays, as a preset named
/// `name` whose base is the target of the profile in use, else of
/// Automático's pick.
fn snapshot(
    now: &Playing,
    profiles: &Profiles,
    listening: Option<&Listening>,
    name: &str,
) -> Result<Profile, Error> {
    check_tunable(now, "no settings to save")?;
    let automatic = listening.and_then(|told| told.automatic.as_deref());
    let base = [Some(now.profile.name.as_str()), automatic]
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
pub fn save_profile(sound: &mut Sound, name: &str) -> Result<()> {
    check_preset_name(name)?;
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let now = in_use(files, profiles, listening.as_ref())?;
        let path = if profiles.contains_key(name) {
            preset(profiles, name)?.1
        } else {
            new_preset(profiles, name)?
        };
        let profile = snapshot(&now, profiles, listening.as_ref(), name)?;
        save_preset(files, &profile, &path)
    })
}

/// Rename user preset `old` in its own file; the devices that play it
/// follow.
pub fn rename_profile(sound: &mut Sound, old: &str, new: &str) -> Result<()> {
    check_preset_name(new)?;
    change(sound, |files, profiles| {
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
    })
}

/// Add the preset preset file `json` holds, under its name or the first free
/// `name (2)`, `name (3)`...; the name it took. A SOFA file it carries must
/// be loaded here already: the BigSound window loads new ones.
pub fn import_profile(sound: &mut Sound, json: &str) -> Result<String> {
    let (mut profile, _) = parse_preset(json).map_err(Error::Refused)?;
    if let HeadModel::Own { sofa } = &profile.hrtf.model {
        let stored = heads::find(&sofa.sha256).ok_or_else(|| {
            Error::Refused(format!(
                "the preset plays the SOFA file '{}', which is not loaded here; import it in the \
                 BigSound window, which loads it",
                sofa.name
            ))
        })?;
        profile.hrtf.model = HeadModel::Own { sofa: stored };
    }
    change(sound, |files, profiles| {
        profile.name = unique_name(&profile.name, |name| profiles.contains_key(name));
        let path = new_preset(profiles, &profile.name)?;
        save_preset(files, &profile, &path)?;
        Ok(profile.name)
    })
}

/// Remove user preset `name`. When the device in use plays it, the device
/// first takes what [`after_deleting`] picks, in the same change.
pub fn delete_profile(sound: &mut Sound, name: &str) -> Result<()> {
    let listening = sound.listening();
    change(sound, |files, profiles| {
        let (preset, path) = preset(profiles, name)?;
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
    })
}

/// The preset file of profile `name`, its SOFA file included.
pub fn export_profile(name: &str) -> Result<String> {
    let profile = load_profiles()
        .remove(name)
        .ok_or_else(|| Error::Refused(format!("no such profile '{name}'")))?;
    preset_text(&profile)
}

/// The preset file of the settings in use, named `preset_name`, its SOFA
/// file included.
pub fn export_current(sound: &Sound, preset_name: &str) -> Result<String> {
    check_preset_name(preset_name)?;
    let profiles = load_profiles();
    let listening = sound.listening();
    let now = in_use(&Files::read()?, &profiles, listening.as_ref())?;
    preset_text(&snapshot(&now, &profiles, listening.as_ref(), preset_name)?)
}

/// The preset file of `profile`, with the SOFA file of its head model.
fn preset_text(profile: &Profile) -> Result<String> {
    let sofa_file =
        match &profile.hrtf.model {
            HeadModel::Own { sofa } => {
                let opened = heads::open(&sofa.sha256);
                let bytes = opened.and_then(|file| read_bounded(file, heads::FILE_LIMIT));
                Some(bytes.map_err(|e| {
                    Error::Failed(format!("reading head model {}: {e}", sofa.sha256))
                })?)
            }
            HeadModel::Bundled(_) => None,
        };
    Ok(preset_file(profile, sofa_file.as_deref())?)
}
