//! User presets: the profiles the person saves, renames, imports and
//! deletes, their names and files, and the preset file format.
use crate::controls::PARAMS;
use crate::head_model::{HeadModel, Hrtf};
use crate::heads;
use crate::profiles::{
    migrate_saved_profile, sanitise_profile, Profile, Target, DIRECTORY_LIMIT, PROFILE_FILE_LIMIT,
    PROFILE_VERSION,
};
use crate::service_inner::{failed, lock, ServiceInner};
use crate::state_files::{atomic_write, read_bounded, user_profiles_dir};
use std::collections::HashMap;
use std::path::PathBuf;

/// Characters in a preset name.
pub const PRESET_NAME_LIMIT: usize = 64;

/// A preset name is any text of 1..=64 characters without control
/// characters or surrounding spaces; its file takes a [`slug`] of it.
pub fn valid_preset_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= PRESET_NAME_LIMIT
        && !name.chars().any(char::is_control)
}

/// The file-name form of a preset name: lowercase letters and digits, a
/// dash for each run of anything else, at most 64 bytes. No path
/// separator or dot survives.
pub fn slug(name: &str) -> String {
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
pub fn new_preset_path(dir: &std::path::Path, name: &str) -> std::io::Result<PathBuf> {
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
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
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

pub fn check_preset_name(name: &str) -> zbus::fdo::Result<()> {
    if valid_preset_name(name) {
        Ok(())
    } else {
        Err(zbus::fdo::Error::InvalidArgs(preset_name_rule()))
    }
}

pub fn preset_name_rule() -> String {
    format!(
        "a preset name is 1 to {PRESET_NAME_LIMIT} characters, without control characters \
         or spaces at either end"
    )
}

/// User presets kept at most; well below [`DIRECTORY_LIMIT`], so the user
/// profiles directory reads them all back.
pub const PRESETS_LIMIT: usize = 256;
const _: () = assert!(PRESETS_LIMIT < DIRECTORY_LIMIT);

/// The most a preset file holds: a profile, and a SOFA file in base64.
pub const PRESET_FILE_LIMIT: usize = PROFILE_FILE_LIMIT + heads::FILE_LIMIT.div_ceil(3) * 4;

fn preset_size_rule() -> String {
    format!(
        "a preset file holds at most {} KiB and a SOFA file of at most {} MiB",
        PROFILE_FILE_LIMIT >> 10,
        heads::FILE_LIMIT >> 20
    )
}

/// The text of the preset file a client opened, a regular file of at most
/// [`PRESET_FILE_LIMIT`] bytes.
pub fn read_preset_file(file: std::fs::File) -> zbus::fdo::Result<String> {
    use std::io::ErrorKind;
    let bytes = read_bounded(file, PRESET_FILE_LIMIT).map_err(|e| {
        zbus::fdo::Error::InvalidArgs(match e.kind() {
            ErrorKind::InvalidInput => "a preset is read from a regular file".into(),
            ErrorKind::FileTooLarge => preset_size_rule(),
            _ => format!("not a BigSound preset: {e}"),
        })
    })?;
    String::from_utf8(bytes).map_err(|_| {
        zbus::fdo::Error::InvalidArgs("not a BigSound preset: the file is not UTF-8 text".into())
    })
}

/// Replace what the regular file a client opened holds with `json`. A pipe
/// or socket is refused: a reader that never reads would hold the daemon.
pub fn write_preset_file(mut file: std::fs::File, json: &str) -> zbus::fdo::Result<()> {
    use std::io::{Seek, Write};
    let is_file = file
        .metadata()
        .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?
        .is_file();
    if !is_file {
        return Err(zbus::fdo::Error::InvalidArgs(
            "a preset is written into a regular file".into(),
        ));
    }
    file.rewind()
        .and_then(|()| file.set_len(0))
        .and_then(|()| file.write_all(json.as_bytes()))
        .map_err(|e| zbus::fdo::Error::Failed(format!("writing the preset file: {e}")))
}

/// The preset a file holds and the SOFA file it carries, brought to
/// [`PROFILE_VERSION`], or why it is refused: a newer format, an invalid
/// name or description, no target, a control unknown, out of range or
/// missing, or a SOFA file that does not match its sha256. A preset never
/// matches devices by itself.
pub fn parse_preset(json: &str) -> Result<(Profile, Option<Vec<u8>>), String> {
    let (value, sofa_base64) = without_sofa_data(json)?;
    let imported: Profile =
        serde_json::from_value(value).map_err(|e| format!("not a BigSound preset: {e}"))?;
    let sofa_file = embedded_sofa(&imported.hrtf.model, sofa_base64)?;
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
    check_controls(&mut profile)?;
    Ok((profile, sofa_file))
}

/// The JSON of preset file `json` and, apart, the SOFA file it carries,
/// still in base64; refused past the size limits.
fn without_sofa_data(json: &str) -> Result<(serde_json::Value, Option<String>), String> {
    if json.len() > PRESET_FILE_LIMIT {
        return Err(preset_size_rule());
    }
    let mut value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("not a BigSound preset: {e}"))?;
    let sofa_base64 = match value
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
    if json
        .len()
        .saturating_sub(sofa_base64.as_ref().map_or(0, String::len))
        > PROFILE_FILE_LIMIT
    {
        return Err(format!(
            "a preset file holds at most {} KiB besides its SOFA file",
            PROFILE_FILE_LIMIT >> 10
        ));
    }
    Ok((value, sofa_base64))
}

/// The SOFA file a preset of head model `model` carries in `base64`, when
/// it matches the model's name and sha256.
fn embedded_sofa(model: &HeadModel, base64: Option<String>) -> Result<Option<Vec<u8>>, String> {
    let HeadModel::Own { sofa } = model else {
        return Ok(None);
    };
    if !heads::valid_name(&sofa.name) || !heads::valid_sha256(&sofa.sha256) {
        return Err("the SOFA file's name or sha256 in 'hrtf.sofa' is invalid".into());
    }
    let bytes = base64.map(|text| glib::base64_decode(&text));
    if bytes
        .as_ref()
        .is_some_and(|bytes| bytes.len() > heads::FILE_LIMIT || heads::sha256(bytes) != sofa.sha256)
    {
        return Err("the SOFA file in the preset does not match its sha256".into());
    }
    Ok(bytes)
}

/// Refuse an imported preset whose controls are unknown, out of range or
/// missing.
fn check_controls(profile: &mut Profile) -> Result<(), String> {
    let dropped = sanitise_profile(profile, std::path::Path::new("the imported preset"));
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
    Ok(())
}

/// The keys a preset file holds of a profile; the others (device patterns,
/// priority) stay on the computer that made it.
const FILE_KEYS: [&str; 6] = ["version", "name", "description", "base", "params", "hrtf"];

/// The text of the preset file of `profile`, which [`parse_preset`] reads:
/// [`FILE_KEYS`] of its JSON, and `sofa_file`, the SOFA file its head model
/// names, base64-encoded in `hrtf.sofa.data`.
pub fn preset_file(profile: &Profile, sofa_file: Option<&[u8]>) -> serde_json::Result<String> {
    let json = serde_json::to_value(profile)?;
    let mut file: serde_json::Value = FILE_KEYS
        .iter()
        .filter_map(|&key| Some((key.to_string(), json.get(key)?.clone())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    if let (Some(bytes), Some(sofa)) = (sofa_file, file.pointer_mut("/hrtf/sofa")) {
        sofa["data"] = glib::base64_encode(bytes).to_string().into();
    }
    serde_json::to_string_pretty(&file)
}

/// What a device playing `preset` takes once it is deleted, and whether
/// that counts as the person's choice: the bundled profile of the preset's
/// target, else `automatic`, Automático's pick, else BigSound.
pub fn after_deleting(
    profiles: &HashMap<String, Profile>,
    preset: &Profile,
    automatic: &str,
) -> Option<(Profile, bool)> {
    let bundled = preset
        .base
        .and_then(|base| profiles.get(base.bundled_profile()));
    if let Some(profile) = bundled {
        return Some((profile.clone(), true));
    }
    [automatic, Target::Caixas.bundled_profile()]
        .iter()
        .find_map(|name| profiles.get(*name))
        .map(|profile| (profile.clone(), false))
}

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
        atomic_write(&path, json.as_bytes(), true).map_err(|e| failed("writing", &path, e))?;
        profile.preset = Some(path);
        lock(&self.profiles).insert(profile.name.clone(), profile);
        Ok(())
    }

    /// Snapshot the controls as user preset `name`, over the preset of that
    /// name if there is one, with the target in use as its base.
    pub fn save_profile(&self, name: &str) -> zbus::fdo::Result<()> {
        check_preset_name(name)?;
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
            match_patterns: Vec::new(),
            priority: 0,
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
            check_preset_name(preset_name)?;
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
                let opened = heads::open(&sofa.sha256);
                let bytes = opened.and_then(|file| read_bounded(file, heads::FILE_LIMIT));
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
        check_preset_name(new)?;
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
        self.write_preset(profile, Some(path))?;
        lock(&self.profiles).remove(old);
        let renamed = lock(&self.adjustments).rename_profile(old, new);
        if renamed {
            self.persist_adjustments();
        }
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
            self.remember_adjustment();
        }
        std::fs::remove_file(&path)
            .map_err(|e| zbus::fdo::Error::Failed(format!("removing {}: {e}", path.display())))?;
        lock(&self.profiles).remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::with_defaults;
    use crate::head_model::{KEMAR, KU100};
    use std::collections::HashMap;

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
        assert!(parse_preset(&json.to_string()).is_err(), "other bytes");
        json["hrtf"]["sofa"]["sha256"] = "../../etc".into();
        assert!(
            parse_preset(&json.to_string()).is_err(),
            "a path for sha256"
        );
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
        // Each row breaks one rule of a preset `preset_json` makes valid;
        // a refusal over controls names the control.
        for (json, control) in [
            ("[]".to_string(), None),
            (preset_json("Next", PROFILE_VERSION + 1, Some("tv")), None),
            (preset_json("No base", 5, None), None),
            (preset_json("Car", 5, Some("carro")), None),
            (preset_json(" Mine", 5, Some("tv")), None),
            (preset_json("a\u{0}b", 5, Some("tv")), None),
            (out_of_range.to_string(), Some("bigloud:release_ms")),
            (missing.to_string(), Some("bigloud:release_ms")),
            (unknown.to_string(), Some("bigloud:mystery")),
            (
                " ".repeat(PROFILE_FILE_LIMIT + 1) + &preset_json("Big", 5, Some("tv")),
                None,
            ),
            (" ".repeat(PRESET_FILE_LIMIT + 1), None),
        ] {
            let label = json.chars().take(80).collect::<String>();
            let error = parse_preset(&json).expect_err(&label);
            if let Some(control) = control {
                assert!(error.contains(control), "{error}");
            }
        }
    }

    #[test]
    fn preset_file_must_be_bounded_text() {
        let dir = std::env::temp_dir().join(format!("bigsound-preset-read-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let written = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::open(path).unwrap()
        };
        let valid = preset_json("Mine", 7, Some("tv"));
        assert_eq!(
            read_preset_file(written("ok.json", valid.as_bytes())).unwrap(),
            valid
        );
        std::fs::File::create(dir.join("big.json"))
            .unwrap()
            .set_len(PRESET_FILE_LIMIT as u64 + 1)
            .unwrap();
        let (pipe, _writer) = std::io::pipe().unwrap();
        let fifo = dir.join("fifo");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `fifo_name` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let fifo = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
                .unwrap()
        };
        for (what, file) in [
            (
                "over the limit",
                std::fs::File::open(dir.join("big.json")).unwrap(),
            ),
            (
                "not UTF-8",
                written("latin1.json", b"{\"name\": \"F\xe1bio\"}"),
            ),
            ("a directory", std::fs::File::open(&dir).unwrap()),
            ("a FIFO", fifo),
            (
                "a pipe",
                std::fs::File::from(std::os::fd::OwnedFd::from(pipe)),
            ),
        ] {
            let result = read_preset_file(file);
            assert!(
                matches!(result, Err(zbus::fdo::Error::InvalidArgs(_))),
                "{what}: {result:?}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deleted_preset_leaves_for_its_target() {
        let profiles = crate::profiles::bundled_profiles();
        let preset = |base| Profile {
            base,
            preset: Some(PathBuf::from("99-user-mine.json")),
            ..profiles["Headphones"].clone()
        };
        let mut without_tv = profiles.clone();
        without_tv.remove("HDMI / TV");
        // The rule the window followed: the target's bundled profile, as
        // chosen, else Automático.
        for (profiles, base, automatic, wanted) in [
            (
                &profiles,
                Some(Target::Fones),
                "Bluetooth",
                ("Headphones", true),
            ),
            (
                &profiles,
                Some(Target::Neutro),
                "",
                ("Studio Reference", true),
            ),
            (&profiles, None, "Bluetooth", ("Bluetooth", false)),
            (
                &without_tv,
                Some(Target::Tv),
                "Bluetooth",
                ("Bluetooth", false),
            ),
            (&profiles, None, "", ("BigSound", false)),
        ] {
            let (profile, chosen) = after_deleting(profiles, &preset(base), automatic).unwrap();
            let label = format!("{base:?} {automatic}");
            assert_eq!((profile.name.as_str(), chosen), wanted, "{label}");
        }
        assert!(after_deleting(&HashMap::new(), &preset(None), "").is_none());
    }

    /// Marsaglia's xorshift64: seeded input for properties, without a
    /// dependency.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        /// A value in 0..=1, both ends included now and then.
        fn unit(&mut self) -> f64 {
            match self.below(16) {
                0 => 0.0,
                1 => 1.0,
                _ => (self.next() >> 11) as f64 / (1u64 << 53) as f64,
            }
        }

        /// Text of 1..=`max` characters JSON escapes or a file name could
        /// trip over, without spaces at either end.
        fn text(&mut self, max: usize) -> String {
            const CHARS: [char; 14] = [
                'a', 'Z', '0', ' ', 'é', '映', '-', '.', '/', '★', '\'', '"', '\\', '\u{2028}',
            ];
            let len = 1 + self.below(max);
            let text: String = (0..len).map(|_| CHARS[self.below(CHARS.len())]).collect();
            match text.trim() {
                "" => "x".to_string(),
                trimmed => trimmed.to_string(),
            }
        }
    }

    /// A valid preset, and the SOFA file its head model names.
    fn generated_preset(rng: &mut XorShift) -> (Profile, Option<Vec<u8>>) {
        const TARGETS: [Target; 6] = [
            Target::Notebook,
            Target::Fones,
            Target::Bluetooth,
            Target::Tv,
            Target::Caixas,
            Target::Neutro,
        ];
        let params = PARAMS
            .iter()
            .map(|&(name, _, _)| {
                let (low, high) = crate::controls::parameter_range(name).unwrap();
                let value = if name == crate::controls::HRTF_MODE {
                    rng.below(3) as f64
                } else {
                    low + (high - low) * rng.unit()
                };
                // What the control takes: an angle snaps to the grid.
                let value = crate::controls::control_value(name, value).unwrap();
                (name.to_string(), value)
            })
            .collect();
        let (model, sofa_file) = match rng.below(3) {
            0 => (KU100, None),
            1 => (KEMAR, None),
            _ => {
                let bytes: Vec<u8> = (0..rng.below(256)).map(|_| rng.next() as u8).collect();
                let sofa = heads::Sofa {
                    name: format!("{}.sofa", rng.text(32).replace('/', "-")),
                    sha256: heads::sha256(&bytes),
                };
                (HeadModel::Own { sofa }, Some(bytes))
            }
        };
        let profile = Profile {
            name: rng.text(PRESET_NAME_LIMIT),
            description: rng.text(64),
            base: Some(TARGETS[rng.below(TARGETS.len())]),
            match_patterns: Vec::new(),
            priority: 0,
            params,
            hrtf: Hrtf { model },
            version: PROFILE_VERSION,
            preset: None,
        };
        (profile, sofa_file)
    }

    #[test]
    fn exported_preset_imports_unchanged() {
        let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
        for case in 0..500 {
            let (profile, sofa_file) = generated_preset(&mut rng);
            let file = preset_file(&profile, sofa_file.as_deref()).unwrap();
            let (read, embedded) = parse_preset(&file).unwrap_or_else(|e| panic!("{case}: {e}"));
            let label = format!("case {case}: {file}");
            assert_eq!(read.name, profile.name, "{label}");
            assert_eq!(read.description, profile.description, "{label}");
            assert_eq!(read.base, profile.base, "{label}");
            assert_eq!(read.params, profile.params, "{label}");
            assert_eq!(read.hrtf, profile.hrtf, "{label}");
            assert_eq!(read.version, PROFILE_VERSION, "{label}");
            assert_eq!(embedded, sofa_file, "{label}");
        }
    }

    #[test]
    fn preset_file_holds_what_window_wrote() {
        // The window kept these keys of a profile's JSON and embedded the
        // SOFA file in base64 (RFC 4648: "abc" is "YWJj").
        let sofa = heads::Sofa {
            name: "minha.sofa".into(),
            sha256: heads::sha256(b"abc"),
        };
        let profile = Profile {
            name: "Filmes".into(),
            description: "User-saved profile".into(),
            base: Some(Target::Fones),
            match_patterns: vec!["bluez_output".into()],
            priority: 100,
            params: [("bigloud:amount".to_string(), 0.5)].into(),
            hrtf: Hrtf {
                model: HeadModel::Own { sofa: sofa.clone() },
            },
            version: PROFILE_VERSION,
            preset: None,
        };
        let file: serde_json::Value =
            serde_json::from_str(&preset_file(&profile, Some(b"abc")).unwrap()).unwrap();
        assert_eq!(
            file,
            serde_json::json!({
                "version": PROFILE_VERSION,
                "name": "Filmes",
                "description": "User-saved profile",
                "base": "fones",
                "params": {"bigloud:amount": 0.5},
                "hrtf": {"sofa": {"name": "minha.sofa", "sha256": sofa.sha256, "data": "YWJj"}},
            })
        );
    }

    #[test]
    fn export_replaces_regular_file_only() {
        let dir =
            std::env::temp_dir().join(format!("bigsound-preset-write-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("old.bigsound.json");
        std::fs::write(&path, "a longer file that was there before").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        write_preset_file(file, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        let (_reader, pipe) = std::io::pipe().unwrap();
        let pipe = std::fs::File::from(std::os::fd::OwnedFd::from(pipe));
        let result = write_preset_file(pipe, "{}");
        assert!(
            matches!(result, Err(zbus::fdo::Error::InvalidArgs(_))),
            "{result:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
