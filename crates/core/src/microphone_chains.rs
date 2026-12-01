//! Each microphone's own chain: the noise filter and the effects after it,
//! for a microphone the person tuned apart from the others. They are kept
//! in `$XDG_CONFIG_HOME/bigsound/microphone-chains.json` by the key
//! `processing.lua` gives the microphone (`<node.name>::<Route>`, or the
//! name alone), so each socket of a card has its own. A microphone without
//! one follows the microphone app's settings.
//!
//! What a chain holds is the microphone app's: the sections of its
//! settings that make up the chain, which it renders into the microphone's
//! `capture.<key>` entry of the mirror. This crate keeps them whole without
//! reading them, and asks the app's command line, found beside the running
//! executable, to show, render and change them, and the app's own chain,
//! which every microphone without one follows (see [`Owner::Every`]).

use crate::metadata::{EVERY_MICROPHONE, microphone_key};
use crate::state_files::valid_voice_program;
use crate::{Error, tool};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

/// The format's version: 1, an object of `version` and `microphones`.
pub const VERSION: u32 = 1;

/// Most microphones remembered.
pub const LIMIT: usize = 64;

/// The largest file read.
pub(crate) const FILE_LIMIT: usize = 256 * 1024;

/// One microphone's chain, as the microphone app writes it.
pub type Chain = serde_json::Map<String, serde_json::Value>;

/// The chains of the microphones that have their own, by key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MicrophoneChains(BTreeMap<String, Chain>);

#[derive(Serialize, Deserialize)]
struct OnDisk {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    microphones: BTreeMap<String, Chain>,
}

/// A key `processing.lua` can give a microphone: a name that fits a
/// metadata key and a line of text.
pub fn valid_key(key: &str) -> bool {
    valid_voice_program(key)
}

impl MicrophoneChains {
    /// The chains file `bytes` hold.
    ///
    /// # Errors
    ///
    /// When they are no such object, a key is not one a microphone has, or
    /// they hold more than [`LIMIT`] microphones.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let file: OnDisk = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if let Some(key) = file.microphones.keys().find(|key| !valid_key(key)) {
            return Err(format!("'{key}' names no microphone"));
        }
        if file.microphones.len() > LIMIT {
            return Err(format!("more than {LIMIT} microphones"));
        }
        Ok(Self(file.microphones))
    }

    /// The file's contents.
    ///
    /// # Panics
    ///
    /// Never: every map in the file is keyed by text.
    pub fn to_json(&self) -> Vec<u8> {
        let file = OnDisk {
            version: VERSION,
            microphones: self.0.clone(),
        };
        serde_json::to_vec(&file).expect("JSON objects by text keys")
    }

    /// The chain of microphone `key`; `None` while it follows the
    /// microphone app's settings.
    pub fn get(&self, key: &str) -> Option<&Chain> {
        self.0.get(key)
    }

    /// Every microphone with its own chain, by key.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Chain)> {
        self.0.iter()
    }

    /// Give microphone `key` its own `chain`.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] for a key no microphone has;
    /// [`Error::LimitsExceeded`] for a new one past [`LIMIT`], or for one the
    /// file could not hold within [`FILE_LIMIT`], which its reader refuses.
    pub fn set(&mut self, key: &str, chain: Chain) -> Result<(), Error> {
        if !valid_key(key) {
            return Err(Error::Refused(
                "a microphone's key is 1 to 256 bytes without control characters".into(),
            ));
        }
        if !self.0.contains_key(key) && self.0.len() >= LIMIT {
            return Err(Error::LimitsExceeded(format!(
                "at most {LIMIT} microphones keep their own settings"
            )));
        }
        let before = self.0.insert(key.to_owned(), chain);
        if self.to_json().len() > FILE_LIMIT {
            match before {
                Some(before) => self.0.insert(key.to_owned(), before),
                None => self.0.remove(key),
            };
            return Err(Error::LimitsExceeded(format!(
                "the microphones' own settings would pass {FILE_LIMIT} bytes"
            )));
        }
        Ok(())
    }

    /// Microphone `key` follows the microphone app's settings again.
    pub fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
}

