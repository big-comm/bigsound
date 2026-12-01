//! Stereo lookahead true-peak limiter, the output stage of BigLoud.

use big_bass::smooth::{Smoothed, one_pole_coef};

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

/// The taps of [`TRUE_PEAK_PHASES`] by delay, each phase's twice for the
/// left and right lanes: `TRUE_PEAK_TAPS[k][2 * phase + channel]` weighs
/// `x[t-k]`.
const TRUE_PEAK_TAPS: [[f32; 8]; 12] = {
    let mut taps = [[0.0; 8]; 12];
    let mut k = 0;
    while k < 12 {
        let mut lane = 0;
        while lane < 8 {
            taps[k][lane] = TRUE_PEAK_PHASES[lane / 2][k];
            lane += 1;
        }
        k += 1;
    }
    taps
};

/// 4x oversampled peak of both channels over the interval from `x[t-6]` to
/// `x[t-5]`, the sample included. Each phase sums its taps in delay order,
/// one lane per phase and channel.
#[derive(Debug, Default)]
struct TruePeak {
    /// The last 12 frames written twice, at `newest` and `newest + 12`, so
    /// `history[newest + k]` is `x[t-k]` for every tap without a shift.
    history: [[f32; 2]; 24],
    newest: usize,
}

impl TruePeak {
    #[inline]
    fn process(&mut self, l: f32, r: f32) -> f32 {
        self.newest = if self.newest == 0 {
            11
        } else {
            self.newest - 1
        };
        self.history[self.newest] = [l, r];
        self.history[self.newest + 12] = [l, r];
        let window = &self.history[self.newest..self.newest + 12];
        let mut y = [0.0_f32; 8];
        for (taps, &[l, r]) in TRUE_PEAK_TAPS.iter().zip(window) {
            let x = [l, r, l, r, l, r, l, r];
            for lane in 0..8 {
                y[lane] += taps[lane] * x[lane];
            }
        }
        let [l, r] = window[TRUE_PEAK_DELAY];
        let mut peak = l.abs().max(r.abs());
        for y in y {
            // The samples are finite: a compare picks what `f32::max` would,
            // without its NaN checks on the dependency chain.
            if y.abs() > peak {
                peak = y.abs();
            }
        }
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
pub(crate) struct LookaheadLimiter {
    true_peak: TruePeak,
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
    pub(crate) fn new(sample_rate: f32, ceiling_db: f32, release_ms: f32) -> Self {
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

    pub(crate) fn set_enabled(&mut self, on: bool) {
        if on {
            self.enabled = true;
            self.off_in = 0;
        } else if self.enabled && self.off_in == 0 {
            self.off_in = ((LIMITER_OFF_DELAY_MS * 0.001 * self.sample_rate) as usize).max(1);
        }
    }

    /// Delay of the audio path, in samples.
    pub(crate) fn latency(&self) -> usize {
        self.delay.len()
    }

    pub(crate) fn set_ceiling_db(&mut self, db: f32) {
        self.ceiling.set(10.0_f32.powf(db / 20.0));
    }

    /// Changes how fast the gain recovers from its current value.
    pub(crate) fn set_release_ms(&mut self, ms: f32) {
        self.release_coef = one_pole_coef(self.sample_rate, ms);
    }

    #[inline]
    pub(crate) fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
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
    pub(crate) fn process_unclamped(&mut self, l: f32, r: f32, ceiling: f32) -> (f32, f32) {
        let peak = self.true_peak.process(l, r) * TRUE_PEAK_MARGIN;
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

    pub(crate) fn reset(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The ceiling holds for the output's own true peak, read by a second
    /// interpolator after the gain moved: noise with spikes and bursts, at
    /// both ends of the release range, the detector's history flushed after
    /// the input ends.
    #[test]
    fn output_true_peak_holds_ceiling() {
        let ceiling = 10.0_f32.powf(-1.0 / 20.0);
        for release_ms in [5.0, 200.0] {
            let mut limiter = LookaheadLimiter::new(48_000.0, -1.0, release_ms);
            let mut emitted = TruePeak::default();
            let mut seed = 0x1357_9bdf_u32;
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32 * 2.0 - 1.0
            };
            let mut worst = 0.0_f32;
            for i in 0..100_000 {
                let (l, r) = if i < 99_000 {
                    let spike = match i % 997 {
                        0 => 8.0,
                        1..=40 if i % 3 == 0 => 3.0,
                        _ => 1.0,
                    };
                    (noise() * spike, noise() * 0.5)
                } else {
                    (0.0, 0.0)
                };
                let (l, r) = limiter.process_unclamped(l, r, ceiling);
                worst = worst.max(emitted.process(l, r));
            }
            assert!(
                worst <= ceiling,
                "{release_ms} ms: true peak {worst} over {ceiling}"
            );
        }
    }

    /// The peak is the largest of `|x[t-6]|` and of each phase of the
    /// Recommendation's interpolator, summed tap by tap, on either channel.
    #[test]
    fn true_peak_matches_the_interpolator() {
        let signal = |c: usize, t: usize| ((t * (7 + c)) as f32 * 0.37).sin() * 0.9;
        let mut detector = TruePeak::default();
        for t in 0..200 {
            let got = detector.process(signal(0, t), signal(1, t));
            let at = |c: usize, k: usize| t.checked_sub(k).map_or(0.0, |s| signal(c, s));
            let mut wanted = 0.0_f32;
            for c in 0..2 {
                wanted = wanted.max(at(c, TRUE_PEAK_DELAY).abs());
                for phase in &TRUE_PEAK_PHASES {
                    let mut y = 0.0_f32;
                    for (k, h) in phase.iter().enumerate() {
                        y += h * at(c, k);
                    }
                    wanted = wanted.max(y.abs());
                }
            }
            assert_eq!(got, wanted, "sample {t}");
        }
    }
}
