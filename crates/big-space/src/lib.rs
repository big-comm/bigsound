//! BigSpace — stereo widening via Mid/Side processing.
//!
//! Decomposes the stereo signal into Mid (L+R) and Side (L−R), scales the
//! Side component, and recomposes. This is the canonical stereo-widener
//! technique — used in everywhere from mastering plugins to consumer
//! audio enhancers (FxSound's "Ambience" / "Surround", BBE 3-D Sound,
//! Waves S1).
//!
//! Only the Side above `bass_keep_hz` is widened: a first-order shelf,
//! `side + (width - 1) * HP1(side)`, moves the Side gain from 1 below the
//! corner to `width` above it with no dip in between. Bass keeps its
//! original width, so widening adds no low-end L/R difference for speakers
//! that physically sum to mono, and the image stays anchored — wide highs,
//! solid lows.
//!
//! ## Phase-flip on hard-panned content at width > 1
//!
//! M/S widening with `width > 1` amplifies the (L − R) Side component.
//! For *hard-panned* input — say L = x, R = 0 — that gives Mid = x/2,
//! Side = x/2, and recomposed channels L' = x(1 + W)/2, R' = x(1 − W)/2.
//! At W > 1 the recovered R' carries the **opposite phase** of the
//! original input. Combined with BigCross (which adds in-phase delayed
//! copies of the opposite channel) the apparent inter-aural correlation
//! flips strongly negative — perceptually the brain reads this as
//! "anti-phase mush", not as the natural out-of-head image crossfeed
//! would produce on its own. This is intrinsic to all linear M/S
//! wideners; pro-audio plugins handle it by capping the slider.
//!
//! Built-in wide profiles stay at or below 1.5. The GTK frontend and
//! DSP expose the full 0–2 range with a warning about values above 1.5;
//! users should compare hard-panned material before increasing width.

use big_bass::biquad::{finite_clamp, Biquad, BiquadCoeffs};
use big_bass::smooth::{Smoothed, SmoothedFreq};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpaceParams {
    /// Width factor on the Side component.
    /// 0.0 = mono · 1.0 = neutral · up to 2.0 = very wide.
    pub width: f32,
    /// The Side is widened above this frequency (Hz) and keeps its
    /// original width below it. Range 40..=400.
    pub bass_keep_hz: f32,
    /// Dry/wet — 1.0 = fully widened, 0.0 = unaffected.
    pub mix: f32,
    /// Pass-through.
    pub bypass: bool,
}

impl SpaceParams {
    fn sanitised(mut self) -> Self {
        self.width = finite_clamp(self.width, 1.3, 0.0, 2.0);
        self.bass_keep_hz = finite_clamp(self.bass_keep_hz, 200.0, 40.0, 400.0);
        self.mix = finite_clamp(self.mix, 1.0, 0.0, 1.0);
        self
    }
}

impl Default for SpaceParams {
    fn default() -> Self {
        Self {
            width: 1.3,
            bass_keep_hz: 200.0,
            mix: 1.0,
            bypass: false,
        }
    }
}

/// Stereo Mid/Side widener that leaves the bass width untouched.
///
/// With `S' = S + (width - 1) * HP1(S)` and a dry/wet `mix`, the output is
/// `L + e * HP1(S)` and `R - e * HP1(S)` with `e = mix * (width - 1)`.
#[derive(Debug)]
pub struct SpaceProcessor {
    /// First-order high-pass at `bass_keep_hz` feeding the widening shelf.
    side_hp: Biquad,
    sample_rate: f32,
    bypass: bool,
    bass_keep_hz: SmoothedFreq,
    extra_side: Smoothed,
}

impl SpaceProcessor {
    pub fn new(sample_rate: f32, params: SpaceParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut s = Self {
            side_hp: Biquad::default(),
            sample_rate,
            bypass: false,
            bass_keep_hz: SmoothedFreq::new(sample_rate, 200.0),
            extra_side: Smoothed::new(sample_rate, 0.0),
        };
        s.set_params(params);
        s.reset();
        s
    }

