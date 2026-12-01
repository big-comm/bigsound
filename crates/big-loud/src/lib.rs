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
//! The compressor is single-band (broadband) and lives here; the limiter is
//! in `limiter`.

use big_bass::PeakHold;
use big_bass::biquad::{INPUT_LIMIT, finite_clamp, flush_denormal};
use big_bass::control::Control;
use big_bass::smooth::{Smoothed, one_pole_coef};

/// [`LoudnessParams::amount`].
pub const AMOUNT: Control = Control::new(0.0, 1.0, 0.4);
/// [`LoudnessParams::ceiling_db`] in dBFS.
pub const CEILING_DB: Control = Control::new(-12.0, 0.0, -1.0);
/// [`LoudnessParams::mix`]: fully processed.
pub const MIX: Control = Control::new(0.0, 1.0, 1.0);
/// [`LoudnessParams::release_ms`] in ms.
pub const RELEASE_MS: Control = Control::new(5.0, 200.0, 10.0);
/// [`LoudnessParams::limiter`]: on above 0.5.
pub const LIMITER: Control = Control::new(0.0, 1.0, 1.0);
/// The linear volume of each channel, [`LoudnessProcessor::set_volume`].
pub const VOLUME: Control = Control::new(0.0, 4.0, 1.0);

mod limiter;
use limiter::LookaheadLimiter;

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

/// The mean squares of `MAKEUP_FULL_DB` and `MAKEUP_NONE_DB`.
const MAKEUP_FULL_POWER: f32 = 1.0e-4;
const MAKEUP_NONE_POWER: f32 = 1.0e-5;

/// The detector level where the knee of a compressor at `threshold_db`
/// starts.
fn knee_start(threshold_db: f32) -> f32 {
    10.0_f32.powf((threshold_db - KNEE_DB * 0.5 + DETECTOR_OFFSET_DB) / 20.0)
}

