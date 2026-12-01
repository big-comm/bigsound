//! The settings `set`, `render` and `microphone` write, by the names the
//! command line gives them, and how each value is checked and stored.

use std::process::ExitCode;

use biglinux_microphone::config::{AppSettings, NoiseModel};
use biglinux_microphone::services::voice_print;
use bigsound_core::microphone_chains as chain;

use super::exit_with_error;

/// One writable setting, named on the command line. A short allow-list:
/// `settings` already dumps the whole file for anything a caller only needs
/// to read, and every name here is one a surface drives.
#[derive(Debug, Clone, Copy)]
pub(super) enum Key {
    Mic,
    Denoiser,
    SilenceGate,
    SilenceCurve,
    DfnPostFilter,
    DfnSnrGate,
    DfnStartupMute,
    MicIntensity,
    OnlyMyVoice,
    VoiceGate,
    VoiceGateDepth,
    VoiceSensitivity,
    Echo,
    EchoAsyncDelay,
    EchoTrackDelay,
    EchoHbGuard,
    EchoReferenceBypass,
    OutputModel,
    OutputIntensity,
    OutputChannels,
    OutputFilterNotice,
    OutputVoices,
    Equalizer,
    Model,
    Compressor,
    CompressorIntensity,
    DeEsser,
    DeEsserIntensity,
    MicEqualizer,
    MicEqPreset,
    MicEqBands,
    EqualizerPreset,
}

impl Key {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            chain::SWITCH => Self::Mic,
            chain::DENOISER => Self::Denoiser,
            "silence-gate" => Self::SilenceGate,
            "silence-curve" => Self::SilenceCurve,
            chain::DFN3_POST_FILTER => Self::DfnPostFilter,
            chain::DFN3_SNR_GATE => Self::DfnSnrGate,
            chain::DFN3_STARTUP_MUTE => Self::DfnStartupMute,
            chain::INTENSITY => Self::MicIntensity,
            chain::ONLY_MY_VOICE => Self::OnlyMyVoice,
            chain::VOICE_GATE => Self::VoiceGate,
            "voice-gate-depth" => Self::VoiceGateDepth,
            chain::VOICE_SENSITIVITY => Self::VoiceSensitivity,
            chain::ECHO => Self::Echo,
            "echo-async-delay" => Self::EchoAsyncDelay,
            "echo-track-delay" => Self::EchoTrackDelay,
            "echo-hb-guard" => Self::EchoHbGuard,
            "echo-reference-bypass" => Self::EchoReferenceBypass,
            "output-model" => Self::OutputModel,
            "output-intensity" => Self::OutputIntensity,
            "output-channels" => Self::OutputChannels,
            "output-filter-notice" => Self::OutputFilterNotice,
            "output-voices" => Self::OutputVoices,
            "equalizer" => Self::Equalizer,
            chain::MODEL => Self::Model,
            chain::COMPRESSOR => Self::Compressor,
            chain::COMPRESSOR_INTENSITY => Self::CompressorIntensity,
            chain::DEESSER => Self::DeEsser,
            chain::DEESSER_INTENSITY => Self::DeEsserIntensity,
            chain::EQUALIZER => Self::MicEqualizer,
            chain::EQUALIZER_PRESET => Self::MicEqPreset,
            chain::EQUALIZER_BANDS => Self::MicEqBands,
            "eq-preset" => Self::EqualizerPreset,
            _ => return None,
        })
    }

    /// Whether the key sets a section of a microphone's own chain (see
    /// [`MicrophoneChain`](biglinux_microphone::config::MicrophoneChain)), and
    /// nothing else.
    pub(super) fn of_chain(self) -> bool {
        matches!(
            self,
            Self::Denoiser
                | Self::Model
                | Self::MicIntensity
                | Self::OnlyMyVoice
                | Self::Compressor
                | Self::CompressorIntensity
                | Self::DeEsser
                | Self::DeEsserIntensity
                | Self::MicEqualizer
                | Self::MicEqPreset
                | Self::MicEqBands
        )
    }

    pub(super) const NAMES: &'static str = "mic, denoiser, silence-gate, silence-curve, dfn-post-filter, dfn-snr-gate, dfn-startup-mute, mic-intensity, only-my-voice, voice-gate, voice-gate-depth, voice-sensitivity, echo, echo-async-delay, echo-track-delay, echo-hb-guard, echo-reference-bypass, output-model, output-intensity, output-channels, output-filter-notice, output-voices, \
                                 equalizer, model, compressor, compressor-intensity, deesser, deesser-intensity, mic-equalizer, \
                                 mic-eq-preset, mic-eq-bands, eq-preset";
}

