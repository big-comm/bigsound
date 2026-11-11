//! BigLoud — single-band loudness shaping: stereo-linked feed-forward
//! compressor with soft knee, followed by a stereo lookahead true-peak
//! limiter.
//!
//! This is the module that gives BigSound the "FxSound feel" — when you
//! flip it on, music feels louder and more present without the master
//! volume changing. The compressor lifts the RMS by squashing peaks and
//! adding makeup gain; the limiter catches the remaining peaks so the
//! signal never clips.
//!
//! v0.1 is single-band (broadband). A future v0.2 will swap this for a
//! 2-3 band Linkwitz-Riley split with per-band compression — the canonical
//! multiband-loudness architecture used by FxSound, MaxxAudio and others.

use big_bass::biquad::{finite_clamp, flush_denormal};
use big_bass::smooth::Smoothed;
use big_bass::PeakHold;

/// Compressor amount (0..=1) maps linearly onto threshold and ratio:
///   threshold_dB = THRESHOLD_AT_ZERO_DB - THRESHOLD_RANGE_DB * amount
///   ratio        = RATIO_AT_ZERO + RATIO_RANGE * amount
/// At amount=0 the compressor is effectively unity (1:1 ratio); at
/// amount=1 it squashes 6:1 above -24 dBFS.
const THRESHOLD_AT_ZERO_DB: f32 = -6.0;
const THRESHOLD_RANGE_DB: f32 = 18.0;
const RATIO_AT_ZERO: f32 = 1.0;
const RATIO_RANGE: f32 = 5.0;

/// Soft-knee width in dB — quadratic transition from no-compression to
/// the linear-above-threshold regime.
const KNEE_DB: f32 = 6.0;

/// Compressor envelope timings. 10 ms attack lets transients punch through
/// before the gain reduction clamps; 80 ms release feels musical without
/// pumping on sustained content.
const COMPRESSOR_ATTACK_MS: f32 = 10.0;
const COMPRESSOR_RELEASE_MS: f32 = 80.0;

/// The level detector holds each peak for 25 ms, a half cycle at 20 Hz, so
/// a steady bass note sees a constant level and the gain does not follow
/// the waveform. After the hold the level falls quickly and the 80 ms
/// release above sets the recovery.
const DETECTOR_HOLD_MS: f32 = 25.0;
const DETECTOR_RELEASE_MS: f32 = 10.0;

/// The gain computer sees the held peak this much lower, between a sine's
/// peak and RMS level: the compression the profiles' loudness is tuned to.
const DETECTOR_OFFSET_DB: f32 = 1.5;

/// Output limiter lookahead: 1.5 ms ramps the gain down ahead of a peak.
const LOOKAHEAD_MS: f32 = 1.5;

/// Polyphase 4x interpolator of ITU-R BS.1770-4 Annex 2 (48 taps, 12 per
/// phase), as tabulated in the Recommendation.
#[expect(
    clippy::excessive_precision,
    reason = "the table's decimals, each exact in f32"
)]
const TRUE_PEAK_PHASES: [[f32; 12]; 4] = [
    [
        0.001708984375,
        0.010986328125,
        -0.0196533203125,
        0.033203125,
        -0.0594482421875,
        0.1373291015625,
        0.97216796875,
        -0.102294921875,
        0.047607421875,
        -0.026611328125,
        0.014892578125,
        -0.00830078125,
    ],
    [
        -0.0291748046875,
        0.029296875,
        -0.0517578125,
        0.089111328125,
        -0.16650390625,
        0.465087890625,
        0.77978515625,
        -0.2003173828125,
        0.1015625,
        -0.0582275390625,
        0.0330810546875,
        -0.0189208984375,
    ],
    [
        -0.0189208984375,
        0.0330810546875,
        -0.0582275390625,
        0.1015625,
        -0.2003173828125,
        0.77978515625,
        0.465087890625,
        -0.16650390625,
        0.089111328125,
        -0.0517578125,
        0.029296875,
        -0.0291748046875,
    ],
    [
        -0.00830078125,
        0.014892578125,
        -0.026611328125,
        0.047607421875,
        -0.102294921875,
        0.97216796875,
        0.1373291015625,
        -0.0594482421875,
        0.033203125,
        -0.0196533203125,
        0.010986328125,
        0.001708984375,
    ],
];

