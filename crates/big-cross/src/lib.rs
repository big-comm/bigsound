//! BigCross — Bauer-style stereo crossfeed.
//!
//! When you listen to headphones, each ear gets ONE channel — pure L on
//! left, pure R on right. That's not how human hearing works in real
//! life: with speakers, both ears receive both channels, but the
//! "wrong-ear" channel arrives slightly later (the time it takes sound
//! to travel around your head, ~250-300 µs) and slightly muffled (the
//! head shadows high frequencies). The brain uses these delay+filter
//! cues to build a 3D image.
//!
//! BigCross feeds a low-passed, delayed copy of each channel into the
//! opposite ear and takes the same low-passed copy out of its own ear:
//!
//! ```text
//! out_L = L + g * (D(LP1(R)) - LP1(L))
//! out_R = R + g * (D(LP1(L)) - LP1(R))
//! ```
//!
//! `LP1` is a first-order low-pass at `cutoff_hz` and `D` a fractional
//! delay. Taking `LP1` out of the direct channel keeps the mono sum
//! `L + R` nearly flat, so the bass is not doubled for centred content.
//! Below the cutoff the cross path is delayed by the low-pass group delay,
//! `1 / (2π · cutoff_hz)`, plus `D`. On headphones the soundstage moves out
//! of the centre of the skull and forward. This is conventional stereo
//! crossfeed, not Atmos decoding or head-tracked HRIR rendering.
//!
//! Reference: Benjamin Bauer (1961), "Stereophonic Earphones and
//! Binaural Loudspeakers". HeadRoom and the AMB β22 use similar topology.
//!
//! On speakers (not headphones), set `amount = 0` — your room already
//! does the crossfeed physically.

use big_bass::biquad::{finite_clamp, Biquad, BiquadCoeffs};
use big_bass::smooth::{Smoothed, SmoothedFreq};

/// Bauer's classic cross-signal level: -9 dB at full crossfeed, linear ≈ 0.355.
const BAUER_GAIN_LINEAR: f32 = 0.355;

const MAX_DELAY_US: f32 = 300.0;
const US_PER_SEC: f32 = 1_000_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrossfeedParams {
    /// 0 = bypass, 1 = full crossfeed (-9 dB cross signal level).
    /// Typical sweet spot on headphones: 0.5..=0.8.
    pub amount: f32,
    /// Cutoff (Hz) of the low-pass on the cross signal. Mimics head
    /// shadowing: above this frequency the wrong-ear channel arrives
    /// strongly attenuated. Range 400..=1500. Default 700.
    pub cutoff_hz: f32,
    /// Delay (microseconds) of the cross signal on top of the low-pass
    /// group delay, `1e6 / (2π · cutoff_hz)` (227 µs at 700 Hz). Range
    /// 0..=300. Default 53, which makes the bass of the cross signal
    /// arrive 280 µs late at 700 Hz, about a 10 cm path around the head.
    pub delay_us: f32,
    /// Pass-through.
    pub bypass: bool,
}

impl CrossfeedParams {
    fn sanitised(mut self) -> Self {
        self.amount = finite_clamp(self.amount, 0.0, 0.0, 1.0);
        self.cutoff_hz = finite_clamp(self.cutoff_hz, 700.0, 400.0, 1500.0);
        self.delay_us = finite_clamp(self.delay_us, 53.0, 0.0, MAX_DELAY_US);
        self
    }
}

impl Default for CrossfeedParams {
    fn default() -> Self {
        Self {
            amount: 0.0,
            cutoff_hz: 700.0,
            delay_us: 53.0,
            bypass: false,
        }
    }
}

/// Fixed-capacity ring buffer with a linearly interpolated fractional
/// delay. Allocated once at construction; the audio path never allocates.
#[derive(Debug)]
struct FractionalDelay {
    buf: Vec<f32>,
    write: usize,
}

impl FractionalDelay {
    /// Holds delays up to `max_delay` samples.
    fn new(max_delay: f32) -> Self {
        Self {
            buf: vec![0.0; max_delay.ceil() as usize + 2],
            write: 0,
        }
    }

