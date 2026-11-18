//! Regressions for independently switchable microphone effects.
use biglinux_microphone::config::{AppSettings, NoiseModel};
use biglinux_microphone::pipeline::{ai_node_in_mic_chain, mic_controls};

#[test]
fn standalone_gate_does_not_reenable_a_disabled_denoiser() {
    for model in NoiseModel::ALL {
        for denoise in [false, true] {
            for gate in [false, true] {
                let mut settings = AppSettings::default();
                settings.noise_reduction.model = model;
                settings.noise_reduction.enabled = denoise;
                settings.gate.enabled = gate;
                assert_eq!(ai_node_in_mic_chain(&settings), denoise);
                let controls = mic_controls(&settings);
                let value = |key: &str| controls.iter().find(|(k, _)| k == key).unwrap().1;
                assert_eq!(
                    value("ai:Attenuation Limit (dB)") > 0.0,
                    denoise,
                    "{model:?}"
                );
                assert_eq!(
                    value("gate:Output select (-1 = key listen, 0 = gate, 1 = bypass)"),
                    if gate { 0.0 } else { 1.0 }
                );
            }
        }
    }
}