/// The interpolated points fall between `x[t-6]` and `x[t-5]`.
const TRUE_PEAK_DELAY: usize = 6;

/// The interpolator under-reads steady tones up to fs/4 by at most 0.3 dB
/// (fs/6 with its peaks midway between samples); the detected peak is
/// raised by that much so such tones still stay under the ceiling.
const TRUE_PEAK_MARGIN: f32 = 1.035;

/// Floor on the level before log10, so silence maps to a finite -200 dBFS.
const PEAK_FLOOR: f32 = 1.0e-10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessParams {
    /// Compression amount 0..=1. Internally maps to threshold + ratio +
    /// makeup. 0 = no compression (pass through). 1 = aggressive squash.
    pub amount: f32,
    /// Output ceiling in dBFS: the limiter holds the true peak under this.
    /// Default -1.0 (= 0.891 linear). Range -12..=0.
    pub ceiling_db: f32,
    /// Dry/wet mix. 1.0 = fully processed. 0.0 = pass through.
    pub mix: f32,
    /// Limiter release time constant in ms, 5..=200. Shorter recovers the
    /// level sooner after a peak: denser and louder. Longer pumps less.
    pub release_ms: f32,
    /// Bypass the entire processor.
    pub bypass: bool,
}

impl Default for LoudnessParams {
    fn default() -> Self {
        Self {
            amount: 0.6,
            ceiling_db: -1.0,
            mix: 1.0,
            release_ms: 50.0,
            bypass: false,
        }
    }
}

/// Stereo-linked feed-forward compressor. Detection is on the maximum of
/// |L| and |R| so the gain reduction is applied identically to both
/// channels — the stereo image stays intact.
#[derive(Debug)]
struct Compressor {
    detector: PeakHold,
    threshold_db: f32,
    ratio: f32,
    knee_db: f32,
    makeup_db: Smoothed,
    attack_coef: f32,
    release_coef: f32,
    gain_db: f32, // current gain reduction state, in dB (≤ 0)
}

