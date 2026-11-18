//! Filter-chain configuration pipeline.
//!
//! Each loader hosts a module in its own client context. PipeWire schedules
//! the exported nodes as part of the shared graph; the clients retain their
//! own processing threads. Generated arguments follow XDG_CONFIG_HOME.

pub mod capture;
mod echo_cancel;
mod gain_safety;
mod graph;
mod migration;
mod nodes;
mod output;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::atomic_write_private as atomic_write;
#[cfg(test)]
use std::fs::read_to_string;

use log::{debug, info};

use crate::config::AppSettings;

pub use capture::{ai_node_in_mic_chain, cascade_mic_off, mic_chain_wanted};
pub(crate) use echo_cancel::{AEC_LIBRARY, AEC_NODE_LATENCY};
pub use echo_cancel::{
    EC_CAPTURE_NODE_NAME, EC_SOURCE_NAME, ECHO_CANCEL_CONF_FILE,
    build_echo_cancel_conf_settings as build_echo_cancel_conf,
};
pub(crate) use output::GATE_THRESHOLD_FLOOR_DB;
pub use output::{
    OUTPUT_CAPTURE_NODE_NAME, OUTPUT_CONF_FILE, OUTPUT_DESCRIPTION, OUTPUT_NODE_NAME,
    OUTPUT_SINK_FILE, build_output_conf as build_output_conf_for, build_output_sink_props,
    output_ai_processing,
};

#[must_use]
pub fn pwloader_args_dir() -> PathBuf {
    crate::config::config_dir()
}

#[must_use]
pub fn output_conf_path() -> PathBuf {
    pwloader_args_dir().join(OUTPUT_CONF_FILE)
}

#[must_use]
pub fn output_sink_path() -> PathBuf {
    pwloader_args_dir().join(OUTPUT_SINK_FILE)
}

#[must_use]
pub fn echo_cancel_conf_path() -> PathBuf {
    pwloader_args_dir().join(ECHO_CANCEL_CONF_FILE)
}

/// Only application-owned names belong here. In particular,
/// `pipewire/filter-chain.conf` is a user configuration, not ours to remove.
const LEGACY_FILES: &[&str] = &[
    "pipewire/filter-chain.conf.d/source-gtcrn-smart.conf",
    "pipewire/filter-chain.conf.d/source-ulunas-smart.conf",
    "pipewire/filter-chain.conf.d/source-rnnoise.conf",
    "pipewire/filter-chain.conf.d/source-rnnoise-smart.conf",
    "pipewire/filter-chain.conf.d/source-rnnoise-config.conf",
    "pipewire/filter-chain.conf.d/big-output-filter.conf",
    "pipewire/big-output-filter.conf",
    "pipewire/filter-chain.conf.d/20-biglinux-output.conf",
    "pipewire/pipewire.conf.d/50-biglinux-microphone-realtime.conf",
    "wireplumber/wireplumber.conf.d/50-biglinux-output-routing.conf",
    "wireplumber/wireplumber.conf.d/50-biglinux-microphone-routing.conf",
    "pipewire/biglinux-microphone-echocancel.conf",
    "pipewire/filter-chain.conf.d/05-biglinux-echocancel.conf",
    "pipewire/filter-chain.conf.d/10-biglinux-microphone.conf",
    "pipewire/biglinux-microphone-output.conf",
];

fn archive_legacy_under(root: &Path) {
    for rel in LEGACY_FILES {
        let path = root.join(rel);
        if let Err(error) = migration::archive(&path) {
            log::warn!("pipeline: leaving {} unchanged: {error}", path.display());
        }
    }
}

/// Arguments of loaders no release runs any more, generated in the args
/// directory.
const RETIRED_ARGS: &[&str] = &["mic.args"];

/// Retire what older releases left in this account, once. A backup is kept of
/// each old application-owned file; a failed backup leaves the original in
/// place and is reported in the log. Rename the marker when the lists below
/// grow, so accounts that already ran the purge run it again.
pub fn purge_legacy_files() {
    let marker = pwloader_args_dir().join("legacy-purged-2");
    if marker.exists() {
        return;
    }
    let config = crate::config::xdg_config_home();
    archive_legacy_under(&config);
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = Path::new(&runtime).join("gtcrn-ladspa-controls");
        let _ = fs::remove_file(&path);
    }
    for name in RETIRED_ARGS {
        let _ = remove_file_if_exists(&pwloader_args_dir().join(name));
    }
    purge_legacy_services();
    retire_user_units(&config);
    if let Err(error) = atomic_write(&marker, b"") {
        log::warn!("pipeline: legacy cleanup will run again: {error}");
    }
}

