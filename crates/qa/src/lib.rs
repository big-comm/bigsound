//! Offline full-chain harness of the Rust modules; the HRTF stage runs in
//! PipeWire and is left out. Does not connect to the user's audio server.
use big_bass::{BassEnhancer, BassEnhancerParams};
use big_clarity::{ClarityParams, ClarityProcessor};
use big_cross::{CrossfeedParams, CrossfeedProcessor};
use big_eq::EqProcessor;
use big_loud::{LoudnessParams, LoudnessProcessor};
use big_space::{SpaceParams, SpaceProcessor};
use std::collections::HashMap;

pub struct Chain {
    bass: BassEnhancer,
    clarity: ClarityProcessor,
    space: SpaceProcessor,
    cross: CrossfeedProcessor,
    eq: EqProcessor,
    loud: LoudnessProcessor,
}

impl Chain {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            bass: BassEnhancer::new(2, sample_rate, BassEnhancerParams::default()),
            clarity: ClarityProcessor::new(2, sample_rate, ClarityParams::default()),
            space: SpaceProcessor::new(sample_rate, SpaceParams::default()),
            cross: CrossfeedProcessor::new(sample_rate, CrossfeedParams::default()),
            eq: EqProcessor::new(sample_rate, [0.0; big_eq::BANDS]),
            loud: LoudnessProcessor::new(sample_rate, LoudnessParams::default()),
        }
    }

    pub fn apply(&mut self, p: &HashMap<String, f32>) {
        let get = |key: &str, default| p.get(key).copied().unwrap_or(default);
        self.bass.set_params(BassEnhancerParams {
            target_freq: get("bigbass:target_freq", 90.0),
            drive: get("bigbass:drive", 0.45),
            mix: get("bigbass:mix", 0.35),
            cut_dry_lows: get("bigbass:cut_dry_lows", 0.0),
            loudness_db: get("bigbass:loudness_db", 2.5),
            bypass: false,
        });
        self.clarity.set_params(ClarityParams {
            target_freq: get("bigclarity:target_freq", 4000.0),
            drive: get("bigclarity:drive", 0.3),
            mix: get("bigclarity:mix", 0.2),
            bypass: false,
        });
        self.space.set_params(SpaceParams {
            width: get("bigspace:width", 1.2),
            bass_keep_hz: get("bigspace:bass_keep_hz", 150.0),
            mix: get("bigspace:mix", 1.0),
            bypass: false,
        });
        self.cross.set_params(CrossfeedParams {
            amount: get("bigcross:amount", 0.3),
            cutoff_hz: get("bigcross:cutoff_hz", 700.0),
            delay_us: get("bigcross:delay_us", 53.0),
            bypass: false,
        });
        self.eq.set_gains(
            [
                "bigeq:low",
                "bigeq:300",
                "bigeq:1k",
                "bigeq:3k",
                "bigeq:6k",
                "bigeq:high",
            ]
            .map(|key| get(key, 0.0)),
        );
        self.loud.set_params(LoudnessParams {
            amount: get("bigloud:amount", 0.4),
            ceiling_db: get("bigloud:ceiling_db", -1.0),
            mix: get("bigloud:mix", 1.0),
            release_ms: get("bigloud:release_ms", 50.0),
            limiter: get("bigloud:limiter", 1.0) > 0.5,
            bypass: false,
        });
    }

    pub fn reset(&mut self) {
        self.bass.reset();
        self.clarity.reset();
        self.space.reset();
        self.cross.reset();
        self.eq.reset();
        self.loud.reset();
    }

    pub fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        self.process_stages(frame)[5]
    }

    /// The output of each stage for `frame`, in chain order: bass, clarity,
    /// space, cross, eq, loud.
    pub fn process_stages(&mut self, frame: [f32; 2]) -> [[f32; 2]; 6] {
        let mut bass = frame;
        self.bass.process_frame(&mut bass);
        let mut clarity = bass;
        self.clarity.process_frame(&mut clarity);
        let space: [f32; 2] = self.space.process_stereo(clarity[0], clarity[1]).into();
        let cross: [f32; 2] = self.cross.process_stereo(space[0], space[1]).into();
        let eq: [f32; 2] = self.eq.process_stereo(cross[0], cross[1]).into();
        let loud = self.loud.process_stereo(eq[0], eq[1]).into();
        [bass, clarity, space, cross, eq, loud]
    }
}

pub fn limiter_on(params: &HashMap<String, f32>) -> bool {
    params.get("bigloud:limiter").is_none_or(|&on| on > 0.5)
}

/// The largest sample `params` let through once settled: the limiter's
/// ceiling, or with the limiter off the ±16 every module clamps its input to.
pub fn output_bound(params: &HashMap<String, f32>) -> f32 {
    if limiter_on(params) {
        10.0_f32.powf(params["bigloud:ceiling_db"] / 20.0)
    } else {
        big_bass::biquad::INPUT_LIMIT
    }
}

pub fn bundled_profiles() -> Vec<(String, HashMap<String, f32>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../daemon/data/profiles");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("profile directory")
        .map(|p| p.expect("profile path").path())
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let profile: serde_json::Value =
                serde_json::from_slice(&std::fs::read(p).expect("read profile"))
                    .expect("valid JSON");
            let name = profile["name"].as_str().expect("profile name").to_owned();
            let params =
                serde_json::from_value(profile["params"].clone()).expect("numeric parameters");
            (name, params)
        })
        .collect()
}

/// Deterministic broadband stimulus: no RNG dependency or allocation.
pub fn stimulus(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed as f64 / u32::MAX as f64 * 2.0 - 1.0) as f32
}

/// Amplitude and phase (radians, relative to a sine starting at sample 0)
/// of the `freq` component of `signal`. Exact when the signal holds a
/// whole number of periods of every component (coherent sampling).
pub fn tone(signal: &[f32], freq: f64, sample_rate: f64) -> (f64, f64) {
    let w = std::f64::consts::TAU * freq / sample_rate;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &x) in signal.iter().enumerate() {
        let (s, c) = (w * n as f64).sin_cos();
        re += x as f64 * c;
        im += x as f64 * s;
    }
    let scale = if freq == 0.0 { 1.0 } else { 2.0 };
    (scale * re.hypot(im) / signal.len() as f64, re.atan2(im))
}

pub fn tone_amplitude(signal: &[f32], freq: f64, sample_rate: f64) -> f64 {
    tone(signal, freq, sample_rate).0
}

pub fn db(x: f64) -> f64 {
    20.0 * x.log10()
}
