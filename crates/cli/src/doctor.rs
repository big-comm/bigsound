//! `bigsound doctor`: read-only checks of what makes BigSound process the
//! sound, one line each, `ok` or `problem`.

// allow-noisy-log: the report of `bigsound doctor` is its output.

use crate::State;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;

const DROP_IN: &str = "wireplumber/wireplumber.conf.d/80-bigsound.conf";
const SCRIPT: &str = "wireplumber/scripts/bigsound/processing.lua";
const VOICE_SCRIPT: &str = "wireplumber/scripts/bigsound/voice-cleanup.lua";

/// Inputs of the `hrtf_l` and `hrtf_r` mixers per `bighrtf:mode`, as the
/// daemon sets them.
const MODE_GAINS: [[f64; 5]; 3] = [
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 1.0],
];

#[derive(Default)]
struct Report {
    problems: usize,
}

impl Report {
    fn ok(&self, what: &str) {
        println!("ok       {what}");
    }

    fn problem(&mut self, what: &str) {
        println!("problem  {what}");
        self.problems += 1;
    }
}

fn env_dir(name: &str, home_relative: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(home_relative)
        })
}

fn env_dirs(name: &str, default: &str) -> Vec<PathBuf> {
    std::env::var(name)
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| default.into())
        .split(':')
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
}

/// WirePlumber's search order (`wp_base_dirs_find_file`): configuration
/// fragments from the user's, the system's and the data directories, scripts
/// from the user's and the data directories. The first copy found is used.
fn search_order(file: &str) -> Vec<PathBuf> {
    let data_dirs = env_dirs("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    let mut dirs = if file == DROP_IN {
        let mut dirs = vec![env_dir("XDG_CONFIG_HOME", ".config")];
        dirs.extend(env_dirs("XDG_CONFIG_DIRS", "/etc/xdg"));
        dirs.push("/etc".into());
        dirs
    } else {
        vec![env_dir("XDG_DATA_HOME", ".local/share")]
    };
    dirs.extend(data_dirs);
    dirs.push("/usr/share".into());
    let mut paths: Vec<PathBuf> = Vec::new();
    for path in dirs.into_iter().map(|dir| dir.join(file)) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// The copy WirePlumber loads, when exactly one exists.
fn installed(report: &mut Report, what: &str, file: &str) -> Option<PathBuf> {
    let found: Vec<PathBuf> = search_order(file)
        .into_iter()
        .filter(|path| path.is_file())
        .collect();
    match found.as_slice() {
        [] => {
            report.problem(&format!("{what}: not installed"));
            None
        }
        [used] => {
            report.ok(&format!("{what}: {}", used.display()));
            Some(used.clone())
        }
        [used, shadowed @ ..] => {
            let shadowed: Vec<String> = shadowed.iter().map(|p| p.display().to_string()).collect();
            report.problem(&format!(
                "{what}: {} shadows {}; remove the copy that is not current",
                used.display(),
                shadowed.join(", ")
            ));
            Some(used.clone())
        }
    }
}

/// The `plugin` and `label` pairs of the graph in a drop-in.
fn plugins(drop_in: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut plugin = None;
    for line in drop_in.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim() {
            "plugin" => plugin = Some(value),
            "label" => {
                if let Some(plugin) = plugin.take() {
                    found.push((plugin, value));
                }
            }
            _ => {}
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Whether the LADSPA library at `path` loads and describes `label`.
fn descriptor_label(path: &Path) -> Result<String, String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: dlopen of a file path; the handle stays open until the
    // process exits, so the descriptor it returns stays valid.
    let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        // SAFETY: dlerror returns a static message after a failed dlopen.
        let error = unsafe { libc::dlerror() };
        return Err(if error.is_null() {
            "does not load".into()
        } else {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        });
    }
    // SAFETY: a LADSPA library exports `ladspa_descriptor` with this C
    // signature; its descriptor's second field is the label.
    unsafe {
        let symbol = libc::dlsym(handle, c"ladspa_descriptor".as_ptr());
        if symbol.is_null() {
            return Err("no ladspa_descriptor".into());
        }
        let descriptor: extern "C" fn(std::ffi::c_ulong) -> *const LadspaHead =
            std::mem::transmute(symbol);
        let head = descriptor(0);
        if head.is_null() || (*head).label.is_null() {
            return Err("no descriptor".into());
        }
        Ok(CStr::from_ptr((*head).label).to_string_lossy().into_owned())
    }
}

/// The first fields of a LADSPA descriptor.
#[repr(C)]
struct LadspaHead {
    _unique_id: std::ffi::c_ulong,
    label: *const std::ffi::c_char,
}

/// A variable of a process of this user, from `/proc/<pid>/environ`.
fn process_env(pid: u64, name: &str) -> Option<String> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    environ.split(|&b| b == 0).find_map(|entry| {
        let entry = std::str::from_utf8(entry).ok()?;
        entry
            .strip_prefix(name)?
            .strip_prefix('=')
            .map(String::from)
    })
}