/// What one group of `set` keys did with the value it was handed.
enum Set {
    /// The key does not belong to this group; ask the next one.
    Other,
    Applied,
    Rejected(ExitCode),
}

/// The `<setting> <value>` pairs of `pairs`, which `command` takes, by
/// their keys.
pub(super) fn named_pairs<'a>(
    command: &str,
    pairs: &'a [String],
) -> Result<Vec<(Key, &'a str, &'a str)>, ExitCode> {
    let mut named = Vec::new();
    for pair in pairs.chunks(2) {
        let [name, value] = pair else {
            return Err(exit_with_error(&format!(
                "{command}: {} has no value",
                pair[0]
            )));
        };
        let Some(key) = Key::parse(name) else {
            return Err(exit_with_error(&format!(
                "{command}: unknown key `{name}`. Keys: {}",
                Key::NAMES
            )));
        };
        named.push((key, name.as_str(), value.as_str()));
    }
    // voice-gate sets the gate of the model chosen: the change's own model
    // goes first, the other pairs keep their order.
    named.sort_by_key(|(key, _, _)| !matches!(key, Key::Model));
    Ok(named)
}

/// Set `key`, named `name`, to `value` on `settings`; the error said.
pub(super) fn set_key(
    key: Key,
    name: &str,
    value: &str,
    settings: &mut AppSettings,
) -> Result<(), ExitCode> {
    // Every key belongs to exactly one group. They are asked in order, and the
    // first one that recognizes the key owns it.
    const GROUPS: [fn(Key, &str, &str, &mut AppSettings) -> Set; 7] = [
        set_denoiser,
        set_voice_gate,
        set_denoiser_tuning,
        set_echo,
        set_output_filter,
        set_mic_effects,
        set_mic_equalizer,
    ];
    for group in GROUPS {
        match group(key, name, value, settings) {
            Set::Other => {}
            Set::Rejected(code) => return Err(code),
            Set::Applied => return Ok(()),
        }
    }
    Err(exit_with_error(&format!(
        "set {name}: no writer for this key; this is a bug"
    )))
}

fn set_denoiser(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::Mic => match on_or_off(value) {
            Some(on) => settings.set_microphone_enabled(on),
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // The denoiser alone, so the equalizer (or any other effect) can run
        // without it. Enabling it lifts a master bypass; disabling it never
        // sets one, so the chain stays up for whatever else is on.
        Key::Denoiser => match on_or_off(value) {
            Some(on) => {
                settings.noise_reduction.enabled = on;
                if on {
                    settings.mic_bypass = false;
                }
            }
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // The plugin's silence expander depth, as a 0..=100 slider onto 0..=40 dB
        // (0 = off).
        Key::SilenceGate => match fraction(value) {
            Some(part) => {
                let max = f32::from(biglinux_microphone::config::SILENCE_DEPTH_MAX);
                settings.noise_reduction.silence_depth = (part * max).round() as u8;
            }
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::MicIntensity => match fraction(value) {
            Some(part) => settings.noise_reduction.strength = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        // As the denoiser, it lifts a master bypass when it turns on.
        Key::OnlyMyVoice => match on_or_off(value) {
            Some(true) => {
                if let Err(code) = voxlock_ready(name, value) {
                    return Set::Rejected(code);
                }
                settings.noise_reduction.only_my_voice = true;
                settings.mic_bypass = false;
            }
            Some(false) => settings.noise_reduction.only_my_voice = false,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // The microphone's model; the output filter keeps its own.
        Key::Model => match NoiseModel::parse(value) {
            Some(model) => settings.noise_reduction.model = model,
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of dfn3, dpdfnet"
                )));
            }
        },
        _ => return Set::Other,
    }
    Set::Applied
}

