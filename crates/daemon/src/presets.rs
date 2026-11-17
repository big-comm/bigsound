//! The requests on the user presets: saving, renaming, importing,
//! exporting and deleting them (see [`bigsound_core::presets`]).

use crate::service_inner::{dbus_error, failed, lock, ServiceInner};
use bigsound_core::head_model::{HeadModel, Hrtf};
use bigsound_core::heads;
use bigsound_core::presets::{
    after_deleting, check_preset_name, new_preset_path, parse_preset, preset_file, unique_name,
    PRESETS_LIMIT,
};
use bigsound_core::profiles::{Profile, Target, PROFILE_VERSION};
use bigsound_core::state_files::{read_bounded, user_profiles_dir};
use std::path::PathBuf;

impl ServiceInner {
    /// The target of the profile in use, else of Automático's pick.
    pub fn target_in_use(&self) -> Option<Target> {
        let active = lock(&self.active_profile).clone();
        let automatic = self.automatic();
        let profiles = lock(&self.profiles);
        [active, automatic]
            .iter()
            .find_map(|name| profiles.get(name)?.base)
    }

    /// The user preset `name` and its file, or why there is none.
    pub fn preset(&self, name: &str) -> zbus::fdo::Result<(Profile, PathBuf)> {
        match lock(&self.profiles).get(name) {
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
    pub fn write_preset(
        &self,
        mut profile: Profile,
        path: Option<PathBuf>,
    ) -> zbus::fdo::Result<()> {
        let failed = |what: &str, path: &std::path::Path, e: std::io::Error| {
            zbus::fdo::Error::Failed(format!("{what} {}: {e}", path.display()))
        };
        let path = match path {
            Some(path) => path,
            None => {
                let presets = lock(&self.profiles)
                    .values()
                    .filter(|profile| profile.preset.is_some())
                    .count();
                if presets >= PRESETS_LIMIT {
                    return Err(zbus::fdo::Error::LimitsExceeded(format!(
                        "at most {PRESETS_LIMIT} presets are kept"
                    )));
                }
                let dir = user_profiles_dir();
                new_preset_path(&dir, &profile.name).map_err(|e| failed("listing", &dir, e))?
            }
        };
        let json = serde_json::to_string_pretty(&profile)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        self.write(|files| files.save_preset(&path, &json))
            .map_err(crate::service_inner::failed)?;
        profile.preset = Some(path);
        lock(&self.profiles).insert(profile.name.clone(), profile);
        Ok(())
    }

    /// Snapshot the controls as user preset `name`, over the preset of that
    /// name if there is one, with the target in use as its base.
    pub fn save_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        check_preset_name(name).map_err(dbus_error)?;
        let _presets = lock(&self.presets);
        let path = if self.profile_exists(name) {
            Some(self.preset(name)?.1)
        } else {
            None
        };
        let profile = self.snapshot(name)?;
        self.write_preset(profile, path)
    }

    /// The controls and head model in use as a preset named `name`, with
    /// the target in use as its base.
    fn snapshot(&self, name: &str) -> zbus::fdo::Result<Profile> {
        let base = self.target_in_use().ok_or_else(|| {
            zbus::fdo::Error::Failed("the profile in use names no target to save".into())
        })?;
        if self.plays_original() {
            return Err(zbus::fdo::Error::Failed(
                "the device in use plays the original sound (Som original), which has no \
                 settings to save"
                    .into(),
            ));
        }
        Ok(Profile {
            name: name.to_string(),
            description: "User-saved profile".to_string(),
            base: Some(base),
            params: lock(&self.cache).clone(),
            hrtf: Hrtf {
                model: lock(&self.head_model).clone(),
            },
            version: PROFILE_VERSION,
            preset: None,
        })
    }

    /// The preset file of profile `name`, or for an empty `name` of the
    /// settings in use, which `preset_name` names (the client's words, in
    /// its language); a profile keeps its own name. It carries the SOFA
    /// file of its head model.
    pub fn export_profile(&self, name: &str, preset_name: &str) -> zbus::fdo::Result<String> {
        let profile = if name.is_empty() {
            check_preset_name(preset_name).map_err(dbus_error)?;
            self.snapshot(preset_name)?
        } else if preset_name.is_empty() {
            lock(&self.profiles)
                .get(name)
                .cloned()
                .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such profile '{name}'")))?
        } else {
            return Err(zbus::fdo::Error::InvalidArgs(
                "a profile keeps its own name in the file; a preset name is for the settings in use"
                    .into(),
            ));
        };
        let sofa_file = match &profile.hrtf.model {
            HeadModel::Own { sofa } => {
                let opened = bigsound_core::heads::open(&sofa.sha256);
                let bytes =
                    opened.and_then(|file| read_bounded(file, bigsound_core::heads::FILE_LIMIT));
                Some(bytes.map_err(|e| {
                    zbus::fdo::Error::Failed(format!("reading head model {}: {e}", sofa.sha256))
                })?)
            }
            HeadModel::Bundled(_) => None,
        };
        preset_file(&profile, sofa_file.as_deref())
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    pub fn profile_exists(&self, name: &str) -> bool {
        lock(&self.profiles).contains_key(name)
    }

    /// Rename user preset `old` in its own file, which one rename replaces:
    /// a crash leaves the old name or the new one.
    pub fn rename_profile(&self, old: &str, new: &str) -> zbus::fdo::Result<()> {
        check_preset_name(new).map_err(dbus_error)?;
        let _presets = lock(&self.presets);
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
        let json = serde_json::to_string_pretty(&profile)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        self.write(|files| {
            files.save_preset(&path, &json)?;
            files.adjustments.rename_profile(old, new);
            Ok(())
        })
        .map_err(failed)?;
        profile.preset = Some(path);
        let mut profiles = lock(&self.profiles);
        profiles.remove(old);
        profiles.insert(new.to_string(), profile);
        drop(profiles);
        let mut active = lock(&self.active_profile);
        if *active == old {
            *active = new.to_string();
        }
        Ok(())
    }

    /// Add the preset a file holds (see [`parse_preset`]), under its name
    /// or the first free `name (2)`, `name (3)`..., and return the name it
    /// took.
    pub fn import_profile(&self, json: &str) -> zbus::fdo::Result<String> {
        let (mut profile, sofa_file) = parse_preset(json).map_err(zbus::fdo::Error::InvalidArgs)?;
        if let HeadModel::Own { sofa } = &profile.hrtf.model {
            let stored = match sofa_file {
                Some(bytes) => heads::add(&sofa.name, &bytes).map_err(dbus_error)?,
                None => bigsound_core::heads::find(&sofa.sha256).ok_or_else(|| {
                    zbus::fdo::Error::InvalidArgs(format!(
                        "the SOFA file '{}' is neither in the preset nor on this computer",
                        sofa.name
                    ))
                })?,
            };
            self.store_model(&stored);
            profile.hrtf.model = HeadModel::Own { sofa: stored };
        }
        let _presets = lock(&self.presets);
        profile.name = unique_name(&profile.name, |name| self.profile_exists(name));
        let name = profile.name.clone();
        self.write_preset(profile, None)?;
        Ok(name)
    }

    /// Remove user preset `name`. When the device in use plays it, the
    /// device first takes what [`after_deleting`] picks, so no state names
    /// a deleted preset; if that fails, nothing is removed.
    pub fn delete_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        let _presets = lock(&self.presets);
        let (preset, path) = self.preset(name)?;
        if *lock(&self.active_profile) == name {
            let automatic = self.automatic();
            let next = after_deleting(&lock(&self.profiles), &preset, &automatic);
            let (profile, chosen) = next.ok_or_else(|| {
                zbus::fdo::Error::Failed("no profile is left to play instead".into())
            })?;
            self.apply_profile_inner(&profile, chosen).map_err(failed)?;
        }
        self.write(|files| files.remove_preset(&path))
            .map_err(failed)?;
        lock(&self.profiles).remove(name);
        Ok(())
    }
}
