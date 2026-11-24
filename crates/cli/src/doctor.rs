//! `bigsound doctor`: read-only checks of what makes BigSound process the
//! sound, one line each, `ok` or `problem`, under two lines naming the
//! versions and the system, so the output is a support report as it is.
//! With `--json`, one object whose checks carry stable ids and values
//! (see `report`); `docs/usuario/linha-de-comando.md` lists the ids.

mod devices;
mod measurement;
mod microphone;
mod mismatches;
mod processing;
mod report;

use bigsound_core::state::printable;
use bigsound_core::tool;
use report::Report;
use serde_json::json;
use std::ffi::{CStr, CString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const DROP_IN: &str = "wireplumber/wireplumber.conf.d/80-bigsound.conf";
const SCRIPT: &str = "wireplumber/scripts/bigsound/processing.lua";
/// The drop-in's other scripts, which its virtual component only wants: a
/// missing one leaves WirePlumber running without it, unreported.
const OTHER_SCRIPTS: [&str; 2] = [
    "wireplumber/scripts/bigsound/reopen-chosen.lua",
    "wireplumber/scripts/bigsound/multi-output.lua",
];
const VOICE_SCRIPT: &str = "wireplumber/scripts/bigsound/voice-cleanup.lua";

/// The user's directories WirePlumber looks in first: the variable, and
/// the folder under HOME it stands for when unset.
const USER_DIRS: [(&str, &str); 2] = [
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_DATA_HOME", ".local/share"),
];

/// `$name`, or `home_relative` under HOME; None when neither is an
/// absolute path, as a relative one would name a folder of the current
/// directory.
fn env_dir(name: &str, home_relative: &str) -> Option<PathBuf> {
    let absolute = |path: &PathBuf| path.is_absolute();
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(absolute)
        .or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            home.filter(absolute).map(|home| home.join(home_relative))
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
    let [config_home, data_home] = USER_DIRS;
    let mut dirs = if file == DROP_IN {
        let mut dirs: Vec<PathBuf> = env_dir(config_home.0, config_home.1).into_iter().collect();
        dirs.extend(env_dirs("XDG_CONFIG_DIRS", "/etc/xdg"));
        dirs.push("/etc".into());
        dirs
    } else {
        env_dir(data_home.0, data_home.1).into_iter().collect()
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

/// The copy WirePlumber loads, when exactly one exists. Check `id`:
/// `path` is the copy used or null, `shadowed` the copies it hides.
fn installed(report: &mut Report, id: &'static str, what: &str, file: &str) -> Option<PathBuf> {
    let found: Vec<PathBuf> = search_order(file)
        .into_iter()
        .filter(|path| path.is_file())
        .collect();
    match found.as_slice() {
        [] => {
            let values = json!({"path": null, "shadowed": []});
            report.problem(id, &format!("{what}: not installed"), values);
            None
        }
        [used] => {
            let values = json!({"path": used.display().to_string(), "shadowed": []});
            report.ok(id, &format!("{what}: {}", used.display()), values);
            Some(used.clone())
        }
        [used, shadowed @ ..] => {
            let shadowed: Vec<String> = shadowed.iter().map(|p| p.display().to_string()).collect();
            report.problem(
                id,
                &format!(
                    "{what}: {} shadows {}; remove the copy that is not current",
                    used.display(),
                    shadowed.join(", ")
                ),
                json!({"path": used.display().to_string(), "shadowed": shadowed}),
            );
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

/// The most labels read from one library: BigSound's hold one or two.
const LABELS_LIMIT: std::ffi::c_ulong = 16;

/// The labels the LADSPA library at `path` describes, in index order.
fn descriptor_labels(path: &Path) -> Result<Vec<String>, String> {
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
            // SAFETY: non-null, a NUL-terminated message dlerror keeps until the next call.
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
        let descriptor: extern "C" fn(std::ffi::c_ulong) -> *const ladspa_wrapper::Descriptor =
            std::mem::transmute(symbol);
        let mut labels = Vec::new();
        for index in 0..LABELS_LIMIT {
            let described = descriptor(index);
            if described.is_null() || (*described).label.is_null() {
                break;
            }
            labels.push(
                CStr::from_ptr((*described).label)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if labels.is_empty() {
            return Err("no descriptor".into());
        }
        Ok(labels)
    }
}

/// A variable of a process of this user, from `/proc/<pid>/environ`.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: /proc/PID/environ is never a FIFO"
)]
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

/// How long `pw-dump` may take: a stalled PipeWire must not hang the doctor.
const PW_DUMP_TIMEOUT: Duration = Duration::from_secs(5);
/// The objects `pw-dump` reports, or a problem saying why not.
fn pw_dump() -> Result<Vec<serde_json::Value>, String> {
    let stdout =
        tool::output("pw-dump", &["-N"], PW_DUMP_TIMEOUT).map_err(|e| format!("pw-dump: {e}"))?;
    serde_json::from_slice(&stdout).map_err(|e| format!("pw-dump: {e}"))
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

/// VoxLock's plugin, which an optional package ships: without its file the
/// drop-in's graph of it is never asked for, and that is no problem.
const OPTIONAL_PLUGIN: &str = "/usr/lib/ladspa/libvoxlock.so";

/// `plugins` without the optional one while its file is not there, as
/// `exists` tells.
fn without_absent_optional(
    mut plugins: Vec<(String, String)>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<(String, String)> {
    plugins.retain(|(path, _)| path != OPTIONAL_PLUGIN || exists(Path::new(path)));
    plugins
}

/// The largest drop-in read: BigSound's is a few kilobytes.
const DROP_IN_LIMIT: usize = 256 * 1024;

fn check_plugins(report: &mut Report, drop_in: &Path, dump: Option<&[serde_json::Value]>) {
    const ID: &str = "plugins.load";
    let read = bigsound_core::state_files::open_nonblocking(drop_in)
        .and_then(|file| bigsound_core::state_files::read_bounded(file, DROP_IN_LIMIT));
    let Some(text) = read.ok().and_then(|bytes| String::from_utf8(bytes).ok()) else {
        let values = json!({"drop_in": drop_in.display().to_string(), "error": "unreadable"});
        report.problem(
            ID,
            &format!("plugins: cannot read {}", drop_in.display()),
            values,
        );
        return;
    };
    let plugins = without_absent_optional(plugins(&text), Path::exists);
    if plugins.is_empty() {
        report.problem(ID, "plugins: the drop-in names none", json!({"count": 0}));
        return;
    }
    let mut failed = false;
    for (path, label) in &plugins {
        match descriptor_labels(Path::new(path)) {
            Ok(found) if found.contains(label) => {}
            Ok(found) => {
                failed = true;
                let found = found.join(", ");
                report.problem(
                    ID,
                    &format!("plugin {path}: describes {found}, not {label}"),
                    json!({"path": path, "label": label, "error": format!("describes {found}")}),
                );
            }
            Err(e) => {
                failed = true;
                report.problem(
                    ID,
                    &format!("plugin {path}: {e}"),
                    json!({"path": path, "label": label, "error": e}),
                );
            }
        }
    }
    if !failed {
        report.ok(
            ID,
            &format!("plugins: {} load and describe their labels", plugins.len()),
            json!({"count": plugins.len()}),
        );
    }
    if let Some(dump) = dump {
        check_search_path(report, &plugins, dump);
    }
}

/// Whether the hosts of the graphs find `plugins` on their LADSPA search
/// path, the only directories a converter graph loads a plugin from.
fn check_search_path(
    report: &mut Report,
    plugins: &[(String, String)],
    dump: &[serde_json::Value],
) {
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
        let values = json!({"host": host, "search_path": search, "outside": outside});
        if outside.is_empty() {
            report.ok(
                "plugins.search-path",
                &format!("{host} finds the plugins on its LADSPA path"),
                values,
            );
        } else {
            report.problem(
                "plugins.search-path",
                &format!(
                    "{host}'s LADSPA path ({search}) leaves out {}",
                    outside.join(", ")
                ),
                values,
            );
        }
    }
}

/// What lets a filter graph load LADSPA plugins, under the SPA plugin
/// directory. BigSound's graph is one; Arch and BigLinux ship it in
/// `pipewire-audio`.
const LADSPA_SUPPORT: &str = "filter-graph/libspa-filter-graph-plugin-ladspa.so";
/// Every PipeWire process loads it, so its folder is the SPA plugin
/// directory the process uses: `SPA_PLUGIN_DIR`, or the one it was built for.
const SPA_SUPPORT: &str = "/support/libspa-support.so";
/// What `/proc/<pid>/maps` may hold; a process maps a few thousand files.
const MAPS_LIMIT: u64 = 4 * 1024 * 1024;

/// The SPA plugin directory in a process's `/proc/<pid>/maps`.
fn spa_plugin_dir(maps: &str) -> Option<PathBuf> {
    maps.lines().find_map(|line| {
        let (_, path) = line.split_at(line.find('/')?);
        // A library replaced on disk since the process loaded it.
        let path = path.strip_suffix(" (deleted)").unwrap_or(path);
        path.strip_suffix(SPA_SUPPORT).map(PathBuf::from)
    })
}

/// Whether PipeWire and WirePlumber can load a LADSPA plugin into a filter
/// graph, looked up where each process loads its SPA plugins from.
fn check_ladspa_support(report: &mut Report, dump: &[serde_json::Value]) {
    for (host, pid) in hosts(dump) {
        let mut maps = String::new();
        #[expect(
            clippy::disallowed_methods,
            reason = "kept: a process's maps under /proc are never a FIFO"
        )]
        let read = std::fs::File::open(format!("/proc/{pid}/maps"))
            .and_then(|file| file.take(MAPS_LIMIT).read_to_string(&mut maps));
        const ID: &str = "pipewire.ladspa-support";
        let plugin_dir = match read {
            Ok(_) => spa_plugin_dir(&maps),
            Err(e) => {
                report.problem(
                    ID,
                    &format!("{host}: where it loads its plugins from is unknown: {e}"),
                    json!({"host": host, "path": null, "error": e.to_string()}),
                );
                continue;
            }
        };
        let Some(plugin_dir) = plugin_dir else {
            let error = format!("no {SPA_SUPPORT} loaded");
            report.problem(
                ID,
                &format!("{host}: where it loads its plugins from is unknown: {error}"),
                json!({"host": host, "path": null, "error": error}),
            );
            continue;
        };
        let support = plugin_dir.join(LADSPA_SUPPORT);
        let values = json!({"host": host, "path": support.display().to_string()});
        if support.is_file() {
            report.ok(
                ID,
                &format!("{host} can load LADSPA plugins: {}", support.display()),
                values,
            );
        } else {
            report.problem(
                ID,
                &format!(
                    "{host} cannot load LADSPA plugins, so no device is processed: {} is \
                     missing; install pipewire-audio (sudo pacman -S pipewire-audio)",
                    support.display()
                ),
                values,
            );
        }
    }
}

/// The WirePlumber files; returns the drop-in WirePlumber loads.
fn check_files(report: &mut Report) -> Option<PathBuf> {
    let unknown: Vec<&str> = USER_DIRS
        .iter()
        .filter(|(name, home_relative)| env_dir(name, home_relative).is_none())
        .map(|(name, _)| *name)
        .collect();
    if !unknown.is_empty() {
        report.problem(
            "files.home",
            &format!(
                "HOME, {}: not an absolute path, so your own copies, which WirePlumber \
                 prefers, are not checked; set HOME",
                unknown.join(", ")
            ),
            json!({"variables": unknown}),
        );
    }
    let drop_in = installed(report, "files.drop-in", "WirePlumber drop-in", DROP_IN);
    for script in std::iter::once(SCRIPT).chain(OTHER_SCRIPTS) {
        installed(report, "files.script", "WirePlumber script", script);
    }
    installed(
        report,
        "files.voice-script",
        "WirePlumber voice cleanup script",
        VOICE_SCRIPT,
    );
    drop_in
}

/// What `PRETTY_NAME` says in an os-release file, without its quotes.
fn pretty_name(os_release: &str) -> Option<String> {
    let value = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?
        .trim();
    let unquoted = ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(value);
    Some(printable(unquoted)).filter(|name| !name.is_empty())
}

/// The versions of PipeWire and WirePlumber in `dump`: the server's core
/// and WirePlumber's client.
fn versions(dump: &[serde_json::Value]) -> (Option<String>, Option<String>) {
    let mut pipewire = None;
    let mut wireplumber = None;
    for object in dump {
        let props = &object["info"]["props"];
        match object["type"].as_str() {
            Some("PipeWire:Interface:Core") => {
                pipewire = object["info"]["version"].as_str().map(printable);
            }
            Some("PipeWire:Interface:Client")
                if props["application.process.binary"] == "wireplumber" =>
            {
                wireplumber = props["application.version"].as_str().map(printable);
            }
            _ => {}
        }
    }
    (pipewire, wireplumber)
}

/// What a support request needs before any check: the versions of BigSound,
/// PipeWire and WirePlumber, the system and the desktop.
fn print_header(report: &mut Report, dump: Option<&[serde_json::Value]>) {
    let unknown = || String::from("unknown");
    let (pipewire, wireplumber) = dump.map(versions).unwrap_or_default();
    let text = format!(
        "BigSound {}, PipeWire {}, WirePlumber {}",
        env!("CARGO_PKG_VERSION"),
        pipewire.clone().unwrap_or_else(unknown),
        wireplumber.clone().unwrap_or_else(unknown)
    );
    let bigsound = Some(env!("CARGO_PKG_VERSION").to_string());
    let fields = [
        ("bigsound", bigsound),
        ("pipewire", pipewire),
        ("wireplumber", wireplumber),
    ];
    report.header("version", &text, fields);
    #[expect(
        clippy::disallowed_methods,
        reason = "kept: os-release and /proc/sys, which only the system writes"
    )]
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let system = read("/etc/os-release")
        .or_else(|| read("/usr/lib/os-release"))
        .and_then(|text| pretty_name(&text));
    let kernel = read("/proc/sys/kernel/osrelease").map(|release| printable(release.trim()));
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .map(|desktop| printable(&desktop));
    let text = format!(
        "{}, Linux {}, desktop {}",
        system.clone().unwrap_or_else(unknown),
        kernel.clone().unwrap_or_else(unknown),
        desktop.clone().unwrap_or_else(unknown)
    );
    let fields = [("system", system), ("kernel", kernel), ("desktop", desktop)];
    report.header("system", &text, fields);
}

/// Runs every check, printing a line each, or with `json` one object at
/// the end; fails once one found a problem.
pub fn run(json: bool) -> ExitCode {
    let mut report = Report::new(json, bigsound_core::redact::Identity::of_this_session());
    let dump = pw_dump();
    print_header(&mut report, dump.as_deref().ok());
    let drop_in = check_files(&mut report);
    if let Err(e) = &dump {
        report.problem("pipewire.dump", e, json!({"error": e}));
    }
    let dump = dump.ok();
    if let Some(drop_in) = &drop_in {
        check_plugins(&mut report, drop_in, dump.as_deref());
    }
    if let Some(dump) = &dump {
        check_ladspa_support(&mut report, dump);
    }
    match crate::read_state() {
        Ok(state) => {
            processing::check_state(&mut report, &state, dump.as_deref());
            if let (true, Some(dump)) = (state.enabled, &dump) {
                devices::check_devices(&mut report, dump);
            }
        }
        Err(e) => {
            let error = format!("{e:#}");
            report.problem(
                "state.read",
                &format!("state: {error}"),
                json!({"error": error}),
            );
        }
    }
    microphone::check_microphone(&mut report, dump.as_deref());
    report.finish()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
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
        let noise_filters = [
            (
                "/usr/lib/ladspa/libdfn3_ladspa.so".to_owned(),
                "deep_filter_net3_rs_mono".to_owned(),
            ),
            (
                "/usr/lib/ladspa/libdpdfnet_native.so".to_owned(),
                "dpdfnet_native_48hr".to_owned(),
            ),
            (OPTIONAL_PLUGIN.to_owned(), "voxlock_native_raw".to_owned()),
        ];
        assert_eq!(found.len(), 11);
        // VoxLock's package is optional: only its plugin may be absent.
        assert_eq!(without_absent_optional(found.clone(), |_| true), found);
        let without = without_absent_optional(found.clone(), |_| false);
        assert_eq!(without.len(), 10);
        assert!(without.iter().all(|pair| pair.0 != OPTIONAL_PLUGIN));
        assert!(found.contains(&("__BIG_LOUD_SO_PATH__".into(), "big_loud".into())));
        assert!(found.contains(&("__BIG_EQ_SO_PATH__".into(), "big_correction".into())));
        assert!(
            found
                .iter()
                .all(|pair| pair.1.starts_with("big_") || noise_filters.contains(pair))
        );
    }

    /// Lines in the shape of `/proc/<pid>/maps` (proc(5)): the path is the
    /// last field, after five that hold no `/`.
    #[test]
    fn plugin_dir_from_maps() {
        let support = "7f00-7f10 r-xp 00000000 00:1f 4242   ";
        let cases = [
            (
                format!("{support}/usr/lib/spa-0.2/support/libspa-support.so"),
                Some("/usr/lib/spa-0.2"),
            ),
            (
                format!(
                    "7f00-7f10 r--p 00000000 00:1f 1 /usr/lib/libc.so.6\n\
                     {support}/opt/my spa/support/libspa-support.so (deleted)"
                ),
                Some("/opt/my spa"),
            ),
            (
                format!("{support}/usr/lib/spa-0.2/support/libspa-journal.so"),
                None,
            ),
            (
                String::from("7f00-7f10 rw-p 00000000 00:00 0   [heap]"),
                None,
            ),
            (String::new(), None),
        ];
        for (maps, expected) in cases {
            assert_eq!(spa_plugin_dir(&maps), expected.map(PathBuf::from), "{maps}");
        }
    }

    /// Oracle: os-release(5), whose values may be quoted either way.
    #[test]
    fn system_name_from_os_release() {
        let cases = [
            (
                "NAME=\"BigLinux\"\nPRETTY_NAME=\"BigLinux 2026\"\n",
                Some("BigLinux 2026"),
            ),
            ("PRETTY_NAME='Arch Linux'", Some("Arch Linux")),
            ("PRETTY_NAME=Arch", Some("Arch")),
            ("PRETTY_NAME=\"\"", None),
            ("PRETTY_NAME=\"a\u{1b}]52;c;bad\u{7}\"", Some("a]52;c;bad")),
            ("NAME=Arch", None),
        ];
        for (text, expected) in cases {
            assert_eq!(pretty_name(text).as_deref(), expected, "{text:?}");
        }
    }
}
