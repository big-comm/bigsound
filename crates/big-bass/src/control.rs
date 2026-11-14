//! The range and default of one control of a module. Each module crate
//! exports one [`Control`] per field of its parameters; its `sanitised()`,
//! its LADSPA port table, the daemon and the app read them, so a range or a
//! default is written once.

use crate::biquad::finite_clamp;

/// The values a control takes and the one it starts at: the BigSound
/// profile's, the value the daemon starts every graph from.
///
/// The fields are `f64`, the type of the daemon's controls and of the
/// presets, so a default reads back as written (0.45, not 0.449999988);
/// the modules process the `f32` nearest it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Control {
    pub min: f64,
    pub max: f64,
    pub default: f64,
}

impl Control {
    /// A control over `min..=max` starting at `default`.
    ///
    /// # Panics
    /// When `default` lies outside `min..=max`; in a constant, the build
    /// fails instead.
    pub const fn new(min: f64, max: f64, default: f64) -> Self {
        assert!(
            min <= default && default <= max,
            "default outside the range"
        );
        Self { min, max, default }
    }

    /// `value` within the range; the default when `value` is not finite.
    pub fn sanitise(self, value: f32) -> f32 {
        finite_clamp(value, self.default as f32, self.min as f32, self.max as f32)
    }
}
