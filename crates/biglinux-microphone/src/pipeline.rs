//! What the settings render for BigSound's WirePlumber script: the
//! microphones' graphs and the echo canceller's request (`capture`) and
//! the Voice filter's (`voice_filter`); and the retirement of what older
//! releases left in the account.

pub mod capture;
mod echo_cancel;
mod gain_safety;
mod migration;
pub mod voice_filter;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use big_os_kit::storage::atomic_write_private;

use log::{debug, info};

pub use capture::{ai_node_in_mic_chain, cascade_mic_off, mic_chain_wanted};
pub(crate) use echo_cancel::AEC_NODE_LATENCY;
pub use echo_cancel::{EC_CAPTURE_NODE_NAME, EC_SOURCE_NAME};
pub use voice_filter::OUTPUT_NODE_NAME;

/// Where the app keeps its own files beside the settings.
fn args_dir() -> PathBuf {
    crate::config::config_dir()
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
const RETIRED_ARGS: &[&str] = &["mic.args", "aec.args", "output.args", "output-sink.args"];

/// Retire what older releases left in this account, once. A backup is kept of
/// each old application-owned file; a failed backup leaves the original in
/// place and is reported in the log. Rename the marker when the lists below
/// grow, so accounts that already ran the purge run it again.
pub fn purge_legacy_files() {
    let marker = args_dir().join("legacy-purged-4");
    if marker.exists() {
        return;
    }
    let config = big_os_kit::settings::config_home();
    archive_legacy_under(&config);
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = Path::new(&runtime).join("gtcrn-ladspa-controls");
        let _ = fs::remove_file(&path);
    }
    for name in RETIRED_ARGS {
        let _ = remove_file_if_exists(&args_dir().join(name));
    }
    purge_legacy_services();
    retire_user_units(&config);
    if let Err(error) = atomic_write_private(&marker, b"") {
        log::warn!("pipeline: legacy cleanup will run again: {error}");
    }
}

fn purge_legacy_services() {
    // `-filters.service` hosted both chains in one pwloader and declares
    // `Conflicts=` against the per-side units, so an enabled copy left by that
    // release stops mic and output the moment it starts. Upgrading cannot
    // remove the file (a machine that ran that build carries it unowned under
    // /usr/lib/systemd/user, observed on the maintainer's workstation), but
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
            .unix_process_group(true)
            .build()
            .run();
        match result {
            Ok(o) if o.status.success() => info!("pipeline: stopped legacy service {unit}"),
            Ok(_) => debug!("pipeline: legacy service {unit} not present"),
            Err(e) => debug!("pipeline: systemctl invocation failed for {unit}: {e}"),
        }
    }
}

/// Units no release ships: the microphone's own filter chain, which runs
/// inside each microphone now, the opt-in loopback that recorded from it,
/// and the loaders of the echo canceller and the output filter and the
/// canceller's route watcher, whose work WirePlumber does now.
const RETIRED_USER_UNITS: &[&str] = &[
    "biglinux-microphone-mic.service",
    "biglinux-microphone-call-source.service",
    "biglinux-microphone-aec.service",
    "biglinux-microphone-route.service",
    "biglinux-microphone-output.service",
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
            .unix_process_group(true)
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

pub(crate) fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn legacy_drop_in_archived_personal_kept() {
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
    fn retired_unit_links_removed_selectively() {
        let dir = tempdir().unwrap();
        let wants = dir.path().join("systemd/user/pipewire.service.wants");
        let default = dir.path().join("systemd/user/default.target.wants");
        fs::create_dir_all(&wants).unwrap();
        fs::create_dir_all(&default).unwrap();
        let unit = Path::new("/usr/lib/systemd/user/x.service");
        for link in [
            wants.join("biglinux-microphone-mic.service"),
            default.join("biglinux-microphone-call-source.service"),
            wants.join("biglinux-microphone-aec.service"),
            default.join("biglinux-microphone-route.service"),
            wants.join("biglinux-microphone-output.service"),
            wants.join("biglinux-microphone-agc.service"),
        ] {
            std::os::unix::fs::symlink(unit, link).unwrap();
        }
        unlink_retired_units(dir.path());
        unlink_retired_units(dir.path());
        assert!(!wants.join("biglinux-microphone-mic.service").is_symlink());
        for (dir, unit) in [
            (&default, "biglinux-microphone-call-source.service"),
            (&wants, "biglinux-microphone-aec.service"),
            (&default, "biglinux-microphone-route.service"),
            (&wants, "biglinux-microphone-output.service"),
        ] {
            assert!(!dir.join(unit).is_symlink(), "{unit}");
        }
        assert!(wants.join("biglinux-microphone-agc.service").is_symlink());
    }
}
