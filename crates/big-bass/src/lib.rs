//! BigBass — psychoacoustic bass enhancement.
//!
//! Restores the *perceived* low-frequency content of small speakers by
//! synthesising harmonics in a band the speaker can reproduce; the brain
//! reconstructs the missing fundamental from the harmonic series
//! (Aarts/Larsen "phantom bass" / "missing fundamental" effect).
//!
//! The band below `target_freq` is normalised by its own peak envelope,
//! `u = band / env`, so `|u| <= 1`. Chebyshev polynomials map a full-scale
//! sine `u = cos(θ)` to `T_n(u) = cos(nθ)`: `env * Σ a_n T_n(u)` is a set of
//! clean 2nd, 3rd and 4th harmonics whose level follows the band level, with
//! no intermodulation from a saturator and no fundamental of its own.

pub mod biquad;
pub mod smooth;

use biquad::{Biquad, BiquadCoeffs};
use smooth::{Smoothed, SmoothedFreq};

/// Chebyshev weights of the 2nd, 3rd and 4th harmonics.
const A2: f32 = 0.57;
const A3: f32 = 0.29;
const A4: f32 = 0.14;

/// Drive (0..=1) scales the harmonic level linearly from 1× to 10×.
const DRIVE_MIN: f32 = 1.0;
const DRIVE_MAX: f32 = 10.0;

/// Harmonic gain at drive 0 and mix 1. Set so the BigSound profile (drive
/// 0.45, mix 0.35) puts the harmonics 34 dB under a bass line at the band
/// centre.
const HARMONIC_GAIN: f32 = 0.042;

/// Band whose harmonics are synthesised, centred below `target_freq` on the
/// bass the speaker is rolling off.
const SIDECHAIN_BAND_RATIO: f32 = 0.75;
const SIDECHAIN_BAND_Q: f32 = 0.7;

/// The harmonics are high-passed at `target_freq` (4th order, removing the
/// band itself and the DC of the even polynomials) and low-passed here,
/// above the 4th harmonic of the band centre.
const HARMONICS_LP_RATIO: f32 = 4.5;

/// The envelope holds a peak for 25 ms, a half cycle at 20 Hz, so steady
/// bass sees a constant envelope and `u` stays a clean sine.
const ENVELOPE_HOLD_MS: f32 = 25.0;
const ENVELOPE_RELEASE_MS: f32 = 80.0;

/// Below -60 dBFS of band level the harmonics fade out over ~20 ms, so the
/// noise floor is not turned into harmonics.
const GATE_THRESHOLD: f32 = 1.0e-3;
const GATE_MS: f32 = 20.0;

use crate::biquad::{finite_clamp, flush_denormal};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BassEnhancerParams {
    /// Lower edge of the band the speaker fails to reproduce (Hz).
    /// Typical: 80 Hz (large speaker) .. 180 Hz (laptop / phone).
    pub target_freq: f32,
    /// Harmonic level, scaled 1× to 10× over 0..=1.
    pub drive: f32,
    /// Mix amount of the synthesised harmonics into the dry signal. 0..=1
    pub mix: f32,
    /// High-pass the dry signal at `target_freq` so cone excursion isn't
    /// wasted on un-reproducible content. Treated as a soft boolean: any
    /// value `> 0.5` enables the high-pass. The field is `f32` rather
    /// than `bool` to keep the public API uniform with the rest of the
    /// parameter set (every other field is a continuous control), which
    /// matters for the JSON profile schema and the LADSPA bridge — both
    /// wire all controls through the same `f32` path.
    pub cut_dry_lows: f32,
    /// Broadband make-up gain in dB applied after the harmonic mix: the
    /// "FxSound-on" feel where flipping the effect on makes everything
    /// noticeably louder. Range -12..=+12 dB. 0 = unity. Peaks above
    /// 0 dBFS pass on in float; BigLoud at the end of the chain limits them.
    pub loudness_db: f32,
    /// Pass-through.
    pub bypass: bool,
}

impl BassEnhancerParams {
    fn sanitised(mut self) -> Self {
        self.target_freq = finite_clamp(self.target_freq, 100.0, 40.0, 300.0);
        self.drive = finite_clamp(self.drive, 0.6, 0.0, 1.0);
        self.mix = finite_clamp(self.mix, 0.5, 0.0, 1.0);
        self.cut_dry_lows = finite_clamp(self.cut_dry_lows, 0.0, 0.0, 1.0);
        self.loudness_db = finite_clamp(self.loudness_db, 4.0, -12.0, 12.0);
        self
    }
}

impl Default for BassEnhancerParams {
    fn default() -> Self {
        Self {
            target_freq: 100.0,
            drive: 0.6,
            mix: 0.5,
            cut_dry_lows: 0.0,
            loudness_db: 4.0,
            bypass: false,
        }
    }
}