/// Whether Only my voice can be turned on here; else its refusal, told on
/// stderr by its cause, as the exit code that cause has (see
/// [`voice_print::Unready`]).
fn voxlock_ready(name: &str, value: &str) -> Result<(), ExitCode> {
    let standing = voice_print::standing();
    let Some(unready) = standing.unready() else {
        return Ok(());
    };
    let why = match unready {
        voice_print::Unready::NotInstalled => {
            "the voxlock-native package is not installed".to_owned()
        }
        voice_print::Unready::NotRealtime => {
            match (standing.cpu_seconds_per_minute, standing.error) {
                (Some(cost), _) => format!(
                    "this computer takes {cost:.1} s of processing per minute of sound, over the {:.0} s that keep up with a microphone",
                    standing.realtime_limit
                ),
                (None, error) => format!(
                    "this computer could not be measured: {}",
                    error.unwrap_or_default()
                ),
            }
        }
        voice_print::Unready::NoVoice => {
            "no voice is recorded; run voice-print record <microphone> first".to_owned()
        }
    };
    Err(super::exit_with(
        unready.exit_code(),
        &format!("set {name} {value}: {}: {why}", unready.cause()),
    ))
}

fn set_voice_gate(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::VoiceGate => match on_or_off(value) {
            // DPDFNet keeps its own choice, off until asked for.
            Some(on) if settings.noise_reduction.model == NoiseModel::Dpdfnet => {
                settings.noise_reduction.dpdfnet_voice_gate = on;
            }
            Some(on) => settings.noise_reduction.voice_gate = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::VoiceGateDepth => match value.parse::<u8>() {
            Ok(depth)
                if (1..=biglinux_microphone::config::VOICE_GATE_DEPTH_MAX).contains(&depth) =>
            {
                settings.noise_reduction.voice_gate_depth_db = depth;
            }
            _ => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: 1..60 dB (60 mutes); voice-gate off turns it off"
                )));
            }
        },
        Key::VoiceSensitivity => match value.parse::<u8>() {
            Ok(level)
                if (1..=biglinux_microphone::config::VOICE_SENSITIVITY_MAX).contains(&level) =>
            {
                settings.noise_reduction.voice_sensitivity = level;
            }
            _ => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: 1 (sensitive) to 5 (strict), 3 is normal"
                )));
            }
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn set_denoiser_tuning(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::DfnPostFilter => match value.parse::<f32>() {
            Ok(v) if v.is_finite() && (0.0..=1.0).contains(&v) => {
                settings.noise_reduction.post_filter_beta = v;
            }
            _ => {
                return Set::Rejected(exit_with_error(
                    "dfn-post-filter: finite beta in 0..1 (0 = off; test 0.02)",
                ));
            }
        },
        Key::DfnSnrGate => {
            if value == "auto" {
                settings.noise_reduction.min_snr_override_db = None;
            } else {
                match value.parse::<f32>() {
                    Ok(v) if v.is_finite() && (-40.0..=0.0).contains(&v) => {
                        settings.noise_reduction.min_snr_override_db = Some(v);
                    }
                    _ => {
                        return Set::Rejected(exit_with_error(
                            "dfn-snr-gate: -40..0 dB or auto; AEC voice cap still applies",
                        ));
                    }
                }
            }
        }
        Key::DfnStartupMute => match value.parse::<u16>() {
            Ok(v) if v <= 1000 => settings.noise_reduction.startup_mute_ms = v,
            _ => {
                return Set::Rejected(exit_with_error(
                    "dfn-startup-mute: 0..1000 ms; activation-only, requires reload",
                ));
            }
        },
        Key::SilenceCurve => match parse_silence_curve(name, value) {
            Ok(curve) => settings.noise_reduction.silence_curve_db = curve,
            Err(code) => return Set::Rejected(code),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

/// The per-frequency silence floor, as comma-separated dB anchors. Empty,
/// `off` or `none` clears it.
fn parse_silence_curve(name: &str, value: &str) -> Result<Option<[f32; 10]>, ExitCode> {
    use biglinux_microphone::config::{SILENCE_ANCHOR_SENTINEL, SILENCE_ANCHORS};
    const _: () = assert!(SILENCE_ANCHORS == 10, "return type tracks SILENCE_ANCHORS");
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "off" || trimmed == "none" {
        return Ok(None);
    }
    let parsed: Result<Vec<f32>, _> = trimmed
        .split(',')
        .map(|p| p.trim().parse::<f32>())
        .collect();
    let Ok(vals) = parsed else {
        return Err(exit_with_error(&format!(
            "set {name}: `{value}` is not numbers"
        )));
    };
    if vals.len() != SILENCE_ANCHORS {
        return Err(exit_with_error(&format!(
            "set {name}: expected {SILENCE_ANCHORS} comma-separated dB values (or empty to clear)"
        )));
    }
    if vals.iter().any(|v| !v.is_finite()) {
        return Err(exit_with_error(&format!(
            "set {name}: values must be finite"
        )));
    }
    let mut curve = [SILENCE_ANCHOR_SENTINEL as f32; SILENCE_ANCHORS];
    for (dst, v) in curve.iter_mut().zip(vals) {
        *dst = v.clamp(SILENCE_ANCHOR_SENTINEL as f32, 0.0);
    }
    Ok(Some(curve))
}

fn set_echo(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        // §78: three answers, not two. `auto` records the rule: WirePlumber, which sees
        // which device the sound is going to, decides by it.
        Key::Echo => match biglinux_microphone::config::EchoMode::parse(value) {
            Some(mode) => {
                settings.echo_cancel.mode = mode;
                if mode != biglinux_microphone::config::EchoMode::Never {
                    settings.mic_bypass = false;
                }
            }
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of auto, on, off"
                )));
            }
        },
        Key::EchoAsyncDelay | Key::EchoTrackDelay | Key::EchoHbGuard | Key::EchoReferenceBypass => {
            let Some(on) = on_or_off(value) else {
                return Set::Rejected(not_a_switch(name, value));
            };
            match key {
                Key::EchoAsyncDelay => settings.echo_cancel.gtcrn_async_delay = on,
                Key::EchoTrackDelay => settings.echo_cancel.gtcrn_track_delay = on,
                Key::EchoHbGuard => settings.echo_cancel.gtcrn_hb_guard = on,
                _ => settings.echo_cancel.gtcrn_reference_bypass = on,
            }
        }
        _ => return Set::Other,
    }
    Set::Applied
}