/// The objects `pw-dump` reports, or a problem saying why not.
fn pw_dump() -> Result<Vec<serde_json::Value>, String> {
    let output = Command::new("pw-dump")
        .arg("-N")
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("pw-dump: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "pw-dump: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("pw-dump: {e}"))
}

/// The process ids of PipeWire and WirePlumber, which host the graphs of
/// ALSA and Bluetooth outputs.
fn hosts(dump: &[serde_json::Value]) -> Vec<(&'static str, u64)> {
    let mut hosts = Vec::new();
    for object in dump {
        let props = &object["info"]["props"];
        let pid = props["application.process.id"].as_u64();
        match (
            object["type"].as_str(),
            props["application.process.binary"].as_str(),
            pid,
        ) {
            (Some("PipeWire:Interface:Core"), _, Some(pid)) => hosts.push(("PipeWire", pid)),
            (Some("PipeWire:Interface:Client"), Some("wireplumber"), Some(pid)) => {
                hosts.push(("WirePlumber", pid))
            }
            _ => {}
        }
    }
    // WirePlumber 0.5.16+ opens a second connection from the same process.
    hosts.sort_unstable();
    hosts.dedup();
    hosts
}

fn check_plugins(report: &mut Report, drop_in: &Path, dump: Option<&[serde_json::Value]>) {
    let Ok(text) = std::fs::read_to_string(drop_in) else {
        report.problem(&format!("plugins: cannot read {}", drop_in.display()));
        return;
    };
    let plugins = plugins(&text);
    if plugins.is_empty() {
        report.problem("plugins: the drop-in names none");
        return;
    }
    let mut failed = false;
    for (path, label) in &plugins {
        match descriptor_label(Path::new(path)) {
            Ok(found) if found == *label => {}
            Ok(found) => {
                failed = true;
                report.problem(&format!("plugin {path}: describes {found}, not {label}"));
            }
            Err(e) => {
                failed = true;
                report.problem(&format!("plugin {path}: {e}"));
            }
        }
    }
    if !failed {
        report.ok(&format!(
            "plugins: {} load and describe their labels",
            plugins.len()
        ));
    }
    // A converter graph loads a plugin only from a directory on its host's
    // LADSPA search path.
    let Some(dump) = dump else { return };
    for (host, pid) in hosts(dump) {
        let search = process_env(pid, "LADSPA_PATH")
            .unwrap_or_else(|| "/usr/lib64/ladspa:/usr/lib/ladspa:/usr/lib".into());
        let outside: Vec<&str> = plugins
            .iter()
            .map(|(path, _)| path.as_str())
            .filter(|path| {
                !search
                    .split(':')
                    .filter(|dir| !dir.is_empty())
                    .any(|dir| Path::new(path).starts_with(dir))
            })
            .collect();
        if outside.is_empty() {
            report.ok(&format!("{host} finds the plugins on its LADSPA path"));
        } else {
            report.problem(&format!(
                "{host}'s LADSPA path ({search}) leaves out {}",
                outside.join(", ")
            ));
        }
    }
}

/// The graph controls the daemon sets for `parameters`.
fn internal_controls(parameters: &HashMap<String, f64>) -> HashMap<String, f64> {
    let mut controls = HashMap::new();
    for (name, &value) in parameters {
        let Some((module, control)) = name.split_once(':') else {
            continue;
        };
        if name == "bighrtf:mode" {
            let gains = MODE_GAINS[(value.round() as usize).min(2)];
            for side in ["l", "r"] {
                for (input, gain) in gains.iter().enumerate() {
                    controls.insert(format!("hrtf_{side}:Gain {}", input + 1), *gain);
                }
            }
        } else if module == "bigbass" || module == "bigclarity" {
            for side in ["l", "r"] {
                controls.insert(format!("{module}_{side}:{control}"), value);
            }
        } else {
            controls.insert(name.clone(), value);
        }
    }
    controls
}

/// The `<node>:<port>` controls a node's graph reports in its Props.
fn graph_controls(node: &serde_json::Value) -> HashMap<String, f64> {
    let mut controls = HashMap::new();
    for props in node["info"]["params"]["Props"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(params) = props["params"].as_array() else {
            continue;
        };
        for [name, value] in params.as_chunks::<2>().0 {
            let Some(name) = name.as_str().filter(|name| name.contains(':')) else {
                continue;
            };
            let value = match value {
                serde_json::Value::Bool(on) => f64::from(u8::from(*on)),
                value => match value.as_f64() {
                    Some(value) => value,
                    None => continue,
                },
            };
            controls.insert(name.to_string(), value);
        }
    }
    controls
}

