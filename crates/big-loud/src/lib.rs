//! BigLoud: single-band loudness shaping: stereo-linked feed-forward
//! compressor with soft knee, followed by a stereo lookahead true-peak
//! limiter.
//!
//! This is the module that gives BigSound the "FxSound feel": when you
//! flip it on, music feels louder and more present without the master
//! volume changing. The compressor lifts the RMS by squashing peaks and
//! adding makeup gain; the limiter catches the remaining peaks so the
//! signal never clips.
//!
//! v0.1 is single-band (broadband). A future v0.2 will swap this for a
//! 2-3 band Linkwitz-Riley split with per-band compression, the canonical
//! multiband-loudness architecture used by FxSound, MaxxAudio and others.

use big_bass::biquad::{finite_clamp, flush_denormal, INPUT_LIMIT};
use big_bass::smooth::{one_pole_coef, Smoothed};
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

/// Soft-knee width in dB: quadratic transition from no-compression to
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

/// Downward expander on the makeup gain: the compressor's makeup fades out
/// as the linked RMS level falls from `MAKEUP_FULL_DB` to `MAKEUP_NONE_DB`,
/// so silence, room tone and hiss stay near their own level instead of
/// rising by the full makeup. A -60 dBFS floor reaches BigLoud up to 10 dB
/// higher after the bass and treble stages, hence -50. Music sits above the
/// range; a fade through it steepens instead of pumping, since only the
/// makeup moves.
const MAKEUP_FULL_DB: f32 = -40.0;
const MAKEUP_NONE_DB: f32 = -50.0;

/// The level is a 50 ms mean square: an unbiased RMS of noise, where
/// separate attack and release would read its peaks. The makeup share then
/// rises in 10 ms, so a note after silence regains it within the
/// compressor's attack, and falls in 1 s, so gaps between quiet notes move
/// the makeup by about 1 dB, and hiss after the music stops fades out.
const FLOOR_RMS_MS: f32 = 50.0;
const SHARE_ATTACK_MS: f32 = 10.0;
const SHARE_RELEASE_MS: f32 = 1000.0;

/// How long the limiter stays on after it is turned off: the controls of
/// the same update, here and in the modules before it, ramp with a 20 ms
/// time constant and settle within five.
const LIMITER_OFF_DELAY_MS: f32 = 100.0;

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
    /// Off, the limiter only delays the audio: peaks pass unchanged, above
    /// 0 dBFS when the input has them. Turned off while running, it holds
    /// the ceiling for 100 ms more, until the update's other ramps settle.
    pub limiter: bool,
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
            limiter: true,
            bypass: false,
        }
    }
}

/// Stereo-linked feed-forward compressor. Detection is on the maximum of
/// |L| and |R| so the gain reduction is applied identically to both
/// channels, so the stereo image stays intact.
#[derive(Debug)]
struct Compressor {
    detector: PeakHold,
    threshold_db: f32,
    ratio: f32,
    makeup_db: Smoothed,
    attack_coef: f32,
    release_coef: f32,
    gain_db: f32, // current gain reduction state, in dB (≤ 0)
    /// Linked mean square and makeup share of the expander.
    power: f32,
    power_coef: f32,
    share: f32,
    share_attack: f32,
    share_release: f32,
}

impl Compressor {
    /// Unity until [`Self::set_amount`].
    fn new(sample_rate: f32) -> Self {
        Self {
            detector: PeakHold::new(sample_rate, DETECTOR_HOLD_MS, DETECTOR_RELEASE_MS),
            threshold_db: THRESHOLD_AT_ZERO_DB,
            ratio: RATIO_AT_ZERO,
            makeup_db: Smoothed::new(sample_rate, 0.0),
            attack_coef: one_pole_coef(sample_rate, COMPRESSOR_ATTACK_MS),
            release_coef: one_pole_coef(sample_rate, COMPRESSOR_RELEASE_MS),
            gain_db: 0.0,
            power: 0.0,
            power_coef: one_pole_coef(sample_rate, FLOOR_RMS_MS),
            share: 0.0,
            share_attack: one_pole_coef(sample_rate, SHARE_ATTACK_MS),
            share_release: one_pole_coef(sample_rate, SHARE_RELEASE_MS),
        }
    }

