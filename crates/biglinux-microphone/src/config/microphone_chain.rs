//! One microphone's own chain: the sections of the settings that make up
//! the filters of a microphone's graph, which BigSound keeps for each
//! microphone tuned apart (see [`bigsound_core::microphone_chains`]). The
//! rest of the settings, echo cancellation and the master switch among
//! them, stay the app's for every microphone.

use bigsound_core::microphone_chains::{Chain, ChainView, SharedView};
use serde::{Deserialize, Serialize};

use super::{AppSettings, CompressorConfig, DeEsserConfig, EqualizerConfig, NoiseReductionConfig};

/// The chain's sections, as the settings name them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicrophoneChain {
    pub noise_reduction: NoiseReductionConfig,
    pub compressor: CompressorConfig,
    pub deesser: DeEsserConfig,
    pub equalizer: EqualizerConfig,
}

impl MicrophoneChain {
    /// The chain `settings` hold.
    #[must_use]
    pub fn of(settings: &AppSettings) -> Self {
        Self {
            noise_reduction: settings.noise_reduction.clone(),
            compressor: settings.compressor,
            deesser: settings.deesser,
            equalizer: settings.equalizer.clone(),
        }
    }

    /// `settings` with this chain in place of theirs.
    #[must_use]
    pub fn over(&self, settings: &AppSettings) -> AppSettings {
        AppSettings {
            noise_reduction: self.noise_reduction.clone(),
            compressor: self.compressor,
            deesser: self.deesser,
            equalizer: self.equalizer.clone(),
            ..settings.clone()
        }
    }

    /// The chain BigSound keeps, read as the settings file is.
    ///
    /// # Errors
    ///
    /// When a section holds a value of the wrong type.
    pub fn parse(chain: &Chain) -> Result<Self, String> {
        let mut parsed: Self = serde_json::from_value(serde_json::Value::Object(chain.clone()))
            .map_err(|e| e.to_string())?;
        parsed.equalizer.normalize();
        Ok(parsed)
    }

    /// The chain as BigSound keeps it. Through text, as the settings file
    /// is written: `to_value` widens an `f32` 0.4 to 0.4000000059604645.
    #[must_use]
    pub fn to_chain(&self) -> Chain {
        let text = serde_json::to_string(self).expect("sections of numbers, text and switches");
        serde_json::from_str(&text).expect("a struct of sections is an object")
    }

    /// The chain in the words and values the command line's `set` takes.
    #[must_use]
    pub fn view(&self, own: bool) -> ChainView {
        let percent = |part: f32| (part.clamp(0.0, 1.0) * 100.0).round() as u8;
        ChainView {
            own,
            denoiser: self.noise_reduction.enabled,
            model: self.noise_reduction.model.word().to_owned(),
            mic_intensity: percent(self.noise_reduction.strength),
            only_my_voice: self.noise_reduction.only_my_voice,
            compressor: self.compressor.enabled,
            compressor_intensity: percent(self.compressor.intensity),
            deesser: self.deesser.enabled,
            deesser_intensity: percent(self.deesser.intensity),
            mic_equalizer: self.equalizer.enabled,
            mic_eq_preset: self.equalizer.preset.clone(),
            mic_eq_bands: self.equalizer.effective_bands(),
        }
    }
}

