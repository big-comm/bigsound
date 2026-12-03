//! BigClarity: treble exciter.
//!
//! Adds "air" and "presence" by synthesizing the 2nd harmonic of the
//! high-mid band, as classic exciters do. The band above `target_freq` is
//! low-passed at a quarter of the sample rate, so the 2nd harmonic of what
//! passes stays below Nyquist; content above that cutoff is attenuated, not
//! removed, and its folded harmonic is reduced as much. The band is
//! normalized by its peak envelope, `u = band / env`, and the Chebyshev
//! polynomial `T2(u) = 2u² - 1` turns a full-scale sine `u = cos(θ)` into
//! `cos(2θ)`: `env * T2(u)` is a clean octave whose level follows the band
//! level. A high-pass at `target_freq` removes the slow envelope term before
//! the mix.

use big_bass::biquad::{BiquadCoeffs, Biquads, INPUT_LIMIT, finite_clamp};
use big_bass::control::Control;

/// [`ClarityParams::target_freq`] in Hz.
pub const TARGET_FREQ: Control = Control::new(1500.0, 8000.0, 4000.0);
/// [`ClarityParams::drive`].
pub const DRIVE: Control = Control::new(0.0, 1.0, 0.3);
/// [`ClarityParams::mix`].
pub const MIX: Control = Control::new(0.0, 1.0, 0.2);
use big_bass::PeakHold;
use big_bass::smooth::{Smoothed, SmoothedFreq};

/// The band is low-passed at a quarter of the sample rate, capped here.
const BAND_LP_MAX_HZ: f32 = 12000.0;

/// The envelope holds a peak for 20 ms, longer than the repeat of the
/// sampled waveform of steady treble, so the envelope stays flat and adds no
/// sidebands to the harmonic.
const ENVELOPE_HOLD_MS: f32 = 20.0;
const ENVELOPE_RELEASE_MS: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClarityParams {
    /// Lower edge of the band that gets excited (Hz).
    pub target_freq: f32,
    /// Level of the 2nd harmonic relative to the band.
    pub drive: f32,
    /// Mix amount of synthesized harmonics into the dry signal. Subtle
    /// defaults; too much sounds harsh.
    pub mix: f32,
    /// Pass-through.
    pub bypass: bool,
}

impl ClarityParams {
    fn sanitized(mut self) -> Self {
        self.target_freq = TARGET_FREQ.sanitize(self.target_freq);
        self.drive = DRIVE.sanitize(self.drive);
        self.mix = MIX.sanitize(self.mix);
        self
    }
}

impl Default for ClarityParams {
    fn default() -> Self {
        Self {
            target_freq: TARGET_FREQ.default as f32,
            drive: DRIVE.default as f32,
            mix: MIX.default as f32,
            bypass: false,
        }
    }
}

/// Every channel's filters and envelope, one lane per channel.
#[derive(Debug)]
struct ClarityChannels<const N: usize> {
    band_hp: [Biquads<N>; 2],
    band_lp: [Biquads<N>; 2],
    envelope: [PeakHold; N],
    harmonic_hp: [Biquads<N>; 2],
}