/// The words of the microphone app's `set` for the chain, each a field of
/// [`ChainView`]: the noise filter, on or off.
pub const DENOISER: &str = "denoiser";
/// The noise model, `dfn3` or `dpdfnet`.
pub const MODEL: &str = "model";
/// Only my voice, on or off: VoxLock keeps the person's recorded voice and
/// removes other voices, after the noise filter or alone while it is off.
pub const ONLY_MY_VOICE: &str = "only-my-voice";
/// The noise filter's intensity, 0 to 100.
pub const INTENSITY: &str = "mic-intensity";
/// The compressor, on or off.
pub const COMPRESSOR: &str = "compressor";
/// The compressor's intensity, 0 to 100.
pub const COMPRESSOR_INTENSITY: &str = "compressor-intensity";
/// The de-esser, which softens the "s" of a voice, on or off.
pub const DEESSER: &str = "deesser";
/// The de-esser's intensity, 0 to 100.
pub const DEESSER_INTENSITY: &str = "deesser-intensity";
/// The equalizer, on or off.
pub const EQUALIZER: &str = "mic-equalizer";
/// The equalizer's preset, by a name of the engine's `eq_preset_ids`.
pub const EQUALIZER_PRESET: &str = "mic-eq-preset";
/// The equalizer's ten gains in dB, separated by commas.
pub const EQUALIZER_BANDS: &str = "mic-eq-bands";

/// The microphone app's master switch, on or off: off, no microphone
/// plays a filter, its own chain's included, and echo cancellation stops.
pub const SWITCH: &str = "mic";
/// Echo cancellation's mode, one of [`ECHO_MODES`].
pub const ECHO: &str = "echo";
/// The modes of [`ECHO`]: automatic, always and off.
pub const ECHO_MODES: [&str; 3] = ["auto", "on", "off"];
/// The noise model's voice gate, on or off: it mutes what is left of the
/// noise while nobody speaks. Each model keeps its own.
pub const VOICE_GATE: &str = "voice-gate";
/// How readily the voice gate hears a voice, from 1, which keeps quiet
/// voices, to [`VOICE_SENSITIVITY_MAX`], which mutes more noise.
pub const VOICE_SENSITIVITY: &str = "voice-sensitivity";
/// The strictest [`VOICE_SENSITIVITY`].
pub const VOICE_SENSITIVITY_MAX: u8 = 5;
/// DFN3's voice SNR gate in dB, or `auto`.
pub const DFN3_SNR_GATE: &str = "dfn-snr-gate";
/// DFN3's spectral post-filter, its beta from 0 (off) to 1.
pub const DFN3_POST_FILTER: &str = "dfn-post-filter";
/// How long DFN3 stays mute after it starts, in ms.
pub const DFN3_STARTUP_MUTE: &str = "dfn-startup-mute";
/// The DFN3 tunings only the command line sets, each at its recommended
/// value.
pub const DFN3_RECOMMENDED: [(&str, &str); 3] = [
    (DFN3_SNR_GATE, "auto"),
    (DFN3_POST_FILTER, "0"),
    (DFN3_STARTUP_MUTE, "1000"),
];

/// The center of each band of the equalizer, in Hz.
pub const EQUALIZER_BANDS_HZ: [u32; 10] = [31, 63, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

/// The most a band boosts or cuts, in dB.
pub const EQUALIZER_LIMIT_DB: f32 = 40.0;

/// One microphone's chain as the microphone app shows it, each field
/// named by the word of its `set` and holding the value it takes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ChainView {
    /// The microphone has its own chain; `false` while it follows the app's.
    pub own: bool,
    /// [`DENOISER`].
    pub denoiser: bool,
    /// [`MODEL`].
    pub model: String,
    /// [`INTENSITY`].
    pub mic_intensity: u8,
    /// [`ONLY_MY_VOICE`].
    pub only_my_voice: bool,
    /// [`COMPRESSOR`].
    pub compressor: bool,
    /// [`COMPRESSOR_INTENSITY`].
    pub compressor_intensity: u8,
    /// [`DEESSER`].
    pub deesser: bool,
    /// [`DEESSER_INTENSITY`].
    pub deesser_intensity: u8,
    /// [`EQUALIZER`].
    pub mic_equalizer: bool,
    /// [`EQUALIZER_PRESET`]; `custom` for bands set one by one.
    pub mic_eq_preset: String,
    /// [`EQUALIZER_BANDS`], from the lowest band.
    pub mic_eq_bands: Vec<f32>,
}