/// BigSound's voice filter's own settings. Whether it runs is BigSound's
/// choice, so none of these loads it.
fn set_output_filter(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        // The denoisers only: VoxLock keeps the voice of the microphone's owner.
        Key::OutputModel => match NoiseModel::ALL
            .into_iter()
            .find(|model| model.word() == value)
        {
            Some(model) => settings.output_filter.noise_reduction.model = model,
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of dfn3, dpdfnet"
                )));
            }
        },
        Key::OutputIntensity => match fraction(value) {
            Some(part) => settings.output_filter.noise_reduction.strength = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::OutputChannels => {
            use biglinux_microphone::config::OutputChannelMode;
            settings.output_filter.channel_mode = match value {
                "stereo" => OutputChannelMode::Stereo,
                "mono" => OutputChannelMode::Mono,
                _ => {
                    return Set::Rejected(exit_with_error(&format!(
                        "set {name}: `{value}` is not stereo or mono"
                    )));
                }
            };
        }
        Key::OutputFilterNotice => match on_or_off(value) {
            Some(on) => settings.ui.output_filter_notice = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::OutputVoices => match on_or_off(value) {
            Some(on) => settings.output_filter.noise_reduction.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::Equalizer => match on_or_off(value) {
            Some(on) => settings.output_filter.equalizer.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // §77. The bands are the preset's, and the preset's name is kept beside them so
        // a screen can say which one is in force. The two are written together because
        // bands without a name read as "custom" and a name without its bands is a label
        // over somebody else's curve.
        Key::EqualizerPreset => {
            let Some(bands) = biglinux_microphone::config::eq_preset_bands(value) else {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of {}",
                    biglinux_microphone::config::eq_preset_ids().join(", ")
                )));
            };
            settings.output_filter.equalizer.bands = bands.to_vec();
            value.clone_into(&mut settings.output_filter.equalizer.preset);
            // Choosing a curve is asking to hear it (§37's own screen puts the preset
            // under the switch), and a preset that changed nothing audible would read as
            // a control that does not work.
            settings.output_filter.equalizer.enabled = true;
        }
        _ => return Set::Other,
    }
    Set::Applied
}

