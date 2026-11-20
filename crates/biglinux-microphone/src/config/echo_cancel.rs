//! Acoustic echo cancellation settings.
//!
//! BigSound's WirePlumber script loads `libpipewire-module-echo-cancel` with
//! the GTCRN engine as the smart filter of the microphone in use, from the
//! `echo-cancel` entry `pipeline::capture` renders of these settings. Residual
//! echo may still reach the downstream denoiser.
//!
//! The mode is user-facing; the experimental GTCRN controls are explicit CLI
//! options.
//!
//! §78 asks for the choice to be contextual rather than a switch: cancellation is
//! worth its cost when the microphone can hear the speakers, and worth nothing when
//! the sound is going to headphones. So the mode, automatic by default, is a rule
//! about which state to be in; the script, which sees the output in use, applies
//! it, and tells whether the canceller runs in the `canceller` runtime entry. A
//! settings file of an older release holds an `enabled` flag that whoever applied
//! the rule wrote; it is read only to keep an explicit off (see
//! `AppSettings::load_from_strict`).

use serde::{Deserialize, Serialize};

/// What somebody asked for (§78).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EchoMode {
    /// Cancel when the microphone can hear the speakers, and not otherwise.
    #[default]
    #[serde(rename = "auto")]
    Automatic,
    #[serde(rename = "on")]
    Always,
    #[serde(rename = "off")]
    Never,
}

impl EchoMode {
    /// Parse the word a command line or a settings file carries.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "auto" | "automatic" => Self::Automatic,
            "on" | "true" | "yes" => Self::Always,
            "off" | "false" | "no" => Self::Never,
            _ => return None,
        })
    }

    /// The word a command line takes for it, as the settings file holds it.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Automatic => "auto",
            Self::Always => "on",
            Self::Never => "off",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EchoCancelConfig {
    /// What was asked for (§78). Defaulted, so a settings file written before this
    /// existed loads as automatic rather than failing and taking the rest with it.
    pub mode: EchoMode,
    /// Experimental worker; disabled until callback/corpus acceptance.
    pub gtcrn_async_delay: bool,
    /// Experimental continuous tracking; implies the worker.
    pub gtcrn_track_delay: bool,
    /// Experimental aligned high-band adaptation controller.
    pub gtcrn_hb_guard: bool,
    /// Experimental, verified-reference routes only. Preserve delayed near-end
    /// audio after two seconds of exact render silence. NOT double-talk logic.
    pub gtcrn_reference_bypass: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_json_configuration_falls_back_to_default() {
        let c: EchoCancelConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c, EchoCancelConfig::default());
    }
}

#[cfg(test)]
mod experimental_defaults {
    use super::*;
    #[test]
    fn old_settings_do_not_enable_experiments() {
        let config: EchoCancelConfig =
            serde_json::from_str(r#"{"enabled":true,"backend":"gtcrn"}"#).unwrap();
        assert!(!config.gtcrn_async_delay && !config.gtcrn_track_delay && !config.gtcrn_hb_guard);
    }
}
