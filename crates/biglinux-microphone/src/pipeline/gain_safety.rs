//! Peak protection at the end of each chain.
//!
//! The equalizer, the compressor's makeup and the pitch shifter's compensation
//! can all lift a peak past full scale. A lookahead limiter turns that into a
//! short gain reduction, so the level a person set is kept and only the peak is
//! bent. It is a sample-peak limiter, not an oversampled true-peak one.
use super::nodes::{LABEL_LIMITER, LADSPA_LIMITER, Node};
use crate::config::{AppSettings, GainSafety};

/// One decibel under full scale, so the int16 conversion of most recorders
/// never clips on rounding.
pub(super) const CEILING_DB: f64 = -1.0;
/// Short enough that a limited syllable does not duck the next one.
pub(super) const RELEASE_S: f64 = 0.1;

pub(super) fn nodes(settings: &AppSettings) -> Vec<Node> {
    if settings.gain_safety == GainSafety::Unrestricted {
        return Vec::new();
    }
    vec![
        Node::ladspa("limiter", LADSPA_LIMITER, LABEL_LIMITER)
            .with_ports("Audio In", "Audio Out")
            .with_controls([("Ceiling (dB)", CEILING_DB), ("Release (s)", RELEASE_S)]),
    ]
}
