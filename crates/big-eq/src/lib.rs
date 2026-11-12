//! BigEq: six fixed equalizer bands ahead of BigLoud's limiter.
//!
//! A low shelf at 100 Hz, peaks at 300 Hz, 1 kHz, 3 kHz and 6 kHz (Q 1) and
//! a high shelf at 12 kHz (Q 0.707, the cookbook's S = 1), each ±12 dB, RBJ
//! filters on both channels. A gain change ramps in dB with the 20 ms time
//! constant of every BigSound control; the coefficients follow every 8
//! samples while a band moves and the filter state carries over, so a change
//! never steps the output. With every band settled at 0 dB the audio passes
//! untouched and no filter runs.

use big_bass::biquad::{finite_clamp, Biquad, BiquadCoeffs, INPUT_LIMIT};
use big_bass::smooth::SteppedRamp;

pub const BANDS: usize = 6;
pub const MAX_GAIN_DB: f32 = 12.0;

/// Coefficients follow a gain ramp this often. At 32 samples, as for
/// frequency ramps, a 3 dB ramp at 3 kHz doubles the output's largest
/// second difference; at 8 it stays at the steady signal's.
const GAIN_UPDATE_SAMPLES: u32 = 8;

#[derive(Clone, Copy, Debug)]
enum Shape {
    LowShelf,
    Peaking,
    HighShelf,
}

/// The frequency of each band: a peak's centre, a shelf's corner.
pub const BAND_HZ: [f32; BANDS] = [100.0, 300.0, 1000.0, 3000.0, 6000.0, 12000.0];

/// Shape and Q of each band.
const LAYOUT: [(Shape, f32); BANDS] = [
    (Shape::LowShelf, 0.707),
    (Shape::Peaking, 1.0),
    (Shape::Peaking, 1.0),
    (Shape::Peaking, 1.0),
    (Shape::Peaking, 1.0),
    (Shape::HighShelf, 0.707),
];

fn band_coeffs(band: usize, sample_rate: f32, gain_db: f32) -> BiquadCoeffs {
    let (shape, q) = LAYOUT[band];
    let freq = BAND_HZ[band];
    match shape {
        Shape::LowShelf => BiquadCoeffs::low_shelf(sample_rate, freq, q, gain_db),
        Shape::Peaking => BiquadCoeffs::peaking(sample_rate, freq, q, gain_db),
        Shape::HighShelf => BiquadCoeffs::high_shelf(sample_rate, freq, q, gain_db),
    }
}

/// The six bands set to some gains, as the filters run at a sample rate,
/// for their summed response at many frequencies.
pub struct Response {
    sample_rate: f32,
    /// Numerator and denominator of each band's transfer function.
    bands: [([f64; 3], [f64; 3]); BANDS],
}

impl Response {
    pub fn new(sample_rate: f32, gains_db: [f32; BANDS]) -> Self {
        let bands = std::array::from_fn(|band| {
            let gain = finite_clamp(gains_db[band], 0.0, -MAX_GAIN_DB, MAX_GAIN_DB);
            let c = band_coeffs(band, sample_rate, gain);
            (
                [f64::from(c.b0), f64::from(c.b1), f64::from(c.b2)],
                [1.0, f64::from(c.a1), f64::from(c.a2)],
            )
        });
        Self { sample_rate, bands }
    }

    /// The summed gain in dB of the bands at `freq`.
    pub fn db_at(&self, freq: f32) -> f64 {
        let w = std::f64::consts::TAU * f64::from(freq) / f64::from(self.sample_rate);
        let (z1, z2) = (unit(-w), unit(-2.0 * w));
        let magnitude = |k: [f64; 3]| {
            let re = k[0] + k[1] * z1.0 + k[2] * z2.0;
            let im = k[1] * z1.1 + k[2] * z2.1;
            re.hypot(im)
        };
        self.bands
            .iter()
            .map(|&(b, a)| 20.0 * (magnitude(b) / magnitude(a)).log10())
            .sum()
    }
}

/// `e^(i·angle)` as (re, im).
fn unit(angle: f64) -> (f64, f64) {
    (angle.cos(), angle.sin())
}

#[derive(Debug)]
pub struct EqProcessor {
    sample_rate: f32,
    gains: [SteppedRamp; BANDS],
    left: [Biquad; BANDS],
    right: [Biquad; BANDS],
    /// Every band has settled at 0 dB: the filters are identities with no
    /// state, and audio passes untouched.
    flat: bool,
}