impl Compressor {
    fn new(sample_rate: f32, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            detector: PeakHold::new(sample_rate, DETECTOR_HOLD_MS, DETECTOR_RELEASE_MS),
            threshold_db: -18.0,
            ratio: 3.0,
            knee_db: 6.0,
            makeup_db: Smoothed::new(sample_rate, 0.0),
            attack_coef: (-1.0 / (attack_ms * 0.001 * sample_rate)).exp(),
            release_coef: (-1.0 / (release_ms * 0.001 * sample_rate)).exp(),
            gain_db: 0.0,
        }
    }

    /// Map a single 0..=1 "amount" knob to threshold, ratio, makeup. The
    /// makeup is *calibrated* — for a given `target_ceiling_db`, the math
    /// places the makeup so that a 0 dBFS level hits exactly
    /// `target_ceiling_db` after compression + makeup. A full-scale peak
    /// reads `DETECTOR_OFFSET_DB` lower and lands slightly above the
    /// ceiling; the limiter takes the rest.
    ///
    /// Why this matters: a fixed makeup like `+8·amount` undershoots the
    /// gain reduction at higher ratios — the compressor then *reduces*
    /// loudness instead of raising it. Calibrating to the ceiling extracts
    /// the maximum perceivable loudness for any chosen compression amount
    /// — the FxSound trick.
    fn set_amount(&mut self, amount: f32, target_ceiling_db: f32) {
        let a = amount.clamp(0.0, 1.0);
        self.threshold_db = THRESHOLD_AT_ZERO_DB - THRESHOLD_RANGE_DB * a;
        self.ratio = RATIO_AT_ZERO + RATIO_RANGE * a;
        self.knee_db = KNEE_DB;

        // Expected gain reduction for a 0 dBFS input peak, in dB.
        let max_over = -self.threshold_db;
        let max_gr = max_over * (1.0 - 1.0 / self.ratio);
        // Add slope = 0 → 0 makeup, so amount=0 stays unity.
        self.makeup_db.set((target_ceiling_db + max_gr).max(0.0));
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // Stereo-linked level, measured above 0 dBFS as well.
        let level = self.detector.process(l.abs().max(r.abs()));
        let peak_db = 20.0 * level.max(PEAK_FLOOR).log10() - DETECTOR_OFFSET_DB;

        // Soft-knee gain reduction calculation.
        let over = peak_db - self.threshold_db;
        let half_knee = self.knee_db * 0.5;
        let target_gr_db = if over <= -half_knee {
            0.0
        } else if over >= half_knee {
            -over * (1.0 - 1.0 / self.ratio)
        } else {
            // Quadratic in the knee region — smooth onset.
            let x = over + half_knee;
            let factor = (x * x) / (2.0 * self.knee_db);
            -factor * (1.0 - 1.0 / self.ratio)
        };

        // Attack when getting more attenuated, release when lifting.
        let coef = if target_gr_db < self.gain_db {
            self.attack_coef
        } else {
            self.release_coef
        };
        self.gain_db = flush_denormal(target_gr_db + coef * (self.gain_db - target_gr_db));

        let total_db = self.gain_db + self.makeup_db.tick();
        let gain = 10.0_f32.powf(total_db / 20.0);
        (l * gain, r * gain)
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.gain_db = 0.0;
        self.makeup_db.snap();
    }
}

/// 4x oversampled peak of one channel over the interval from `x[t-6]` to
/// `x[t-5]`, the sample included.
#[derive(Debug, Default)]
struct TruePeak {
    /// `history[k]` is `x[t-k]`.
    history: [f32; 12],
}

impl TruePeak {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.history.copy_within(0..11, 1);
        self.history[0] = x;
        let mut peak = self.history[TRUE_PEAK_DELAY].abs();
        for phase in &TRUE_PEAK_PHASES {
            let y: f32 = phase.iter().zip(&self.history).map(|(h, x)| h * x).sum();
            peak = peak.max(y.abs());
        }
        peak
    }
}

/// One-pole coefficient that closes 63% of the gap in `ms`.
fn release_coef(sample_rate: f32, ms: f32) -> f32 {
    (-1.0 / (ms * 0.001 * sample_rate)).exp()
}

/// Stereo-linked lookahead true-peak limiter.
///
/// The detector is the 4x true peak of both channels, `TRUE_PEAK_DELAY`
/// samples behind the input; the audio is delayed by as much more. For each
/// detector sample the allowed gain is `r = min(1, ceiling / peak)`.
/// The gain applied is the boxcar average over `L` samples of the sliding
/// minimum of `r` over `L` samples, and the audio is delayed by `L - 1`:
/// every term of the average then includes the `r` of the sample being
/// output, so the gain never exceeds it and no sample passes the ceiling.
/// The gain ramps down over `L` samples ahead of a peak instead of clipping
/// it. Recovery is a one-pole release toward unity, taken only where it is
/// below the average, which keeps the bound.
#[derive(Debug)]
struct LookaheadLimiter {
    true_peak: [TruePeak; 2],
    window: usize,
    /// Monotonic deque of (sample index, r): r increases from front to
    /// back, the front is the window minimum. Ring of `window` slots.
    minima: Vec<(usize, f32)>,
    minima_head: usize,
    minima_len: usize,
    /// Last `window` minima and their sum, for the boxcar average.
    averaged: Vec<f32>,
    averaged_sum: f64,
    averaged_pos: usize,
    /// Audio delay line, one stereo frame per slot.
    delay: Vec<[f32; 2]>,
    delay_pos: usize,
    /// Sample index for the deque; differences wrap correctly.
    now: usize,
    sample_rate: f32,
    release_coef: f32,
    gain: f32,
    /// Linear ceiling.
    ceiling: Smoothed,
}

