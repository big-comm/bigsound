//! The microphones' keys of BigSound's `bigsound-devices` mirror (see
//! [`crate::pipeline::capture`]), published by BigSound's own writer,
//! [`Sound::change_mirror`], under the lock of BigSound's files. The
//! settings are read under that lock, so the last publisher read the newest
//! file. A caller never holds the settings' lock while it publishes: the two
//! locks are never nested. Each microphone's own chain changes here too,
//! in BigSound's files under the same lock. What BigSound's script tells
//! back of each microphone, `capturing`, is read here as well.

use std::collections::BTreeMap;

use bigsound_audio::Identity;
use bigsound_core::Error;
use bigsound_core::metadata::{Capturing, Entries};
use bigsound_core::microphone_chains::{Chain, MicrophoneChains};
use bigsound_core::sound::Sound;
use bigsound_core::state_files::Files;

use crate::config::{APP_ID, AppSettings, MicrophoneChain};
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

/// Bring the microphones' keys of the mirror in line with the settings and
/// each microphone's own chain, read under the lock of BigSound's files.
///
/// # Errors
///
/// [`Error::Failed`] when the settings or a chain cannot be read; those of
/// [`Sound::change_mirror`], [`Error::Busy`] among them while another
/// program holds BigSound's lock. Nothing is published then.
pub fn publish_mirror_with(sound: &mut Sound) -> Result<(), Error> {
    sound.change_mirror(published)
}

/// The microphones' keys for `files`, read under the lock, against
/// `written`, the mirror's entries now.
fn published(files: &Files, written: &Entries) -> Result<Vec<(String, Option<String>)>, Error> {
    Ok(capture::capture_writes(
        written,
        &load_settings()?,
        &chains_of(&files.microphone_chains)?,
    ))
}

fn load_settings() -> Result<AppSettings, Error> {
    AppSettings::load_strict()
        .map_err(|e| Error::Failed(format!("reading the microphone settings: {e}")))
}

/// Each microphone's own chain BigSound keeps, read.
///
/// # Errors
///
/// [`Error::Failed`] naming the first microphone whose chain does not read.
pub fn chains_of(chains: &MicrophoneChains) -> Result<BTreeMap<String, MicrophoneChain>, Error> {
    chains
        .iter()
        .map(|(key, chain)| Ok((key.clone(), chain_of(key, chain)?)))
        .collect()
}

fn chain_of(key: &str, chain: &Chain) -> Result<MicrophoneChain, Error> {
    MicrophoneChain::parse(chain)
        .map_err(|e| Error::Failed(format!("the settings of microphone {key}: {e}")))
}

/// What microphone `key` plays: `settings`, with its own chain of `chains`
/// when it has one, and whether it has.
///
/// # Errors
///
/// [`Error::Failed`] when its chain does not read.
pub fn microphone_settings(
    settings: &AppSettings,
    chains: &MicrophoneChains,
    key: &str,
) -> Result<(AppSettings, bool), Error> {
    match chains.get(key) {
        Some(chain) => Ok((chain_of(key, chain)?.over(settings), true)),
        None => Ok((settings.clone(), false)),
    }
}

/// What microphone `key` plays once `change` is made on it, and whether it
/// has its own chain, read now without the lock: what a slider being
/// dragged publishes before the files change.
///
/// # Errors
///
/// [`Error::Refused`] with what `change` refuses; [`Error::Failed`] when
/// the settings or the files cannot be read.
pub fn changed_settings(
    key: &str,
    change: impl FnOnce(&mut AppSettings) -> Result<(), String>,
) -> Result<(AppSettings, bool), Error> {
    let (mut settings, own) =
        microphone_settings(&load_settings()?, &Files::read()?.microphone_chains, key)?;
    change(&mut settings).map_err(Error::Refused)?;
    Ok((settings, own))
}

/// Make `change` on the chain microphone `key` plays, which becomes its
/// own, starting from the app's when it had none, and publish the
/// microphones' keys, under the lock of BigSound's files.
///
/// # Errors
///
/// [`Error::Refused`] with what `change` refuses; those of
/// [`Sound::connect`] and [`Sound::change_with`]: nothing changed then.
pub fn change_chain(
    key: &str,
    change: impl FnOnce(&mut AppSettings) -> Result<(), String>,
) -> Result<(), Error> {
    Sound::connect(IDENTITY)?.change_with(
        |files, _, _| {
            let (mut settings, _) =
                microphone_settings(&load_settings()?, &files.microphone_chains, key)?;
            change(&mut settings).map_err(Error::Refused)?;
            files
                .microphone_chains
                .set(key, MicrophoneChain::of(&settings).to_chain())
        },
        published,
    )
}

/// Microphone `key` follows the app's settings again, published under the
/// lock of BigSound's files.
///
/// # Errors
///
/// Those of [`Sound::connect`] and [`Sound::change_with`].
pub fn reset_chain(key: &str) -> Result<(), Error> {
    Sound::connect(IDENTITY)?.change_with(
        |files, _, _| {
            files.microphone_chains.remove(key);
            Ok(())
        },
        published,
    )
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
