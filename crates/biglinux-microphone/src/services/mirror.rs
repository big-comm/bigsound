//! The microphones' keys of BigSound's `bigsound-devices` mirror (see
//! [`crate::pipeline::capture`]), published by BigSound's own writer,
//! [`Sound::change_mirror`], under the lock of BigSound's files. The
//! settings are read under that lock, so the last publisher read the newest
//! file. A caller never holds the settings' lock while it publishes: the two
//! locks are never nested. What BigSound's script tells back of each
//! microphone, `capturing`, is read here too.

use std::collections::BTreeMap;

use bigsound_audio::Identity;
use bigsound_core::Error;
use bigsound_core::metadata::Capturing;
use bigsound_core::sound::Sound;

use crate::config::{APP_ID, AppSettings};
use crate::pipeline::capture;

/// The microphone app on PipeWire.
pub const IDENTITY: Identity = Identity {
    app_id: APP_ID,
    app_name: "biglinux-microphone",
    meter_name: "biglinux-microphone.mirror",
};

/// Connect as the microphone app and publish (see [`publish_mirror_with`]).
///
/// # Errors
///
/// Those of [`Sound::connect`] and [`publish_mirror_with`].
pub fn publish_mirror() -> Result<(), Error> {
    publish_mirror_with(&mut Sound::connect(IDENTITY)?)
}

/// Bring the microphones' keys of the mirror in line with the settings,
/// read under the lock of BigSound's files.
///
/// # Errors
///
/// [`Error::Failed`] when the settings cannot be read; those of
/// [`Sound::change_mirror`], [`Error::Busy`] among them while another
/// program holds BigSound's lock. Nothing is published then.
pub fn publish_mirror_with(sound: &mut Sound) -> Result<(), Error> {
    sound.change_mirror(|_, written| {
        let settings = AppSettings::load_strict()
            .map_err(|e| Error::Failed(format!("reading the microphone settings: {e}")))?;
        Ok(capture::capture_writes(written, &settings))
    })
}

/// What `capturing` says of the microphone whose `node.name` is `name`,
/// keyed by its name alone or by its name and Route.
#[must_use]
pub fn capturing_of<'a>(
    capturing: &'a BTreeMap<String, Capturing>,
    name: &str,
) -> Option<&'a Capturing> {
    capturing.iter().find_map(|(key, told)| {
        let route = key.strip_prefix(name)?;
        (route.is_empty() || route.starts_with("::")).then_some(told)
    })
}

/// Whether BigSound's script tells that the microphone `name` plays its
/// voice graph, in its converter or the echo canceller's; false while that
/// cannot be read.
#[must_use]
pub fn voice_graph_on(name: &str) -> bool {
    let Ok(Some(runtime)) = bigsound_core::sound::read_runtime(IDENTITY) else {
        return false;
    };
    capturing_of(&Capturing::told(&runtime), name)
        .is_some_and(|told| told.graph == capture::VOICE_GRAPH)
}