impl EqProcessor {
    pub fn new(sample_rate: f32, gains_db: [f32; BANDS]) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut eq = Self {
            sample_rate,
            gains: [SteppedRamp::new(sample_rate, 0.0, GAIN_UPDATE_SAMPLES); BANDS],
            left: [Biquad::default(); BANDS],
            right: [Biquad::default(); BANDS],
            flat: true,
        };
        eq.set_gains(gains_db);
        eq.reset();
        eq
    }

    /// Band gains in dB, clamped to ±12; they ramp over ~20 ms.
    pub fn set_gains(&mut self, gains_db: [f32; BANDS]) {
        for (ramp, gain) in self.gains.iter_mut().zip(gains_db) {
            ramp.set(finite_clamp(gain, 0.0, -MAX_GAIN_DB, MAX_GAIN_DB));
        }
        self.flat = false;
    }

    /// Clears the audio state and lands every gain on its target.
    pub fn reset(&mut self) {
        self.flat = true;
        for band in 0..BANDS {
            let gain = self.gains[band].snap();
            let coeffs = band_coeffs(band, self.sample_rate, gain);
            self.left[band] = Biquad::new(coeffs);
            self.right[band] = Biquad::new(coeffs);
            self.flat &= gain == 0.0;
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let mut l = finite_clamp(l, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        let mut r = finite_clamp(r, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        if self.flat {
            return (l, r);
        }
        let mut settled_flat = true;
        for band in 0..BANDS {
            if let Some(gain) = self.gains[band].tick() {
                let coeffs = band_coeffs(band, self.sample_rate, gain);
                self.left[band].set_coeffs(coeffs);
                self.right[band].set_coeffs(coeffs);
            }
            settled_flat &= self.gains[band].is_settled() && self.gains[band].value() == 0.0;
        }
        if settled_flat {
            // Once the ramps land, the identity filters hold about 1e-6 of
            // the signal in their state, which is dropped.
            for band in 0..BANDS {
                self.left[band].reset();
                self.right[band].reset();
            }
            self.flat = true;
            return (l, r);
        }
        for band in 0..BANDS {
            l = self.left[band].process(l);
            r = self.right[band].process(r);
        }
        (l, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone(freq: f64, sample_rate: f64, n: usize) -> f32 {
        (0.25 * (TAU * freq * n as f64 / sample_rate).sin()) as f32
    }

    /// Gain in dB of the processor at `freq`, from one second of a sine
    /// after one second of settling.
    fn gain_db(eq: &mut EqProcessor, freq: f64, sample_rate: f64) -> f64 {
        let rate = sample_rate as usize;
        let (mut re, mut im) = (0.0, 0.0);
        for n in 0..2 * rate {
            let (y, _) = eq.process_stereo(tone(freq, sample_rate, n), 0.0);
            if n >= rate {
                let (s, c) = (TAU * freq * n as f64 / sample_rate).sin_cos();
                re += y as f64 * c;
                im += y as f64 * s;
            }
        }
        20.0 * (2.0 * re.hypot(im) / rate as f64 / 0.25).log10()
    }

    // Expected values: the Audio EQ Cookbook magnitudes of the six bands,
    // evaluated in float64 outside this code.
    #[test]
    fn magnitude_matches_cookbook() {
        const FREQS: [f64; 8] = [50.0, 100.0, 300.0, 1000.0, 3000.0, 6000.0, 12000.0, 16000.0];
        let cases: [(f64, [f32; BANDS], [f64; 8]); 4] = [
            (
                48000.0,
                [-3.0, 2.0, 4.0, 1.5, 0.0, -1.5],
                [-2.752, -1.209, 2.379, 4.377, 2.01, 0.489, -0.669, -1.323],
            ),
            (
                48000.0,
                [12.0, -12.0, 12.0, -12.0, 12.0, -12.0],
                [10.691, 4.368, -10.485, 9.225, -6.782, 8.257, -3.839, -9.8],
            ),
            (
                44100.0,
                [-3.0, 2.0, 4.0, 1.5, 0.0, -1.5],
                [-2.752, -1.209, 2.378, 4.376, 2.008, 0.486, -0.678, -1.371],
            ),
            (
                44100.0,
                [12.0, -12.0, 12.0, -12.0, 12.0, -12.0],
                [10.691, 4.368, -10.486, 9.225, -6.84, 8.375, -4.012, -10.346],
            ),
        ];
        for (rate, gains, expected) in cases {
            for (freq, want) in FREQS.iter().zip(expected) {
                let mut eq = EqProcessor::new(rate as f32, gains);
                let got = gain_db(&mut eq, *freq, rate);
                assert!(
                    (got - want).abs() < 0.1,
                    "{rate} Hz, {gains:?}, {freq} Hz: {got:.3} dB vs {want} dB"
                );
            }
        }
    }

    #[test]
    fn response_matches_cookbook() {
        let gains = [-3.0, 2.0, 4.0, 1.5, 0.0, -1.5];
        let freqs = [50.0, 100.0, 300.0, 1000.0, 3000.0, 6000.0, 12000.0, 16000.0];
        let expected = [-2.752, -1.209, 2.379, 4.377, 2.01, 0.489, -0.669, -1.323];
        let response = Response::new(48000.0, gains);
        for (freq, want) in freqs.iter().zip(expected) {
            let got = response.db_at(*freq);
            assert!(
                (got - want).abs() < 0.005,
                "{freq} Hz: {got:.4} dB vs {want} dB"
            );
        }
    }

    #[test]
    fn flat_eq_is_bit_exact() {
        let mut eq = EqProcessor::new(48000.0, [0.0; BANDS]);
        for n in 0..4096 {
            let x = tone(997.0, 48000.0, n);
            assert_eq!(eq.process_stereo(x, -x), (x, -x));
        }
    }

    /// Largest second difference of the left output for 220 Hz left and
    /// 330 Hz right at 0.3, with the gains set at the given sample numbers.
    fn largest_step(gains: [f32; BANDS], changes: &[(usize, [f32; BANDS])]) -> f32 {
        let mut eq = EqProcessor::new(48000.0, gains);
        let mut history = [0.0_f32; 2];
        let mut largest = 0.0_f32;
        for n in 0..96000 {
            if let Some((_, gains)) = changes.iter().find(|(at, _)| *at == n) {
                eq.set_gains(*gains);
            }
            let x = (0.3 * (TAU * 220.0 * n as f64 / 48000.0).sin()) as f32;
            let y = (0.3 * (TAU * 330.0 * n as f64 / 48000.0).sin()) as f32;
            let (out, _) = eq.process_stereo(x, y);
            if n > 2 {
                largest = largest.max((out - 2.0 * history[1] + history[0]).abs());
            }
            history = [history[1], out];
        }
        largest
    }

    #[test]
    fn gain_changes_ramp_without_steps() {
        let boosted = [0.0, 6.0, 0.0, 3.0, 0.0, 0.0];
        let steady = largest_step(boosted, &[]);
        let swing = largest_step(boosted, &[(30000, [0.0, -6.0, 0.0, 3.0, 0.0, 0.0])]);
        let nudge = largest_step(boosted, &[(30000, [0.0, 6.0, 0.0, 3.5, 0.0, 0.0])]);
        let off = largest_step(boosted, &[(30000, [0.0; BANDS]), (60000, boosted)]);
        for step in [swing, nudge, off] {
            assert!(step <= steady * 1.1, "{step} vs steady {steady}");
        }
    }

    #[test]
    fn reset_lands_without_a_ramp() {
        let mut eq = EqProcessor::new(48000.0, [0.0; BANDS]);
        eq.set_gains([0.0, 0.0, 12.0, 0.0, 0.0, 0.0]);
        eq.reset();
        // At 1 kHz the 12 dB peak is the whole gain from the first sample.
        let early: f32 = (0..480)
            .map(|n| eq.process_stereo(tone(1000.0, 48000.0, n), 0.0).0.abs())
            .fold(0.0, f32::max);
        assert!(
            (20.0 * (early / 0.25).log10() - 12.0).abs() < 0.5,
            "{early}"
        );
    }

    #[test]
    fn nonfinite_input_leaves_state_finite() {
        let mut eq = EqProcessor::new(48000.0, [12.0, -12.0, 12.0, -12.0, 12.0, -12.0]);
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e38] {
            let (l, r) = eq.process_stereo(x, x);
            assert!(l.is_finite() && r.is_finite());
        }
        for n in 0..4096 {
            let (l, r) = eq.process_stereo(tone(440.0, 48000.0, n), 0.0);
            assert!(l.is_finite() && r.is_finite() && l.abs() < 16.0);
        }
    }
}
