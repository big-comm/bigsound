//! BigDeEsser: a split-band de-esser for a voice. The band of the "s" and
//! "sh" sounds, 5 to 9 kHz, is taken out of the signal with a band-pass,
//! compressed on its own level and added back: `out = x + (g - 1) * band`,
//! the parallel form of a peaking filter whose gain `g` follows the band.
//! Below the threshold `g` is 1 and the voice passes untouched; the rest of
//! the spectrum is never compressed.
//!
//! The gain computer is the soft-knee one of Giannoulis, Massberg and
//! Reiss, "Digital Dynamic Range Compressor Design: A Tutorial and
//! Analysis" (JAES 2012), fed by the peak level of the band.

use big_bass::PeakHold;
use big_bass::biquad::{Biquad, BiquadCoeffs, INPUT_LIMIT, finite_clamp};
use big_bass::control::Control;
use big_bass::smooth::one_pole_coef;

/// The level in dBFS of the band above which it is compressed.
pub const THRESHOLD_DB: Control = Control::new(-60.0, 0.0, -30.0);
/// The compression ratio of the band; 1 leaves it as it is.
pub const RATIO: Control = Control::new(1.0, 10.0, 1.0);

/// The band's center: the geometric mean of its -3 dB points, 5 and 9 kHz.
pub const CENTER_HZ: f32 = 6708.0;
/// The center over the width between those points.
const Q: f32 = 1.677;

/// The most the band is lowered, so a strong "s" is softened, never taken
/// out.
pub const RANGE_DB: f32 = 18.0;
/// Width of the soft knee around the threshold.
const KNEE_DB: f32 = 6.0;

/// A sibilant starts within a few milliseconds; the band recovers before
/// the next syllable.
const ATTACK_MS: f32 = 1.0;
const RELEASE_MS: f32 = 50.0;
/// Held over a cycle of the lowest frequency of the band, so the level
/// does not follow the waveform.
const DETECTOR_HOLD_MS: f32 = 5.0;
const DETECTOR_RELEASE_MS: f32 = 10.0;

/// A gain this close to 0 dB lands on it, and the band costs nothing more.
const SETTLED_DB: f32 = 1.0e-4;
/// dB to natural log of the linear gain.
const DB_TO_LN: f32 = std::f32::consts::LN_10 / 20.0;
/// Floor on the level before the logarithm, -200 dBFS.
const LEVEL_FLOOR: f32 = 1.0e-10;

#[derive(Debug)]
pub struct DeEsser {
    band: Biquad,
    detector: PeakHold,
    threshold_db: f32,
    /// `1 - 1 / ratio`: 0 leaves the band alone.
    slope: f32,
    /// The level under which the gain computer gives 0 dB, linear.
    knee_start: f32,
    /// The band's gain now, in dB (≤ 0).
    gain_db: f32,
    attack_coef: f32,
    release_coef: f32,
    /// The ratio is 1 and the gain has settled at 0 dB: the input passes
    /// as it is and the filters hold no state.
    flat: bool,
    /// The band's center lies below the filters' cutoff cap; at a lower
    /// rate the band-pass would sit under the sibilant band, and the
    /// de-esser stays flat.
    reachable: bool,
}