/// The settings every microphone without its own chain follows, in the
/// words and values the command line's `set` takes.
#[must_use]
pub fn shared_view(settings: &AppSettings) -> SharedView {
    SharedView {
        mic: !settings.mic_bypass,
        echo: settings.echo_cancel.mode.word().to_owned(),
        voice_gate: settings
            .noise_reduction
            .voice_gate_for(settings.noise_reduction.model),
        voice_sensitivity: settings.noise_reduction.voice_sensitivity,
        dfn3_tuned: settings.noise_reduction.model.is_dfn3()
            && settings.noise_reduction.dfn3_tuned(),
        chain: MicrophoneChain::of(settings).view(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chain_round_trips_over_settings() {
        let mut settings = AppSettings::default();
        settings.compressor.enabled = true;
        settings.equalizer.bands[3] = 4.0;
        settings.noise_reduction.strength = 0.4;
        let chain = MicrophoneChain::of(&settings);
        let kept = chain.to_chain();
        assert_eq!(MicrophoneChain::parse(&kept).unwrap(), chain);
        assert_eq!(kept["noise_reduction"]["strength"], 0.4);

        let mut global = AppSettings {
            mic_bypass: true,
            ..AppSettings::default()
        };
        global.echo_cancel.mode = crate::config::EchoMode::Always;
        let over = chain.over(&global);
        assert!(over.compressor.enabled && over.mic_bypass);
        assert_eq!(over.echo_cancel.mode, crate::config::EchoMode::Always);
        assert_eq!(over.equalizer.bands[3], 4.0);
    }

    #[test]
    fn parse_refuses_mistyped_fills_missing() {
        let chain = |value: serde_json::Value| value.as_object().unwrap().clone();
        assert!(
            MicrophoneChain::parse(&chain(json!({ "compressor": { "enabled": "yes" } }))).is_err()
        );
        let partial =
            MicrophoneChain::parse(&chain(json!({ "compressor": { "enabled": true } }))).unwrap();
        assert!(partial.compressor.enabled);
        assert_eq!(partial.noise_reduction, NoiseReductionConfig::default());
        let short =
            MicrophoneChain::parse(&chain(json!({ "equalizer": { "bands": [1] } }))).unwrap();
        assert_eq!(short.equalizer.bands.len(), crate::config::EQ_BAND_COUNT);
    }

    /// A chain saved while the microphone had a high-pass and a volume gate
    /// reads as the same chain without them.
    #[test]
    fn parse_drops_retired_sections() {
        let compressor = json!({ "enabled": true, "intensity": 0.5 });
        let saved = json!({
            "noise_reduction": { "strength": 0.4 },
            "gate": { "enabled": true, "intensity": 40 },
            "compressor": compressor,
            "hpf": { "enabled": true, "frequency": 120.0 },
        });
        let without = json!({ "noise_reduction": { "strength": 0.4 }, "compressor": compressor });
        let parse =
            |value: serde_json::Value| MicrophoneChain::parse(value.as_object().unwrap()).unwrap();
        let chain = parse(saved);
        assert_eq!(chain, parse(without));
        let kept = chain.to_chain();
        assert!(!kept.contains_key("gate") && !kept.contains_key("hpf"));
    }

    /// The view's percentages are what `set` took: compressor 0.25 reads
    /// 25, strength 0.4 reads 40, the de-esser's 0.2 reads 20.
    #[test]
    fn view_reads_in_set_words() {
        let mut chain = MicrophoneChain::default();
        chain.compressor.intensity = 0.25;
        chain.deesser.intensity = 0.2;
        chain.noise_reduction.strength = 0.4;
        chain.noise_reduction.model = crate::config::NoiseModel::Dpdfnet;
        let view = chain.view(true);
        assert!(view.own);
        assert_eq!(
            (
                view.compressor_intensity,
                view.mic_intensity,
                view.model.as_str()
            ),
            (25, 40, "dpdfnet")
        );
        assert_eq!((view.deesser, view.deesser_intensity), (false, 20));
        assert_eq!(view.mic_eq_bands.len(), crate::config::EQ_BAND_COUNT);
    }

    /// Oracle: `set mic off` sets `mic_bypass`, and each echo word `set`
    /// takes reads back as itself.
    #[test]
    fn shared_view_reads_in_set_words() {
        let mut settings = AppSettings {
            mic_bypass: true,
            ..AppSettings::default()
        };
        settings.compressor.enabled = true;
        for word in bigsound_core::microphone_chains::ECHO_MODES {
            settings.echo_cancel.mode = crate::config::EchoMode::parse(word).unwrap();
            let view = shared_view(&settings);
            assert_eq!((view.mic, view.echo.as_str()), (false, word));
            assert!(view.chain.compressor && !view.chain.own);
        }
        assert!(shared_view(&AppSettings::default()).mic);
    }

    /// Oracle: `set voice-gate` changes the gate of the model chosen only,
    /// so the view reads the chosen model's.
    #[test]
    fn shared_view_reads_chosen_gate() {
        let mut settings = AppSettings::default();
        settings.noise_reduction.voice_gate = true;
        settings.noise_reduction.dpdfnet_voice_gate = false;
        settings.noise_reduction.voice_sensitivity = 4;
        settings.noise_reduction.model = crate::config::NoiseModel::Dfn3;
        let view = shared_view(&settings);
        assert_eq!((view.voice_gate, view.voice_sensitivity), (true, 4));
        settings.noise_reduction.model = crate::config::NoiseModel::Dpdfnet;
        assert!(!shared_view(&settings).voice_gate);
    }

    /// Oracle: the microphone window offered Restore for DFN3 once any of
    /// these differed from its defaults, and never on DPDFNet.
    #[test]
    fn shared_view_tells_dfn3_tunings() {
        let tuned = |change: fn(&mut crate::config::NoiseReductionConfig)| {
            let mut settings = AppSettings::default();
            change(&mut settings.noise_reduction);
            shared_view(&settings).dfn3_tuned
        };
        assert!(!tuned(|_| {}));
        assert!(tuned(|nr| nr.min_snr_override_db = Some(-10.0)));
        assert!(tuned(|nr| nr.post_filter_beta = 0.02));
        assert!(tuned(|nr| nr.startup_mute_ms = 0));
        assert!(!tuned(|nr| {
            nr.post_filter_beta = 0.02;
            nr.model = crate::config::NoiseModel::Dpdfnet;
        }));
    }
}