impl LookaheadLimiter {
    fn new(sample_rate: f32, ceiling_db: f32, release_ms: f32) -> Self {
        let window = ((LOOKAHEAD_MS * 0.001 * sample_rate).round() as usize).max(2);
        Self {
            true_peak: Default::default(),
            window,
            minima: vec![(0, 1.0); window],
            minima_head: 0,
            minima_len: 0,
            averaged: vec![1.0; window],
            averaged_sum: window as f64,
            averaged_pos: 0,
            delay: vec![[0.0; 2]; window - 1 + TRUE_PEAK_DELAY],
            delay_pos: 0,
            now: 0,
            sample_rate,
            release_coef: release_coef(sample_rate, release_ms),
            gain: 1.0,
            ceiling: Smoothed::new(sample_rate, 10.0_f32.powf(ceiling_db / 20.0)),
        }
    }

    /// Delay of the audio path, in samples.
    fn latency(&self) -> usize {
        self.delay.len()
    }

    fn set_ceiling_db(&mut self, db: f32) {
        self.ceiling.set(10.0_f32.powf(db / 20.0));
    }

    /// Changes how fast the gain recovers from where it is now.
    fn set_release_ms(&mut self, ms: f32) {
        self.release_coef = release_coef(self.sample_rate, ms);
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // The average is exact up to rounding; the clamp absorbs that and a
        // ceiling lowered while a peak is in the delay line.
        let c = self.ceiling.tick();
        let (l, r) = self.process_unclamped(l, r, c);
        (l.clamp(-c, c), r.clamp(-c, c))
    }

    #[inline]
    fn process_unclamped(&mut self, l: f32, r: f32, ceiling: f32) -> (f32, f32) {
        let peak = self.true_peak[0]
            .process(l)
            .max(self.true_peak[1].process(r))
            * TRUE_PEAK_MARGIN;
        let allowed = if peak > ceiling { ceiling / peak } else { 1.0 };

        let slots = self.window;
        while self.minima_len > 0 {
            let back = (self.minima_head + self.minima_len - 1) % slots;
            if self.minima[back].1 < allowed {
                break;
            }
            self.minima_len -= 1;
        }
        if self.minima_len > 0 && self.now.wrapping_sub(self.minima[self.minima_head].0) >= slots {
            self.minima_head = (self.minima_head + 1) % slots;
            self.minima_len -= 1;
        }
        self.minima[(self.minima_head + self.minima_len) % slots] = (self.now, allowed);
        self.minima_len += 1;
        let minimum = self.minima[self.minima_head].1;

        let slot = self.averaged_pos;
        self.averaged_sum += f64::from(minimum) - f64::from(self.averaged[slot]);
        self.averaged[slot] = minimum;
        self.averaged_pos = (slot + 1) % slots;
        let average = (self.averaged_sum / slots as f64) as f32;
        self.gain = average.min(1.0 - self.release_coef * (1.0 - self.gain));
        self.now = self.now.wrapping_add(1);

        let [dl, dr] = std::mem::replace(&mut self.delay[self.delay_pos], [l, r]);
        self.delay_pos = (self.delay_pos + 1) % self.delay.len();
        (dl * self.gain, dr * self.gain)
    }

    fn reset(&mut self) {
        self.true_peak = Default::default();
        self.minima_len = 0;
        self.averaged.fill(1.0);
        self.averaged_sum = self.window as f64;
        self.averaged_pos = 0;
        self.delay.fill([0.0; 2]);
        self.delay_pos = 0;
        self.gain = 1.0;
        self.ceiling.snap();
    }
}

#[derive(Debug)]
pub struct LoudnessProcessor {
    compressor: Compressor,
    limiter: LookaheadLimiter,
    bypass: bool,
    mix: Smoothed,
    volume_l: Smoothed,
    volume_r: Smoothed,
}