/// Peak envelope with instant attack: a new peak is held for `hold`
/// samples, then the envelope releases exponentially. Never below `|x|`.
#[derive(Clone, Copy, Debug)]
pub struct PeakHold {
    hold: u32,
    countdown: u32,
    release_coef: f32,
    env: f32,
}

impl PeakHold {
    pub fn new(sample_rate: f32, hold_ms: f32, release_ms: f32) -> Self {
        Self {
            hold: (hold_ms * 0.001 * sample_rate) as u32,
            countdown: 0,
            release_coef: (-1.0 / (release_ms * 0.001 * sample_rate)).exp(),
            env: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let abs = x.abs();
        if abs >= self.env {
            self.env = abs;
            self.countdown = self.hold;
        } else if self.countdown > 0 {
            self.countdown -= 1;
        } else {
            self.env = flush_denormal((self.env * self.release_coef).max(abs));
        }
        self.env
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.countdown = 0;
    }
}

/// Smoothed per-sample values shared by every channel.
#[derive(Clone, Copy)]
struct Controls {
    harmonic_gain: f32,
    cut_dry_lows: f32,
    makeup_gain: f32,
}

#[derive(Debug)]
struct BassEnhancerChannel {
    sidechain_bp: [Biquad; 2],
    harmonics_hp: [Biquad; 2],
    harmonics_lp: Biquad,
    dry_hp: [Biquad; 2],
    envelope: PeakHold,
    gate: f32,
    gate_coef: f32,
}

impl BassEnhancerChannel {
    fn new(sample_rate: f32) -> Self {
        Self {
            sidechain_bp: [Biquad::default(); 2],
            harmonics_hp: [Biquad::default(); 2],
            harmonics_lp: Biquad::default(),
            dry_hp: [Biquad::default(); 2],
            envelope: PeakHold::new(sample_rate, ENVELOPE_HOLD_MS, ENVELOPE_RELEASE_MS),
            gate: 0.0,
            gate_coef: (-1.0 / (GATE_MS * 0.001 * sample_rate)).exp(),
        }
    }

    fn reset(&mut self) {
        for f in self
            .sidechain_bp
            .iter_mut()
            .chain(&mut self.harmonics_hp)
            .chain(&mut self.dry_hp)
        {
            f.reset();
        }
        self.harmonics_lp.reset();
        self.envelope.reset();
        self.gate = 0.0;
    }

    fn set_target(&mut self, sample_rate: f32, target: f32) {
        let sc_coeffs =
            BiquadCoeffs::bandpass(sample_rate, target * SIDECHAIN_BAND_RATIO, SIDECHAIN_BAND_Q);
        for f in &mut self.sidechain_bp {
            f.set_coeffs(sc_coeffs);
        }

        // The same cascade of two Butterworth sections high-passes the
        // harmonics and the dry signal.
        let hp = BiquadCoeffs::highpass(sample_rate, target, 0.707);
        for f in self.harmonics_hp.iter_mut().chain(&mut self.dry_hp) {
            f.set_coeffs(hp);
        }
        self.harmonics_lp.set_coeffs(BiquadCoeffs::lowpass(
            sample_rate,
            target * HARMONICS_LP_RATIO,
            0.707,
        ));
    }

    #[inline]
    fn process(&mut self, input: f32, controls: Controls) -> f32 {
        let mut band = input;
        for f in &mut self.sidechain_bp {
            band = f.process(band);
        }

        let env = self.envelope.process(band);
        let open = if env > GATE_THRESHOLD { 1.0 } else { 0.0 };
        self.gate = flush_denormal(open + self.gate_coef * (self.gate - open));

        let harmonics = if env > 0.0 {
            let u = band / env;
            let u2 = u * u;
            let t2 = 2.0 * u2 - 1.0;
            let t3 = u * (4.0 * u2 - 3.0);
            let t4 = 8.0 * u2 * (u2 - 1.0) + 1.0;
            env * (A2 * t2 + A3 * t3 + A4 * t4)
        } else {
            0.0
        };
        let mut harm = harmonics * self.gate;
        for f in &mut self.harmonics_hp {
            harm = f.process(harm);
        }
        harm = self.harmonics_lp.process(harm);

        // The dry high-pass always runs, so toggling it crossfades.
        let mut cut = input;
        for f in &mut self.dry_hp {
            cut = f.process(cut);
        }
        let dry = input + controls.cut_dry_lows * (cut - input);

        (dry + controls.harmonic_gain * harm) * controls.makeup_gain
    }
}

#[derive(Debug)]
pub struct BassEnhancer {
    channels: Vec<BassEnhancerChannel>,
    sample_rate: f32,
    bypass: bool,
    target_freq: SmoothedFreq,
    harmonic_gain: Smoothed,
    cut_dry_lows: Smoothed,
    makeup_gain: Smoothed,
}

impl BassEnhancer {
    pub fn new(num_channels: usize, sample_rate: f32, params: BassEnhancerParams) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let mut s = Self {
            channels: (0..num_channels)
                .map(|_| BassEnhancerChannel::new(sample_rate))
                .collect(),
            sample_rate,
            bypass: false,
            target_freq: SmoothedFreq::new(sample_rate, 100.0),
            harmonic_gain: Smoothed::new(sample_rate, 0.0),
            cut_dry_lows: Smoothed::new(sample_rate, 0.0),
            makeup_gain: Smoothed::new(sample_rate, 1.0),
        };
        s.set_params(params);
        s.reset();
        s
    }