    fn max_delay(&self) -> f32 {
        (self.buf.len() - 2) as f32
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    /// Writes `x` and reads `delay` samples back, `0 <= delay <= max_delay()`.
    #[inline]
    fn process(&mut self, x: f32, delay: f32) -> f32 {
        let cap = self.buf.len();
        self.buf[self.write] = x;
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let newer = self.buf[(self.write + cap - whole) % cap];
        let older = self.buf[(self.write + cap - whole - 1) % cap];
        self.write = (self.write + 1) % cap;
        newer + frac * (older - newer)
    }
}

#[derive(Debug)]
pub struct CrossfeedProcessor {
    lp_l: Biquad,
    lp_r: Biquad,
    delay_l: FractionalDelay,
    delay_r: FractionalDelay,
    sample_rate: f32,
    bypass: bool,
    gain: Smoothed,
    cutoff_hz: SmoothedFreq,
    delay_samples: Smoothed,
}

impl CrossfeedProcessor {
    pub fn new(sample_rate: f32, params: CrossfeedParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let max_delay = MAX_DELAY_US / US_PER_SEC * sample_rate;
        let mut s = Self {
            lp_l: Biquad::default(),
            lp_r: Biquad::default(),
            delay_l: FractionalDelay::new(max_delay),
            delay_r: FractionalDelay::new(max_delay),
            sample_rate,
            bypass: false,
            gain: Smoothed::new(sample_rate, 0.0),
            cutoff_hz: SmoothedFreq::new(sample_rate, 700.0),
            delay_samples: Smoothed::new(sample_rate, 0.0),
        };
        s.set_params(params);
        s.reset();
        s
    }

    fn set_cutoff(&mut self, hz: f32) {
        let lp = BiquadCoeffs::lowpass1(self.sample_rate, hz);
        self.lp_l.set_coeffs(lp);
        self.lp_r.set_coeffs(lp);
    }

    /// Controls ramp to the new values over ~20 ms.
    pub fn set_params(&mut self, p: CrossfeedParams) {
        let p = p.sanitised();
        self.bypass = p.bypass;
        self.gain.set(p.amount * BAUER_GAIN_LINEAR);
        self.cutoff_hz.set(p.cutoff_hz);
        self.delay_samples
            .set((p.delay_us / US_PER_SEC * self.sample_rate).min(self.delay_l.max_delay()));
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.lp_l.reset();
        self.lp_r.reset();
        self.delay_l.reset();
        self.delay_r.reset();
        self.gain.snap();
        self.delay_samples.snap();
        let hz = self.cutoff_hz.snap();
        self.set_cutoff(hz);
    }

    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let l = if l.is_finite() {
            l.clamp(-16.0, 16.0)
        } else {
            0.0
        };
        let r = if r.is_finite() {
            r.clamp(-16.0, 16.0)
        } else {
            0.0
        };
        let g = self.gain.tick();
        if self.bypass || g == 0.0 {
            return (l, r);
        }
        if let Some(hz) = self.cutoff_hz.tick() {
            self.set_cutoff(hz);
        }
        let delay = self.delay_samples.tick();