impl LoudnessProcessor {
    pub fn new(sample_rate: f32, params: LoudnessParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut s = Self {
            compressor: Compressor::new(sample_rate, COMPRESSOR_ATTACK_MS, COMPRESSOR_RELEASE_MS),
            limiter: LookaheadLimiter::new(sample_rate, -1.0, 50.0),
            bypass: false,
            mix: Smoothed::new(sample_rate, 1.0),
            volume_l: Smoothed::new(sample_rate, 1.0),
            volume_r: Smoothed::new(sample_rate, 1.0),
        };
        s.set_params(params);
        s.reset();
        s
    }

    /// Controls ramp to the new values over ~20 ms; the limiter release
    /// changes the recovery rate from the current gain.
    pub fn set_params(&mut self, p: LoudnessParams) {
        let d = LoudnessParams::default();
        let amount = finite_clamp(p.amount, d.amount, 0.0, 1.0);
        let ceiling_db = finite_clamp(p.ceiling_db, d.ceiling_db, -12.0, 0.0);
        self.bypass = p.bypass;
        self.mix.set(finite_clamp(p.mix, d.mix, 0.0, 1.0));
        self.compressor.set_amount(amount, ceiling_db);
        self.limiter.set_ceiling_db(ceiling_db);
        self.limiter
            .set_release_ms(finite_clamp(p.release_ms, d.release_ms, 5.0, 200.0));
    }

    /// Linear per-channel volume, 0..=4, applied after the compressor and
    /// before the limiter, so the ceiling holds at any volume. Ramps like
    /// the other controls.
    pub fn set_volume(&mut self, left: f32, right: f32) {
        self.volume_l.set(finite_clamp(left, 1.0, 0.0, 4.0));
        self.volume_r.set(finite_clamp(right, 1.0, 0.0, 4.0));
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.compressor.reset();
        self.limiter.reset();
        self.mix.snap();
        self.volume_l.snap();
        self.volume_r.snap();
    }

    /// Delay of the processed audio, in samples.
    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // Sanitise NaN/Inf at the audio boundary. Without this, a single
        // upstream glitch poisons `Compressor::gain_db` and
        // the limiter gain permanently — every subsequent sample
        // would come out NaN until `reset()` is called. The D-Bus boundary
        // already rejects non-finite parameter writes; this is the
        // equivalent for the audio path.
        let (l, r) = (
            if l.is_finite() {
                l.clamp(-16.0, 16.0)
            } else {
                0.0
            },
            if r.is_finite() {
                r.clamp(-16.0, 16.0)
            } else {
                0.0
            },
        );

        if self.bypass {
            return (l, r);
        }

        let (cl, cr) = self.compressor.process_stereo(l, r);

        // Linear dry/wet crossfade — useful for A/B and for a "subtle" preset.
        let m = self.mix.tick();
        let mixed_l = ((1.0 - m) * l + m * cl) * self.volume_l.tick();
        let mixed_r = ((1.0 - m) * r + m * cr) * self.volume_r.tick();