    /// Map a single 0..=1 "amount" knob to threshold, ratio, makeup. The
    /// makeup is *calibrated*: for a given `target_ceiling_db`, the math
    /// places the makeup so that a 0 dBFS level hits exactly
    /// `target_ceiling_db` after compression + makeup. A full-scale peak
    /// reads `DETECTOR_OFFSET_DB` lower and lands slightly above the
    /// ceiling; the limiter takes the rest.
    ///
    /// Why this matters: a fixed makeup like `+8·amount` undershoots the
    /// gain reduction at higher ratios, and the compressor then *reduces*
    /// loudness instead of raising it. Calibrating to the ceiling extracts
    /// the maximum perceivable loudness for any chosen compression amount
    /// (the FxSound trick).
    fn set_amount(&mut self, amount: f32, target_ceiling_db: f32) {
        let a = amount.clamp(0.0, 1.0);
        self.threshold_db = THRESHOLD_AT_ZERO_DB - THRESHOLD_RANGE_DB * a;
        self.ratio = RATIO_AT_ZERO + RATIO_RANGE * a;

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
        let half_knee = KNEE_DB * 0.5;
        let target_gr_db = if over <= -half_knee {
            0.0
        } else if over >= half_knee {
            -over * (1.0 - 1.0 / self.ratio)
        } else {
            // Quadratic in the knee region for a smooth onset.
            let x = over + half_knee;
            let factor = (x * x) / (2.0 * KNEE_DB);
            -factor * (1.0 - 1.0 / self.ratio)
        };

        // Attack when getting more attenuated, release when lifting.
        let coef = if target_gr_db < self.gain_db {
            self.attack_coef
        } else {
            self.release_coef
        };
        self.gain_db = flush_denormal(target_gr_db + coef * (self.gain_db - target_gr_db));

        let total_db = self.gain_db + self.makeup_db.tick() * self.makeup_share(l, r);
        let gain = 10.0_f32.powf(total_db / 20.0);
        (l * gain, r * gain)
    }

    /// Share of the makeup the current level gets: 1 above
    /// `MAKEUP_FULL_DB`, 0 below `MAKEUP_NONE_DB`, a smoothstep between.
    #[inline]
    fn makeup_share(&mut self, l: f32, r: f32) -> f32 {
        let power = 0.5 * (l * l + r * r);
        self.power = flush_denormal(power + self.power_coef * (self.power - power));
        let level_db = 10.0 * self.power.max(PEAK_FLOOR).log10();
        let x = ((level_db - MAKEUP_NONE_DB) / (MAKEUP_FULL_DB - MAKEUP_NONE_DB)).clamp(0.0, 1.0);
        let target = x * x * (3.0 - 2.0 * x);
        let coef = if target > self.share {
            self.share_attack
        } else {
            self.share_release
        };
        self.share = flush_denormal(target + coef * (self.share - target));
        self.share
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.gain_db = 0.0;
        self.power = 0.0;
        self.share = 0.0;
        self.makeup_db.snap();
    }
}

/// 4x oversampled peak of one channel over the interval from `x[t-6]` to
/// `x[t-5]`, the sample included.
#[derive(Debug, Default)]
struct TruePeak {
    /// `history[k]` is `x[t-1-k]`.
    history: [f32; 11],
}

