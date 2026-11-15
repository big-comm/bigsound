//! `bigsound doctor`: read-only checks of what makes BigSound process the
//! sound, one line each, `ok` or `problem`, under two lines naming the
//! versions and the system, so the output is a support report as it is.
//! With `--json`, one object whose checks carry stable ids and values
//! (see `report`); `docs/usuario/linha-de-comando.md` lists the ids.

// allow-noisy-log: the report of `bigsound doctor` is its output.

mod devices;
mod measurement;
mod report;

use crate::State;
use report::Report;
use serde_json::json;
use std::ffi::{CStr, CString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

const DROP_IN: &str = "wireplumber/wireplumber.conf.d/80-bigsound.conf";
const SCRIPT: &str = "wireplumber/scripts/bigsound/processing.lua";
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
        let descriptor: extern "C" fn(std::ffi::c_ulong) -> *const ladspa_wrapper::Descriptor =
            std::mem::transmute(symbol);
        let head = descriptor(0);
        if head.is_null() || (*head).label.is_null() {
            return Err("no descriptor".into());
        }
        Ok(CStr::from_ptr((*head).label).to_string_lossy().into_owned())
    }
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

/// How long `pw-dump` may take: a stalled PipeWire must not hang the doctor.
const PW_DUMP_TIMEOUT: Duration = Duration::from_secs(5);
/// What a tool may print on stdout, the bound the daemon gives `pw-dump`.
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const ERROR_LIMIT: usize = 64 * 1024;

/// What `program` prints on stdout, run with `args`, untranslated, within
/// `timeout` and [`OUTPUT_LIMIT`]; an error, prefixed with the program, when
/// it does not start, fails, or passes either bound. Every program the doctor
/// starts goes through here.
fn tool_output(program: &str, args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the owner of every program the doctor starts"
    )]
    let mut command = Command::new(program);
    let mut child = command
        .args(args)
        .env("LC_ALL", "C")
        .env_remove("LANGUAGE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let stdout = capture_pipe(child.stdout.take().expect("piped stdout"), OUTPUT_LIMIT);
    let stderr = capture_pipe(child.stderr.take().expect("piped stderr"), ERROR_LIMIT);
    let deadline = Instant::now() + timeout;
    let received = captured_by(&stdout, deadline, timeout)
        .and_then(|out| Ok((out, captured_by(&stderr, deadline, timeout)?)));
    if received.is_err() {
        // It may still run, blocked on a full pipe or a silent server. An
        // error here means it already exited, which `wait` collects.
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("{program}: {e}"))?;
    let (stdout, stderr) = received.map_err(|e| format!("{program}: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{program}: {}",
            printable(String::from_utf8_lossy(&stderr).trim())
        ));
    }
    Ok(stdout)
}

/// The objects `pw-dump` reports, or a problem saying why not.
fn pw_dump() -> Result<Vec<serde_json::Value>, String> {
    let stdout = tool_output("pw-dump", &["-N"], PW_DUMP_TIMEOUT)?;
    serde_json::from_slice(&stdout).map_err(|e| format!("pw-dump: {e}"))
}

/// `text` from another program without C0 and C1 control characters, as the
/// daemon sends its own: an escape sequence printed to a terminal can rewrite
/// earlier lines or set the clipboard.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// What `pipe` delivers until it closes, read on a thread of its own so
/// two pipes drain at once; an error once it passes `limit` bytes.
fn capture_pipe(
    pipe: impl Read + Send + 'static,
    limit: usize,
) -> Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = match pipe.take(limit as u64 + 1).read_to_end(&mut bytes) {
            Ok(_) if bytes.len() > limit => Err(format!("printed more than {limit} bytes")),
            Ok(_) => Ok(bytes),
            Err(e) => Err(e.to_string()),
        };
        // The receiver is gone only once the doctor gave up on the run.
        let _ = tx.send(result);
    });
    rx
}