    /// Controls ramp to the new values over ~20 ms.
    pub fn set_params(&mut self, params: BassEnhancerParams) {
        let p = params.sanitised();
        self.bypass = p.bypass;
        self.target_freq.set(p.target_freq);
        let drive = DRIVE_MIN + p.drive * (DRIVE_MAX - DRIVE_MIN);
        self.harmonic_gain.set(p.mix * HARMONIC_GAIN * drive);
        self.cut_dry_lows
            .set(if p.cut_dry_lows > 0.5 { 1.0 } else { 0.0 });
        self.makeup_gain.set(10.0_f32.powf(p.loudness_db / 20.0));
    }

    /// Clears the audio state and lands every control on its target.
    pub fn reset(&mut self) {
        self.harmonic_gain.snap();
        self.cut_dry_lows.snap();
        self.makeup_gain.snap();
        let target = self.target_freq.snap();
        for ch in &mut self.channels {
            ch.reset();
            ch.set_target(self.sample_rate, target);
        }
    }

    /// Process one frame (one sample per channel) in place.
    /// `frame.len()` must equal the channel count.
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
        let controls = Controls {
            harmonic_gain: self.harmonic_gain.tick(),
            cut_dry_lows: self.cut_dry_lows.tick(),
            makeup_gain: self.makeup_gain.tick(),
        };
        for (ch, sample) in self.channels.iter_mut().zip(frame.iter_mut()) {
            *sample = ch.process(*sample, controls);
        }
    }

    /// Process interleaved samples in place.
    pub fn process_interleaved(&mut self, samples: &mut [f32]) {
        let n = self.channels.len();
        if n == 0 {
            return;
        }
        for chunk in samples.chunks_exact_mut(n) {
            self.process_frame(chunk);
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

    fn process_mono(enh: &mut BassEnhancer, input: &[f32]) -> Vec<f32> {
        input
            .iter()
            .map(|&x| {
                let mut frame = [x];
                enh.process_frame(&mut frame);
                frame[0]
            })
            .collect()
    }

    #[test]
    fn bypass_passes_input_through() {
        let mut enh = BassEnhancer::new(
            1,
            SR,
            BassEnhancerParams {
                bypass: true,
                ..Default::default()
            },
        );
        let input = sine(440.0, 512, SR);
        let output = process_mono(&mut enh, &input);
        assert_eq!(input, output);
    }

    #[test]
    fn silence_in_silence_out_within_tolerance() {
        let mut enh = BassEnhancer::new(1, SR, BassEnhancerParams::default());
        let output = process_mono(&mut enh, &vec![0.0; 4096]);
        let tail_max = output[2048..].iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
        assert!(tail_max < 1.0e-3, "tail max = {tail_max}");
    }

    #[test]
    fn output_is_finite_for_sine_input() {
        let mut enh = BassEnhancer::new(1, SR, BassEnhancerParams::default());
        let output = process_mono(&mut enh, &sine(120.0, 4096, SR));
        assert!(output.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn output_is_finite_for_extreme_input() {
        let mut enh = BassEnhancer::new(1, SR, BassEnhancerParams::default());
        let input: Vec<f32> = (0..4096)
            .map(|i| if i % 2 == 0 { 10.0 } else { -10.0 })
            .collect();
        let output = process_mono(&mut enh, &input);
        assert!(output.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn set_params_does_not_panic_under_param_sweep() {
        let mut enh = BassEnhancer::new(1, SR, BassEnhancerParams::default());
        for f in [60.0, 100.0, 180.0, 300.0] {
            enh.set_params(BassEnhancerParams {
                target_freq: f,
                drive: 0.5,
                mix: 0.7,
                loudness_db: 0.0,
                ..Default::default()
            });
            let _ = process_mono(&mut enh, &sine(f, 256, SR));
        }
    }

    #[test]
    fn reset_clears_filter_state() {
        let mut enh = BassEnhancer::new(1, SR, BassEnhancerParams::default());
        // Excite filters with a transient.
        let _ = process_mono(&mut enh, &vec![1.0; 1024]);
        enh.reset();
        // After reset, the response to silence must converge near 0 fast.
        let output = process_mono(&mut enh, &vec![0.0; 2048]);
        let early_max = output[..256].iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
        let late_max = output[1024..].iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
        assert!(late_max <= early_max + 1.0e-6);
    }
    #[test]
    fn nonfinite_audio_does_not_poison_state() {
        let mut p = BassEnhancer::new(1, SR, BassEnhancerParams::default());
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
