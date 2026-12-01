//! Offline BigBass over a WAV file, for A/B listening while tuning the DSP;
//! `scripts/ab-listen.sh` plays the results one after another. The output
//! is 32-bit float, through a soft-knee limiter that the realtime chain
//! does not have (BigLoud limits there).
//!
//! ```text
//! cargo run --release -p big-bass --example big-bass-cli -- -i in.wav -o out.wav
//! ```

use anyhow::{Context, bail};
use big_bass::{BassEnhancer, BassEnhancerParams};
use clap::Parser;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(
    name = "big-bass-cli",
    about = "BigBass: psychoacoustic bass enhancement (offline WAV processor)"
)]
struct Cli {
    /// Input WAV file
    #[arg(short, long)]
    input: PathBuf,

    /// Output WAV file (will be written as 32-bit float)
    #[arg(short, long)]
    output: PathBuf,

    /// Lower edge of the band the speaker can't reproduce, in Hz.
    /// Laptop speaker ≈ 150-180. Bookshelf ≈ 80-100.
    #[arg(long, default_value_t = 100.0)]
    target: f32,

    /// Harmonic level (0..=100), 1× to 10×
    #[arg(long, default_value_t = 60.0)]
    drive: f32,

    /// Mix amount of synthesized harmonics (0..=100)
    #[arg(long, default_value_t = 50.0)]
    mix: f32,

    /// High-pass the dry signal at `--target` to remove un-reproducible lows
    #[arg(long)]
    cut_dry_lows: bool,

    /// Make-up gain in dB (-12..=+12). Positive values raise perceived
    /// loudness; the soft-knee limiter below keeps the WAV in range.
    #[arg(long, default_value_t = 4.0)]
    loudness: f32,

    /// Bypass: copy input straight through (sanity check)
    #[arg(long)]
    bypass: bool,
}

impl Cli {
    /// The enhancer parameters, or the first option out of its range.
    fn params(&self) -> anyhow::Result<BassEnhancerParams> {
        if !(0.0..=100.0).contains(&self.drive) {
            bail!("--drive must be in 0..=100");
        }
        if !(0.0..=100.0).contains(&self.mix) {
            bail!("--mix must be in 0..=100");
        }
        let target = big_bass::TARGET_FREQ;
        if !(target.min..=target.max).contains(&f64::from(self.target)) {
            bail!("--target must be in {}..={} Hz", target.min, target.max);
        }
        if !(-12.0..=12.0).contains(&self.loudness) {
            bail!("--loudness must be in -12..=+12 dB");
        }
        Ok(BassEnhancerParams {
            target_freq: self.target,
            drive: self.drive / 100.0,
            mix: self.mix / 100.0,
            cut_dry_lows: if self.cut_dry_lows { 1.0 } else { 0.0 },
            loudness_db: self.loudness,
            bypass: self.bypass,
        })
    }
}

/// The interleaved samples of a float or integer WAV, scaled to ±1.
fn read_wav(path: &Path) -> anyhow::Result<(WavSpec, Vec<f32>)> {
    let mut reader =
        WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = reader.spec();
    let samples = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .context("reading float samples")?,
        (SampleFormat::Int, bps) if bps <= 32 => {
            let scale = 1.0 / ((1i64 << (bps - 1)) as f32);
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
                .context("reading int samples")?
        }
        (fmt, bps) => bail!("unsupported WAV format: {:?} @ {} bits", fmt, bps),
    };
    Ok((spec, samples))
}

/// Soft-knee limiter: only touches samples that would otherwise clip.
/// Below -1.4 dBFS (|x| ≤ 0.85) the signal passes untouched, so the
/// unprocessed bulk of the track does not pick up extra distortion.
/// Above the knee, a tanh-shaped curve compresses smoothly into the
/// [-1, 1] ceiling.
fn soft_clip(samples: &mut [f32]) {
    const THRESHOLD: f32 = 0.85;
    const HEADROOM: f32 = 1.0 - THRESHOLD;
    for s in samples {
        let abs = s.abs();
        if abs > THRESHOLD {
            let over = (abs - THRESHOLD) / HEADROOM;
            *s = s.signum() * (THRESHOLD + HEADROOM * over.tanh());
        }
    }
}

fn write_wav(path: &Path, spec: WavSpec, samples: &[f32]) -> anyhow::Result<()> {
    let out_spec = WavSpec {
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
        ..spec
    };
    let mut writer = WavWriter::create(path, out_spec)
        .with_context(|| format!("creating {}", path.display()))?;
    for s in samples {
        writer.write_sample(*s)?;
    }
    writer.finalize()?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let params = cli.params()?;
    let (spec, mut samples) = read_wav(&cli.input)?;
    // hound refuses a file with zero channels.
    let channels = usize::from(spec.channels);
    let rate = spec.sample_rate as f32;
    if !big_bass::SAMPLE_RATES.contains(&rate) {
        bail!(
            "{} Hz is outside the {}..={} Hz the enhancer takes",
            spec.sample_rate,
            big_bass::SAMPLE_RATES.start(),
            big_bass::SAMPLE_RATES.end()
        );
    }

    // Bypass copies the input as it is, unclamped.
    if !params.bypass {
        // One enhancer per channel: any channel count, each as the plugin runs it.
        let mut enhancers: Vec<BassEnhancer<1>> = (0..channels)
            .map(|_| BassEnhancer::new(rate, params))
            .collect();
        for frame in samples.chunks_exact_mut(channels) {
            for (enhancer, sample) in enhancers.iter_mut().zip(frame) {
                let mut lane = [*sample];
                enhancer.process_frame(&mut lane);
                *sample = lane[0];
            }
        }
        soft_clip(&mut samples);
    }
    write_wav(&cli.output, spec, &samples)?;

    println!(
        "wrote {} frames ({} ch @ {} Hz) → {}\n  target={:.0} Hz · drive={:.0}% · mix={:.0}% · cut_dry={} · bypass={}",
        samples.len() / channels,
        channels,
        spec.sample_rate,
        cli.output.display(),
        cli.target,
        cli.drive,
        cli.mix,
        cli.cut_dry_lows,
        cli.bypass,
    );
    Ok(())
}
