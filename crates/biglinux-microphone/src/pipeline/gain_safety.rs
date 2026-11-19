//! Peak protection at the end of each graph: BigLoud's limiter, while gain
//! safety is automatic.
//!
//! The equalizer and the compressor can lift a peak past full scale. A
//! lookahead limiter turns that into a short gain reduction, so the level a
//! person set is kept and only the peak is bent.

/// One decibel under full scale, so the int16 conversion of most recorders
/// never clips on rounding.
pub(super) const CEILING_DB: f64 = -1.0;
/// Short enough that a limited syllable does not duck the next one.
pub(super) const RELEASE_S: f64 = 0.1;
