//! BigClarity — treble exciter.
//!
//! Adds "air" and "presence" by synthesising the 2nd harmonic of the
//! high-mid band, as classic exciters do. The band above `target_freq` is
//! band-limited to a quarter of the sample rate, so its 2nd harmonic stays
//! below Nyquist and nothing aliases. The band is normalised by its peak
//! envelope, `u = band / env`, and the Chebyshev polynomial `T2(u) = 2u² - 1`
//! turns a full-scale sine `u = cos(θ)` into `cos(2θ)`: `env * T2(u)` is a
//! clean octave whose level follows the band level. A high-pass at
//! `target_freq` removes the slow envelope term before the mix.

use big_bass::biquad::{finite_clamp, Biquad, BiquadCoeffs};
use big_bass::smooth::{Smoothed, SmoothedFreq};
use big_bass::PeakHold;

/// The band is low-passed at a quarter of the sample rate, capped here.
const BAND_LP_MAX_HZ: f32 = 12000.0;

/// The envelope holds a peak for 20 ms, longer than the repeat of the
/// sampled waveform of steady treble, so the envelope stays flat and adds no
/// sidebands to the harmonic.
const ENVELOPE_HOLD_MS: f32 = 20.0;
const ENVELOPE_RELEASE_MS: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClarityParams {
    /// Lower edge of the band that gets excited (Hz). Range 1500..=8000.
    pub target_freq: f32,
    /// Level of the 2nd harmonic relative to the band, 0..=1.
    pub drive: f32,
    /// Mix amount of synthesised harmonics into the dry signal.
    /// Range 0..=1. Subtle defaults — too much sounds harsh.
    pub mix: f32,
    /// Pass-through.
    pub bypass: bool,
}

impl ClarityParams {
    fn sanitised(mut self) -> Self {
        self.target_freq = finite_clamp(self.target_freq, 3500.0, 1500.0, 8000.0);
        self.drive = finite_clamp(self.drive, 0.4, 0.0, 1.0);
        self.mix = finite_clamp(self.mix, 0.3, 0.0, 1.0);
        self
    }
}

impl Default for ClarityParams {
    fn default() -> Self {
        Self {
            target_freq: 3500.0,
            drive: 0.4,
            mix: 0.3,
            bypass: false,
        }
    }
}

#[derive(Debug)]
struct ClarityChannel {
    /// 4th-order high-pass (two Butterworth sections) isolating the band.
    band_hp: [Biquad; 2],
    /// 4th-order low-pass at min(fs/4, 12 kHz) bounding the band.
    band_lp: [Biquad; 2],
    envelope: PeakHold,
    /// Removes the band itself and the envelope term from the harmonic.
    harmonic_hp: [Biquad; 2],
}

impl ClarityChannel {
    fn new(sample_rate: f32) -> Self {
        let lp =
            BiquadCoeffs::lowpass(sample_rate, (sample_rate * 0.25).min(BAND_LP_MAX_HZ), 0.707);
        Self {
            band_hp: [Biquad::default(); 2],
            band_lp: [Biquad::new(lp); 2],
            envelope: PeakHold::new(sample_rate, ENVELOPE_HOLD_MS, ENVELOPE_RELEASE_MS),
            harmonic_hp: [Biquad::default(); 2],
        }
    }

    fn reset(&mut self) {
        for f in self
            .band_hp
            .iter_mut()
            .chain(&mut self.band_lp)
            .chain(&mut self.harmonic_hp)
        {
            f.reset();
        }
        self.envelope.reset();
    }

    fn set_target(&mut self, sample_rate: f32, target: f32) {
        let hp = BiquadCoeffs::highpass(sample_rate, target, 0.707);
        for f in self.band_hp.iter_mut().chain(&mut self.harmonic_hp) {
            f.set_coeffs(hp);
        }
    }

    /// `gain` is mix times drive: the octave's level in the output.
    #[inline]
    fn process(&mut self, input: f32, gain: f32) -> f32 {
        let mut band = input;
        for f in self.band_hp.iter_mut().chain(&mut self.band_lp) {
            band = f.process(band);
        }
        let env = self.envelope.process(band);
        // env * T2(band / env), with |band| <= env.
        let mut harmonic = if env > 0.0 {
            2.0 * band * band / env - env
        } else {
            0.0
        };
        for f in &mut self.harmonic_hp {
            harmonic = f.process(harmonic);
        }
        input + gain * harmonic
    }
}

#[derive(Debug)]
pub struct ClarityProcessor {
    channels: Vec<ClarityChannel>,
    sample_rate: f32,
    bypass: bool,
    target_freq: SmoothedFreq,
    gain: Smoothed,
}

impl ClarityProcessor {
    pub fn new(num_channels: usize, sample_rate: f32, params: ClarityParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut s = Self {
            channels: (0..num_channels)
                .map(|_| ClarityChannel::new(sample_rate))
                .collect(),
            sample_rate,
            bypass: false,
            target_freq: SmoothedFreq::new(sample_rate, 3500.0),
            gain: Smoothed::new(sample_rate, 0.0),
        };
        s.set_params(params);
        s.reset();
        s
    }