impl<const N: usize> ClarityChannels<N> {
    fn new(sample_rate: f32) -> Self {
        let lp =
            BiquadCoeffs::lowpass(sample_rate, (sample_rate * 0.25).min(BAND_LP_MAX_HZ), 0.707);
        Self {
            band_hp: [Biquads::default(); 2],
            band_lp: [Biquads::new(lp); 2],
            envelope: [PeakHold::new(sample_rate, ENVELOPE_HOLD_MS, ENVELOPE_RELEASE_MS); N],
            harmonic_hp: [Biquads::default(); 2],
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
        for envelope in &mut self.envelope {
            envelope.reset();
        }
    }

    fn set_target(&mut self, sample_rate: f32, target: f32) {
        let hp = BiquadCoeffs::highpass(sample_rate, target, 0.707);
        for f in self.band_hp.iter_mut().chain(&mut self.harmonic_hp) {
            f.set_coeffs(hp);
        }
    }

    #[inline]
    fn process(&mut self, input: [f32; N], gain: f32) -> [f32; N] {
        let mut band = input;
        for f in self.band_hp.iter_mut().chain(&mut self.band_lp) {
            band = f.process(band);
        }
        let mut harmonic = [0.0; N];
        for lane in 0..N {
            let env = self.envelope[lane].process(band[lane]);
            harmonic[lane] = if env > 0.0 {
                let u = band[lane] / env;
                env * (2.0 * u * u - 1.0)
            } else {
                0.0
            };
        }
        for f in &mut self.harmonic_hp {
            harmonic = f.process(harmonic);
        }
        let mut out = [0.0; N];
        for lane in 0..N {
            out[lane] = input[lane] + gain * harmonic[lane];
        }
        out
    }
}

/// BigClarity on `N` channels with the same controls.
#[derive(Debug)]
pub struct ClarityProcessor<const N: usize> {
    channels: ClarityChannels<N>,
    sample_rate: f32,
    bypass: bool,
    target_freq: SmoothedFreq,
    gain: Smoothed,
}

impl<const N: usize> ClarityProcessor<N> {
    /// # Panics
    ///
    /// When `sample_rate` is not finite or lies outside 8 kHz to 768 kHz.
    pub fn new(sample_rate: f32, params: ClarityParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut s = Self {
            channels: ClarityChannels::new(sample_rate),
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
        let p = params.sanitized();
        self.bypass = p.bypass;
        self.target_freq.set(p.target_freq);
        self.gain.set(p.mix * p.drive);
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.gain.snap();
        let target = self.target_freq.snap();
        self.channels.reset();
        self.channels.set_target(self.sample_rate, target);
    }

    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f32; N]) {
        for sample in frame.iter_mut() {
            *sample = finite_clamp(*sample, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        }
        if self.bypass {
            return;
        }
        if let Some(target) = self.target_freq.tick() {
            self.channels.set_target(self.sample_rate, target);
        }
        let gain = self.gain.tick();
        *frame = self.channels.process(*frame, gain);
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

    fn process_mono(p: &mut ClarityProcessor<1>, input: &[f32]) -> Vec<f32> {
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
        let mut p = ClarityProcessor::<1>::new(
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
        let mut p = ClarityProcessor::<1>::new(
            SR,
            ClarityParams {
                mix: 0.0,
                ..Default::default()
            },
        );
        // The octave enters scaled by mix times drive: zero adds nothing.
        let input = sine(2000.0, 4096, SR);
        assert_eq!(process_mono(&mut p, &input), input);
    }

    #[test]
    fn silence_stays_exactly_silent() {
        let mut p = ClarityProcessor::<1>::new(SR, ClarityParams::default());
        let output = process_mono(&mut p, &vec![0.0; 4096]);
        assert!(output.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn reset_matches_fresh_processor() {
        let params = ClarityParams {
            target_freq: 6000.0,
            drive: 1.0,
            mix: 0.8,
            bypass: false,
        };
        let mut used = ClarityProcessor::<1>::new(SR, ClarityParams::default());
        let _ = process_mono(&mut used, &sine(5000.0, 4800, SR));
        // Mid-ramp toward new controls when the reset comes.
        used.set_params(params);
        let _ = process_mono(&mut used, &sine(5000.0, 100, SR));
        used.reset();
        let mut fresh = ClarityProcessor::<1>::new(SR, params);
        let probe = sine(7000.0, 4800, SR);
        assert_eq!(
            process_mono(&mut used, &probe),
            process_mono(&mut fresh, &probe)
        );
    }

    #[test]
    fn channels_keep_separate_state() {
        let mut stereo = ClarityProcessor::<2>::new(SR, ClarityParams::default());
        let mut mono = ClarityProcessor::<1>::new(SR, ClarityParams::default());
        for x in sine(5000.0, 4800, SR) {
            let mut frame = [x, 0.0];
            stereo.process_frame(&mut frame);
            assert_eq!(frame, [process_mono(&mut mono, &[x])[0], 0.0]);
        }
    }
}