fn check_device(report: &mut Report, state: &State, dump: &[serde_json::Value]) {
    if !state.enabled {
        report.ok("processing: off, no graph loaded");
        return;
    }
    if state.device.is_empty() {
        report.ok("processing: on; the system output is not a sound card or Bluetooth device");
        return;
    }
    let name = format!("{} [{}]", state.device_description, state.device);
    let Some(node) = dump.iter().find(|object| {
        object["type"] == "PipeWire:Interface:Node"
            && object["info"]["props"]["node.name"] == state.device.as_str()
    }) else {
        report.problem(&format!("device {name}: not in PipeWire"));
        return;
    };
    let live = graph_controls(node);
    if live.is_empty() {
        if node["info"]["state"] == "running" {
            report.problem(&format!("device {name}: plays without the BigSound graph"));
        } else {
            report.ok(&format!(
                "device {name}: graph not run yet; it reports its controls once something plays"
            ));
        }
        return;
    }
    let mut wanted = state.parameters.clone();
    // What a Bluetooth device holds the limiter to.
    wanted.insert("bigloud:limiter".into(), f64::from(u8::from(state.limiter)));
    wanted.insert("bigloud:ceiling_db".into(), state.ceiling_db);
    let mut differ: Vec<String> = internal_controls(&wanted)
        .into_iter()
        .filter(|(control, value)| {
            live.get(control)
                .is_none_or(|live| (live - value).abs() > 1e-5 * value.abs().max(1.0))
        })
        .map(|(control, _)| control)
        .collect();
    differ.sort();
    let profile = if state.profile_modified {
        format!("{}, adjusted", state.profile)
    } else {
        state.profile.clone()
    };
    if differ.is_empty() {
        report.ok(&format!(
            "device {name}: graph live with the controls of {profile}"
        ));
    } else {
        report.problem(&format!(
            "device {name}: graph differs from {profile} in {}",
            differ.join(", ")
        ));
    }
}

/// Runs every check; returns how many found a problem.
pub async fn run() -> usize {
    let mut report = Report::default();
    let drop_in = installed(&mut report, "WirePlumber drop-in", DROP_IN);
    installed(&mut report, "WirePlumber script", SCRIPT);
    installed(
        &mut report,
        "WirePlumber voice cleanup script",
        VOICE_SCRIPT,
    );
    let dump = pw_dump();
    if let Err(e) = &dump {
        report.problem(e);
    }
    let dump = dump.ok();
    if let Some(drop_in) = &drop_in {
        check_plugins(&mut report, drop_in, dump.as_deref());
    }
    match crate::state().await {
        Ok(state) => {
            if let Some(dump) = &dump {
                check_device(&mut report, &state, dump);
            }
            for fault in &state.faults {
                report.problem(&format!(
                    "fault: {fault} failed and passes its audio through unprocessed; \
                     turn processing off and on to reload it"
                ));
            }
        }
        Err(e) => report.problem(&format!("daemon: {e:#}")),
    }
    report.problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_host_per_process() {
        let client = serde_json::json!({"type": "PipeWire:Interface:Client",
            "info": {"props": {"application.process.binary": "wireplumber", "application.process.id": 7}}});
        let dump = vec![client.clone(), client];
        assert_eq!(hosts(&dump), [("WirePlumber", 7)]);
    }

    #[test]
    fn drop_in_plugins_pair_with_labels() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../configs/wireplumber/80-bigsound.conf.in"
        ))
        .unwrap();
        let found = plugins(&text);
        assert_eq!(found.len(), 6);
        assert!(found.contains(&("__BIG_LOUD_SO_PATH__".into(), "big_loud".into())));
        assert!(found.iter().all(|(_, label)| label.starts_with("big_")));
    }

    #[test]
    fn hrtf_and_channels_map_to_controls() {
        let controls = internal_controls(&HashMap::from([
            ("bighrtf:mode".into(), 2.0),
            ("bigbass:mix".into(), 0.3),
            ("bigloud:limiter".into(), 1.0),
        ]));
        assert_eq!(controls.len(), 13);
        assert_eq!(controls["hrtf_r:Gain 4"], 1.0);
        assert_eq!(controls["hrtf_l:Gain 1"], 0.0);
        assert_eq!(controls["bigbass_r:mix"], 0.3);
        assert_eq!(controls["bigloud:limiter"], 1.0);
    }
}
