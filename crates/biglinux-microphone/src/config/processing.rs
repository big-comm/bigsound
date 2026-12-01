//! The compressor's and the de-esser's settings: a switch and an intensity.

use serde::{Deserialize, Serialize};

pub use crate::config::dynamics::COMPRESSOR_INTENSITY_DEFAULT;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorConfig {
    pub enabled: bool,
    pub intensity: f32,
}

impl Default for CompressorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: COMPRESSOR_INTENSITY_DEFAULT,
        }
    }
}

/// The de-esser of the microphone: a switch and a 0.0..=1.0 intensity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeEsserConfig {
    pub enabled: bool,
    pub intensity: f32,
}

impl Default for DeEsserConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.5,
        }
    }
}