fn purge_legacy_services() {
    // `-filters.service` hosted both chains in one pwloader and declares
    // `Conflicts=` against the per-side units, so an enabled copy left by that
    // release stops mic and output the moment it starts. Upgrading cannot
    // remove the file — a machine that ran that build carries it unowned under
    // /usr/lib/systemd/user, observed on the maintainer's workstation — but
    // disabling it defuses the conflict.
    const LEGACY_USER_UNITS: &[&str] = &[
        "biglinux-microphone-echocancel.service",
        "biglinux-microphone-filters.service",
    ];
    for unit in LEGACY_USER_UNITS {
        let result = BigSubprocessSpec::builder()
            .program("/usr/bin/systemctl")
            .args(["--user", "disable", "--now", unit])
            .allow_list(["/usr/bin/systemctl"])
            .stdout(BigSubprocessOutputMode::Null)
            .stderr(BigSubprocessOutputMode::Null)
            .build()
            .run();
        match result {
            Ok(o) if o.status.success() => info!("pipeline: stopped legacy service {unit}"),
            Ok(_) => debug!("pipeline: legacy service {unit} not present"),
            Err(e) => debug!("pipeline: systemctl invocation failed for {unit}: {e}"),
        }
    }
}

/// Loader units no release ships: the microphone's own filter chain, which
/// runs inside each microphone now, and the opt-in loopback that recorded
/// from it.
const RETIRED_USER_UNITS: &[&str] = &[
    "biglinux-microphone-mic.service",
    "biglinux-microphone-call-source.service",
];

/// Stop the retired units still running from before the upgrade, then
/// [`unlink_retired_units`].
fn retire_user_units(config: &Path) {
    for unit in RETIRED_USER_UNITS {
        let stopped = BigSubprocessSpec::builder()
            .program("/usr/bin/systemctl")
            .args(["--user", "stop", unit])
            .allow_list(["/usr/bin/systemctl"])
            .stdout(BigSubprocessOutputMode::Null)
            .stderr(BigSubprocessOutputMode::Null)
            .build()
            .run();
        if let Err(e) = stopped {
            log::warn!("pipeline: the retired {unit} keeps running until logout: {e}");
        }
    }
    unlink_retired_units(config);
}

/// Remove the links an account made for the retired units under
/// `config`/systemd/user, which `systemctl disable` cannot remove without the
/// unit file.
fn unlink_retired_units(config: &Path) {
    for unit in RETIRED_USER_UNITS {
        for wants in ["default.target.wants", "pipewire.service.wants"] {
            let link = config.join("systemd/user").join(wants).join(unit);
            if link.is_symlink()
                && let Err(error) = fs::remove_file(&link)
            {
                log::warn!("pipeline: leaving {}: {error}", link.display());
            }
        }
    }
}

/// Write the loaders' arguments; the echo canceller becomes the smart filter
/// of `microphone`, the `node.name` of the microphone it captures. Whether
/// the canceller's arguments changed.
pub fn apply(settings: &AppSettings, microphone: Option<&str>) -> io::Result<bool> {
    apply_to_dir(settings, &pwloader_args_dir(), microphone)
}

/// Avoid needless atomic replacements, fsyncs and file-monitor events.
/// Whether the file changed.
fn write_if_changed(path: &Path, contents: &str) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|existing| existing == contents.as_bytes()) {
        return Ok(false);
    }
    atomic_write(path, contents.as_bytes()).map(|()| true)
}

/// [`apply`] into `args_dir`.
pub fn apply_to_dir(
    settings: &AppSettings,
    args_dir: &Path,
    microphone: Option<&str>,
) -> io::Result<bool> {
    // Keep output arguments ready, even while the output unit is stopped.
    write_if_changed(
        &args_dir.join(OUTPUT_CONF_FILE),
        &output::build_output_conf(settings),
    )?;
    write_if_changed(
        &args_dir.join(OUTPUT_SINK_FILE),
        &output::build_output_sink_props(),
    )?;

    let ec_path = args_dir.join(ECHO_CANCEL_CONF_FILE);
    if settings.echo_cancel.enabled {
        write_if_changed(
            &ec_path,
            &echo_cancel::build_echo_cancel_conf_settings(&settings.echo_cancel, microphone),
        )
    } else {
        let existed = ec_path.exists();
        remove_file_if_exists(&ec_path)?;
        Ok(existed)
    }
}

pub fn remove_all() -> io::Result<()> {
    for path in [
        output_conf_path(),
        output_sink_path(),
        echo_cancel_conf_path(),
    ] {
        remove_file_if_exists(&path)?;
    }
    Ok(())
}

