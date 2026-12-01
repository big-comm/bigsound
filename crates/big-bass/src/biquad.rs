//! RBJ biquad filters (Direct Form II Transposed) and first-order
//! bilinear sections run on the same structure.
//!
//! Reference: Robert Bristow-Johnson, "Cookbook formulae for audio EQ
//! biquad filter coefficients".

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

/// Decaying recursive state below this is zeroed: subnormal arithmetic is
/// many times slower, and -400 dBFS is far below anything audible.
pub const DENORMAL_FLOOR: f32 = 1.0e-20;

#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR { 0.0 } else { x }
}

/// Every module clamps its input samples to ±`INPUT_LIMIT` and takes NaN/Inf
/// as silence, so one bad sample cannot poison the filter state.
pub const INPUT_LIMIT: f32 = 16.0;

/// Clamp controls before coefficient calculation; NaN/Inf use a safe default.
pub fn finite_clamp(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default.clamp(min, max)
    }
}

impl BiquadCoeffs {
    pub const PASSTHROUGH: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    pub fn bandpass(sample_rate: f32, freq: f32, q: f32) -> Self {
        if !sample_rate.is_finite() || sample_rate < 2.0 {
            return Self::PASSTHROUGH;
        }
        // RBJ coefficients require a positive cutoff strictly below Nyquist.
        let freq = finite_clamp(freq, 100.0, 1.0, sample_rate * 0.49);
        let q = finite_clamp(q, 0.707, 0.1, 100.0);
        let omega = 2.0 * PI * freq / sample_rate;
        let (sin_o, cos_o) = omega.sin_cos();
        let alpha = sin_o / (2.0 * q);

        let b0 = q * alpha;
        let b1 = 0.0;
        let b2 = -q * alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_o;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub fn highpass(sample_rate: f32, freq: f32, q: f32) -> Self {
        if !sample_rate.is_finite() || sample_rate < 2.0 {
            return Self::PASSTHROUGH;
        }
        // RBJ coefficients require a positive cutoff strictly below Nyquist.
        let freq = finite_clamp(freq, 100.0, 1.0, sample_rate * 0.49);
        let q = finite_clamp(q, 0.707, 0.1, 100.0);
        let omega = 2.0 * PI * freq / sample_rate;
        let (sin_o, cos_o) = omega.sin_cos();
        let alpha = sin_o / (2.0 * q);

        let b0 = (1.0 + cos_o) / 2.0;
        let b1 = -(1.0 + cos_o);
        let b2 = (1.0 + cos_o) / 2.0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_o;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub fn lowpass(sample_rate: f32, freq: f32, q: f32) -> Self {
        if !sample_rate.is_finite() || sample_rate < 2.0 {
            return Self::PASSTHROUGH;
        }
        // RBJ coefficients require a positive cutoff strictly below Nyquist.
        let freq = finite_clamp(freq, 100.0, 1.0, sample_rate * 0.49);
        let q = finite_clamp(q, 0.707, 0.1, 100.0);
        let omega = 2.0 * PI * freq / sample_rate;
        let (sin_o, cos_o) = omega.sin_cos();
        let alpha = sin_o / (2.0 * q);

        let b0 = (1.0 - cos_o) / 2.0;
        let b1 = 1.0 - cos_o;
        let b2 = (1.0 - cos_o) / 2.0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_o;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

impl BiquadCoeffs {
    /// Peaking EQ: `gain_db` at `freq`, bandwidth set by `q`.
    pub fn peaking(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let Some((a, cos_o, alpha)) = Self::eq_terms(sample_rate, freq, q, gain_db) else {
            return Self::PASSTHROUGH;
        };
        Self::normalized(
            [1.0 + alpha * a, -2.0 * cos_o, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos_o, 1.0 - alpha / a],
        )
    }

    /// Low shelf: `gain_db` below `freq`, slope set by `q` (0.707 is S = 1).
    pub fn low_shelf(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let Some((a, cos_o, alpha)) = Self::eq_terms(sample_rate, freq, q, gain_db) else {
            return Self::PASSTHROUGH;
        };
        let root = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            [
                a * ((a + 1.0) - (a - 1.0) * cos_o + root),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_o),
                a * ((a + 1.0) - (a - 1.0) * cos_o - root),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos_o + root,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_o),
                (a + 1.0) + (a - 1.0) * cos_o - root,
            ],
        )
    }

    /// High shelf: `gain_db` above `freq`, slope set by `q` (0.707 is S = 1).
    pub fn high_shelf(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let Some((a, cos_o, alpha)) = Self::eq_terms(sample_rate, freq, q, gain_db) else {
            return Self::PASSTHROUGH;
        };
        let root = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            [
                a * ((a + 1.0) + (a - 1.0) * cos_o + root),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_o),
                a * ((a + 1.0) + (a - 1.0) * cos_o - root),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos_o + root,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_o),
                (a + 1.0) - (a - 1.0) * cos_o - root,
            ],
        )
    }

    /// `A = 10^(dB/40)`, `cos ω0` and `α = sin ω0 / 2Q` of the cookbook's
    /// EQ filters; `None` for an unusable sample rate.
    fn eq_terms(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Option<(f32, f32, f32)> {
        if !sample_rate.is_finite() || sample_rate < 2.0 {
            return None;
        }
        let freq = finite_clamp(freq, 1000.0, 1.0, sample_rate * 0.49);
        let q = finite_clamp(q, 0.707, 0.1, 100.0);
        let gain_db = finite_clamp(gain_db, 0.0, -48.0, 48.0);
        let (sin_o, cos_o) = (2.0 * PI * freq / sample_rate).sin_cos();
        Some((10.0_f32.powf(gain_db / 40.0), cos_o, sin_o / (2.0 * q)))
    }

    fn normalized(b: [f32; 3], a: [f32; 3]) -> Self {
        Self {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
        }
    }

    /// First-order sections, bilinear transform of `wc / (s + wc)` and
    /// `s / (s + wc)`. The pair is complementary: lowpass1 + highpass1 = 1.
    pub fn lowpass1(sample_rate: f32, freq: f32) -> Self {
        let (k, a1) = Self::first_order(sample_rate, freq);
        Self {
            b0: k / (1.0 + k),
            b1: k / (1.0 + k),
            b2: 0.0,
            a1,
            a2: 0.0,
        }
    }

    pub fn highpass1(sample_rate: f32, freq: f32) -> Self {
        let (k, a1) = Self::first_order(sample_rate, freq);
        Self {
            b0: 1.0 / (1.0 + k),
            b1: -1.0 / (1.0 + k),
            b2: 0.0,
            a1,
            a2: 0.0,
        }
    }

    fn first_order(sample_rate: f32, freq: f32) -> (f32, f32) {
        let sample_rate = finite_clamp(sample_rate, 48000.0, 2.0, f32::MAX);
        let freq = finite_clamp(freq, 100.0, 1.0, sample_rate * 0.49);
        let k = (PI * freq / sample_rate).tan();
        (k, (k - 1.0) / (k + 1.0))
    }
}