    /// Controls ramp to the new values over ~20 ms.
    pub fn set_params(&mut self, params: ClarityParams) {
        let p = params.sanitised();
        self.bypass = p.bypass;
        self.target_freq.set(p.target_freq);
        self.gain.set(p.mix * p.drive);
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.gain.snap();
        let target = self.target_freq.snap();
        for ch in &mut self.channels {
            ch.reset();
            ch.set_target(self.sample_rate, target);
        }
    }

    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f32]) {
        for sample in frame.iter_mut() {
            *sample = if sample.is_finite() {
                sample.clamp(-16.0, 16.0)
            } else {
                0.0
            };
        }
        if self.bypass {
            return;
        }
        if let Some(target) = self.target_freq.tick() {
            for ch in &mut self.channels {
                ch.set_target(self.sample_rate, target);
            }
        }
        let gain = self.gain.tick();
        for (ch, sample) in self.channels.iter_mut().zip(frame.iter_mut()) {
            *sample = ch.process(*sample, gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn sine(freq: f32, n: usize, sr: f32) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin() * 0.5)
            .collect()
    }

    fn process_mono(p: &mut ClarityProcessor, input: &[f32]) -> Vec<f32> {
        input
            .iter()
            .map(|&x| {
                let mut frame = [x];
                p.process_frame(&mut frame);
                frame[0]
            })
            .collect()
    }

    #[test]
    fn bypass_passes_input_through() {
        let mut p = ClarityProcessor::new(
            1,
            SR,
            ClarityParams {
                bypass: true,
                ..Default::default()
            },
        );
        let input = sine(440.0, 512, SR);
        let output = process_mono(&mut p, &input);
        assert_eq!(input, output);
    }

    #[test]
    fn zero_mix_is_identity() {
        let mut p = ClarityProcessor::new(
            1,
            SR,
            ClarityParams {
                mix: 0.0,
                ..Default::default()
            },
        );
        let input = sine(2000.0, 4096, SR);
        let output = process_mono(&mut p, &input);
        for (a, b) in input[2048..].iter().zip(output[2048..].iter()) {
            assert!((a - b).abs() < 1.0e-3, "{a} vs {b}");
        }
    }

    #[test]
    fn silence_in_silence_out() {
        let mut p = ClarityProcessor::new(1, SR, ClarityParams::default());
        let output = process_mono(&mut p, &vec![0.0; 4096]);
        let tail_max = output[2048..].iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
        assert!(tail_max < 1.0e-3, "tail max = {tail_max}");
    }

    #[test]
    fn output_is_finite_under_extreme_input() {
        let mut p = ClarityProcessor::new(1, SR, ClarityParams::default());
        let input: Vec<f32> = (0..4096)
            .map(|i| if i % 2 == 0 { 5.0 } else { -5.0 })
            .collect();
        let output = process_mono(&mut p, &input);
        assert!(output.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn set_params_works_under_sweep() {
        let mut p = ClarityProcessor::new(1, SR, ClarityParams::default());
        for f in [2000.0, 3500.0, 6000.0] {
            p.set_params(ClarityParams {
                target_freq: f,
                drive: 0.5,
                mix: 0.3,
                bypass: false,
            });
            let _ = process_mono(&mut p, &sine(f, 256, SR));
        }
    }

    #[test]
    fn reset_clears_filter_state() {
        let mut p = ClarityProcessor::new(1, SR, ClarityParams::default());
        let _ = process_mono(&mut p, &vec![1.0; 1024]);
        p.reset();
        let output = process_mono(&mut p, &vec![0.0; 2048]);
        let late_max = output[1024..].iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
        assert!(late_max < 1.0e-3);
    }

    #[test]
    fn multi_channel_processes_independently() {
        let mut p = ClarityProcessor::new(2, SR, ClarityParams::default());
        let l = sine(440.0, 512, SR);
        let r = sine(880.0, 512, SR);
        let mut out_l = Vec::with_capacity(l.len());
        let mut out_r = Vec::with_capacity(r.len());
        for i in 0..l.len() {
            let mut frame = [l[i], r[i]];
            p.process_frame(&mut frame);
            out_l.push(frame[0]);
            out_r.push(frame[1]);
        }
        // The two outputs must differ (independent channel state).
        let diff: f32 = out_l
            .iter()
            .zip(out_r.iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(diff > 1.0);
    }
    #[test]
    fn nonfinite_audio_does_not_poison_state() {
        let mut p = ClarityProcessor::new(1, SR, ClarityParams::default());
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.3, 0.0] {
            let mut frame = [x];
            p.process_frame(&mut frame);
            assert!(frame[0].is_finite());
        }
        for _ in 0..4096 {
            let x = 0.1;
            let mut frame = [x];
            p.process_frame(&mut frame);
            assert!(frame[0].is_finite());
        }
    }
}