pub(crate) fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppSettings;
    use tempfile::tempdir;

    fn args_dir(t: &tempfile::TempDir) -> PathBuf {
        t.path().join("bigmic-args")
    }

    #[test]
    fn legacy_routing_drop_in_is_archived_and_personal_files_kept() {
        let dir = tempdir().unwrap();
        let drop_ins = dir.path().join("wireplumber/wireplumber.conf.d");
        fs::create_dir_all(&drop_ins).unwrap();
        let legacy = drop_ins.join("50-biglinux-output-routing.conf");
        let personal = drop_ins.join("personal.conf");
        fs::write(&legacy, b"# stale\n").unwrap();
        fs::write(&personal, b"# personal\n").unwrap();
        archive_legacy_under(dir.path());
        assert!(!legacy.exists());
        assert!(
            drop_ins
                .join("50-biglinux-output-routing.conf.biglinux-backup")
                .exists()
        );
        assert_eq!(fs::read(&personal).unwrap(), b"# personal\n");
    }

    #[test]
    fn migration_preserves_generic_pipewire_configuration() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("pipewire/filter-chain.conf");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "my independent filter chain\n").unwrap();
        archive_legacy_under(dir.path());
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "my independent filter chain\n"
        );
    }

    #[test]
    fn retired_unit_links_go_and_others_stay() {
        let dir = tempdir().unwrap();
        let wants = dir.path().join("systemd/user/pipewire.service.wants");
        let default = dir.path().join("systemd/user/default.target.wants");
        fs::create_dir_all(&wants).unwrap();
        fs::create_dir_all(&default).unwrap();
        let unit = Path::new("/usr/lib/systemd/user/x.service");
        for link in [
            wants.join("biglinux-microphone-mic.service"),
            default.join("biglinux-microphone-call-source.service"),
            wants.join("biglinux-microphone-output.service"),
        ] {
            std::os::unix::fs::symlink(unit, link).unwrap();
        }
        unlink_retired_units(dir.path());
        unlink_retired_units(dir.path());
        assert!(!wants.join("biglinux-microphone-mic.service").is_symlink());
        assert!(
            !default
                .join("biglinux-microphone-call-source.service")
                .is_symlink()
        );
        assert!(
            wants
                .join("biglinux-microphone-output.service")
                .is_symlink()
        );
    }

    #[test]
    fn apply_writes_output_but_no_microphone_chain() {
        let dir = tempdir().unwrap();
        let args = args_dir(&dir);
        let settings = AppSettings {
            output_filter: crate::config::OutputFilterSettings {
                requested: true,
                ..crate::config::OutputFilterSettings::default()
            },
            ..AppSettings::default()
        };
        apply_to_dir(&settings, &args, None).unwrap();
        assert!(!args.join("mic.args").exists());
        assert!(args.join(OUTPUT_CONF_FILE).exists());
        assert!(args.join(OUTPUT_SINK_FILE).exists());
    }

    #[test]
    fn apply_uses_atomic_temp_files() {
        let dir = tempdir().unwrap();
        let args = args_dir(&dir);
        apply_to_dir(&AppSettings::default(), &args, None).unwrap();
        assert!(fs::read_dir(&args).unwrap().all(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_none_or(|extension| extension != "tmp")
        }));
    }

    #[test]
    fn apply_is_idempotent_across_runs() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let args = args_dir(&dir);
        let settings = AppSettings::default();
        apply_to_dir(&settings, &args, None).unwrap();
        let path = args.join(OUTPUT_CONF_FILE);
        let first = read_to_string(&path).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        apply_to_dir(&settings, &args, None).unwrap();
        assert_eq!(first, read_to_string(&path).unwrap());
        assert_eq!(inode, fs::metadata(path).unwrap().ino());
    }

    #[test]
    fn apply_writes_output_args_while_not_requested() {
        let dir = tempdir().unwrap();
        let args = args_dir(&dir);
        let settings = AppSettings::default();
        assert!(!settings.output_filter.requested);
        apply_to_dir(&settings, &args, None).unwrap();
        assert!(args.join(OUTPUT_CONF_FILE).exists());
        assert!(args.join(OUTPUT_SINK_FILE).exists());
    }

    /// The canceller restarts when its arguments change, the microphone it
    /// is the smart filter of among them, and not otherwise.
    #[test]
    fn canceller_args_change_with_its_microphone() {
        let dir = tempdir().unwrap();
        let args = args_dir(&dir);
        let mut settings = AppSettings::default();
        settings.echo_cancel.enabled = true;
        assert!(apply_to_dir(&settings, &args, Some("alsa_input.a")).unwrap());
        assert!(!apply_to_dir(&settings, &args, Some("alsa_input.a")).unwrap());
        assert!(apply_to_dir(&settings, &args, Some("alsa_input.b")).unwrap());
        let mut off = settings.clone();
        cascade_mic_off(&mut off);
        assert!(apply_to_dir(&off, &args, None).unwrap());
        assert!(!args.join(ECHO_CANCEL_CONF_FILE).exists());
        assert!(!apply_to_dir(&off, &args, None).unwrap());
    }
}