        let low_l = self.lp_l.process(l);
        let low_r = self.lp_r.process(r);
        let cross_l = self.delay_l.process(low_l, delay);
        let cross_r = self.delay_r.process(low_r, delay);
        (l + g * (cross_r - low_l), r + g * (cross_l - low_r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn sine(freq: f32, n: usize, sr: f32, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin() * amp)
            .collect()
    }

    #[test]
    fn bypass_passes_input_through() {
        let mut p = CrossfeedProcessor::new(
            SR,
            CrossfeedParams {
                bypass: true,
                ..Default::default()
            },
        );
        let l = sine(440.0, 256, SR, 0.5);
        let r = sine(660.0, 256, SR, 0.5);
        for i in 0..l.len() {
            let (ol, or) = p.process_stereo(l[i], r[i]);
            assert_eq!(ol, l[i]);
            assert_eq!(or, r[i]);
        }
    }

    #[test]
    fn zero_amount_is_identity() {
        let mut p = CrossfeedProcessor::new(
            SR,
            CrossfeedParams {
                amount: 0.0,
                ..Default::default()
            },
        );
        let l = sine(1000.0, 256, SR, 0.5);
        let r = sine(2000.0, 256, SR, 0.5);
        for i in 0..l.len() {
            let (ol, or) = p.process_stereo(l[i], r[i]);
            assert_eq!(ol, l[i]);
            assert_eq!(or, r[i]);
        }
    }

    #[test]
    fn output_is_finite_under_extreme_input() {
        let mut p = CrossfeedProcessor::new(
            SR,
            CrossfeedParams {
                amount: 1.0,
                ..Default::default()
            },
        );
        for i in 0..4096 {
            let s = if i % 2 == 0 { 10.0 } else { -10.0 };
            let (ol, or) = p.process_stereo(s, -s);
            assert!(ol.is_finite() && or.is_finite());
        }
    }

    #[test]
    fn fractional_delay_reads_back() {
        // A ramp x[n] = n + 1 preceded by zeros, read `delay` samples back.
        for delay in [0.0_f32, 1.0, 2.5, 5.0, 7.75] {
            let mut d = FractionalDelay::new(8.0);
            for n in 0..32 {
                let x = n as f32 + 1.0;
                assert_eq!(d.process(x, delay), (x - delay).max(0.0), "{delay} at {n}");
            }
        }
    }

    #[test]
    fn set_params_changes_response() {
        let mut p = CrossfeedProcessor::new(
            SR,
            CrossfeedParams {
                amount: 0.5,
                cutoff_hz: 700.0,
                delay_us: 53.0,
                bypass: false,
            },
        );
        let l_in = sine(1000.0, 1024, SR, 0.5);
        let r_in = vec![0.0; 1024];
        let baseline: Vec<f32> = l_in
            .iter()
            .zip(r_in.iter())
            .map(|(&l, &r)| p.process_stereo(l, r).1)
            .collect();
        p.reset();
        p.set_params(CrossfeedParams {
            amount: 1.0,
            cutoff_hz: 1500.0,
            delay_us: 200.0,
            bypass: false,
        });
        let stronger: Vec<f32> = l_in
            .iter()
            .zip(r_in.iter())
            .map(|(&l, &r)| p.process_stereo(l, r).1)
            .collect();
        // Stronger settings must produce a louder cross signal on the right.
        let baseline_rms: f32 = (baseline[512..].iter().map(|x| x * x).sum::<f32>() / 512.0).sqrt();
        let stronger_rms: f32 = (stronger[512..].iter().map(|x| x * x).sum::<f32>() / 512.0).sqrt();
        assert!(stronger_rms > baseline_rms);
    }

    #[test]
    fn reset_clears_state() {
        let mut p = CrossfeedProcessor::new(SR, CrossfeedParams::default());
        p.set_params(CrossfeedParams {
            amount: 1.0,
            ..Default::default()
        });
        for _ in 0..1024 {
            let _ = p.process_stereo(1.0, -1.0);
        }
        p.reset();
        let mut tail = 0.0_f32;
        for _ in 0..2048 {
            let (ol, or) = p.process_stereo(0.0, 0.0);
            tail = tail.max(ol.abs()).max(or.abs());
        }
        assert!(tail < 1.0e-5);
    }
    #[test]
    fn nonfinite_audio_does_not_poison_state() {
        let mut p = CrossfeedProcessor::new(
            SR,
            CrossfeedParams {
                amount: 0.7,
                ..Default::default()
            },
        );
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.3, 0.0] {
            let (l, r) = p.process_stereo(x, 0.2);
            assert!(l.is_finite() && r.is_finite());
        }
        for _ in 0..4096 {
            let x = 0.1;
            let (l, r) = p.process_stereo(x, 0.2);
            assert!(l.is_finite() && r.is_finite());
        }
    }
}