/// Advanced mic-chain sub-effects. Each is a direct field on the mic settings;
/// the graph is reconciled by the caller like every other key.
fn set_mic_effects(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::Compressor => match on_or_off(value) {
            Some(on) => settings.compressor.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::CompressorIntensity => match fraction(value) {
            Some(part) => settings.compressor.intensity = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::DeEsser => match on_or_off(value) {
            Some(on) => settings.deesser.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::DeEsserIntensity => match fraction(value) {
            Some(part) => settings.deesser.intensity = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn set_mic_equalizer(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        // The microphone's own equalizer (settings.equalizer), distinct from the
        // output/playback one. This key is the only one that switches it on:
        // writing a curve or a preset leaves it as it was, so nobody gets an
        // equalizer they did not switch on.
        Key::MicEqualizer => match on_or_off(value) {
            Some(on) => {
                settings.equalizer.enabled = on;
                if on {
                    settings.mic_bypass = false;
                }
            }
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::MicEqPreset => {
            let Some(bands) = biglinux_microphone::config::eq_preset_bands(value) else {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of {}",
                    biglinux_microphone::config::eq_preset_ids().join(", ")
                )));
            };
            settings.equalizer.bands = bands.to_vec();
            value.clone_into(&mut settings.equalizer.preset);
        }
        // Ten comma-separated band gains from the graphic EQ's vertical sliders.
        // A hand-drawn curve is a custom preset by definition.
        Key::MicEqBands => match parse_eq_bands(name, value) {
            Ok(bands) => {
                settings.equalizer.bands = bands;
                "custom".clone_into(&mut settings.equalizer.preset);
            }
            Err(code) => return Set::Rejected(code),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn parse_eq_bands(name: &str, value: &str) -> Result<Vec<f32>, ExitCode> {
    use biglinux_microphone::config::{EQ_BAND_COUNT, EQ_BAND_MAX, EQ_BAND_MIN};
    let parsed: Result<Vec<f32>, _> = value
        .split(',')
        .map(|part| part.trim().parse::<f32>())
        .collect();
    let Ok(bands) = parsed else {
        return Err(exit_with_error(&format!(
            "set {name}: `{value}` is not numbers"
        )));
    };
    if bands.len() != EQ_BAND_COUNT {
        return Err(exit_with_error(&format!(
            "set {name}: expected {EQ_BAND_COUNT} comma-separated gains"
        )));
    }
    if bands.iter().any(|band| !band.is_finite()) {
        return Err(exit_with_error(&format!(
            "set {name}: gains must be finite"
        )));
    }
    Ok(bands
        .iter()
        .map(|b| b.clamp(EQ_BAND_MIN, EQ_BAND_MAX))
        .collect())
}

fn on_or_off(value: &str) -> Option<bool> {
    match value {
        "on" | "true" | "1" => Some(true),
        "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// A percentage on the command line, as the 0.0..=1.0 the settings store.
///
/// Percent on the outside because that is what the surfaces show and what a
/// person types; a fraction on the inside because that is what every one of
/// these fields already holds.
fn fraction(value: &str) -> Option<f32> {
    let percent = value.parse::<f32>().ok()?;
    (0.0..=100.0).contains(&percent).then_some(percent / 100.0)
}

fn not_a_switch(name: &str, value: &str) -> ExitCode {
    exit_with_error(&format!("set {name}: `{value}` is not on or off"))
}

fn not_a_percentage(name: &str, value: &str) -> ExitCode {
    exit_with_error(&format!(
        "set {name}: `{value}` is not a percentage from 0 to 100"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oracle: the settings' defaults, which the values BigSound restores
    /// must land on.
    #[test]
    fn dfn3_recommended_restores_defaults() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.min_snr_override_db = Some(-10.0);
        settings.noise_reduction.post_filter_beta = 0.02;
        settings.noise_reduction.startup_mute_ms = 0;
        for (name, value) in chain::DFN3_RECOMMENDED {
            let key = Key::parse(name).expect("a key set takes");
            assert!(set_key(key, name, value, &mut settings).is_ok(), "{name}");
        }
        assert!(!settings.noise_reduction.dfn3_tuned());
    }
}
