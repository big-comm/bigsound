// SPDX-License-Identifier: MIT

//! The microphone gate's controls and the compressor's default intensity.

/// Default compressor intensity on a 0.0..=1.0 scale.
///
/// A gentle starting point: enough makeup gain and ratio to even out a
/// voice track but far from the aggressive curves used for broadcast-style
/// presets.
pub const COMPRESSOR_INTENSITY_DEFAULT: f32 = 0.25;

/// Resolved noise-gate parameters derived from a single intensity value.
///
/// Construct with [`GateDerived::from_unit_intensity`] to obtain the threshold
/// and timing values for one slider position, which the capture entry hands
/// to PipeWire's builtin `noisegate`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateDerived {
    /// Open threshold in dBFS. Signals below this level are gated.
    pub threshold_db: f64,
    /// Attack time in milliseconds before the gate opens.
    pub attack_ms: f64,
    /// Hold time in milliseconds after the threshold is crossed downwards.
    pub hold_ms: f64,
    /// Release time in milliseconds for closing the gate.
    pub release_ms: f64,
}

impl GateDerived {
    /// Derive gate parameters from a unit-interval intensity.
    ///
    /// `intensity` is clamped to `0.0..=1.0`, with `NaN` treated as zero.
    /// The curve uses a square-root
    /// shaping so small slider moves near zero already produce an audible
    /// effect while the upper half stays smooth.
    ///
    /// # Examples
    ///
    /// ```
    /// use biglinux_microphone::config::dynamics::GateDerived;
    ///
    /// let gate = GateDerived::from_unit_intensity(0.0);
    /// assert_eq!(gate.threshold_db, -55.0);
    /// ```
    #[must_use]
    pub fn from_unit_intensity(intensity: f64) -> Self {
        let n = if intensity.is_nan() {
            0.0
        } else {
            intensity.clamp(0.0, 1.0)
        };
        let sqrt_n = n.sqrt();
        Self {
            threshold_db: -55.0 + sqrt_n * 25.0,
            attack_ms: 2.0,
            hold_ms: 150.0 - sqrt_n * 50.0,
            release_ms: 250.0 - sqrt_n * 100.0,
        }
    }
}
