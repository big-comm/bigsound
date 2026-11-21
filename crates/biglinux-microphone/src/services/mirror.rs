//! The microphones' keys of BigSound's `bigsound-devices` mirror (see
//! [`crate::pipeline::capture`]), published by BigSound's own writer,
//! [`Sound::change_mirror`], under the lock of BigSound's files. The
//! settings are read under that lock, so the last publisher read the newest
//! file. A caller never holds the settings' lock while it publishes: the two
//! locks are never nested. Each microphone's own chain changes here too,
//! in BigSound's files under the same lock. What BigSound's script tells
//! back of each microphone, `capturing`, is read here as well.

use std::collections::BTreeMap;
use std::time::Duration;

use bigsound_audio::Identity;
use bigsound_core::Error;
use bigsound_core::metadata::{Capturing, Entries};
use bigsound_core::microphone_chains::{Chain, MicrophoneChains};
use bigsound_core::sound::Sound;
use bigsound_core::state_files::Files;

use crate::config::{APP_ID, AppSettings, MicrophoneChain, NoiseModel};
use crate::pipeline::capture::{self, Missing};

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

/// [`publish_mirror`] while WirePlumber starts, waiting up to `patience`
/// for it to create BigSound's metadata.
///
/// # Errors
///
/// Those of [`Sound::connect_within`] and [`publish_mirror_with`].
pub fn publish_mirror_within(patience: Duration) -> Result<(), Error> {
    publish_mirror_with(&mut Sound::connect_within(IDENTITY, patience)?)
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
        super::voice_print::missing(),
    ))
}

/// A chain that plays no filter.
fn unfiltered() -> MicrophoneChain {
    let mut chain = MicrophoneChain::default();
    chain.noise_reduction.enabled = false;
    chain
}

/// Publish the microphones' keys as [`publish_mirror`] does, for while a
/// voice is recorded: the microphone whose key is `recorded` plays no
/// filter, and no microphone plays VoxLock, so that its graphs load anew at
/// the publish that follows the recording, which is when the plugin reads
/// the voice.
///
/// # Errors
///
/// Those of [`publish_mirror`].
pub fn publish_for_voice_recording(recorded: Option<&str>) -> Result<(), Error> {
    Sound::connect(IDENTITY)?.change_mirror(|files, written| {
        let mut chains = chains_of(&files.microphone_chains)?;
        if let Some(key) = recorded {
            chains.insert(key.to_owned(), unfiltered());
        }
        Ok(capture::capture_writes(
            written,
            &load_settings()?,
            &chains,
            Some(Missing::Voice),
        ))
    })
}

/// The key BigSound's script gives `microphone`, a `node.name`, when it
/// handles it.
#[must_use]
pub fn script_key(microphone: &str) -> Option<String> {
    let runtime = bigsound_core::sound::read_runtime(IDENTITY).ok()??;
    Capturing::of(&Capturing::told(&runtime), microphone).map(|(key, _)| key.clone())
}

/// Publish the microphones' keys as [`publish_mirror`] does, for while the
/// microphone whose key is `calibrated` is calibrated: its noise filter on
/// at full strength with the voice gate, so the level measured is the voice
/// alone. Only the mirror changes, and the next publish puts its chain back.
///
/// # Errors
///
/// Those of [`publish_mirror`].
pub fn publish_for_calibration(calibrated: &str) -> Result<(), Error> {
    Sound::connect(IDENTITY)?.change_mirror(|files, written| {
        let settings = load_settings()?;
        let mut chains = chains_of(&files.microphone_chains)?;
        let (played, _) = microphone_settings(&settings, &files.microphone_chains, calibrated)?;
        let mut chain = MicrophoneChain::of(&played);
        let noise = &mut chain.noise_reduction;
        noise.enabled = true;
        // VoxLock keeps one voice, which a first calibration may not have.
        if noise.model == NoiseModel::Voxlock {
            noise.model = NoiseModel::Dfn3;
        }
        noise.strength = 1.0;
        noise.voice_gate = true;
        noise.dpdfnet_voice_gate = true;
        chains.insert(calibrated.to_owned(), chain);
        Ok(capture::capture_writes(
            written,
            &settings,
            &chains,
            super::voice_print::missing(),
        ))
    })
}

/// Each chain of `chains` that chose VoxLock chooses DFN3, the rest of it
/// as it was.
fn without_voxlock(chains: &mut MicrophoneChains) -> Result<(), Error> {
    let mut changed = Vec::new();
    for (key, chain) in chains.iter() {
        let mut chain = chain_of(key, chain)?;
        if chain.noise_reduction.model == NoiseModel::Voxlock {
            chain.noise_reduction.model = NoiseModel::Dfn3;
            changed.push((key.clone(), chain.to_chain()));
        }
    }
    for (key, chain) in changed {
        chains.set(&key, chain)?;
    }
    Ok(())
}

/// Every microphone's own chain that chose VoxLock chooses DFN3, and the
/// microphones' keys are published, under the lock of BigSound's files.
///
/// # Errors
///
/// Those of [`Sound::connect`] and [`Sound::change_with`]: nothing changed
/// then.
pub fn chains_without_voxlock() -> Result<(), Error> {
    Sound::connect(IDENTITY)?.change_with(
        |files, _, _| without_voxlock(&mut files.microphone_chains),
        published,
    )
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

/// Whether BigSound's script tells that the microphone `name` plays its
/// voice graph, in its converter or the echo canceller's; false while that
/// cannot be read.
#[must_use]
pub fn voice_graph_on(name: &str) -> bool {
    let Ok(Some(runtime)) = bigsound_core::sound::read_runtime(IDENTITY) else {
        return false;
    };
    Capturing::of(&Capturing::told(&runtime), name)
        .is_some_and(|(_, told)| told.graph == capture::VOICE_GRAPH)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deleting the voice moves each own chain on VoxLock to DFN3 and keeps
    /// its other choices; chains on another model stay as they were.
    #[test]
    fn deleted_voice_leaves_no_voxlock_chain() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.model = NoiseModel::Voxlock;
        settings.noise_reduction.strength = 0.4;
        settings.compressor.enabled = true;
        let voxlock = MicrophoneChain::of(&settings);
        settings.noise_reduction.model = NoiseModel::Dpdfnet;
        let dpdfnet = MicrophoneChain::of(&settings);
        let mut chains = MicrophoneChains::default();
        chains.set("alsa_input.a::mic", voxlock.to_chain()).unwrap();
        chains.set("alsa_input.b", dpdfnet.to_chain()).unwrap();

        without_voxlock(&mut chains).unwrap();
        let kept = chains_of(&chains).unwrap();
        let mut dfn3 = voxlock.clone();
        dfn3.noise_reduction.model = NoiseModel::Dfn3;
        assert_eq!(kept["alsa_input.a::mic"], dfn3);
        assert_eq!(kept["alsa_input.b"], dpdfnet);
    }

    /// While a voice is recorded its microphone plays no filter, whatever
    /// the settings ask, and a microphone on VoxLock plays DFN3.
    #[test]
    fn recording_takes_filters_out() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.model = NoiseModel::Voxlock;
        settings.compressor.enabled = true;
        let recorded =
            capture::every_microphone(&unfiltered().over(&settings), Some(Missing::Voice));
        assert_eq!(
            recorded,
            serde_json::json!({ "graph": bigsound_core::metadata::ORIGINAL_GRAPH })
        );
        let other = capture::every_microphone(&settings, Some(Missing::Voice));
        assert_eq!(other["model"], "dfn3");
    }
}