/// The microphone app's settings every microphone without a chain of its
/// own follows, as its command line's `show` prints them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SharedView {
    /// [`SWITCH`].
    pub mic: bool,
    /// [`ECHO`].
    pub echo: String,
    /// [`VOICE_GATE`] of the model chosen.
    pub voice_gate: bool,
    /// [`VOICE_SENSITIVITY`].
    pub voice_sensitivity: u8,
    /// DFN3 is the model chosen and a tuning of [`DFN3_RECOMMENDED`] holds
    /// another value.
    pub dfn3_tuned: bool,
    /// The app's chain, `own` false.
    pub chain: ChainView,
}

/// Whose chain a change makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The microphone app's, which every microphone without its own
    /// follows.
    Every,
    /// One microphone's own, by its key.
    Microphone(String),
}

impl Owner {
    /// The `bigsound-devices` entry the chain plays from.
    pub fn entry_key(&self) -> String {
        match self {
            Owner::Every => EVERY_MICROPHONE.to_owned(),
            Owner::Microphone(key) => microphone_key(key),
        }
    }
}

/// The command word of the microphone app's command line for a
/// microphone's chain.
const COMMAND: &str = "microphone";

/// How long showing or rendering may take: it reads two files.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a change may take: it waits for the files' lock and publishes.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(15);

/// The exit status of the microphone app's command line when another
/// program holds the lock of the settings it would change: nothing changed.
pub const EXIT_BUSY: u8 = 15;

/// Its exit status when it saved the settings but could not publish them:
/// the microphones do not follow them yet.
pub const EXIT_UNPUBLISHED: u8 = 16;

/// What the microphone app's command line prints for `args`.
///
/// # Errors
///
/// [`Error::Busy`] and [`Error::Unpublished`] for [`EXIT_BUSY`] and
/// [`EXIT_UNPUBLISHED`]; else [`Error::Failed`] with what it said.
pub(crate) fn run(args: &[&str], timeout: Duration) -> Result<Vec<u8>, Error> {
    tool::output(tool::beside(tool::MICROPHONE_CLI)?, args, timeout).map_err(|e| {
        let said = format!("{} {}: {e}", tool::MICROPHONE_CLI, args.join(" "));
        match e {
            tool::ToolError::Exit {
                status: Some(status),
                ..
            } if status == i32::from(EXIT_BUSY) => Error::Busy {
                path: None,
                waited: crate::state_files::LOCK_WAIT,
            },
            tool::ToolError::Exit {
                status: Some(status),
                ..
            } if status == i32::from(EXIT_UNPUBLISHED) => Error::Unpublished(said),
            _ => Error::Failed(said),
        }
    })
}

/// Publish the microphone app's saved settings again, after a change it
/// saved but could not publish ([`Error::Unpublished`]).
///
/// # Errors
///
/// As [`run`].
pub fn publish_again() -> Result<(), Error> {
    run(&["apply"], CHANGE_TIMEOUT).map(drop)
}

/// `verb` on `owner`'s chain, then each `(word, value)` of `sets` in
/// order, as arguments: the app's own words for its chain, `microphone`
/// and the key for a microphone's.
fn arguments<'a>(
    owner: &'a Owner,
    verb: &'a str,
    sets: &'a [(&'static str, String)],
) -> Vec<&'a str> {
    let mut args = match owner {
        Owner::Every => vec![verb],
        Owner::Microphone(key) => vec![COMMAND, verb, key.as_str()],
    };
    for (word, value) in sets {
        args.push(word);
        args.push(value);
    }
    args
}

