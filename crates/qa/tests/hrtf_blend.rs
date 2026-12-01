//! The HRTF stage's blend of the dry path with the shipped impulse response
//! sets, as the graph plays it: the dry path delayed by
//! [`hrtf::DRY_DELAY`] samples, the gains of [`hrtf::blend_gains`]. Every
//! set of `data/hrir`, both heads and every angle of the grid.

use big_bass::control::hrtf;
use std::f64::consts::PI;
use std::path::Path;

const RATE: f64 = 48000.0;
const FFT: usize = 1 << 14;
const BINS: usize = FFT / 2 + 1;
const SHARES: [f64; 3] = [0.25, 0.5, 0.75];

#[derive(Clone, Copy)]
struct Complex(f64, f64);

impl Complex {
    fn add(self, o: Self) -> Self {
        Complex(self.0 + o.0, self.1 + o.1)
    }
    fn sub(self, o: Self) -> Self {
        Complex(self.0 - o.0, self.1 - o.1)
    }
    fn mul(self, o: Self) -> Self {
        Complex(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn scale(self, k: f64) -> Self {
        Complex(self.0 * k, self.1 * k)
    }
    fn power(self) -> f64 {
        self.0 * self.0 + self.1 * self.1
    }
}

/// The first [`BINS`] bins of the [`FFT`]-point transform of `x`, padded
/// with zeros: iterative radix-2 decimation in time.
fn spectrum(x: &[f64]) -> Vec<Complex> {
    let bits = FFT.trailing_zeros();
    let mut a = vec![Complex(0.0, 0.0); FFT];
    for (k, &v) in x.iter().enumerate().take(FFT) {
        a[k.reverse_bits() >> (usize::BITS - bits)] = Complex(v, 0.0);
    }
    let mut len = 2;
    while len <= FFT {
        let angle = -2.0 * PI / len as f64;
        for start in (0..FFT).step_by(len) {
            for k in 0..len / 2 {
                let w = Complex((angle * k as f64).cos(), (angle * k as f64).sin());
                let (even, odd) = (a[start + k], a[start + k + len / 2].mul(w));
                a[start + k] = even.add(odd);
                a[start + k + len / 2] = even.sub(odd);
            }
        }
        len *= 2;
    }
    a.truncate(BINS);
    a
}

fn frequency(k: usize) -> f64 {
    k as f64 * RATE / FFT as f64
}

/// Mean power over the 1/3-octave band centered on each bin, as
/// `scripts/make-hrir.py` smooths.
fn third_octave(power: &[f64]) -> Vec<f64> {
    let mut cumulative = vec![0.0; power.len() + 1];
    for (k, p) in power.iter().enumerate() {
        cumulative[k + 1] = cumulative[k] + p;
    }
    let step = frequency(1);
    let (below, above) = (2f64.powf(-1.0 / 6.0), 2f64.powf(1.0 / 6.0));
    (0..power.len())
        .map(|k| {
            let f = frequency(k);
            let low = ((f * below / step).floor() as usize).min(power.len() - 1);
            let high = ((f * above / step).ceil() as usize).clamp(low + 1, power.len());
            (cumulative[high] - cumulative[low]) / (high - low) as f64
        })
        .collect()
}

/// The pink-noise power of a response: its 1/3-octave power averaged over
/// the 31 bands from 20 Hz to 20 kHz.
fn pink(power: &[f64]) -> f64 {
    let smoothed = third_octave(power);
    let centers: Vec<usize> = (-17..14)
        .map(|k| {
            let center = 1000.0 * 2f64.powf(f64::from(k) / 3.0);
            (center / frequency(1)).round() as usize
        })
        .collect();
    centers.iter().map(|&k| smoothed[k]).sum::<f64>() / centers.len() as f64
}

/// One ear's response to mono or side input: the set's path from the
/// speaker on its side (direct) and from the other one (cross), and their
/// sum or difference (`set`).
struct Ear {
    direct: Vec<Complex>,
    cross: Vec<Complex>,
    set: Vec<Complex>,
}

/// The four ears' responses of a shipped set: left and right ear, mono and
/// side input.
#[expect(
    clippy::disallowed_methods,
    reason = "the impulse responses the repository holds"
)]
fn ears(path: &Path) -> Vec<Ear> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let start = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("a data chunk")
        + 8;
    let mut channels: [Vec<f64>; 4] = Default::default();
    for (k, sample) in bytes[start..].as_chunks::<4>().0.iter().enumerate() {
        channels[k % 4].push(f64::from(f32::from_le_bytes(*sample)));
    }
    let [ll, rl, lr, rr] = channels.each_ref().map(|x| spectrum(x));
    let mut ears = Vec::new();
    for (direct, cross) in [(&ll, &rl), (&rr, &lr)] {
        for sign in [1.0, -1.0] {
            let set = direct
                .iter()
                .zip(cross)
                .map(|(d, c)| d.add(c.scale(sign)))
                .collect();
            ears.push(Ear {
                direct: direct.clone(),
                cross: cross.clone(),
                set,
            });
        }
    }
    ears
}

