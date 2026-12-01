//! A correction for one channel: a preamp, then up to [`BANDS`] RBJ
//! peaking or shelving filters, each with its own frequency, Q and gain.
//! One instance runs on each channel, so the two ears can differ.
//!
//! Gains and the preamp ramp in dB as BigEq's gains do. A band whose shape
//! (kind, frequency or Q) changes ramps to 0 dB first, where its filter is
//! an identity, takes the new shape there and ramps to its new gain, so no
//! change steps the output. With the preamp at 0 dB and every band settled
//! at 0 dB or off, the audio passes untouched and no filter runs.

use big_bass::biquad::{Biquad, BiquadCoeffs, INPUT_LIMIT, finite_clamp};
use big_bass::control::Control;
use big_bass::smooth::{Smoothed, SteppedRamp};
use std::ffi::CStr;

pub const BANDS: usize = 16;

/// The kind of a band as a control: 0 off, 1 peaking, 2 low shelf, 3 high
/// shelf.
pub const KIND: Control = Control::new(0.0, 3.0, 0.0);
/// A peak's center, a shelf's corner.
pub const FREQ_HZ: Control = Control::new(10.0, 20000.0, 1000.0);
/// A peak's bandwidth or a shelf's slope, as the cookbook's Q.
pub const Q: Control = Control::new(0.1, 10.0, 0.707);
pub const GAIN_DB: Control = Control::new(-20.0, 20.0, 0.0);
/// The gain ahead of the bands, which keeps their boosts from clipping.
pub const PREAMP_DB: Control = Control::new(-30.0, 12.0, 0.0);

/// The LADSPA port of the preamp.
pub const PREAMP_PORT: &CStr = c"preamp";

/// The LADSPA ports of each band: kind, frequency, Q and gain.
pub const BAND_PORTS: [[&CStr; 4]; BANDS] = [
    [c"1 kind", c"1 freq", c"1 q", c"1 gain"],
    [c"2 kind", c"2 freq", c"2 q", c"2 gain"],
    [c"3 kind", c"3 freq", c"3 q", c"3 gain"],
    [c"4 kind", c"4 freq", c"4 q", c"4 gain"],
    [c"5 kind", c"5 freq", c"5 q", c"5 gain"],
    [c"6 kind", c"6 freq", c"6 q", c"6 gain"],
    [c"7 kind", c"7 freq", c"7 q", c"7 gain"],
    [c"8 kind", c"8 freq", c"8 q", c"8 gain"],
    [c"9 kind", c"9 freq", c"9 q", c"9 gain"],
    [c"10 kind", c"10 freq", c"10 q", c"10 gain"],
    [c"11 kind", c"11 freq", c"11 q", c"11 gain"],
    [c"12 kind", c"12 freq", c"12 q", c"12 gain"],
    [c"13 kind", c"13 freq", c"13 q", c"13 gain"],
    [c"14 kind", c"14 freq", c"14 q", c"14 gain"],
    [c"15 kind", c"15 freq", c"15 q", c"15 gain"],
    [c"16 kind", c"16 freq", c"16 q", c"16 gain"],
];

/// As BigEq's: coefficients follow a gain ramp every 8 samples.
const GAIN_UPDATE_SAMPLES: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Off,
    Peaking,
    LowShelf,
    HighShelf,
}

impl Kind {
    /// The kind a control value names, rounded; off for one outside
    /// [`KIND`] or not finite.
    pub fn from_control(value: f32) -> Self {
        let value = KIND.sanitize(value).round();
        if value == 1.0 {
            Self::Peaking
        } else if value == 2.0 {
            Self::LowShelf
        } else if value == 3.0 {
            Self::HighShelf
        } else {
            Self::Off
        }
    }