    /// Controls ramp to the new values over ~20 ms.
    pub fn set_params(&mut self, p: SpaceParams) {
        let p = p.sanitised();
        self.bypass = p.bypass;
        self.bass_keep_hz.set(p.bass_keep_hz);
        self.extra_side.set(p.mix * (p.width - 1.0));
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.side_hp.reset();
        self.extra_side.snap();
        let hz = self.bass_keep_hz.snap();
        self.side_hp
            .set_coeffs(BiquadCoeffs::highpass1(self.sample_rate, hz));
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
        if self.bypass {
            return (l, r);
        }
        if let Some(hz) = self.bass_keep_hz.tick() {
            self.side_hp
                .set_coeffs(BiquadCoeffs::highpass1(self.sample_rate, hz));
        }
        let side = (l - r) * 0.5;
        let extra = self.extra_side.tick() * self.side_hp.process(side);
        (l + extra, r - extra)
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
        let mut p = SpaceProcessor::new(
            SR,
            SpaceParams {
                bypass: true,
                ..Default::default()
            },
        );
        let l = sine(440.0, 512, SR, 0.5);
        let r = sine(660.0, 512, SR, 0.5);
        for i in 0..l.len() {
            let (ol, or) = p.process_stereo(l[i], r[i]);
            assert_eq!(ol, l[i]);
            assert_eq!(or, r[i]);
        }
    }

    #[test]
    fn zero_mix_is_identity() {
        let mut p = SpaceProcessor::new(
            SR,
            SpaceParams {
                width: 2.0,
                mix: 0.0,
                ..Default::default()
            },
        );
        let l = sine(440.0, 512, SR, 0.5);
        let r = sine(660.0, 512, SR, 0.5);
        for i in 0..l.len() {
            let (ol, or) = p.process_stereo(l[i], r[i]);
            assert!((ol - l[i]).abs() < 1.0e-6);
            assert!((or - r[i]).abs() < 1.0e-6);
        }
    }

    #[test]
    fn unity_width_with_full_mix_preserves_signal() {
        let mut p = SpaceProcessor::new(
            SR,
            SpaceParams {
                width: 1.0,
                mix: 1.0,
                bass_keep_hz: 200.0,
                bypass: false,
            },
        );
        // Width=1 → no scaling on the side; mid+side reconstruction is identity.
        let l = sine(2000.0, 4096, SR, 0.4);
        let r = sine(2000.0, 4096, SR, 0.4);
        for i in 2048..l.len() {
            let (ol, or) = p.process_stereo(l[i], r[i]);
            assert!((ol - l[i]).abs() < 1.0e-3);
            assert!((or - r[i]).abs() < 1.0e-3);
        }
    }

    #[test]
    fn mono_input_stays_mono() {
        // L=R means side=0, so the widener can't make them differ.
        let mut p = SpaceProcessor::new(
            SR,
            SpaceParams {
                width: 2.0,
                mix: 1.0,
                ..Default::default()
            },
        );
        let signal = sine(1000.0, 1024, SR, 0.5);
        for &s in &signal {
            let (ol, or) = p.process_stereo(s, s);
            assert!((ol - or).abs() < 1.0e-5);
        }
    }

    #[test]
    fn output_is_finite_under_extreme_input() {
        let mut p = SpaceProcessor::new(SR, SpaceParams::default());
        for i in 0..4096 {
            let s = if i % 2 == 0 { 10.0 } else { -10.0 };
            let (ol, or) = p.process_stereo(s, -s);
            assert!(ol.is_finite() && or.is_finite());
        }
    }

    #[test]
    fn set_params_does_not_panic_under_sweep() {
        let mut p = SpaceProcessor::new(SR, SpaceParams::default());
        for w in [0.0_f32, 0.5, 1.0, 1.5, 2.0] {
            p.set_params(SpaceParams {
                width: w,
                bass_keep_hz: 150.0,
                mix: 1.0,
                bypass: false,
            });
            for _ in 0..256 {
                let _ = p.process_stereo(0.3, -0.3);
            }
        }
    }

    #[test]
    fn reset_clears_filter_state() {
        let mut p = SpaceProcessor::new(SR, SpaceParams::default());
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
        let mut p = SpaceProcessor::new(SR, SpaceParams::default());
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
