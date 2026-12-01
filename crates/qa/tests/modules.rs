//! Acceptance measurements of each module through its public API.

use big_bass::biquad::INPUT_LIMIT;
use big_bass::{BassEnhancer, BassEnhancerParams};
use big_clarity::{ClarityParams, ClarityProcessor};
use big_cross::{CrossfeedParams, CrossfeedProcessor};
use big_eq::EqProcessor;
use big_loud::{LoudnessParams, LoudnessProcessor};
use big_space::{SpaceParams, SpaceProcessor};
use bigsound_qa::{bundled_profiles, db, tone, tone_amplitude};
use std::f64::consts::TAU;

const SR: f64 = 48000.0;

fn sine(freq: f64, amplitude: f64, n: usize) -> impl Iterator<Item = f32> {
    (0..n).map(move |i| (amplitude * (TAU * freq * i as f64 / SR).sin()) as f32)
}

/// Harmonic path of BigBass (output minus dry input) for a steady sine:
/// two seconds after one second of settling, whole periods for a frequency
/// on a 0.5 Hz grid.
fn bass_harmonics(params: BassEnhancerParams, freq: f64, level_db: f64) -> Vec<f32> {
    let mut bass = BassEnhancer::<1>::new(SR as f32, params);
    let n = 2 * SR as usize;
    let settle = SR as usize;
    sine(freq, 10f64.powf(level_db / 20.0), settle + n)
        .map(|x| {
            let mut frame = [x];
            bass.process_frame(&mut frame);
            frame[0] - x
        })
        .skip(settle)
        .collect()
}