    pub const fn control(self) -> f64 {
        match self {
            Self::Off => 0.0,
            Self::Peaking => 1.0,
            Self::LowShelf => 2.0,
            Self::HighShelf => 3.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub kind: Kind,
    pub freq_hz: f32,
    pub q: f32,
    pub gain_db: f32,
}

impl Band {
    pub const OFF: Self = Self {
        kind: Kind::Off,
        freq_hz: FREQ_HZ.default as f32,
        q: Q.default as f32,
        gain_db: GAIN_DB.default as f32,
    };

    fn sanitized(self) -> Self {
        Self {
            kind: self.kind,
            freq_hz: FREQ_HZ.sanitize(self.freq_hz),
            q: Q.sanitize(self.q),
            gain_db: GAIN_DB.sanitize(self.gain_db),
        }
    }

    /// The gain the band settles at: none while off.
    fn settled_gain(self) -> f32 {
        if self.kind == Kind::Off {
            0.0
        } else {
            self.gain_db
        }
    }

    fn same_shape(self, other: Self) -> bool {
        (self.kind, self.freq_hz, self.q) == (other.kind, other.freq_hz, other.q)
    }

    /// The band's filter at `gain_db` instead of its own gain.
    pub fn coeffs(self, sample_rate: f32, gain_db: f32) -> BiquadCoeffs {
        let (freq, q) = (self.freq_hz, self.q);
        match self.kind {
            Kind::Off => BiquadCoeffs::PASSTHROUGH,
            Kind::Peaking => BiquadCoeffs::peaking(sample_rate, freq, q, gain_db),
            Kind::LowShelf => BiquadCoeffs::low_shelf(sample_rate, freq, q, gain_db),
            Kind::HighShelf => BiquadCoeffs::high_shelf(sample_rate, freq, q, gain_db),
        }
    }
}

/// The gain in dB of `bands` after a preamp of `preamp_db` at `freq`, when
/// they run at `sample_rate`.
pub fn response_db(sample_rate: f32, preamp_db: f32, bands: &[Band], freq: f32) -> f64 {
    let filters: f64 = bands
        .iter()
        .map(|band| {
            let band = band.sanitized();
            band.coeffs(sample_rate, band.settled_gain())
                .db_at(sample_rate, freq)
        })
        .sum();
    f64::from(PREAMP_DB.sanitize(preamp_db)) + filters
}

fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[derive(Clone, Copy, Debug)]
struct BandState {
    /// The band asked for.
    target: Band,
    /// The kind, frequency and Q the filter runs with.
    shape: Band,
    gain: SteppedRamp,
    filter: Biquad,
}

impl BandState {
    fn is_silent(&self) -> bool {
        self.gain.is_settled() && self.gain.value() == 0.0
    }

    /// Takes the target's shape; only at 0 dB, where it changes nothing.
    fn take_shape(&mut self, sample_rate: f32) {
        self.shape = self.target;
        self.filter = Biquad::new(self.shape.coeffs(sample_rate, 0.0));
    }

    /// Ramps toward the target: straight to its gain while the shape holds,
    /// else to 0 dB first. A ramp still at 0 dB takes the shape at once, even
    /// while it leaves for another gain: no tick would land it there again.
    fn aim(&mut self, sample_rate: f32) {
        let gain = self.target.settled_gain();
        if gain == 0.0 || self.shape.same_shape(self.target) {
            self.gain.set(gain);
        } else if self.gain.value() == 0.0 {
            self.take_shape(sample_rate);
            self.gain.set(gain);
        } else {
            self.gain.set(0.0);
        }
    }

    /// Advances one sample; whether the band filters it.
    #[inline]
    fn tick(&mut self, sample_rate: f32) -> bool {
        if let Some(gain) = self.gain.tick() {
            self.filter.set_coeffs(self.shape.coeffs(sample_rate, gain));
            if self.is_silent() {
                // Landed at 0 dB, where the filter holds about 1e-6 of the
                // signal, which is dropped; a new shape waits for this.
                self.filter.reset();
                self.aim(sample_rate);
            }
        }
        !self.is_silent()
    }
}

#[derive(Debug)]
pub struct CorrectionProcessor {
    sample_rate: f32,
    /// The preamp's linear gain, ramped every sample: a step in it would
    /// step the whole signal.
    preamp: Smoothed,
    bands: [BandState; BANDS],
    /// The preamp and every band are settled at 0 dB: audio passes
    /// untouched.
    flat: bool,
}

impl CorrectionProcessor {
    /// A flat correction.
    ///
    /// # Panics
    /// For a sample rate outside 8000..=768000 Hz, as [`crate::EqProcessor`].
    pub fn new(sample_rate: f32) -> Self {
        assert!(
            sample_rate.is_finite() && (8000.0..=768000.0).contains(&sample_rate),
            "unsupported sample rate"
        );
        let band = BandState {
            target: Band::OFF,
            shape: Band::OFF,
            gain: SteppedRamp::new(sample_rate, 0.0, GAIN_UPDATE_SAMPLES),
            filter: Biquad::default(),
        };
        Self {
            sample_rate,
            preamp: Smoothed::new(sample_rate, 1.0),
            bands: [band; BANDS],
            flat: true,
        }
    }

    /// The preamp and the bands, each value clamped to its control's range;
    /// they ramp over ~20 ms.
    pub fn set(&mut self, preamp_db: f32, bands: &[Band; BANDS]) {
        self.preamp.set(db_to_gain(PREAMP_DB.sanitize(preamp_db)));
        for (state, band) in self.bands.iter_mut().zip(bands) {
            state.target = band.sanitized();
            state.aim(self.sample_rate);
        }
        self.flat = false;
    }

    /// Clears the audio state and lands every ramp on its target.
    pub fn reset(&mut self) {
        self.preamp.snap();
        self.flat = self.preamp.tick() == 1.0;
        for state in &mut self.bands {
            state.shape = state.target;
            state.gain.set(state.target.settled_gain());
            let gain = state.gain.snap();
            state.filter = Biquad::new(state.shape.coeffs(self.sample_rate, gain));
            self.flat &= gain == 0.0;
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = finite_clamp(x, 0.0, -INPUT_LIMIT, INPUT_LIMIT);
        if self.flat {
            return x;
        }
        let preamp = self.preamp.tick();
        let mut busy = !(self.preamp.is_settled() && preamp == 1.0);
        let mut y = x * preamp;
        for state in &mut self.bands {
            if state.tick(self.sample_rate) {
                y = state.filter.process(y);
                busy = true;
            }
        }
        if !busy {
            self.flat = true;
            return x;
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::tone;
    use std::f64::consts::TAU;

    fn gain_db(processor: &mut CorrectionProcessor, freq: f64, sample_rate: f64) -> f64 {
        crate::measure::gain_db(|x| processor.process(x), freq, sample_rate)
    }

    fn bands(set: &[(Kind, f32, f32, f32)]) -> [Band; BANDS] {
        let mut bands = [Band::OFF; BANDS];
        for (band, &(kind, freq_hz, q, gain_db)) in bands.iter_mut().zip(set) {
            *band = Band {
                kind,
                freq_hz,
                q,
                gain_db,
            };
        }
        bands
    }

    const FREQS: [f64; 8] = [30.0, 105.0, 500.0, 1000.0, 3000.0, 6000.0, 10000.0, 16000.0];

    fn left() -> [Band; BANDS] {
        bands(&[
            (Kind::LowShelf, 105.0, 0.7, 6.0),
            (Kind::Peaking, 1000.0, 1.41, -3.0),
            (Kind::Peaking, 3000.0, 4.0, 5.0),
            (Kind::HighShelf, 10000.0, 0.7, 4.0),
        ])
    }

    fn right() -> [Band; BANDS] {
        let mut set = bands(&[(Kind::Peaking, 250.0, 1.41, 6.0)]);
        // A gap: band 9 alone.
        set[9] = Band {
            kind: Kind::Peaking,
            freq_hz: 6000.0,
            q: 2.0,
            gain_db: -8.0,
        };
        set
    }

    // Expected values: the Audio EQ Cookbook magnitudes, summed with the
    // preamp, evaluated in float64 with numpy outside this code.
    const LEFT_48K: [f64; 8] = [
        -0.054, -3.017, -6.525, -8.952, -1.172, -5.575, -3.986, -2.165,
    ];
    const RIGHT_48K: [f64; 8] = [
        -2.452, -1.769, -1.375, -2.338, -3.263, -10.495, -3.604, -2.644,
    ];
    const LEFT_44K: [f64; 8] = [
        -0.054, -3.017, -6.524, -8.953, -1.173, -5.604, -3.987, -2.111,
    ];
    const RIGHT_44K: [f64; 8] = [
        -2.452, -1.769, -1.375, -2.337, -3.246, -10.495, -3.529, -2.608,
    ];

    /// Each ear plays its own correction: the left and right settings, run
    /// apart, each match the cookbook.
    #[test]
    fn ears_match_cookbook() {
        let cases = [
            (48000.0, -6.0, left(), LEFT_48K),
            (48000.0, -2.5, right(), RIGHT_48K),
            (44100.0, -6.0, left(), LEFT_44K),
            (44100.0, -2.5, right(), RIGHT_44K),
        ];
        for (rate, preamp, set, expected) in cases {
            for (freq, want) in FREQS.iter().zip(expected) {
                let mut processor = CorrectionProcessor::new(rate as f32);
                processor.set(preamp, &set);
                let got = gain_db(&mut processor, *freq, rate);
                assert!(
                    (got - want).abs() < 0.1,
                    "{rate} Hz, preamp {preamp}, {freq} Hz: {got:.3} dB vs {want} dB"
                );
                let computed = response_db(rate as f32, preamp, &set, *freq as f32);
                assert!(
                    (computed - want).abs() < 0.005,
                    "response at {freq} Hz: {computed:.4} dB vs {want} dB"
                );
            }
        }
    }

    #[test]
    fn flat_correction_is_bit_exact() {
        let mut processor = CorrectionProcessor::new(48000.0);
        let check = |processor: &mut CorrectionProcessor| {
            for n in 0..4096 {
                let x = tone(997.0, 48000.0, n);
                assert_eq!(processor.process(x).to_bits(), x.to_bits());
            }
        };
        check(&mut processor);
        // Off bands of any shape, and a correction taken off once it settled.
        let mut off = left();
        for band in &mut off {
            band.kind = Kind::Off;
        }
        processor.set(0.0, &off);
        check(&mut processor);
        processor.set(-6.0, &left());
        for n in 0..48000 {
            processor.process(tone(997.0, 48000.0, n));
        }
        processor.set(0.0, &[Band::OFF; BANDS]);
        for n in 0..48000 {
            processor.process(tone(997.0, 48000.0, n));
        }
        check(&mut processor);
    }

    /// Largest second difference of the output for 220 Hz at 0.3, with the
    /// correction set to each of `changes` at its sample number.
    fn largest_step(first: [Band; BANDS], changes: &[(usize, f32, [Band; BANDS])]) -> f32 {
        let mut processor = CorrectionProcessor::new(48000.0);
        processor.set(-3.0, &first);
        processor.reset();
        let mut history = [0.0_f32; 2];
        let mut largest = 0.0_f32;
        for n in 0..96000 {
            if let Some((_, preamp, bands)) = changes.iter().find(|(at, _, _)| *at == n) {
                processor.set(*preamp, bands);
            }
            let x = (0.3 * (TAU * 220.0 * n as f64 / 48000.0).sin()) as f32;
            let out = processor.process(x);
            if n > 2 {
                largest = largest.max((out - 2.0 * history[1] + history[0]).abs());
            }
            history = [history[1], out];
        }
        largest
    }

    #[test]
    fn changes_ramp_without_steps() {
        let boosted = bands(&[(Kind::Peaking, 220.0, 1.41, 6.0)]);
        let steady = largest_step(boosted, &[]);
        // Another shape at the same gain, another kind, then off.
        let moved = bands(&[(Kind::Peaking, 330.0, 4.0, 6.0)]);
        let shelf = bands(&[(Kind::LowShelf, 300.0, 0.7, 6.0)]);
        let cases = [
            largest_step(boosted, &[(30000, -3.0, moved)]),
            largest_step(boosted, &[(30000, -3.0, shelf)]),
            largest_step(
                boosted,
                &[(30000, 0.0, [Band::OFF; BANDS]), (60000, -3.0, boosted)],
            ),
        ];
        for step in cases {
            assert!(step <= steady * 1.1, "{step} vs steady {steady}");
        }
    }

    /// A second shape set before any sample runs is the one that plays.
    #[test]
    fn second_shape_before_audio_applies() {
        let mut processor = CorrectionProcessor::new(48000.0);
        processor.set(0.0, &bands(&[(Kind::Peaking, 1000.0, 1.41, 6.0)]));
        processor.set(0.0, &bands(&[(Kind::Peaking, 2000.0, 1.41, 6.0)]));
        let got = gain_db(&mut processor, 2000.0, 48000.0);
        assert!((got - 6.0).abs() < 0.1, "{got:.3} dB at 2 kHz");
    }

    #[test]
    fn reset_lands_without_a_ramp() {
        let mut processor = CorrectionProcessor::new(48000.0);
        processor.set(-2.0, &bands(&[(Kind::Peaking, 1000.0, 1.0, 12.0)]));
        processor.reset();
        let early = (0..480)
            .map(|n| processor.process(tone(1000.0, 48000.0, n)).abs())
            .fold(0.0, f32::max);
        assert!(
            (20.0 * (early / 0.25).log10() - 10.0).abs() < 0.5,
            "{early}"
        );
    }

    #[test]
    fn hostile_values_stay_in_range() {
        let mut processor = CorrectionProcessor::new(48000.0);
        let hostile = [f32::NAN, f32::INFINITY, -f32::INFINITY, 1e30, -1e30];
        let mut set = [Band::OFF; BANDS];
        for (band, value) in set.iter_mut().zip(hostile.iter().cycle()) {
            *band = Band {
                kind: Kind::from_control(*value),
                freq_hz: *value,
                q: *value,
                gain_db: *value,
            };
        }
        set[0].kind = Kind::Peaking;
        processor.set(f32::NAN, &set);
        for n in 0..48000 {
            assert!(processor.process(tone(1000.0, 48000.0, n)).is_finite());
        }
        assert_eq!(Kind::from_control(f32::NAN), Kind::Off);
        assert_eq!(Kind::from_control(2.4), Kind::LowShelf);
        assert_eq!(Kind::from_control(7.0), Kind::HighShelf);
    }
}
