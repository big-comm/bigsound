//! Output filter: a sink that cleans the voices in the programs and browser
//! tabs BigSound moves into it. This project keeps no per-program routing
//! state; BigSound owns that choice and asks for the sink while it needs it.

use serde::{Deserialize, Serialize};

use super::audio::{GateConfig, HpfConfig, NoiseReductionConfig};
use super::equalizer::EqualizerConfig;
use super::processing::CompressorConfig;

/// Mono by default: one denoiser instead of two, and voices carry little
/// stereo information. Stereo keeps the separation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputChannelMode {
    Stereo,
    #[default]
    Mono,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputFilterSettings {
    pub channel_mode: OutputChannelMode,
    /// The sink exists while somebody (BigSound, or a person through the
    /// command line) has asked for it.
    pub requested: bool,
    pub noise_reduction: NoiseReductionConfig,
    pub hpf: HpfConfig,
    pub gate: GateConfig,
    pub compressor: CompressorConfig,
    pub equalizer: EqualizerConfig,
    /// Legacy persisted target retained for settings compatibility. The sink's
    /// playback follows the default device.
    #[serde(default)]
    pub target_sink_name: Option<String>,
}

impl Default for OutputFilterSettings {
    fn default() -> Self {
        Self {
            channel_mode: OutputChannelMode::Mono,
            requested: false,
            noise_reduction: NoiseReductionConfig {
                enabled: true,
                ..NoiseReductionConfig::default()
            },
            hpf: HpfConfig {
                enabled: false,
                frequency: 40.0,
            },
            gate: GateConfig::default(),
            compressor: CompressorConfig {
                enabled: false,
                intensity: 0.0,
            },
            equalizer: EqualizerConfig::default(),
            target_sink_name: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_minimal_payload() {
        let raw = r#"{ "requested": true }"#;
        let s: OutputFilterSettings = serde_json::from_str(raw).unwrap();
        assert!(s.requested);
        assert!(!s.hpf.enabled);
    }

    #[test]
    fn unknown_routed_apps_field_is_rejected() {
        let raw = r#"{ "requested": true, "routed_apps": ["Firefox"] }"#;
        let error = serde_json::from_str::<OutputFilterSettings>(raw).unwrap_err();

        assert!(error.to_string().contains("unknown field `routed_apps`"));
    }
}
