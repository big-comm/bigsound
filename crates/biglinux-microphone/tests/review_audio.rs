//! Regressions for independently switchable microphone effects.
use biglinux_microphone::config::{AppSettings, NoiseModel};
use biglinux_microphone::pipeline::ai_node_in_mic_chain;
use biglinux_microphone::pipeline::capture::params;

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
                let controls = params(&settings);
                assert_eq!(
                    controls["voice:Attenuation Limit (dB)"] > 0.0,
                    denoise,
                    "{model:?}"
                );
                assert_eq!(controls["gate:Open Threshold"] > 0.0, gate);
            }
        }
    }
}