fn harmonic_sum(signal: &[f32], freq: f64, orders: std::ops::Range<u32>) -> f64 {
    orders
        .map(|k| tone_amplitude(signal, freq * f64::from(k), SR).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[test]
fn bass_harmonic_ratio_ignores_level() {
    let params = BassEnhancerParams {
        target_freq: 90.0,
        drive: 0.45,
        mix: 0.35,
        cut_dry_lows: 0.0,
        loudness_db: 0.0,
        bypass: false,
    };
    // 67.5 Hz sits at the band center, 0.75 * target_freq.
    let freq = 67.5;
    let ratio = |level: f64| {
        db(
            harmonic_sum(&bass_harmonics(params, freq, level), freq, 2..6)
                / 10f64.powf(level / 20.0),
        )
    };
    let reference = ratio(-20.0);
    eprintln!("bass harmonics at -20 dBFS: {reference:.1} dB re input");
    for level in [-40.0, -30.0, -12.0, -6.0] {
        let r = ratio(level);
        eprintln!("bass harmonics at {level} dBFS: {r:.1} dB re input");
        assert!(
            (r - reference).abs() <= 3.0,
            "{level} dBFS: {r:.1} vs {reference:.1}"
        );
    }
}

#[test]
fn bass_harmonic_path_rejects_fundamental() {
    let params = BassEnhancerParams {
        target_freq: 90.0,
        drive: 1.0,
        mix: 1.0,
        cut_dry_lows: 0.0,
        loudness_db: 0.0,
        bypass: false,
    };
    let mut worst = f64::NEG_INFINITY;
    for freq in [45.0, 67.5, 90.0, 135.0] {
        for level in [-40.0, -20.0, -6.0] {
            let harm = bass_harmonics(params, freq, level);
            let leak = db(tone_amplitude(&harm, freq, SR) / 10f64.powf(level / 20.0));
            worst = worst.max(leak);
            assert!(leak <= -40.0, "{freq} Hz at {level} dBFS: {leak:.1} dB");
        }
    }
    eprintln!("bass fundamental leak, worst: {worst:.1} dB re input");
}

#[test]
fn bass_gate_mutes_noise_floor() {
    let params = BassEnhancerParams {
        drive: 1.0,
        mix: 1.0,
        loudness_db: 0.0,
        ..BassEnhancerParams::default()
    };
    let harm = bass_harmonics(params, 75.0, -75.0);
    assert!(harm.iter().all(|&x| x == 0.0));
}

#[test]
fn clarity_has_no_aliasing() {
    let params = ClarityParams {
        target_freq: 3500.0,
        drive: 1.0,
        mix: 1.0,
        bypass: false,
    };
    let amplitude = 0.5;
    let mut worst = f64::NEG_INFINITY;
    for rate in [44100.0, 48000.0] {
        let mut clarity = ClarityProcessor::<1>::new(rate as f32, params);
        // 0.1 s holds whole periods of every multiple of 10 Hz.
        let n = (rate / 10.0) as usize;
        let settle = rate as usize;
        let out: Vec<f32> = (0..settle + n)
            .map(|i| {
                let mut frame = [(amplitude * (TAU * 8000.0 * i as f64 / rate).sin()) as f32];
                clarity.process_frame(&mut frame);
                frame[0]
            })
            .skip(settle)
            .collect();
        let octave = db(tone_amplitude(&out, 16000.0, rate) / amplitude);
        for bin in 1..=n / 2 {
            let freq = bin as f64 * 10.0;
            if freq == 8000.0 || freq == 16000.0 {
                continue;
            }
            let level = db(tone_amplitude(&out, freq, rate) / amplitude);
            worst = worst.max(level);
            assert!(level < -80.0, "{rate} Hz: {freq} Hz at {level:.1} dB");
        }
        eprintln!("clarity at {rate} Hz: octave {octave:.1} dB re input");
    }
    eprintln!("clarity alias, worst: {worst:.1} dB re input");
}

#[test]
fn space_side_response_has_no_dip() {
    let mut worst = f64::INFINITY;
    for bass_keep_hz in [40.0, 150.0, 400.0] {
        for width in [0.5_f32, 0.85, 1.2, 1.5, 2.0] {
            let floor = db(f64::from(width)).min(0.0) - 0.5;
            for freq in [
                20.0, 40.0, 60.0, 100.0, 150.0, 200.0, 300.0, 400.0, 600.0, 1000.0, 3000.0,
                10000.0, 20000.0,
            ] {
                let mut space = SpaceProcessor::new(
                    SR as f32,
                    SpaceParams {
                        width,
                        bass_keep_hz,
                        mix: 1.0,
                        bypass: false,
                    },
                );
                // 0.1 s settles the corner and holds whole periods on a 10 Hz grid.
                let n = SR as usize / 10;
                let side: Vec<f32> = sine(freq, 0.25, 2 * n)
                    .map(|x| {
                        let (l, r) = space.process_stereo(x, -x);
                        (l - r) * 0.5
                    })
                    .skip(n)
                    .collect();
                let gain = db(tone_amplitude(&side, freq, SR) / 0.25);
                worst = worst.min(gain - floor);
                assert!(
                    gain >= floor,
                    "width {width} keep {bass_keep_hz} Hz: {gain:.2} dB at {freq} Hz"
                );
            }
        }
    }
    eprintln!("space side response, closest to the dip floor: {worst:.2} dB above it");
}

/// Steady-state stereo output of BigCross for a sine fed to the left
/// input, and to the right one as well when `mono`.
fn cross_output(params: CrossfeedParams, freq: f64, mono: bool) -> (Vec<f32>, Vec<f32>) {
    let mut cross = CrossfeedProcessor::new(SR as f32, params);
    let n = SR as usize / 10;
    sine(freq, 0.25, 2 * n)
        .map(|x| cross.process_stereo(x, if mono { x } else { 0.0 }))
        .skip(n)
        .unzip()
}

#[test]
fn cross_path_delay_matches_settings() {
    let mut pairs = vec![(700.0, 0.0), (700.0, 53.0), (700.0, 300.0)];
    for (_, p) in bundled_profiles() {
        pairs.push((p["bigcross:cutoff_hz"], p["bigcross:delay_us"]));
    }
    let mut worst = 0.0_f64;
    for (cutoff_hz, delay_us) in pairs {
        let params = CrossfeedParams {
            amount: 1.0,
            cutoff_hz,
            delay_us,
            bypass: false,
        };
        let expected = 1e6 / (TAU * f64::from(cutoff_hz)) + f64::from(delay_us);
        for freq in [100.0, 200.0, 300.0] {
            let (_, right) = cross_output(params, freq, false);
            let delay = -tone(&right, freq, SR).1 / (TAU * freq) * 1e6;
            worst = worst.max((delay - expected).abs());
            assert!(
                (delay - expected).abs() <= 50.0,
                "{cutoff_hz} Hz / {delay_us} µs at {freq} Hz: {delay:.0} µs vs {expected:.0} µs"
            );
        }
    }
    eprintln!("cross delay, worst error: {worst:.1} µs");
}

#[test]
fn cross_keeps_mono_sum_flat() {
    let mut worst = 0.0_f64;
    for (name, p) in bundled_profiles() {
        let params = CrossfeedParams {
            amount: p["bigcross:amount"],
            cutoff_hz: p["bigcross:cutoff_hz"],
            delay_us: p["bigcross:delay_us"],
            bypass: false,
        };
        for freq in [
            20.0, 50.0, 100.0, 200.0, 400.0, 700.0, 1000.0, 1500.0, 2000.0, 3000.0, 5000.0, 8000.0,
            12000.0, 20000.0,
        ] {
            let (left, right) = cross_output(params, freq, true);
            let sum: Vec<f32> = left
                .iter()
                .zip(&right)
                .map(|(l, r)| (l + r) * 0.5)
                .collect();
            let gain = db(tone_amplitude(&sum, freq, SR) / 0.25);
            worst = worst.max(gain.abs());
            assert!(gain.abs() <= 0.6, "{name}: {gain:.2} dB at {freq} Hz");
        }
    }
    eprintln!("cross mono sum, worst: {worst:.2} dB");
}

#[test]
fn loud_compresses_bass_cleanly() {
    let mut loud = LoudnessProcessor::new(
        SR as f32,
        LoudnessParams {
            amount: 0.4,
            ceiling_db: -1.0,
            mix: 1.0,
            release_ms: 50.0,
            limiter: true,
            bypass: false,
        },
    );
    let n = SR as usize;
    let out: Vec<f32> = sine(50.0, 10f64.powf(-6.0 / 20.0), 2 * n)
        .map(|x| loud.process_stereo(x, x).0)
        .skip(n)
        .collect();
    let thd = db(harmonic_sum(&out, 50.0, 2..10) / tone_amplitude(&out, 50.0, SR));
    eprintln!("loud THD at 50 Hz, -6 dBFS: {thd:.1} dB");
    assert!(thd < -60.0, "{thd:.1} dB");
}

#[test]
fn loud_holds_true_peak_ceiling() {
    let ceiling_db = -1.0;
    let mut worst = f64::NEG_INFINITY;
    for freq in [12000.0, 9600.0, 8000.0, 6000.0, 1000.0] {
        for phase_deg in [0.0, 15.0, 30.0, 45.0, 60.0, 75.0] {
            let mut loud = LoudnessProcessor::new(
                SR as f32,
                LoudnessParams {
                    amount: 0.0,
                    ceiling_db: ceiling_db as f32,
                    mix: 1.0,
                    release_ms: 50.0,
                    limiter: true,
                    bypass: false,
                },
            );
            let phase = phase_deg / 360.0 * TAU;
            // 0.1 s holds whole periods of every test tone.
            let n = SR as usize / 10;
            let settle = SR as usize / 2;
            let out: Vec<f32> = (0..settle + n)
                .map(|i| {
                    let x = (2.0 * (TAU * freq * i as f64 / SR + phase).sin()) as f32;
                    loud.process_stereo(x, x).0
                })
                .skip(settle)
                .collect();
            // A steady sine's true peak is its amplitude; the residual check
            // proves the output is that sine.
            let (amplitude, out_phase) = tone(&out, freq, SR);
            let residual = out
                .iter()
                .enumerate()
                .map(|(i, &y)| {
                    let fit = amplitude * (TAU * freq * i as f64 / SR + out_phase).sin();
                    (f64::from(y) - fit).powi(2)
                })
                .sum::<f64>()
                / n as f64;
            assert!(
                residual.sqrt() < amplitude * 1e-3,
                "{freq} Hz: not a clean sine"
            );
            let over = db(amplitude) - ceiling_db;
            worst = worst.max(over);
            assert!(over <= 0.1, "{freq} Hz at {phase_deg}°: {over:.3} dB over");
        }
    }
    eprintln!("loud true peak, worst: {worst:+.3} dB re ceiling");
}

/// Hostile samples and what every module takes each for: NaN and ±Inf are
/// silence, anything else clamps to ±`INPUT_LIMIT`.
const HOSTILE: [(f32, f32); 4] = [
    (10.0, 10.0),
    (f32::NAN, 0.0),
    (f32::INFINITY, 0.0),
    (f32::MAX, INPUT_LIMIT),
];

/// A 0.5 sine with `value`, alternating in sign, in every third sample.
fn laced(value: f32) -> impl Iterator<Item = f32> {
    (0..4800).map(move |i| match (i % 3, i % 2) {
        (0, 0) => value,
        (0, _) => -value,
        _ => (0.5 * (TAU * 440.0 * f64::from(i) / SR).sin()) as f32,
    })
}

type Stereo = Box<dyn FnMut(f32, f32) -> (f32, f32)>;
type NewStereo = fn() -> Stereo;

/// A module that processes a frame in place, as a [`Stereo`].
fn framed(mut process: impl FnMut(&mut [f32; 2]) + 'static) -> Stereo {
    Box::new(move |l, r| {
        let mut frame = [l, r];
        process(&mut frame);
        (frame[0], frame[1])
    })
}

/// Every module, at settings that run all of its processing.
fn stereo_modules() -> [(&'static str, NewStereo); 6] {
    [
        ("bass", || {
            let params = BassEnhancerParams {
                drive: 1.0,
                mix: 1.0,
                cut_dry_lows: 1.0,
                ..BassEnhancerParams::default()
            };
            let mut bass = BassEnhancer::new(SR as f32, params);
            framed(move |frame| bass.process_frame(frame))
        }),
        ("clarity", || {
            let params = ClarityParams {
                drive: 1.0,
                mix: 1.0,
                ..ClarityParams::default()
            };
            let mut clarity = ClarityProcessor::new(SR as f32, params);
            framed(move |frame| clarity.process_frame(frame))
        }),
        ("space", || {
            let params = SpaceParams {
                width: 2.0,
                ..SpaceParams::default()
            };
            let mut space = SpaceProcessor::new(SR as f32, params);
            Box::new(move |l, r| space.process_stereo(l, r))
        }),
        ("cross", || {
            let params = CrossfeedParams {
                amount: 1.0,
                ..CrossfeedParams::default()
            };
            let mut cross = CrossfeedProcessor::new(SR as f32, params);
            Box::new(move |l, r| cross.process_stereo(l, r))
        }),
        ("eq", || {
            let mut eq = EqProcessor::new(SR as f32, [12.0, -12.0, 12.0, -12.0, 12.0, -12.0]);
            Box::new(move |l, r| eq.process_stereo(l, r))
        }),
        ("loud", || {
            let params = LoudnessParams {
                amount: 1.0,
                ..LoudnessParams::default()
            };
            let mut loud = LoudnessProcessor::new(SR as f32, params);
            Box::new(move |l, r| loud.process_stereo(l, r))
        }),
    ]
}

#[test]
fn hostile_input_acts_as_sanitized() {
    for (name, module) in stereo_modules() {
        for (value, sanitized) in HOSTILE {
            let (mut hostile, mut clean) = (module(), module());
            for (i, (x, y)) in laced(value).zip(laced(sanitized)).enumerate() {
                let out = hostile(x, -x);
                assert!(
                    out.0.is_finite() && out.1.is_finite(),
                    "{name} with {value}, sample {i}: {out:?}"
                );
                assert_eq!(out, clean(y, -y), "{name} with {value}, sample {i}");
            }
        }
    }
}

/// The measure itself: a tone of amplitude 0.5 reads 0.5 at DC, inside the
/// band and at Nyquist, where no negative frequency doubles it.
#[test]
fn tone_reads_amplitude_at_band_edges() {
    let rate = 48_000.0;
    let nyquist: Vec<f32> = (0..64)
        .map(|n| if n % 2 == 0 { 0.5 } else { -0.5 })
        .collect();
    let dc = vec![0.5_f32; 64];
    let inside: Vec<f32> = (0..64)
        .map(|n| (0.5 * (std::f64::consts::TAU * 6000.0 * f64::from(n) / rate).sin()) as f32)
        .collect();
    for (signal, freq) in [(nyquist, rate / 2.0), (dc, 0.0), (inside, 6000.0)] {
        let amplitude = bigsound_qa::tone_amplitude(&signal, freq, rate);
        assert!((amplitude - 0.5).abs() < 1e-6, "{freq} Hz: {amplitude}");
    }
}