        self.limiter.process_stereo(mixed_l, mixed_r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    /// The limiter releases the tests run with: both ends of the range and
    /// the profiles' values.
    const RELEASES: [f32; 4] = [5.0, 10.0, 50.0, 200.0];

    fn sine_pair(freq: f32, n: usize, sr: f32, amp: f32) -> Vec<(f32, f32)> {
        (0..n)
            .map(|i| {
                let s = (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin() * amp;
                (s, s)
            })
            .collect()
    }

    fn process(p: &mut LoudnessProcessor, input: &[(f32, f32)]) -> Vec<(f32, f32)> {
        input.iter().map(|&(l, r)| p.process_stereo(l, r)).collect()
    }

    fn with_release(release_ms: f32) -> LoudnessParams {
        LoudnessParams {
            release_ms,
            ..Default::default()
        }
    }

    #[test]
    fn bypass_passes_input_through() {
        let mut p = LoudnessProcessor::new(
            SR,
            LoudnessParams {
                bypass: true,
                ..Default::default()
            },
        );
        let input = sine_pair(440.0, 512, SR, 0.5);
        let output = process(&mut p, &input);
        assert_eq!(input, output);
    }

    #[test]
    fn zero_mix_with_unity_ceiling_is_near_identity() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(
                SR,
                LoudnessParams {
                    amount: 0.0,
                    mix: 0.0,
                    ceiling_db: 0.0,
                    release_ms,
                    bypass: false,
                },
            );
            let input = sine_pair(440.0, 4096, SR, 0.4);
            let output = process(&mut p, &input);
            let delayed = &output[p.latency()..];
            for ((il, _), (ol, _)) in input[2048..].iter().zip(&delayed[2048..]) {
                assert!((il - ol).abs() < 1.0e-2, "{release_ms} ms: {il} vs {ol}");
            }
        }
    }