impl BiquadCoeffs {
    /// The gain in dB of the filter at `freq` when it runs at
    /// `sample_rate`, from its transfer function in float64.
    pub fn db_at(&self, sample_rate: f32, freq: f32) -> f64 {
        let w = std::f64::consts::TAU * f64::from(freq) / f64::from(sample_rate);
        let (sin1, cos1) = (-w).sin_cos();
        let (sin2, cos2) = (-2.0 * w).sin_cos();
        let magnitude = |k: [f64; 3]| {
            let re = k[0] + k[1] * cos1 + k[2] * cos2;
            let im = k[1] * sin1 + k[2] * sin2;
            re.hypot(im)
        };
        let b = [self.b0, self.b1, self.b2].map(f64::from);
        let a = [1.0, f64::from(self.a1), f64::from(self.a2)];
        20.0 * (magnitude(b) / magnitude(a)).log10()
    }
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self::PASSTHROUGH
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    coeffs: BiquadCoeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn set_coeffs(&mut self, coeffs: BiquadCoeffs) {
        self.coeffs = coeffs;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y;
        (y, self.z1, self.z2) = step(&self.coeffs, x, self.z1, self.z2);
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// One sample through a Direct Form II Transposed section: the output and
/// the next two states.
#[inline(always)]
fn step(c: &BiquadCoeffs, x: f32, z1: f32, z2: f32) -> (f32, f32, f32) {
    let y = c.b0 * x + z1;
    (
        y,
        flush_denormal(c.b1 * x - c.a1 * y + z2),
        flush_denormal(c.b2 * x - c.a2 * y),
    )
}

/// The same section on `N` channels at once, each lane computed as
/// [`Biquad`] computes it: one instruction then serves every channel.
#[derive(Clone, Copy, Debug)]
pub struct Biquads<const N: usize> {
    coeffs: BiquadCoeffs,
    z1: [f32; N],
    z2: [f32; N],
}

impl<const N: usize> Default for Biquads<N> {
    fn default() -> Self {
        Self::new(BiquadCoeffs::PASSTHROUGH)
    }
}

impl<const N: usize> Biquads<N> {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Self {
            coeffs,
            z1: [0.0; N],
            z2: [0.0; N],
        }
    }

    pub fn set_coeffs(&mut self, coeffs: BiquadCoeffs) {
        self.coeffs = coeffs;
    }

    #[inline]
    pub fn process(&mut self, x: [f32; N]) -> [f32; N] {
        let mut y = [0.0; N];
        for lane in 0..N {
            (y[lane], self.z1[lane], self.z2[lane]) =
                step(&self.coeffs, x[lane], self.z1[lane], self.z2[lane]);
        }
        y
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; N];
        self.z2 = [0.0; N];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn run(filter: &mut Biquad, input: &[f32]) -> Vec<f32> {
        input.iter().map(|&x| filter.process(x)).collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        let n = samples.len() as f32;
        (samples.iter().map(|x| x * x).sum::<f32>() / n).sqrt()
    }

    fn sine(freq: f32, n: usize, sr: f32) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin())
            .collect()
    }

    #[test]
    fn passthrough_coeffs_preserve_input() {
        let mut f = Biquad::new(BiquadCoeffs::PASSTHROUGH);
        let input = sine(1000.0, 256, SR);
        let output = run(&mut f, &input);
        assert_eq!(input, output);
    }

    #[test]
    fn highpass_kills_dc() {
        let mut f = Biquad::new(BiquadCoeffs::highpass(SR, 80.0, 0.707));
        // Process enough samples for the filter to settle.
        let _ = run(&mut f, &vec![1.0; 4096]);
        let tail = run(&mut f, &vec![1.0; 1024]);
        let tail_rms = rms(&tail);
        assert!(tail_rms < 1.0e-3, "DC leaked through highpass: {tail_rms}");
    }

    #[test]
    fn bandpass_passes_center_attenuates_far() {
        let mut center_filter = Biquad::new(BiquadCoeffs::bandpass(SR, 1000.0, 1.0));
        let mut far_filter = Biquad::new(BiquadCoeffs::bandpass(SR, 1000.0, 1.0));
        let center_in = sine(1000.0, 8192, SR);
        let far_in = sine(50.0, 8192, SR);
        let center_out = run(&mut center_filter, &center_in);
        let far_out = run(&mut far_filter, &far_in);
        let center_ratio = rms(&center_out[4096..]) / rms(&center_in[4096..]);
        let far_ratio = rms(&far_out[4096..]) / rms(&far_in[4096..]);
        assert!(
            center_ratio > far_ratio * 5.0,
            "{center_ratio} vs {far_ratio}"
        );
    }

    #[test]
    fn reset_matches_fresh_filter() {
        let coeffs = BiquadCoeffs::lowpass(SR, 1000.0, 0.707);
        let mut used = Biquad::new(coeffs);
        let _ = run(&mut used, &sine(500.0, 4096, SR));
        used.reset();
        let probe = sine(700.0, 256, SR);
        assert_eq!(
            run(&mut used, &probe),
            run(&mut Biquad::new(coeffs), &probe)
        );
    }

    #[test]
    fn decayed_state_flushes_to_zero() {
        let coeffs = BiquadCoeffs::lowpass(SR, 1000.0, 0.707);
        let mut used = Biquad::new(coeffs);
        let _ = run(&mut used, &sine(500.0, 1024, SR));
        let tail = run(&mut used, &vec![0.0; 48000]);
        assert_eq!(tail.last(), Some(&0.0));
        // Flushed state is no state: the filter answers like a new one.
        let probe = sine(700.0, 256, SR);
        assert_eq!(
            run(&mut used, &probe),
            run(&mut Biquad::new(coeffs), &probe)
        );
    }

    fn assert_coeffs(actual: BiquadCoeffs, expected: [f64; 5]) {
        let actual = [actual.b0, actual.b1, actual.b2, actual.a1, actual.a2];
        for (a, e) in actual.iter().zip(expected) {
            assert!(
                (f64::from(*a) - e).abs() < 2e-6,
                "{actual:?} vs {expected:?}"
            );
        }
    }

    // Expected values: the Audio EQ Cookbook formulae evaluated in float64,
    // outside this code.
    #[test]
    fn filters_match_cookbook() {
        assert_coeffs(
            BiquadCoeffs::highpass(48000.0, 100.0, 0.707),
            [
                0.990785326,
                -1.981570651,
                0.990785326,
                -1.981485765,
                0.981655538,
            ],
        );
        assert_coeffs(
            BiquadCoeffs::lowpass(44100.0, 1000.0, 0.707),
            [
                0.004603935,
                0.009207870,
                0.004603935,
                -1.799071617,
                0.817487357,
            ],
        );
        // Constant skirt gain, peak gain Q.
        assert_coeffs(
            BiquadCoeffs::bandpass(48000.0, 67.5, 0.7),
            [0.004390101, 0.0, -0.004390101, -1.987379275, 0.987456855],
        );
    }

    // The same cookbook, for the EQ filters.
    #[test]
    fn eq_filters_match_cookbook() {
        assert_coeffs(
            BiquadCoeffs::peaking(48000.0, 1000.0, 1.0, 6.0),
            [
                1.043953087,
                -1.895320724,
                0.867722285,
                -1.895320724,
                0.911675372,
            ],
        );
        assert_coeffs(
            BiquadCoeffs::low_shelf(48000.0, 100.0, 0.707, -3.0),
            [
                0.998400646,
                -1.979845673,
                0.981587754,
                -1.979816233,
                0.980017841,
            ],
        );
        assert_coeffs(
            BiquadCoeffs::high_shelf(44100.0, 12000.0, 0.707, 4.0),
            [
                1.235578231,
                0.035075104,
                0.212077202,
                0.295726302,
                0.187004235,
            ],
        );
    }

    // Bilinear transform with the cutoff prewarped, K = tan(pi f / fs),
    // evaluated in float64 outside this code.
    #[test]
    fn first_order_matches_bilinear() {
        assert_coeffs(
            BiquadCoeffs::lowpass1(48000.0, 700.0),
            [0.043837173, 0.043837173, 0.0, -0.912325654, 0.0],
        );
        assert_coeffs(
            BiquadCoeffs::highpass1(44100.0, 200.0),
            [0.985951619, -0.985951619, 0.0, -0.971903238, 0.0],
        );
    }

    #[test]
    fn flat_eq_filters_pass_through() {
        for coeffs in [
            BiquadCoeffs::peaking(SR, 300.0, 1.0, 0.0),
            BiquadCoeffs::low_shelf(SR, 100.0, 0.707, 0.0),
            BiquadCoeffs::high_shelf(SR, 12000.0, 0.707, 0.0),
        ] {
            let mut f = Biquad::new(coeffs);
            let input = sine(1000.0, 512, SR);
            let output = run(&mut f, &input);
            for (x, y) in input.iter().zip(output) {
                assert!((x - y).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn output_is_finite_under_extreme_input() {
        let mut f = Biquad::new(BiquadCoeffs::highpass(SR, 200.0, 0.707));
        let input: Vec<f32> = (0..4096)
            .map(|i| if i % 2 == 0 { 1e6 } else { -1e6 })
            .collect();
        let output = run(&mut f, &input);
        assert!(output.iter().all(|x| x.is_finite()));
    }
}
