//! BigSound's state and its rules, without a service: what the window, the
//! command line and the daemon share.
//!
//! - [`state_files`]: the files under `$XDG_CONFIG_HOME/bigsound`, the
//!   one locked way every program changes them ([`state_files::write`]),
//!   and the bounded read and atomic write every file goes through;
//! - [`controls`]: control names, ranges, defaults and the values a graph
//!   takes;
//! - [`profiles`], [`presets`]: profiles, their format versions, what a
//!   device plays, and the presets the person saves, imports and exports;
//! - [`adjustments`]: what is remembered per device and per output;
//! - [`head_model`], [`heads`]: the HRTF head models and the SOFA files
//!   loaded, with the impulse responses built from them;
//! - [`metadata`]: the entries the writers render into the
//!   `bigsound-devices` metadata, and what `processing.lua` publishes;
//! - [`faults`]: the plugins' fault files.
//! - `sofa`, `hrir`, `confine` (private): reading a SOFA file, building
//!   the Natural and Intense impulse responses from it, and the Landlock
//!   confinement of the thread that parses it.
//!
//! Nothing here talks to PipeWire, D-Bus or GTK, or starts a program: the
//! caller does the I/O with the system and writes the metadata entries this
//! crate renders, while [`state_files::write`] holds the lock.

pub mod adjustments;
mod confine;
pub mod controls;
pub mod faults;
pub mod head_model;
pub mod heads;
mod hrir;
pub mod metadata;
pub mod presets;
pub mod profiles;
mod sofa;
pub mod state_files;

/// Why a change to BigSound's state, or a file read for one, did not
/// happen.
#[derive(Debug)]
pub enum Error {
    /// What was asked for, or the file it names, is not acceptable.
    Refused(String),
    /// Reading, writing or building failed.
    Failed(String),
    /// As many as are kept are there already.
    LimitsExceeded(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Refused(why) | Error::Failed(why) | Error::LimitsExceeded(why) => {
                f.write_str(why)
            }
        }
    }
}

impl std::error::Error for Error {}