impl TruePeak {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        // `x` stays in a register and the history shifts after the filter
        // reads it: a load of samples just stored at other offsets stalls
        // on store forwarding.
        let at = |k: usize| if k == 0 { x } else { self.history[k - 1] };
        let mut peak = at(TRUE_PEAK_DELAY).abs();
        for phase in &TRUE_PEAK_PHASES {
            let y: f32 = phase.iter().enumerate().map(|(k, h)| h * at(k)).sum();
            // The samples are finite: a compare picks what `f32::max` would,
            // without its NaN checks on the dependency chain.
            if y.abs() > peak {
                peak = y.abs();
            }
        }
        self.history.copy_within(0..10, 1);
        self.history[0] = x;
        peak
    }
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
    /// Off, every sample is allowed through and the gain recovers to unity.
    enabled: bool,
    /// Samples left before a requested off takes effect; 0 when none is.
    off_in: usize,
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
            release_coef: one_pole_coef(sample_rate, release_ms),
            gain: 1.0,
            ceiling: Smoothed::new(sample_rate, 10.0_f32.powf(ceiling_db / 20.0)),
            enabled: true,
            off_in: 0,
        }
    }

    fn set_enabled(&mut self, on: bool) {
        if on {
            self.enabled = true;
            self.off_in = 0;
        } else if self.enabled && self.off_in == 0 {
            self.off_in = ((LIMITER_OFF_DELAY_MS * 0.001 * self.sample_rate) as usize).max(1);
        }
    }

    /// Delay of the audio path, in samples.
    fn latency(&self) -> usize {
        self.delay.len()
    }

    fn set_ceiling_db(&mut self, db: f32) {
        self.ceiling.set(10.0_f32.powf(db / 20.0));
    }

    /// Changes how fast the gain recovers from its current value.
    fn set_release_ms(&mut self, ms: f32) {
        self.release_coef = one_pole_coef(self.sample_rate, ms);
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // The average is exact up to rounding; the clamp absorbs that and a
        // ceiling lowered while a peak is in the delay line.
        let c = self.ceiling.tick();
        if self.off_in > 0 {
            self.off_in -= 1;
            self.enabled = self.off_in > 0;
        }
        let (l, r) = self.process_unclamped(l, r, c);
        if self.enabled {
            (l.clamp(-c, c), r.clamp(-c, c))
        } else {
            (l, r)
        }
    }

    #[inline]
    fn process_unclamped(&mut self, l: f32, r: f32, ceiling: f32) -> (f32, f32) {
        let peak = self.true_peak[0]
            .process(l)
            .max(self.true_peak[1].process(r))
            * TRUE_PEAK_MARGIN;
        let allowed = if self.enabled && peak > ceiling {
            ceiling / peak
        } else {
            1.0
        };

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
        if self.off_in > 0 {
            self.enabled = false;
            self.off_in = 0;
        }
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
            compressor: Compressor::new(sample_rate),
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
        self.limiter.set_enabled(p.limiter);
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
        // upstream glitch poisons `Compressor::gain_db` and the limiter gain
        // permanently: every subsequent sample would come out NaN until
        // `reset()` is called. The D-Bus boundary
        // already rejects non-finite parameter writes; this is the
        // equivalent for the audio path.
        let l = finite_clamp(l, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        let r = finite_clamp(r, 0.0, -INPUT_LIMIT, INPUT_LIMIT);

        if self.bypass {
            return (l, r);
        }

        let (cl, cr) = self.compressor.process_stereo(l, r);

        // Linear dry/wet crossfade, useful for A/B and for a "subtle" preset.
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
                    limiter: true,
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
                    limiter: true,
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
        // not propagate into `Compressor::gain_db` / limiter gain; those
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
                    limiter: true,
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
                    limiter: true,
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
            limiter: true,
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

    /// Linked white noise at `rms_db` per channel.
    fn noise(n: usize, rms_db: f32) -> Vec<(f32, f32)> {
        let mut seed = 0x1357_9bdf_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            // Uniform in -1..1 has an RMS of 1/sqrt(3).
            (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * 3.0_f32.sqrt()
        };
        let scale = 10.0_f32.powf(rms_db / 20.0);
        (0..n).map(|_| (next() * scale, next() * scale)).collect()
    }

    fn lift_db(p: &mut LoudnessProcessor, input: &[(f32, f32)]) -> f32 {
        let output = process(p, input);
        let rms = |x: &[(f32, f32)]| {
            (x.iter().map(|&(l, _)| f64::from(l).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
        };
        let settled = input.len() / 2;
        (20.0 * (rms(&output[settled..]) / rms(&input[settled..])).log10()) as f32
    }

    #[test]
    fn makeup_spares_the_noise_floor() {
        let params = LoudnessParams {
            amount: 0.3,
            ceiling_db: -1.0,
            mix: 1.0,
            release_ms: 10.0,
            limiter: true,
            bypass: false,
        };
        // Threshold -11.4 dB at 2.5:1, so makeup is -1 + 11.4 * 0.6 dB.
        let makeup = -1.0 + 11.4 * 0.6;
        let mut p = LoudnessProcessor::new(SR, params);
        let quiet = lift_db(&mut p, &noise(96000, -30.0));
        assert!(
            (quiet - makeup).abs() < 0.1,
            "-30 dBFS lifted by {quiet} dB"
        );
        let mut p = LoudnessProcessor::new(SR, params);
        let floor = lift_db(&mut p, &noise(96000, -60.0));
        assert!(floor.abs() < 0.5, "-60 dBFS lifted by {floor} dB");
    }

    #[test]
    fn fade_out_level_never_rises() {
        let mut p = LoudnessProcessor::new(
            SR,
            LoudnessParams {
                amount: 1.0,
                ..LoudnessParams::default()
            },
        );
        // 440 Hz at -30 dBFS, under the compressor's threshold, for 1 s, then
        // down to -90 dBFS over 6 s through the expander's range; the level in
        // 20 ms windows from the start of the fade.
        let n = 7 * SR as usize;
        let window = (0.02 * SR) as usize;
        let output: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / SR;
                let level = 10.0_f32.powf((-30.0 - 10.0 * (t - 1.0).max(0.0)) / 20.0);
                let x = level * (std::f32::consts::TAU * 440.0 * t).sin();
                p.process_stereo(x, x).0
            })
            .collect();
        let levels: Vec<f32> = output
            .chunks_exact(window)
            .skip(50)
            .map(|w| 10.0 * (w.iter().map(|x| x * x).sum::<f32>() / window as f32).log10())
            .collect();
        for (i, pair) in levels.windows(2).enumerate() {
            assert!(
                pair[1] <= pair[0] + 0.05,
                "rises by {} dB at {} ms",
                pair[1] - pair[0],
                i * 20
            );
        }
    }

    #[test]
    fn quiet_notes_keep_a_steady_gain() {
        let mut p = LoudnessProcessor::new(
            SR,
            LoudnessParams {
                amount: 1.0,
                ..LoudnessParams::default()
            },
        );
        // 100 ms notes of 440 Hz at -42 dBFS, in the middle of the
        // expander's range, with 100 ms of silence between them.
        let note = (0.1 * SR) as usize;
        let input: Vec<f32> = (0..60 * note)
            .map(|i| {
                let t = (i % (2 * note)) as f32 / SR;
                if i % (2 * note) < note {
                    10.0_f32.powf(-42.0 / 20.0) * (std::f32::consts::TAU * 440.0 * t).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let output: Vec<f32> = input.iter().map(|&x| p.process_stereo(x, x).0).collect();
        let lag = p.latency();
        let mut swings = Vec::new();
        // From the tenth note, past the compressor's 10 ms attack.
        for start in (20 * note..58 * note).step_by(2 * note) {
            let (low, high) = (start + note / 5..start + note)
                .filter(|&i| input[i].abs() > 1e-3)
                .map(|i| 20.0 * (output[i + lag].abs() / input[i].abs()).log10())
                .fold((f32::MAX, f32::MIN), |(lo, hi), g| (lo.min(g), hi.max(g)));
            swings.push(high - low);
        }
        let worst = swings.iter().fold(0.0_f32, |a, &b| a.max(b));
        assert!(worst < 1.0, "gain moves {worst} dB within a note");
    }

    #[test]
    fn limiter_off_waits_for_ramps() {
        let on = LoudnessParams {
            amount: 0.0,
            ceiling_db: 0.0,
            mix: 1.0,
            release_ms: 10.0,
            limiter: true,
            bypass: false,
        };
        let mut p = LoudnessProcessor::new(SR, on);
        let tone = |n: usize| -> Vec<(f32, f32)> {
            (0..n)
                .map(|i| {
                    let x = 1.5 * (i as f32 * 220.0 * std::f32::consts::TAU / SR).sin();
                    (x, x)
                })
                .collect()
        };
        process(&mut p, &tone(4800));
        p.set_params(LoudnessParams {
            limiter: false,
            ..on
        });
        // Upstream controls change in the same update and ramp over
        // 5 time constants of 20 ms: the ceiling holds that long.
        let held = process(&mut p, &tone(4800));
        let peak = |out: &[(f32, f32)]| {
            out.iter()
                .fold(0.0_f32, |m, &(l, r)| m.max(l.abs()).max(r.abs()))
        };
        assert!(
            peak(&held) <= 1.0,
            "peak {} while upstream ramps settle",
            peak(&held)
        );
        let after = process(&mut p, &tone(4800));
        assert!(
            peak(&after) > 1.4,
            "limiter still on: peak {}",
            peak(&after)
        );
    }

    #[test]
    fn limiter_off_passes_a_hot_master_unchanged() {
        let mut p = LoudnessProcessor::new(
            SR,
            LoudnessParams {
                amount: 0.0,
                ceiling_db: 0.0,
                mix: 1.0,
                release_ms: 10.0,
                limiter: false,
                bypass: false,
            },
        );
        // Noise at -4 dBFS RMS clipped at full scale: a hot master whose true
        // peaks pass 0 dBFS.
        let input: Vec<(f32, f32)> = noise(48000, -4.0)
            .into_iter()
            .map(|(l, r)| (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0)))
            .collect();
        let output = process(&mut p, &input);
        let lag = p.latency();
        assert!(output[..lag].iter().all(|&(l, r)| l == 0.0 && r == 0.0));
        for (i, (x, y)) in input.iter().zip(&output[lag..]).enumerate() {
            assert!(
                x.0.to_bits() == y.0.to_bits() && x.1.to_bits() == y.1.to_bits(),
                "sample {i}: {x:?} became {y:?}"
            );
        }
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