/// The dry path's response: [`hrtf::DRY_DELAY`] samples late.
fn dry() -> Vec<Complex> {
    (0..BINS)
        .map(|k| {
            let angle = -2.0 * PI * frequency(k) * hrtf::DRY_DELAY as f64 / RATE;
            Complex(angle.cos(), angle.sin())
        })
        .collect()
}

/// The shipped sets of `voicing`, by file name.
fn sets(voicing: &str) -> Vec<(String, Vec<Ear>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/hrir");
    let mut sets: Vec<(String, Vec<Ear>)> = std::fs::read_dir(&dir)
        .expect("data/hrir is readable")
        .map(|entry| entry.expect("data/hrir lists its files").path())
        .filter(|path| {
            let name = path
                .file_name()
                .expect("a listed file has a name")
                .to_string_lossy();
            name.contains("-az") && name.ends_with(&format!("-{voicing}.wav"))
        })
        .map(|path| {
            (
                path.file_name()
                    .expect("a listed file has a name")
                    .to_string_lossy()
                    .into_owned(),
                ears(&path),
            )
        })
        .collect();
    sets.sort_by(|a, b| a.0.cmp(&b.0));
    let angles = hrtf::AZIMUTHS.len() * hrtf::ELEVATIONS.len();
    assert_eq!(
        sets.len(),
        2 * angles,
        "{voicing} sets of both heads in {}",
        dir.display()
    );
    sets
}

fn db(power: f64) -> f64 {
    10.0 * power.log10()
}

/// The blend's pink-noise level, mono and side input and both ears
/// averaged, in dB re the dry path's.
fn level(ears: &[Ear], dry: &[Complex], gains: (f64, f64)) -> f64 {
    let powers = ears.iter().map(|ear| {
        let power: Vec<f64> = dry
            .iter()
            .zip(&ear.set)
            .map(|(d, h)| d.scale(gains.0).add(h.scale(gains.1)).power())
            .collect();
        pink(&power)
    });
    db(powers.sum::<f64>() / ears.len() as f64)
}

/// The constants of [`hrtf::blend_gains`] are those of the shipped sets:
/// their mean pink-noise power, and that of their product with the dry
/// path, mono and side input and both ears averaged. Within a fifth of a
/// percent, the constants' rounding.
#[test]
fn blend_constants_match_the_sets() {
    let dry = dry();
    for (voicing, constants) in [
        ("natural", hrtf::NATURAL),
        ("intense", hrtf::INTENSE),
        ("separated", hrtf::SEPARATED),
    ] {
        let sets = sets(voicing);
        let (mut power, mut cross) = (0.0, 0.0);
        for (_, ears) in &sets {
            for ear in ears {
                let products: Vec<f64> = dry
                    .iter()
                    .zip(&ear.set)
                    .map(|(d, h)| d.0 * h.0 + d.1 * h.1)
                    .collect();
                let powers: Vec<f64> = ear.set.iter().map(|h| h.power()).collect();
                power += pink(&powers);
                cross += pink(&products);
            }
        }
        let count = (sets.len() * 4) as f64;
        let (power, cross) = (power / count, cross / count);
        eprintln!(
            "{voicing}: power {power:.5} ({:+.3} dB), cross {cross:.5}",
            db(power)
        );
        assert!(
            (constants.power / power - 1.0).abs() < 2e-3,
            "{voicing} power {power}"
        );
        assert!(
            (constants.cross / cross - 1.0).abs() < 2e-3,
            "{voicing} cross {cross}"
        );
    }
}

