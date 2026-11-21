//! Filesystem paths and version constants.
//!
//! Centralising these here keeps hard-coded paths out of the rest of the
//! codebase. Tests that need a synthetic config root override via
//! `AppSettings::load_from` / `save_to`.

use std::path::PathBuf;

pub const EQ_BANDS_HZ: [u32; 10] = bigsound_core::microphone_chains::EQUALIZER_BANDS_HZ;

/// The `application.id` the engine's PipeWire streams carry.
pub const APP_ID: &str = "br.com.biglinux.microphone";

/// Gettext translation domain.
pub const GETTEXT_PACKAGE: &str = "biglinux-microphone";

/// `$XDG_CONFIG_HOME`, else `$HOME/.config`. A process with neither has no
/// configuration of its own to read or write, and stops here rather than
/// writing into a shared directory.
#[must_use]
pub fn xdg_config_home() -> PathBuf {
    dirs::config_dir().expect("neither XDG_CONFIG_HOME nor HOME names a configuration directory")
}

/// User config directory: `$XDG_CONFIG_HOME/biglinux-microphone`.
#[must_use]
pub fn config_dir() -> PathBuf {
    xdg_config_home().join("biglinux-microphone")
}

/// Path to `settings.json` inside the user config directory.
#[must_use]
pub fn settings_file() -> PathBuf {
    config_dir().join("settings.json")
}

/// Package version read from `Cargo.toml`.
#[must_use]
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Application id (`br.com.biglinux.microphone`).
#[must_use]
pub fn app_id() -> &'static str {
    APP_ID
}

/// Gettext domain name.
#[must_use]
pub fn gettext_package() -> &'static str {
    GETTEXT_PACKAGE
}
