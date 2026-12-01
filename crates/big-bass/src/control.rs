//! The range and default of one control of a module. Each module crate
//! exports one [`Control`] per field of its parameters; its `sanitized()`,
//! its LADSPA port table, the command and the app read them, so a range or a
//! default is written once.

use crate::biquad::finite_clamp;

/// The values a control takes and the one it starts at: the BigSound
/// profile's, the value every graph starts from.
///
/// The fields are `f64`, the type of BigSound's controls and of the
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
    pub fn sanitize(self, value: f32) -> f32 {
        finite_clamp(value, self.default as f32, self.min as f32, self.max as f32)
    }
}

/// The controls of the HRTF stage, which runs in PipeWire (convolvers and
/// mixers of the filter graph) and so has no module crate of its own: the
/// speaker angles its impulse responses are built for, and how much of it
/// plays against the dry sound.
pub mod hrtf {
    use super::Control;

    /// Azimuths of the virtual speakers, degrees to each side of the front.
    /// 47 is the angle the intense voicing was tuned at.
    pub const AZIMUTHS: [f64; 17] = [
        15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 47.0, 50.0, 55.0, 60.0, 65.0, 70.0, 75.0, 80.0,
        85.0, 90.0,
    ];
    /// Elevations of the virtual speakers, degrees above the horizon: the
    /// ones SADIE II measures between -20 and 40, so no set is interpolated.
    pub const ELEVATIONS: [f64; 4] = [-15.0, 0.0, 15.0, 30.0];
    pub const AZIMUTH: Control = Control::new(15.0, 90.0, 47.0);
    pub const ELEVATION: Control = Control::new(-15.0, 30.0, 0.0);
    /// The share of the HRTF path against the dry one: 0 dry, 1 HRTF alone;
    /// half of each by default.
    pub const AMOUNT: Control = Control::new(0.0, 1.0, 0.5);
    /// Where the natural voicing, the Soft depth, places the speakers.
    pub const NATURAL_AZIMUTH: f64 = 30.0;
    /// Where the intense and separated voicings, the Intense and Natural
    /// depths, place the speakers.
    pub const INTENSE_AZIMUTH: f64 = 47.0;

    /// The point of `grid`, sorted, nearest `value`; the lower of two
    /// equally near.
    pub fn snap(grid: &[f64], value: f64) -> f64 {
        let mut nearest = grid[0];
        for &point in grid {
            if (point - value).abs() < (nearest - value).abs() {
                nearest = point;
            }
        }
        nearest
    }

    /// The sample at 48 kHz every impulse response set is moved to so that
    /// it blends with the dry path, which the graph delays by as much (see
    /// `scripts/make-hrir.py`).
    pub const DRY_DELAY: usize = 99;

    /// The pink-noise power of a voicing's HRTF path, and of its product
    /// with the dry path, relative to the dry path's: the mean over the
    /// impulse response sets of both bundled heads at every angle of the
    /// grid, mono and side input averaged. `crates/qa` measures them again
    /// from the shipped files.
    pub struct Voicing {
        pub power: f64,
        pub cross: f64,
    }

    pub const NATURAL: Voicing = Voicing {
        power: 1.098679,
        cross: 0.513609,
    };
    pub const INTENSE: Voicing = Voicing {
        power: 2.479553,
        cross: 0.754798,
    };
    pub const SEPARATED: Voicing = Voicing {
        power: 2.854798,
        cross: 0.864179,
    };

    /// The gains of the dry and HRTF paths at `amount` (0..=1) of `voicing`:
    /// their share is `1 - amount` to `amount`, scaled so that the blend's
    /// pink-noise level in dB moves in a straight line from the dry level
    /// to the HRTF path's. A plain crossfade dips below both, as the two
    /// paths are only partly coherent.
    pub fn blend_gains(voicing: &Voicing, amount: f64) -> (f64, f64) {
        let (dry, wet) = (1.0 - amount, amount);
        let level = dry * dry + wet * wet * voicing.power + 2.0 * dry * wet * voicing.cross;
        let scale = (voicing.power.powf(amount) / level).sqrt();
        (dry * scale, wet * scale)
    }
}
