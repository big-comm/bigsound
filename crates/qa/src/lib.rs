//! Offline full-chain harness of the Rust modules; the HRTF stage runs in
//! PipeWire and is left out. Does not connect to the user's audio server.
use big_bass::control::Control;
use big_bass::{BassEnhancer, BassEnhancerParams};
use big_clarity::{ClarityParams, ClarityProcessor};
use big_cross::{CrossfeedParams, CrossfeedProcessor};
use big_eq::EqProcessor;
use big_loud::{LoudnessParams, LoudnessProcessor};
use big_space::{SpaceParams, SpaceProcessor};
use std::collections::HashMap;

pub struct Chain {
    bass: BassEnhancer<2>,
    clarity: ClarityProcessor<2>,
    space: SpaceProcessor,
    cross: CrossfeedProcessor,
    eq: EqProcessor,
    loud: LoudnessProcessor,
}

impl Chain {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            bass: BassEnhancer::new(sample_rate, BassEnhancerParams::default()),
            clarity: ClarityProcessor::new(sample_rate, ClarityParams::default()),
            space: SpaceProcessor::new(sample_rate, SpaceParams::default()),
            cross: CrossfeedProcessor::new(sample_rate, CrossfeedParams::default()),
            eq: EqProcessor::new(sample_rate, [0.0; big_eq::BANDS]),
            loud: LoudnessProcessor::new(sample_rate, LoudnessParams::default()),
        }
    }

    /// Sets every module to the controls in `p`, by their public
    /// names; a control `p` lacks takes its default.
    pub fn apply(&mut self, p: &HashMap<String, f32>) {
        let get =
            |key: &str, control: Control| p.get(key).copied().unwrap_or(control.default as f32);
        self.bass.set_params(BassEnhancerParams {
            target_freq: get("bigbass:target_freq", big_bass::TARGET_FREQ),
            drive: get("bigbass:drive", big_bass::DRIVE),
            mix: get("bigbass:mix", big_bass::MIX),
            cut_dry_lows: get("bigbass:cut_dry_lows", big_bass::CUT_DRY_LOWS),
            loudness_db: get("bigbass:loudness_db", big_bass::LOUDNESS_DB),
            bypass: false,
        });
        self.clarity.set_params(ClarityParams {
            target_freq: get("bigclarity:target_freq", big_clarity::TARGET_FREQ),
            drive: get("bigclarity:drive", big_clarity::DRIVE),
            mix: get("bigclarity:mix", big_clarity::MIX),
            bypass: false,
        });
        self.space.set_params(SpaceParams {
            width: get("bigspace:width", big_space::WIDTH),
            bass_keep_hz: get("bigspace:bass_keep_hz", big_space::BASS_KEEP_HZ),
            mix: get("bigspace:mix", big_space::MIX),
            bypass: false,
        });
        self.cross.set_params(CrossfeedParams {
            amount: get("bigcross:amount", big_cross::AMOUNT),
            cutoff_hz: get("bigcross:cutoff_hz", big_cross::CUTOFF_HZ),
            delay_us: get("bigcross:delay_us", big_cross::DELAY_US),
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
            .map(|key| get(key, big_eq::GAIN_DB)),
        );
        self.loud.set_params(LoudnessParams {
            amount: get("bigloud:amount", big_loud::AMOUNT),
            ceiling_db: get("bigloud:ceiling_db", big_loud::CEILING_DB),
            mix: get("bigloud:mix", big_loud::MIX),
            release_ms: get("bigloud:release_ms", big_loud::RELEASE_MS),
            limiter: get("bigloud:limiter", big_loud::LIMITER) > 0.5,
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
/// ceiling, or with the limiter off the ±16 every module clamps its input
/// to, raised by the most BigLoud's compressor lifts a sudden peak.
pub fn output_bound(params: &HashMap<String, f32>) -> f32 {
    if limiter_on(params) {
        return 10.0_f32.powf(params["bigloud:ceiling_db"] / 20.0);
    }
    let get =
        |key: &str, control: Control| params.get(key).copied().unwrap_or(control.default as f32);
    let loud = LoudnessParams {
        amount: get("bigloud:amount", big_loud::AMOUNT),
        ceiling_db: get("bigloud:ceiling_db", big_loud::CEILING_DB),
        ..LoudnessParams::default()
    };
    big_bass::biquad::INPUT_LIMIT * loud.largest_gain()
}

/// Every profile bigsound-core ships, by file name order.
///
/// # Panics
///
/// When the profile folder or one of its files cannot be read as JSON.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: the profiles the repository holds, for tests"
)]
pub fn bundled_profiles() -> Vec<(String, HashMap<String, f32>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/data/profiles");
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
    (f64::from(*seed) / f64::from(u32::MAX) * 2.0 - 1.0) as f32
}

/// Amplitude and phase (radians, relative to a sine starting at sample 0)
/// of the `freq` component of `signal`. Exact when the signal holds a
/// whole number of periods of every component (coherent sampling).
pub fn tone(signal: &[f32], freq: f64, sample_rate: f64) -> (f64, f64) {
    let w = std::f64::consts::TAU * freq / sample_rate;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &x) in signal.iter().enumerate() {
        let (s, c) = (w * n as f64).sin_cos();
        re += f64::from(x) * c;
        im += f64::from(x) * s;
    }
    // DC and Nyquist have no negative-frequency twin to fold in.
    let scale = if freq == 0.0 || 2.0 * freq == sample_rate {
        1.0
    } else {
        2.0
    };
    (scale * re.hypot(im) / signal.len() as f64, re.atan2(im))
}

pub fn tone_amplitude(signal: &[f32], freq: f64, sample_rate: f64) -> f64 {
    tone(signal, freq, sample_rate).0
}

pub fn db(x: f64) -> f64 {
    20.0 * x.log10()
}