impl DeEsser {
    /// Flat until [`Self::set`] gives a ratio above 1.
    ///
    /// # Panics
    ///
    /// When `sample_rate` is not finite or lies outside 8 kHz to 768 kHz.
    pub fn new(sample_rate: f32) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        // A band-pass of 0 dB at its center: the RBJ one peaks at Q.
        let mut coeffs = BiquadCoeffs::bandpass(sample_rate, CENTER_HZ, Q);
        coeffs.b0 /= Q;
        coeffs.b2 /= Q;
        let mut deesser = Self {
            band: Biquad::new(coeffs),
            detector: PeakHold::new(sample_rate, DETECTOR_HOLD_MS, DETECTOR_RELEASE_MS),
            threshold_db: THRESHOLD_DB.default as f32,
            slope: 0.0,
            knee_start: 0.0,
            gain_db: 0.0,
            attack_coef: one_pole_coef(sample_rate, ATTACK_MS),
            release_coef: one_pole_coef(sample_rate, RELEASE_MS),
            flat: true,
            reachable: CENTER_HZ < sample_rate * 0.49,
        };
        deesser.set(THRESHOLD_DB.default as f32, RATIO.default as f32);
        deesser
    }

    /// The threshold in dBFS and the ratio, held in [`THRESHOLD_DB`] and
    /// [`RATIO`]. The band's gain moves to the new curve over the attack
    /// or release time.
    pub fn set(&mut self, threshold_db: f32, ratio: f32) {
        self.threshold_db = THRESHOLD_DB.sanitize(threshold_db);
        self.slope = if self.reachable {
            1.0 - 1.0 / RATIO.sanitize(ratio)
        } else {
            0.0
        };
        self.knee_start = ((self.threshold_db - KNEE_DB * 0.5) * DB_TO_LN).exp();
        self.flat = false;
    }

    /// Clears the audio state and lands the gain at 0 dB.
    pub fn reset(&mut self) {
        self.band.reset();
        self.detector.reset();
        self.gain_db = 0.0;
        self.flat = self.slope == 0.0;
    }

    /// The gain the band's `level` asks for, in dB (≤ 0).
    fn target_db(&self, level: f32) -> f32 {
        if level <= self.knee_start {
            return 0.0;
        }
        let over = 20.0 * level.max(LEVEL_FLOOR).log10() - self.threshold_db;
        let reduction = if over >= KNEE_DB * 0.5 {
            self.slope * over
        } else {
            let x = over + KNEE_DB * 0.5;
            self.slope * x * x / (2.0 * KNEE_DB)
        };
        -reduction.min(RANGE_DB)
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = finite_clamp(x, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        if self.flat {
            return x;
        }
        let band = self.band.process(x);
        let level = self.detector.process(band);
        let target = self.target_db(level);
        let coef = if target < self.gain_db {
            self.attack_coef
        } else {
            self.release_coef
        };
        self.gain_db = target + coef * (self.gain_db - target);
        if target == 0.0 && self.gain_db > -SETTLED_DB {
            self.gain_db = 0.0;
            if self.slope == 0.0 {
                self.reset();
            }
        }
        if self.gain_db == 0.0 {
            return x;
        }
        x + ((self.gain_db * DB_TO_LN).exp() - 1.0) * band
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: f64 = 48000.0;

    fn sine(freq: f64, db: f64, n: usize) -> f64 {
        10_f64.powf(db / 20.0) * (TAU * freq * n as f64 / RATE).sin()
    }

    /// Level in dBFS of the `freq` component of `signal`, by a DFT over its
    /// whole length.
    fn level_db(signal: &[f32], freq: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, y) in signal.iter().enumerate() {
            let (s, c) = (TAU * freq * n as f64 / RATE).sin_cos();
            re += f64::from(*y) * c;
            im += f64::from(*y) * s;
        }
        20.0 * (2.0 * re.hypot(im) / signal.len() as f64).log10()
    }

    /// The second of output after one second of settling, for the sum of
    /// sines `tones` (frequency, dBFS).
    fn settled(deesser: &mut DeEsser, tones: &[(f64, f64)]) -> Vec<f32> {
        let rate = RATE as usize;
        let mut out = Vec::with_capacity(rate);
        for n in 0..2 * rate {
            let x: f64 = tones.iter().map(|(freq, db)| sine(*freq, *db, n)).sum();
            let y = deesser.process(x as f32);
            if n >= rate {
                out.push(y);
            }
        }
        out
    }

    fn active(threshold_db: f32, ratio: f32) -> DeEsser {
        let mut deesser = DeEsser::new(RATE as f32);
        deesser.set(threshold_db, ratio);
        deesser
    }

    /// Oracle: the static curve of the Giannoulis tutorial, a sine's band
    /// level being its own at the center. -10 dBFS is 20 dB over -30, cut
    /// by 20 × (1 - 1/4) = 15 dB; 0 dBFS would be cut 22.5 dB, held at the
    /// 18 dB range; -40 dBFS is under the knee and passes.
    #[test]
    fn band_cut_follows_static_curve() {
        for (input_db, ratio, cut_db) in [(-10.0, 4.0, 15.0), (0.0, 4.0, 18.0), (-40.0, 8.0, 0.0)] {
            let mut deesser = active(-30.0, ratio);
            let out = settled(&mut deesser, &[(f64::from(CENTER_HZ), input_db)]);
            let got = level_db(&out, f64::from(CENTER_HZ)) - input_db;
            assert!(
                (got + cut_db).abs() < 0.3,
                "{input_db} dBFS at ratio {ratio}: {got:.2} dB, not -{cut_db}"
            );
        }
    }

    /// While a -10 dBFS "s" is cut 15 dB, a voice below the band keeps its
    /// level: |1 + (g - 1) H(f)| of the band-pass H stays within 0.05 dB of
    /// 1 up to 1 kHz, evaluated by hand.
    #[test]
    fn below_band_untouched_while_cutting() {
        for freq in [100.0, 250.0, 500.0, 1000.0] {
            let mut deesser = active(-30.0, 4.0);
            let out = settled(
                &mut deesser,
                &[(f64::from(CENTER_HZ), -10.0), (freq, -10.0)],
            );
            let sibilant = level_db(&out, f64::from(CENTER_HZ)) + 10.0;
            let voice = level_db(&out, freq) + 10.0;
            assert!(sibilant < -14.0, "{freq} Hz: band cut {sibilant:.2} dB");
            assert!(voice.abs() < 0.1, "{freq} Hz: changed {voice:.3} dB");
        }
    }

    #[test]
    fn quiet_voice_is_bit_exact() {
        let mut deesser = active(-30.0, 8.0);
        for n in 0..48000 {
            let x = (sine(f64::from(CENTER_HZ), -45.0, n) + sine(300.0, -12.0, n)) as f32;
            assert_eq!(deesser.process(x), x, "sample {n}");
        }
    }

    /// Off, the input passes bit-exact; switched off while cutting, the
    /// band comes back over the release and the output is bit-exact again.
    /// At 8 kHz the sibilant band is above Nyquist: a loud tone where the
    /// band-pass would land passes untouched.
    #[test]
    fn unreachable_band_stays_flat() {
        let rate = 8000.0;
        let mut deesser = DeEsser::new(rate);
        deesser.set(-60.0, 10.0);
        for n in 0..8000 {
            let x = (0.5 * (TAU * 3920.0 * f64::from(n) / f64::from(rate)).sin()) as f32;
            assert_eq!(deesser.process(x).to_bits(), x.to_bits(), "sample {n}");
        }
    }

    #[test]
    fn off_is_bit_exact() {
        let mut deesser = DeEsser::new(RATE as f32);
        for n in 0..4096 {
            let x = sine(f64::from(CENTER_HZ), 0.0, n) as f32;
            assert_eq!(deesser.process(x), x);
        }
        deesser.set(-30.0, 8.0);
        let mut cut = false;
        for n in 0..4800 {
            let x = sine(f64::from(CENTER_HZ), 0.0, n) as f32;
            cut |= deesser.process(x) != x;
        }
        assert!(cut, "the band was never cut");
        deesser.set(-30.0, 1.0);
        for n in 0..48000 {
            deesser.process(sine(f64::from(CENTER_HZ), 0.0, n) as f32);
        }
        assert!(deesser.flat);
        for n in 0..4096 {
            let x = sine(997.0, -3.0, n) as f32;
            assert_eq!(deesser.process(x), x);
        }
    }

    /// The gain moves at most 1 - e^(-1/48) of 18 dB a sample at 48 kHz,
    /// about 0.37 dB, when a full-scale "s" starts or the ratio jumps.
    #[test]
    fn gain_ramps_without_steps() {
        let mut deesser = active(-60.0, 10.0);
        let mut last = 0.0_f32;
        for n in 0..48000 {
            if n == 24000 {
                deesser.set(0.0, 1.0);
            }
            deesser.process(sine(f64::from(CENTER_HZ), 0.0, n) as f32);
            assert!((deesser.gain_db - last).abs() < 0.38, "sample {n}");
            last = deesser.gain_db;
        }
    }
}