    #[test]
    fn output_respects_ceiling() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(
                SR,
                LoudnessParams {
                    amount: 0.8,
                    ceiling_db: -1.0,
                    mix: 1.0,
                    release_ms,
                    bypass: false,
                },
            );
            let input = sine_pair(200.0, 8192, SR, 1.5);
            let output = process(&mut p, &input);
            // Every sample, including attack and release, must respect the ceiling.
            let ceiling_linear = 10.0_f32.powf(-1.0 / 20.0);
            let tail_peak = output[..]
                .iter()
                .fold(0.0_f32, |a, &(l, r)| a.max(l.abs()).max(r.abs()));
            assert!(
                tail_peak <= ceiling_linear + 1e-6,
                "{release_ms} ms: tail peak {tail_peak} > {ceiling_linear}"
            );
        }
    }

    #[test]
    fn silence_stays_finite() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(SR, with_release(release_ms));
            for _ in 0..4096 {
                let (l, r) = p.process_stereo(0.0, 0.0);
                assert!(l.is_finite() && r.is_finite());
            }
        }
    }

    #[test]
    fn output_is_finite_under_extreme_input() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(SR, with_release(release_ms));
            let input: Vec<(f32, f32)> = (0..4096)
                .map(|i| if i % 2 == 0 { (8.0, -8.0) } else { (-8.0, 8.0) })
                .collect();
            let output = process(&mut p, &input);
            assert!(output.iter().all(|&(l, r)| l.is_finite() && r.is_finite()));
        }
    }

    #[test]
    fn nan_input_does_not_poison_state() {
        // A NaN sample must be sanitised at the audio boundary so it does
        // not propagate into `Compressor::gain_db` / limiter gain — those
        // would then emit NaN forever on otherwise-finite input.
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(SR, with_release(release_ms));
            let _ = p.process_stereo(f32::NAN, 0.5);
            let _ = p.process_stereo(0.5, f32::INFINITY);
            let _ = p.process_stereo(f32::NEG_INFINITY, f32::NAN);
            let recovery = process(&mut p, &sine_pair(440.0, 1024, SR, 0.4));
            assert!(recovery
                .iter()
                .all(|&(l, r)| l.is_finite() && r.is_finite()));
        }
    }

    #[test]
    fn set_params_does_not_panic_under_sweep() {
        let mut p = LoudnessProcessor::new(SR, LoudnessParams::default());
        for amount in [0.0_f32, 0.3, 0.6, 1.0] {
            for release_ms in [f32::NAN, f32::NEG_INFINITY, 0.0, 5.0, 200.0, 1e38] {
                p.set_params(LoudnessParams {
                    amount,
                    ceiling_db: -1.0,
                    mix: 1.0,
                    release_ms,
                    bypass: false,
                });
                let output = process(&mut p, &sine_pair(440.0, 256, SR, 0.5));
                assert!(output.iter().all(|&(l, r)| l.is_finite() && r.is_finite()));
            }
        }
    }

    #[test]
    fn reset_clears_state() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(SR, with_release(release_ms));
            // Drive gain reduction down hard with a hot signal.
            let _ = process(&mut p, &sine_pair(200.0, 4096, SR, 1.5));
            p.reset();
            let output = process(&mut p, &sine_pair(200.0, 256, SR, 0.1));
            // After reset, gain reduction starts at 0, so quiet input shouldn't be over-attenuated.
            let peak_in = 0.1_f32;
            let peak_out = output.iter().fold(0.0_f32, |a, &(l, _)| a.max(l.abs()));
            assert!(peak_out > peak_in * 0.5, "{release_ms} ms");
        }
    }

    #[test]
    fn volume_scales_each_channel() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(
                SR,
                LoudnessParams {
                    amount: 0.0,
                    ceiling_db: 0.0,
                    mix: 1.0,
                    release_ms,
                    bypass: false,
                },
            );
            p.set_volume(0.5, 2.0);
            let output = process(&mut p, &sine_pair(440.0, 9600, SR, 0.1));
            let peak = |pick: fn(&(f32, f32)) -> f32| {
                output[4800..]
                    .iter()
                    .map(pick)
                    .fold(0.0_f32, |a, x| a.max(x.abs()))
            };
            assert!((peak(|s| s.0) - 0.05).abs() < 1e-3);
            assert!((peak(|s| s.1) - 0.2).abs() < 1e-3);
        }
    }

    #[test]
    fn release_change_keeps_gain_continuous() {
        // A 4.0 burst pulls the limiter gain to about 0.24, then a steady
        // 0.5 lets it recover; output / 0.5 is the gain.
        let slow = LoudnessParams {
            amount: 0.0,
            ceiling_db: 0.0,
            mix: 1.0,
            release_ms: 200.0,
            bypass: false,
        };
        let mut p = LoudnessProcessor::new(SR, slow);
        let burst = 2400;
        let switch = 4800;
        let mut gains = Vec::new();
        for i in 0..switch + 4800 {
            if i == switch {
                p.set_params(LoudnessParams {
                    release_ms: 5.0,
                    ..slow
                });
            }
            let x = if i < burst { 4.0 } else { 0.5 };
            gains.push(p.process_stereo(x, x).0 / 0.5);
        }
        let recovering = &gains[burst + p.latency() + 1..];
        let before = gains[switch - 1];
        assert!(before < 0.6, "gain {before} has not recovered slowly");
        // One sample of the 5 ms release moves the gain by at most this.
        let fastest_step = 1.0 - (-1.0 / (0.005 * SR)).exp();
        let largest_step = recovering
            .windows(2)
            .map(|w| w[1] - w[0])
            .fold(0.0_f32, f32::max);
        assert!(
            largest_step <= fastest_step + 1e-5,
            "gain stepped by {largest_step}"
        );
        // 50 ms later, ten time constants of the new release, it is home.
        let after = gains[switch + 2400];
        assert!(after > 0.999, "gain {after} still follows the old release");
    }

    #[test]
    fn lookahead_gain_alone_holds_ceiling() {
        let ceiling = 10.0_f32.powf(-1.0 / 20.0);
        for release_ms in RELEASES {
            let mut limiter = LookaheadLimiter::new(SR, -1.0, release_ms);
            let mut seed = 0x2468_ace1_u32;
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32 * 2.0 - 1.0
            };
            let mut worst = 0.0_f32;
            for i in 0..200_000 {
                // Noise with isolated spikes and bursts of up to +18 dBFS.
                let spike = match i % 997 {
                    0 => 8.0,
                    1..=40 if i % 3 == 0 => 3.0,
                    _ => 1.0,
                };
                let (l, r) = limiter.process_unclamped(noise() * spike, noise() * 0.5, ceiling);
                worst = worst.max(l.abs()).max(r.abs());
            }
            assert!(
                worst <= ceiling * (1.0 + 1e-6),
                "{release_ms} ms: {worst} > {ceiling}"
            );
        }
    }
}
