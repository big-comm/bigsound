// allow-noisy-log: acceptance tests report what they measure.

use bigsound_qa::{bundled_profiles, db, output_bound, stimulus, tone_amplitude, Chain};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}
struct CountingAllocator;
// SAFETY: every call forwards to `System` with the caller's arguments.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACK.with(|track| {
            if track.get() {
                ALLOCATIONS.with(|n| n.set(n.get() + 1));
            }
        });
        // SAFETY: the caller's `layout`, as `GlobalAlloc::alloc` requires.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: `p` came from `System` with `layout`, through `alloc`.
        unsafe { System.dealloc(p, layout) }
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        TRACK.with(|track| {
            if track.get() {
                ALLOCATIONS.with(|n| n.set(n.get() + 1));
            }
        });
        // SAFETY: `p` came from `System` with `layout`, through `alloc`.
        unsafe { System.realloc(p, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn profiles_hold_ceiling_at_every_rate() {
    let profiles = bundled_profiles();
    assert_eq!(profiles.len(), 6);
    for rate in [
        8000.0, 16000.0, 22050.0, 44100.0, 48000.0, 96000.0, 192000.0, 384000.0,
    ] {
        let mut chain = Chain::new(rate);
        for (name, params) in &profiles {
            chain.apply(params);
            chain.reset();
            let ceiling = output_bound(params);
            let mut seed = 0x13579bdf;
            for i in 0..16384 {
                let frame = match i % 4096 {
                    0 => [f32::NAN, f32::INFINITY],
                    1 => [f32::MAX, -f32::MAX],
                    2 => [f32::NEG_INFINITY, f32::NAN],
                    3..=511 => [0.0, 0.0],
                    512..=1023 => [1.5, -1.5],
                    _ => [stimulus(&mut seed) * 2.0, stimulus(&mut seed) * 2.0],
                };
                for out in chain.process(frame) {
                    assert!(
                        out.is_finite() && out.abs() <= ceiling + 2e-6,
                        "{name} at {rate}: {out} ceiling {ceiling}, frame {i}"
                    );
                }
            }
        }
    }
}

#[test]
fn processing_and_updates_never_allocate() {
    let mut chain = Chain::new(48000.0);
    let profiles = bundled_profiles();
    ALLOCATIONS.with(|n| n.set(0));
    TRACK.with(|n| n.set(true));
    let mut checksum = 0.0;
    for (_, params) in &profiles {
        chain.apply(params);
        for _ in 0..4096 {
            checksum += chain.process([0.2, -0.3])[0];
        }
        chain.reset();
    }
    TRACK.with(|n| n.set(false));
    let allocations = ALLOCATIONS.with(Cell::get);
    assert!(checksum.is_finite());
    assert_eq!(allocations, 0, "audio path allocated");
}

#[test]
fn malformed_controls_keep_output_finite() {
    let mut chain = Chain::new(48000.0);
    for invalid in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
    ] {
        let mut params = bundled_profiles()[0].1.clone();
        params.values_mut().for_each(|v| *v = invalid);
        chain.apply(&params);
        for _ in 0..4096 {
            assert!(chain.process([0.3, -0.2]).iter().all(|v| v.is_finite()));
        }
    }
}

#[test]
fn mono_content_remains_centred_with_every_profile() {
    let mut chain = Chain::new(48000.0);
    for (_, params) in bundled_profiles() {
        chain.reset();
        chain.apply(&params);
        let mut seed = 123;
        for _ in 0..8192 {
            let x = stimulus(&mut seed);
            let [l, r] = chain.process([x, x]);
            assert!((l - r).abs() < 1e-6);
        }
    }
}

#[test]
fn silence_after_noise_has_no_subnormals() {
    const RATE: usize = 48000;
    let bigsound = bundled_profiles()
        .into_iter()
        .find(|(name, _)| name == "BigSound")
        .expect("BigSound profile")
        .1;
    for clarity_mix in [None, Some(0.0)] {
        let mut params = bigsound.clone();
        if let Some(mix) = clarity_mix {
            params.insert("bigclarity:mix".into(), mix);
        }
        let mut chain = Chain::new(RATE as f32);
        chain.apply(&params);
        let mut seed = 99;
        let start = Instant::now();
        for _ in 0..RATE {
            chain.process([stimulus(&mut seed) * 0.5, stimulus(&mut seed) * 0.5]);
        }
        let noise = start.elapsed().as_secs_f64();
        let mut subnormal = 0;
        let start = Instant::now();
        for _ in 0..20 * RATE {
            for out in chain.process([0.0, 0.0]) {
                subnormal += usize::from(out.is_subnormal());
            }
        }
        let silence = start.elapsed().as_secs_f64() / 20.0;
        // Timing depends on the machine and build profile, so it is reported, not asserted.
        eprintln!(
            "clarity mix {clarity_mix:?}: silence/noise time {:.2}",
            silence / noise
        );
        assert_eq!(subnormal, 0, "clarity mix {clarity_mix:?}");
    }
}

#[test]
fn bigsound_profile_keeps_its_loudness() {
    let bigsound = bundled_profiles()
        .into_iter()
        .find(|(name, _)| name == "BigSound")
        .expect("BigSound profile")
        .1;
    // Gain of the profile for a 1 kHz sine, in dB, per input level, from
    // the curves the modules document. Of the stages before BigLoud only
    // BigBass's 2.5 dB loudness reaches 1 kHz. BigLoud at amount 0.4 and a
    // -1 dB ceiling: threshold -6 - 18 * 0.4 = -13.2 dB, ratio 3:1, a 6 dB
    // soft knee, makeup -1 + 13.2 * 2/3 = 7.8 dB. Its detector reads the
    // peak 1.5 dB low, and the makeup fades as the mean square (the peak
    // less 3 dB) falls from -40 to -50 dB. Every output stays under the
    // ceiling, so the limiter takes nothing.
    let expected_gain = |level: f64| {
        let peak = level + 2.5;
        let over = peak - 1.5 + 13.2;
        let slope = 1.0 - 1.0 / 3.0;
        let reduction = if over <= -3.0 {
            0.0
        } else if over >= 3.0 {
            over * slope
        } else {
            (over + 3.0).powi(2) / 12.0 * slope
        };
        let x = ((peak - 10.0 * 2f64.log10() + 50.0) / 10.0).clamp(0.0, 1.0);
        2.5 - reduction + 7.8 * x * x * (3.0 - 2.0 * x)
    };
    // The expander's range, under the threshold, in the knee, over it.
    for level in [-40.0, -20.0, -14.0, -8.0] {
        let expected = expected_gain(level);
        let mut chain = Chain::new(48000.0);
        chain.apply(&bigsound);
        let amplitude = 10f64.powf(level / 20.0);
        let out: Vec<f32> = (0..96000)
            .map(|n| {
                let x = (amplitude * (std::f64::consts::TAU * 1000.0 * n as f64 / 48000.0).sin())
                    as f32;
                chain.process([x, x])[0]
            })
            .skip(48000)
            .collect();
        let gain = db(tone_amplitude(&out, 1000.0, 48000.0) / amplitude);
        eprintln!("BigSound gain at {level} dBFS: {gain:.2} dB, curves {expected:.2} dB");
        assert!(
            (gain - expected).abs() <= 0.05,
            "{level} dBFS: {gain:.2} dB, curves {expected:.2} dB"
        );
    }
}

#[test]
fn profile_switch_ramps_without_steps() {
    let profiles = bundled_profiles();
    let get = |name: &str| &profiles.iter().find(|(n, _)| n == name).expect(name).1;
    let (quiet, loud) = (get("Studio Reference"), get("Laptop Speaker"));
    // A 100 Hz sine changes by at most this much between samples, times the gain.
    let input = |n: usize| 0.1 * (std::f32::consts::TAU * 100.0 * n as f32 / 48000.0).sin();
    let largest_step = |switching: bool| {
        let mut chain = Chain::new(48000.0);
        chain.apply(loud);
        chain.reset();
        let mut previous = 0.0_f32;
        let mut largest = 0.0_f32;
        for n in 0..96000 {
            if switching && n % 12000 == 0 {
                chain.apply(if n % 24000 == 0 { quiet } else { loud });
            }
            let out = chain.process([input(n), input(n)])[0];
            if n > 4800 {
                largest = largest.max((out - previous).abs());
            }
            previous = out;
        }
        largest
    };
    let steady = largest_step(false);
    let switching = largest_step(true);
    assert!(switching <= steady * 1.5, "{switching} vs steady {steady}");
}

#[test]
fn studio_reference_passes_a_hot_master_unchanged() {
    let profiles = bundled_profiles();
    let studio = &profiles
        .iter()
        .find(|(name, _)| name == "Studio Reference")
        .expect("Studio Reference profile")
        .1;
    let mut chain = Chain::new(48000.0);
    chain.apply(studio);
    chain.reset();
    // Noise clipped at full scale, true peaks above 0 dBFS.
    let mut seed = 0x2468_ace1;
    let input: Vec<[f32; 2]> = (0..96000)
        .map(|_| [stimulus(&mut seed) * 1.4, stimulus(&mut seed) * 1.4].map(|x| x.clamp(-1.0, 1.0)))
        .collect();
    let output: Vec<[f32; 2]> = input.iter().map(|&frame| chain.process(frame)).collect();
    let lag = output
        .iter()
        .position(|frame| frame != &[0.0, 0.0])
        .expect("output");
    let delayed = &output[lag..];
    assert!(lag < 256, "latency {lag}");
    for (i, (x, y)) in input.iter().zip(delayed).enumerate() {
        assert_eq!(x.map(f32::to_bits), y.map(f32::to_bits), "frame {i}");
    }
}

/// Every control [`Chain::apply`] reads but the limiter switch, with the
/// range its module accepts.
const RANGES: [(&str, f32, f32); 23] = [
    ("bigbass:target_freq", 40.0, 300.0),
    ("bigbass:drive", 0.0, 1.0),
    ("bigbass:mix", 0.0, 1.0),
    ("bigbass:cut_dry_lows", 0.0, 1.0),
    ("bigbass:loudness_db", -12.0, 12.0),
    ("bigclarity:target_freq", 1500.0, 8000.0),
    ("bigclarity:drive", 0.0, 1.0),
    ("bigclarity:mix", 0.0, 1.0),
    ("bigspace:width", 0.0, 2.0),
    ("bigspace:bass_keep_hz", 40.0, 400.0),
    ("bigspace:mix", 0.0, 1.0),
    ("bigcross:amount", 0.0, 1.0),
    ("bigcross:cutoff_hz", 400.0, 1500.0),
    ("bigcross:delay_us", 0.0, 300.0),
    ("bigeq:low", -12.0, 12.0),
    ("bigeq:300", -12.0, 12.0),
    ("bigeq:1k", -12.0, 12.0),
    ("bigeq:3k", -12.0, 12.0),
    ("bigeq:6k", -12.0, 12.0),
    ("bigeq:high", -12.0, 12.0),
    ("bigloud:amount", 0.0, 1.0),
    ("bigloud:ceiling_db", -12.0, 0.0),
    ("bigloud:mix", 0.0, 1.0),
];

/// A setting in `low..=high`: each end a quarter of the time, otherwise
/// uniform between them.
fn draw(seed: &mut u32, low: f32, high: f32) -> f32 {
    match stimulus(seed) {
        pick if pick < -0.5 => low,
        pick if pick > 0.5 => high,
        pick => low + (high - low) * (pick + 0.5),
    }
}

#[test]
fn random_settings_stay_bounded() {
    let mut seed = 0x5eed_1234;
    let mut limiter_off_compressing = 0;
    for rate in [8000.0, 48000.0, 384000.0] {
        let mut chain = Chain::new(rate);
        let mut previous_bound = 0.0_f32;
        for round in 0..40 {
            let mut params: HashMap<String, f32> = RANGES
                .iter()
                .map(|&(key, low, high)| (key.to_owned(), draw(&mut seed, low, high)))
                .collect();
            params.insert("bigloud:release_ms".into(), draw(&mut seed, 5.0, 200.0));
            let limiter = round % 2 == 0;
            params.insert("bigloud:limiter".into(), if limiter { 1.0 } else { 0.0 });
            limiter_off_compressing += usize::from(!limiter && params["bigloud:amount"] > 0.0);
            chain.apply(&params);
            // Half the rounds start settled, half ramp from the last round's
            // settings, under the looser of the two bounds.
            let bound = if round % 4 < 2 {
                chain.reset();
                output_bound(&params)
            } else {
                output_bound(&params).max(previous_bound)
            };
            previous_bound = output_bound(&params);
            for i in 0..2048 {
                let stages =
                    chain.process_stages([stimulus(&mut seed) * 2.0, stimulus(&mut seed) * 2.0]);
                assert!(
                    stages.iter().flatten().all(|x| x.is_finite()),
                    "{rate} Hz, round {round}, frame {i}: {stages:?} with {params:?}"
                );
                assert!(
                    stages[5].iter().all(|x| x.abs() <= bound + 2e-6),
                    "{rate} Hz, round {round}, frame {i}: {:?} over {bound} with {params:?}",
                    stages[5]
                );
            }
        }
    }
    assert!(limiter_off_compressing > 0);
}