/// At 25, 50 and 75 % the blend's level stays between the dry path's and
/// the set's: within half a decibel, the smallest broadband level change
/// a listener notices, as the constants are the mean of every set.
#[test]
fn blend_level_stays_between_endpoints() {
    const MARGIN_DB: f64 = 0.5;
    let dry = dry();
    for (voicing, constants) in [
        ("natural", hrtf::NATURAL),
        ("intense", hrtf::INTENSE),
        ("separated", hrtf::SEPARATED),
    ] {
        let mut worst = (0.0f64, String::new());
        for (name, ears) in sets(voicing) {
            let ends = [
                level(&ears, &dry, (1.0, 0.0)),
                level(&ears, &dry, (0.0, 1.0)),
            ];
            let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
            for share in SHARES {
                let blend = level(&ears, &dry, hrtf::blend_gains(&constants, share));
                let outside = (low - blend).max(blend - high);
                if outside > worst.0 {
                    worst = (
                        outside,
                        format!("{name} at {share}: {blend:+.2} dB, ends {low:+.2} to {high:+.2}"),
                    );
                }
            }
        }
        eprintln!(
            "{voicing}: furthest outside the endpoints {:.2} dB ({})",
            worst.0, worst.1
        );
        assert!(worst.0 <= MARGIN_DB, "{voicing}: {}", worst.1);
    }
}

/// The lowest 1/3-octave power of `total` against the power of `parts`
/// summed, 100 Hz to 10 kHz, in dB: how deep its parts cancel.
fn cancellation(total: &[Complex], parts: [&[Complex]; 2], gains: (f64, f64)) -> f64 {
    let blend: Vec<f64> = total.iter().map(|x| x.power()).collect();
    let summed: Vec<f64> = parts[0]
        .iter()
        .zip(parts[1])
        .map(|(a, b)| a.scale(gains.0).power() + b.scale(gains.1).power())
        .collect();
    let (blend, summed) = (third_octave(&blend), third_octave(&summed));
    (0..BINS)
        .filter(|&k| (100.0..=10000.0).contains(&frequency(k)))
        .map(|k| db(blend[k] / summed[k]))
        .fold(f64::INFINITY, f64::min)
}

/// The aligned blend at 25, 50 and 75 % cancels no deeper than the set
/// itself does: each ear's mono and side response is a sum of a direct and
/// a cross path, whose own cancellation, 1/3 octave from 100 Hz to 10 kHz,
/// bounds the blend's. Without its delay the dry path cancels up to 11 dB
/// deeper than that.
#[test]
fn aligned_blend_cancels_no_deeper_than_set() {
    let dry = dry();
    for (voicing, constants) in [
        ("natural", hrtf::NATURAL),
        ("intense", hrtf::INTENSE),
        ("separated", hrtf::SEPARATED),
    ] {
        let mut worst = (f64::INFINITY, String::new());
        for (name, ears) in sets(voicing) {
            for (index, ear) in ears.iter().enumerate() {
                let own = cancellation(&ear.set, [&ear.direct, &ear.cross], (1.0, 1.0));
                for share in SHARES {
                    let gains = hrtf::blend_gains(&constants, share);
                    let total: Vec<Complex> = dry
                        .iter()
                        .zip(&ear.set)
                        .map(|(d, h)| d.scale(gains.0).add(h.scale(gains.1)))
                        .collect();
                    let blend = cancellation(&total, [&dry, &ear.set], gains);
                    let input = if index % 2 == 0 { "mono" } else { "side" };
                    if blend - own < worst.0 {
                        worst = (
                            blend - own,
                            format!(
                                "{name} {input} at {share}: {blend:.1} dB, the set {own:.1} dB"
                            ),
                        );
                    }
                }
            }
        }
        eprintln!("{voicing}: least margin {:+.1} dB ({})", worst.0, worst.1);
        assert!(worst.0 >= 0.0, "{voicing}: {}", worst.1);
    }
}