/// Threshold in dBFS and ratio for a compression `amount`, and the makeup
/// in dB that brings a 0 dBFS level to `ceiling_db` after them.
fn curve(amount: f32, ceiling_db: f32) -> (f32, f32, f32) {
    let a = amount.clamp(0.0, 1.0);
    let threshold_db = THRESHOLD_AT_ZERO_DB - THRESHOLD_RANGE_DB * a;
    let ratio = RATIO_AT_ZERO + RATIO_RANGE * a;
    // Expected gain reduction for a 0 dBFS input peak, in dB.
    let max_gr = -threshold_db * (1.0 - 1.0 / ratio);
    // Add slope = 0 → 0 makeup, so amount=0 stays unity.
    (threshold_db, ratio, (ceiling_db + max_gr).max(0.0))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessParams {
    /// Compression amount. Internally maps to threshold + ratio +
    /// makeup. 0 = no compression (pass through). 1 = aggressive squash.
    pub amount: f32,
    /// Output ceiling in dBFS: the limiter holds the true peak under this.
    pub ceiling_db: f32,
    /// Dry/wet mix. 1.0 = fully processed. 0.0 = pass through.
    pub mix: f32,
    /// Limiter release time constant in ms. Shorter recovers the
    /// level sooner after a peak: denser and louder. Longer pumps less.
    pub release_ms: f32,
    /// Off, the limiter only delays the audio: peaks pass unchanged, above
    /// 0 dBFS when the input has them. Turned off while running, it holds
    /// the ceiling for 100 ms more, until the update's other ramps settle.
    pub limiter: bool,
    /// Bypass the entire processor.
    pub bypass: bool,
}

impl LoudnessParams {
    /// The largest gain the processor applies ahead of its limiter at unit
    /// volume: the compressor's whole makeup, which a sudden peak meets
    /// before the attack pulls it down.
    #[must_use]
    pub fn largest_gain(&self) -> f32 {
        let (_, _, makeup_db) = curve(
            AMOUNT.sanitize(self.amount),
            CEILING_DB.sanitize(self.ceiling_db),
        );
        10.0_f32.powf(makeup_db / 20.0)
    }
}

impl Default for LoudnessParams {
    fn default() -> Self {
        Self {
            amount: AMOUNT.default as f32,
            ceiling_db: CEILING_DB.default as f32,
            mix: MIX.default as f32,
            release_ms: RELEASE_MS.default as f32,
            limiter: LIMITER.default > 0.5,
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
    /// The detector level where the knee starts: below it the gain
    /// reduction is 0 and its log is not taken.
    knee_start: f32,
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
            knee_start: knee_start(THRESHOLD_AT_ZERO_DB),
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
        let (threshold_db, ratio, makeup_db) = curve(amount, target_ceiling_db);
        self.threshold_db = threshold_db;
        self.knee_start = knee_start(threshold_db);
        self.ratio = ratio;
        self.makeup_db.set(makeup_db);
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // Stereo-linked level, measured above 0 dBFS as well.
        let level = self.detector.process(l.abs().max(r.abs()));

        // Soft-knee gain reduction calculation.
        let half_knee = KNEE_DB * 0.5;
        let over = if level <= self.knee_start {
            -half_knee
        } else {
            20.0 * level.log10() - DETECTOR_OFFSET_DB - self.threshold_db
        };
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
        let gain = (total_db * (std::f32::consts::LN_10 / 20.0)).exp();
        (l * gain, r * gain)
    }

    /// Share of the makeup the current level gets: 1 above
    /// `MAKEUP_FULL_DB`, 0 below `MAKEUP_NONE_DB`, a smoothstep between.
    #[inline]
    fn makeup_share(&mut self, l: f32, r: f32) -> f32 {
        let power = 0.5 * (l * l + r * r);
        self.power = flush_denormal(power + self.power_coef * (self.power - power));
        // The share is 1 above the range and 0 below it: the log is taken
        // only in between, where music seldom is.
        let target = if self.power >= MAKEUP_FULL_POWER {
            1.0
        } else if self.power <= MAKEUP_NONE_POWER {
            0.0
        } else {
            let level_db = 10.0 * self.power.log10();
            let x =
                ((level_db - MAKEUP_NONE_DB) / (MAKEUP_FULL_DB - MAKEUP_NONE_DB)).clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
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
    /// # Panics
    ///
    /// When `sample_rate` is not finite or lies outside 8 kHz to 768 kHz.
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
        let amount = AMOUNT.sanitize(p.amount);
        let ceiling_db = CEILING_DB.sanitize(p.ceiling_db);
        self.bypass = p.bypass;
        self.mix.set(MIX.sanitize(p.mix));
        self.compressor.set_amount(amount, ceiling_db);
        self.limiter.set_ceiling_db(ceiling_db);
        self.limiter.set_enabled(p.limiter);
        self.limiter
            .set_release_ms(RELEASE_MS.sanitize(p.release_ms));
    }

    /// Linear per-channel volume ([`VOLUME`]), applied after the compressor and
    /// before the limiter, so the ceiling holds at any volume. Ramps like
    /// the other controls.
    pub fn set_volume(&mut self, left: f32, right: f32) {
        self.volume_l.set(VOLUME.sanitize(left));
        self.volume_r.set(VOLUME.sanitize(right));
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
        // Sanitize NaN/Inf at the audio boundary. Without this, a single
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
    fn makeup_powers_match_their_levels() {
        for (power, db) in [
            (MAKEUP_FULL_POWER, MAKEUP_FULL_DB),
            (MAKEUP_NONE_POWER, MAKEUP_NONE_DB),
        ] {
            assert!((10.0 * power.log10() - db).abs() < 1e-5, "{power} {db}");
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
    fn zero_mix_passes_input_delayed() {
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
            // Dry only, and a 0.4 sine's true peak is under the 0 dB
            // ceiling: the limiter has nothing to take.
            let input = sine_pair(440.0, 4096, SR, 0.4);
            let output = process(&mut p, &input);
            let lag = p.latency();
            assert!(output[..lag].iter().all(|&s| s == (0.0, 0.0)));
            assert_eq!(
                &output[lag..],
                &input[..input.len() - lag],
                "{release_ms} ms"
            );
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
    fn silence_stays_exactly_silent() {
        for release_ms in RELEASES {
            let mut p = LoudnessProcessor::new(SR, with_release(release_ms));
            let output = process(&mut p, &vec![(0.0, 0.0); 4096]);
            assert!(output.iter().all(|&s| s == (0.0, 0.0)), "{release_ms} ms");
        }
    }

    #[test]
    fn reset_matches_fresh_processor() {
        for release_ms in RELEASES {
            let params = LoudnessParams {
                amount: 0.9,
                ceiling_db: -3.0,
                mix: 0.7,
                release_ms,
                limiter: true,
                bypass: false,
            };
            let mut used = LoudnessProcessor::new(SR, with_release(release_ms));
            // Gain reduction pulled down hard, and mid-ramp toward new
            // controls when the reset comes.
            let _ = process(&mut used, &sine_pair(200.0, 4096, SR, 1.5));
            used.set_params(params);
            let _ = process(&mut used, &sine_pair(200.0, 100, SR, 1.5));
            used.reset();
            let mut fresh = LoudnessProcessor::new(SR, params);
            let probe = sine_pair(300.0, 4800, SR, 0.3);
            assert_eq!(
                process(&mut used, &probe),
                process(&mut fresh, &probe),
                "{release_ms} ms"
            );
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

    /// With the limiter off, a peak after a quiet stretch meets the whole
    /// makeup: the output exceeds the input clamp, and stays within
    /// [`LoudnessParams::largest_gain`] of it.
    #[test]
    fn sudden_peak_stays_within_largest_gain() {
        let params = LoudnessParams {
            amount: 1.0,
            ceiling_db: 0.0,
            mix: 1.0,
            release_ms: 10.0,
            limiter: false,
            bypass: false,
        };
        let mut p = LoudnessProcessor::new(SR, params);
        let mut loudest = 0.0_f32;
        for n in 0..96_000 {
            let x = if n < 95_000 { 0.02 } else { 2.0 };
            let (l, r) = p.process_stereo(x, x);
            loudest = loudest.max(l.abs()).max(r.abs());
        }
        assert!(loudest > 2.0 * 4.0, "{loudest}");
        assert!(loudest <= 2.0 * params.largest_gain() * 1.0001, "{loudest}");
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