/// The chain each of `keys` plays, its own or the app's.
///
/// # Errors
///
/// [`Error::Failed`] when the command line cannot read the settings, or
/// prints what is no such answer.
pub fn show(keys: &[String]) -> Result<BTreeMap<String, ChainView>, Error> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut args = vec![COMMAND, "show"];
    args.extend(keys.iter().map(String::as_str));
    let printed = run(&args, READ_TIMEOUT)?;
    serde_json::from_slice(&printed)
        .map_err(|e| Error::Failed(format!("{} {COMMAND} show: {e}", tool::MICROPHONE_CLI)))
}

/// The microphone app's settings every microphone without its own chain
/// follows.
///
/// # Errors
///
/// [`Error::Failed`] when the command line cannot read the settings, or
/// prints what is no such answer.
pub fn show_shared() -> Result<SharedView, Error> {
    let printed = run(&["show"], READ_TIMEOUT)?;
    serde_json::from_slice(&printed)
        .map_err(|e| Error::Failed(format!("{} show: {e}", tool::MICROPHONE_CLI)))
}

/// The entry `owner`'s chain would play from (see [`Owner::entry_key`])
/// with `sets` made on it, as JSON text: what a slider being dragged
/// publishes before the files change.
///
/// # Errors
///
/// [`Error::Failed`] when the command line refuses a word or value, or
/// cannot read the settings.
pub fn render(owner: &Owner, sets: &[(&'static str, String)]) -> Result<String, Error> {
    let printed = run(&arguments(owner, "render", sets), READ_TIMEOUT)?;
    Ok(String::from_utf8_lossy(&printed).trim().to_owned())
}

/// Make `sets` on `owner`'s chain under the files' lock, and publish the
/// mirror. A microphone's chain becomes its own if it was not.
///
/// # Errors
///
/// [`Error::Failed`] when the command line refuses or fails: nothing
/// changed then.
pub fn set(owner: &Owner, sets: &[(&'static str, String)]) -> Result<(), Error> {
    run(&arguments(owner, "set", sets), CHANGE_TIMEOUT).map(drop)
}

/// Microphone `key` follows the microphone app's settings again.
///
/// # Errors
///
/// As [`set`].
pub fn reset(key: &str) -> Result<(), Error> {
    run(&[COMMAND, "reset", key], CHANGE_TIMEOUT).map(drop)
}

/// How long `voice-print show` may take: its first call after the plugin
/// is installed or updated measures the CPU for a few seconds.
const VOICE_PRINT_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether [`ONLY_MY_VOICE`] can be turned on here, as `voice-print show`
/// tells it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct VoicePrint {
    /// The plugin's package is installed.
    #[serde(default)]
    pub installed: bool,
    /// This CPU runs the plugin in real time; `None` without the plugin.
    #[serde(default)]
    pub realtime: Option<bool>,
    /// A voice is recorded.
    #[serde(default)]
    pub voice: bool,
    /// Why the CPU could not be measured.
    #[serde(default)]
    pub error: Option<String>,
}

/// Whether [`ONLY_MY_VOICE`] can be turned on here. It blocks for seconds
/// the first time after the plugin changes.
///
/// # Errors
///
/// [`Error::Failed`] when the command line fails or prints no such answer.
pub fn voice_print() -> Result<VoicePrint, Error> {
    let printed = run(&["voice-print", "show"], VOICE_PRINT_TIMEOUT)?;
    serde_json::from_slice(&printed)
        .map_err(|e| Error::Failed(format!("{} voice-print show: {e}", tool::MICROPHONE_CLI)))
}

/// Forget the recorded voice; every chain turns [`ONLY_MY_VOICE`] off
/// first.
///
/// # Errors
///
/// [`Error::Failed`] with the command line's reason when it refuses or
/// fails.
pub fn forget_voice() -> Result<(), Error> {
    run(&["voice-print", "delete"], CHANGE_TIMEOUT).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chain(value: serde_json::Value) -> Chain {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn chains_round_trip() {
        let mut chains = MicrophoneChains::default();
        chains
            .set(
                "alsa_input.usb::analog-input-mic",
                chain(json!({ "compressor": { "enabled": true } })),
            )
            .unwrap();
        chains.set("alsa_input.pci", chain(json!({}))).unwrap();
        let bytes = chains.to_json();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["version"],
            VERSION
        );
        assert_eq!(MicrophoneChains::parse(&bytes).unwrap(), chains);
        chains.remove("alsa_input.pci");
        assert_eq!(chains.iter().count(), 1);
        let empty = MicrophoneChains::default();
        assert_eq!(MicrophoneChains::parse(&empty.to_json()).unwrap(), empty);
    }

    /// What no writer of this build leaves is refused whole, never read in
    /// part.
    #[test]
    fn chains_refuse_invalid_files() {
        let long = format!(r#"{{"microphones":{{"{}":{{}}}}}}"#, "x".repeat(257));
        let many = {
            let microphones: serde_json::Map<String, serde_json::Value> = (0..=LIMIT)
                .map(|n| (format!("mic{n}"), json!({})))
                .collect();
            json!({ "microphones": microphones }).to_string()
        };
        let rows: [(&str, &[u8]); 7] = [
            ("empty", b""),
            ("not JSON", b"{broken"),
            ("not an object", b"[1, 2]"),
            ("a chain that is no object", br#"{"microphones":{"mic":3}}"#),
            ("an empty key", br#"{"microphones":{"":{}}}"#),
            ("a key past 256 bytes", long.as_bytes()),
            ("more microphones than kept", many.as_bytes()),
        ];
        for (case, bytes) in rows {
            assert!(MicrophoneChains::parse(bytes).is_err(), "{case}");
        }
        assert_eq!(
            MicrophoneChains::parse(b"{}").unwrap(),
            MicrophoneChains::default()
        );
    }

    #[test]
    fn set_refuses_bad_key_past_limit() {
        let mut chains = MicrophoneChains::default();
        assert!(matches!(
            chains.set("a\nb", Chain::new()),
            Err(Error::Refused(_))
        ));
        for n in 0..LIMIT {
            chains.set(&format!("mic{n}"), Chain::new()).unwrap();
        }
        assert!(matches!(
            chains.set("one more", Chain::new()),
            Err(Error::LimitsExceeded(_))
        ));
        chains
            .set("mic0", chain(json!({ "compressor": {} })))
            .unwrap();
    }

    /// The view's fields are the words of the command line's `set`.
    #[test]
    fn view_takes_set_words() {
        let view = serde_json::to_value(ChainView::default()).unwrap();
        for word in [
            DENOISER,
            MODEL,
            INTENSITY,
            ONLY_MY_VOICE,
            COMPRESSOR,
            COMPRESSOR_INTENSITY,
            DEESSER,
            DEESSER_INTENSITY,
            EQUALIZER,
            EQUALIZER_PRESET,
            EQUALIZER_BANDS,
        ] {
            assert!(view.get(word).is_some(), "{word}");
        }
    }

    /// A chain that would make the file larger than its reader takes is
    /// refused, and the earlier chain stays.
    #[test]
    fn oversized_chain_refused() {
        let mut chains = MicrophoneChains::default();
        let small: Chain = serde_json::from_str(r#"{"denoiser": true}"#).unwrap();
        chains.set("mic", small.clone()).unwrap();
        let mut large = Chain::new();
        large.insert("x".into(), "y".repeat(FILE_LIMIT).into());
        assert!(matches!(
            chains.set("mic", large),
            Err(Error::LimitsExceeded(_))
        ));
        assert_eq!(chains.get("mic"), Some(&small));
    }
}