/// What `rx` delivers before `deadline`, which is `timeout` after the start.
fn captured_by(
    rx: &Receiver<Result<Vec<u8>, String>>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| format!("no answer within {} s", timeout.as_secs()))?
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
    const ID: &str = "plugins.load";
    let Ok(text) = std::fs::read_to_string(drop_in) else {
        let values = json!({"drop_in": drop_in.display().to_string(), "error": "unreadable"});
        report.problem(
            ID,
            &format!("plugins: cannot read {}", drop_in.display()),
            values,
        );
        return;
    };
    let plugins = plugins(&text);
    if plugins.is_empty() {
        report.problem(ID, "plugins: the drop-in names none", json!({"count": 0}));
        return;
    }
    let mut failed = false;
    for (path, label) in &plugins {
        match descriptor_label(Path::new(path)) {
            Ok(found) if found == *label => {}
            Ok(found) => {
                failed = true;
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

/// Whether output `node_name` is playing, as `pw-dump` shows its node.
fn node_running(dump: &[serde_json::Value], node_name: &str) -> bool {
    dump.iter().any(|object| {
        object["type"] == "PipeWire:Interface:Node"
            && object["info"]["props"]["node.name"] == node_name
            && object["info"]["state"] == "running"
    })
}

/// The verdicts on what the daemon reports: whether PipeWire took the last
/// change and, once it did, whether WirePlumber runs BigSound's
/// configuration and the processed device's graph; the plugins that
/// failed. `dump`, when `pw-dump` answered, tells a device that plays
/// without the graph from one that has not played yet.
fn check_state(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    if state.pipewire_error.is_empty() {
        check_configuration(report, state, dump);
    } else {
        // What the daemon says of WirePlumber and the device comes from
        // its last reconcile that worked, which may be none, so it goes
        // unjudged.
        report.problem(
            "daemon.pipewire-error",
            &format!(
                "PipeWire did not take the last change: {}; BigSound tries again at the next \
                 change, or run bigsound disable and bigsound enable",
                state.pipewire_error
            ),
            json!({"error": state.pipewire_error}),
        );
    }
    for fault in &state.faults {
        report.problem(
            "daemon.fault",
            &format!(
                "fault: {fault} failed and passes its audio through unprocessed; \
                 turn processing off and on to reload it"
            ),
            json!({"plugin": fault}),
        );
    }
    if !state.failed_modules.is_empty() {
        report.problem(
            "daemon.failed-modules",
            &format!(
                "the controls of {} change nothing until their graph reloads",
                state.failed_modules.join(", ")
            ),
            json!({"modules": state.failed_modules}),
        );
    }
}

/// Whether WirePlumber runs BigSound's configuration and, when it does,
/// the processed device.
fn check_configuration(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    const ID: &str = "wireplumber.configuration";
    match state.configuration_loaded {
        Some(true) => {
            report.ok(ID, "WirePlumber runs BigSound's configuration", json!({}));
            check_device(report, state, dump);
        }
        Some(false) => report.problem(
            ID,
            "WirePlumber has not loaded BigSound's configuration, so no device is processed; \
             run systemctl --user restart wireplumber.service",
            json!({}),
        ),
        None => report.problem(
            "daemon.version",
            "the daemon running is older than this command; \
             run systemctl --user restart bigsound-daemon.service",
            json!({}),
        ),
    }
}

/// The verdict on the device in use's graph, check `device.graph`, whose
/// `graph` value says which: `live`, `mismatched`, `not-run`, `unknown`,
/// `missing` (it plays without the graph), `original` (Som original, no
/// graph by choice), `limiter` (Som original on Bluetooth) or
/// `unexpected` (Som original, yet a graph reports controls).
fn check_device(report: &mut Report, state: &State, dump: Option<&[serde_json::Value]>) {
    if !state.enabled {
        let values = json!({"enabled": false, "device": null});
        report.ok(
            "processing.state",
            "processing: off, no graph loaded",
            values,
        );
        return;
    }
    if state.device.is_empty() {
        report.ok(
            "processing.state",
            "processing: on; the system output is not a sound card or Bluetooth device",
            json!({"enabled": true, "device": null}),
        );
        return;
    }
    let name = format!("{} [{}]", state.device_description, state.device);
    let values = |graph: &str| {
        json!({
            "device": state.device,
            "description": state.device_description,
            "profile": state.profile,
            "adjusted": state.profile_modified,
            "graph": graph,
            "mismatched_controls": state.mismatched_controls,
        })
    };
    const ID: &str = "device.graph";
    if state.profile == crate::ORIGINAL {
        if state.device_bluetooth {
            report.ok(
                ID,
                &format!(
                    "device {name}: Som original, without BigSound's graph but for the \
                     Bluetooth limiter at {:.1} dB",
                    state.ceiling_db
                ),
                values("limiter"),
            );
        } else if state.live {
            report.problem(
                ID,
                &format!(
                    "device {name}: Som original, yet a graph reports controls; restart \
                     WirePlumber (systemctl --user restart wireplumber.service) to load \
                     BigSound's current script"
                ),
                values("unexpected"),
            );
        } else {
            report.ok(
                ID,
                &format!(
                    "device {name}: Som original, the sound as it comes, without BigSound's graph"
                ),
                values("original"),
            );
        }
        return;
    }
    // A graph reports its controls once it has run.
    if !state.live {
        match dump {
            Some(dump) if node_running(dump, &state.device) => report.problem(
                ID,
                &format!("device {name}: plays without the BigSound graph"),
                values("missing"),
            ),
            Some(_) => report.ok(
                ID,
                &format!(
                    "device {name}: graph not run yet; it reports its controls once something \
                     plays"
                ),
                values("not-run"),
            ),
            None => report.problem(
                ID,
                &format!(
                    "device {name}: graph not seen running, and without pw-dump whether it \
                     plays is unknown"
                ),
                values("unknown"),
            ),
        }
        return;
    }
    let profile = if state.profile_modified {
        format!("{}, adjusted", state.profile)
    } else {
        state.profile.clone()
    };
    if state.mismatched_controls.is_empty() {
        report.ok(
            ID,
            &format!("device {name}: graph live with the controls of {profile}"),
            values("live"),
        );
    } else {
        report.problem(
            ID,
            &format!(
                "device {name}: graph differs from {profile} in {}; \
                 turn processing off and on to set them again",
                state.mismatched_controls.join(", ")
            ),
            values("mismatched"),
        );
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
    installed(report, "files.script", "WirePlumber script", SCRIPT);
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
pub async fn run(json: bool) -> ExitCode {
    let mut report = Report::new(json, std::env::var_os("HOME").as_deref());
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
    match crate::state().await {
        Ok(state) => {
            check_state(&mut report, &state, dump.as_deref());
            if let (true, Some(dump)) = (state.enabled, &dump) {
                devices::check_devices(&mut report, dump);
            }
        }
        Err(e) => {
            let error = format!("{e:#}");
            report.problem(
                "daemon.connection",
                &format!("daemon: {error}"),
                json!({"error": error}),
            );
        }
    }
    report.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A case's name, what differs from [`healthy`], the state of the
    /// device's node, the exit status the spec gives and a fact the report
    /// must name.
    type Case = (
        &'static str,
        fn(&mut State),
        &'static str,
        ExitCode,
        &'static str,
    );

    const VERDICTS: [Case; 11] = [
        (
            "all good",
            |_| {},
            "running",
            ExitCode::SUCCESS,
            "graph live",
        ),
        (
            "configuration not loaded",
            |s| s.configuration_loaded = Some(false),
            "idle",
            ExitCode::FAILURE,
            "systemctl --user restart wireplumber.service",
        ),
        (
            "daemon older than the client",
            |s| s.configuration_loaded = None,
            "idle",
            ExitCode::FAILURE,
            "bigsound-daemon.service",
        ),
        (
            "controls differ",
            |s| s.mismatched_controls = vec!["bigeq:1k".into(), "bigloud:amount".into()],
            "running",
            ExitCode::FAILURE,
            "bigeq:1k, bigloud:amount",
        ),
        (
            "plugin failed",
            |s| {
                s.faults = vec!["big_loud".into()];
                s.failed_modules = vec!["bigloud".into()];
            },
            "running",
            ExitCode::FAILURE,
            "the controls of bigloud",
        ),
        (
            "PipeWire refused",
            |s| s.pipewire_error = "pw-cli failed".into(),
            "running",
            ExitCode::FAILURE,
            "pw-cli failed",
        ),
        (
            "plays without the graph",
            |s| s.live = false,
            "running",
            ExitCode::FAILURE,
            "plays without the BigSound graph",
        ),
        (
            "not played yet",
            |s| s.live = false,
            "suspended",
            ExitCode::SUCCESS,
            "graph not run yet",
        ),
        (
            "Som original plays without a graph by choice",
            |s| {
                s.profile = crate::ORIGINAL.into();
                s.live = false;
            },
            "running",
            ExitCode::SUCCESS,
            "Som original, the sound as it comes",
        ),
        (
            "Som original on Bluetooth keeps the limiter",
            |s| {
                s.profile = crate::ORIGINAL.into();
                s.device_bluetooth = true;
                s.ceiling_db = -1.5;
            },
            "running",
            ExitCode::SUCCESS,
            "but for the Bluetooth limiter at -1.5 dB",
        ),
        (
            "Som original yet a graph runs",
            |s| s.profile = crate::ORIGINAL.into(),
            "running",
            ExitCode::FAILURE,
            "yet a graph reports controls",
        ),
    ];

    #[test]
    fn pipe_capture_stops_past_limit() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let at_limit = capture_pipe(std::io::Cursor::new(vec![b'x'; 4]), 4);
        assert_eq!(
            captured_by(&at_limit, deadline, Duration::from_secs(1)),
            Ok(vec![b'x'; 4])
        );
        let past_limit = capture_pipe(std::io::Cursor::new(vec![b'x'; 5]), 4);
        assert!(captured_by(&past_limit, deadline, Duration::from_secs(1)).is_err());
    }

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

    /// Processing on, a device whose graph has run with the controls
    /// wanted, WirePlumber running BigSound's configuration.
    fn healthy() -> State {
        State {
            enabled: true,
            device: "alsa_output.card".into(),
            device_description: "Card".into(),
            profile: "BigSound".into(),
            live: true,
            configuration_loaded: Some(true),
            ..State::default()
        }
    }

    fn node(state: &str) -> Vec<serde_json::Value> {
        vec![serde_json::json!({"type": "PipeWire:Interface:Node",
            "info": {"state": state, "props": {"node.name": "alsa_output.card"}}})]
    }

    /// `--json` names the verdict on the device in use `device.graph`, and
    /// says in `graph` which it is.
    #[test]
    fn device_graph_check_names_its_kind() {
        for (change, graph) in [
            (None, "live"),
            (Some(false), "original"),
            (Some(true), "limiter"),
        ] {
            let mut state = healthy();
            if let Some(bluetooth) = change {
                state.profile = crate::ORIGINAL.into();
                state.device_bluetooth = bluetooth;
                state.live = bluetooth;
            }
            let mut report = Report::new(true, None);
            check_state(&mut report, &state, Some(&node("running")));
            let json = report.to_json();
            let ids: Vec<&str> = json["checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|check| check["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, ["wireplumber.configuration", "device.graph"]);
            let device = &json["checks"][1];
            assert_eq!(device["status"], "ok", "{device}");
            assert_eq!(device["values"]["graph"], graph, "{device}");
            assert_eq!(device["values"]["device"], "alsa_output.card");
        }
    }

    #[test]
    fn verdicts_on_daemon_state() {
        for (case, change, node_state, expected, fact) in VERDICTS {
            let mut state = healthy();
            change(&mut state);
            let mut report = Report::default();
            check_state(&mut report, &state, Some(&node(node_state)));
            assert_eq!(report.exit_code(), expected, "{case}: {:?}", report.lines);
            assert!(
                report.lines.iter().any(|line| line.contains(fact)),
                "{case}: no line names {fact:?} in {:?}",
                report.lines
            );
        }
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
