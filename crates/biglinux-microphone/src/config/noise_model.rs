// SPDX-License-Identifier: MIT

//! The native denoisers the microphone and output chains can run.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Stable identifier of a noise-reduction model.
///
/// Serialized as `u8` in `settings.json` and published as `biglinux.model` on the
/// running node; the numbers are the ones those already carry. A number this build
/// does not know reads as the default model.
///
/// # Examples
///
/// ```
/// use biglinux_microphone::config::noise_model::NoiseModel;
///
/// assert_eq!(NoiseModel::from(13), NoiseModel::Dpdfnet);
/// assert_eq!(NoiseModel::from(4), NoiseModel::default());
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum NoiseModel {
    /// DeepFilterNet3 (W8A16): the lightest, with the Silero voice gate.
    #[default]
    Dfn3 = 11,
    /// DPDFNet-2 48 kHz HR (W8A16): the heaviest; keeps its own quiet floor.
    Dpdfnet = 13,
}

impl From<u8> for NoiseModel {
    fn from(value: u8) -> Self {
        match value {
            13 => Self::Dpdfnet,
            _ => Self::Dfn3,
        }
    }
}

impl From<NoiseModel> for u8 {
    fn from(model: NoiseModel) -> Self {
        model as Self
    }
}

impl NoiseModel {
    /// The denoisers, which the microphones and the Voice filter both run.
    pub const ALL: [Self; 2] = [Self::Dfn3, Self::Dpdfnet];

    /// Whether the plugin is DeepFilterNet3, which has the SNR gate, silence
    /// expander, floor curve and voice gate ports.
    #[must_use]
    pub fn is_dfn3(self) -> bool {
        self == Self::Dfn3
    }

    /// The word the command line takes and prints for this model.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Dfn3 => "dfn3",
            Self::Dpdfnet => "dpdfnet",
        }
    }

    /// The model `word` names.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.word() == word)
    }

    /// The plugin's delay at 48 kHz with its voice gate off, in samples:
    /// measured by correlation through it with attenuation disabled (DPDFNet
    /// also declares it on its latency port).
    #[must_use]
    pub fn delay_samples(self) -> u32 {
        match self {
            Self::Dfn3 => 1919,
            Self::Dpdfnet => 2880,
        }
    }

    /// The attenuation cap for `strength` 0..=1, in 0.1 dB steps. Equal steps
    /// remove equal shares of the noise's loudness (10 dB halves it), so half
    /// strength leaves about half the background, where a cap linear in dB would
    /// leave a fifth on DPDFNet. Full strength is the model's cap: 30 dB for
    /// DFN3, 48 dB for DPDFNet. Past it the model only erases the soft
    /// parts of words it takes for noise; the voice gate mutes pauses.
    #[must_use]
    pub fn attenuation_db(self, strength: f32) -> f64 {
        let strength = if strength.is_nan() {
            0.0
        } else {
            strength.clamp(0.0, 1.0)
        };
        let full_db = match self {
            Self::Dfn3 => 30.0,
            Self::Dpdfnet => 48.0,
        };
        let full_loudness = 2.0_f64.powf(-full_db / 10.0);
        let loudness = 1.0 - f64::from(strength) * (1.0 - full_loudness);
        (-100.0 * loudness.log2()).round() / 10.0
    }

    /// The plugin's shared object and LADSPA label.
    #[must_use]
    pub fn plugin_and_label(self) -> (&'static str, &'static str) {
        match self {
            Self::Dfn3 => (
                "/usr/lib/ladspa/libdfn3_ladspa.so",
                "deep_filter_net3_rs_mono",
            ),
            Self::Dpdfnet => (
                "/usr/lib/ladspa/libdpdfnet_native.so",
                "dpdfnet_native_48hr",
            ),
        }
    }

    /// Whether the plugin file is present on disk right now (one `stat`).
    #[must_use]
    pub fn plugin_available(self) -> bool {
        Path::new(self.plugin_and_label().0).is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::NoiseModel;

    #[test]
    fn models_round_trip_unknown_reads_default() {
        for model in NoiseModel::ALL {
            let json = serde_json::to_string(&model).unwrap();
            assert_eq!(serde_json::from_str::<NoiseModel>(&json).unwrap(), model);
            assert_eq!(NoiseModel::parse(model.word()), Some(model));
        }
        assert_eq!(serde_json::to_string(&NoiseModel::Dpdfnet).unwrap(), "13");
        for removed in ["0", "4", "10", "12", "14", "99"] {
            assert_eq!(
                serde_json::from_str::<NoiseModel>(removed).unwrap(),
                NoiseModel::Dfn3
            );
        }
    }
}
