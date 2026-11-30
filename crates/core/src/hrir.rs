//! The Natural, Intense and Separated impulse responses of the HRTF stage, built from
//! the measurements of a head: the processing of `scripts/make-hrir.py`,
//! which builds the bundled sets, on FFTW's double-precision transforms.
//!
//! A set is four paths from a speaker pair to both ears, LL RL LR RR (first
//! letter the speaker, second the ear), at [`RATE`]. Natural is the pair
//! equalized for a neutral center and scaled to 0 dB mono at 1 kHz; Intense
//! is the pair with its mono (L=R) and side (L=-R) responses equalized to
//! [`MONO_DB`] and [`SIDE_DB`]; Separated is the pair under one equalizer
//! that brings its mono response to [`MONO_DB`]. All are then moved so that the graph's dry
//! path, delayed by [`DRY_DELAY`] samples, blends with them without combing
//! (see [`Builder::blend_delay`]).
use std::f64::consts::FRAC_PI_2;
use std::ffi::{c_int, c_uint, c_void};
use std::ops::{Add, Mul, Sub};
use std::sync::{Mutex, PoisonError};

use big_bass::control::hrtf::DRY_DELAY;

pub const RATE: u32 = 48000;
/// The transform length; also the longest measurement used.
pub const FFT: usize = 1 << 14;
const BINS: usize = FFT / 2 + 1;
const NATURAL_TAPS: usize = 256;
const FADE: usize = 32;
const INTENSE_KEEP_MS: f64 = 1.0;
const INTENSE_FADE_MS: f64 = 4.0;
const INTENSE_ROUNDS: usize = 6;
const INTENSE_SIDE_LF_HZ: f64 = 250.0;
const INTENSE_TAPS: usize = 1024;
/// The shares of a set against the dry path, and the band,
/// [`Builder::blend_delay`] judges blends at.
const BLEND_SHARES: [f64; 3] = [0.25, 0.5, 0.75];
const BLEND_LOW_HZ: f64 = 100.0;
const BLEND_HIGH_HZ: f64 = 10000.0;
/// Natural keeps [`NATURAL_TAPS`] from the start of the measurement: a
/// measurement whose first arrival comes later is moved to start this many
/// samples before it.
const ONSET_LEAD: usize = 48;
/// The first arrival: the first sample within 40 dB of the pair's peak.
const ONSET: f64 = 0.01;
/// Absolute 1/3-octave levels (dB re input) of the voicing Intense
/// reproduces, at 1000 * 2^(k / 3) Hz for k = -17..13; see make-hrir.py.
const MONO_DB: [f64; 31] = [
    7.8, 7.7, 7.5, 7.2, 6.5, 5.9, 5.2, 4.8, 5.1, 5.7, 5.9, 5.5, 4.7, 3.1, 0.4, -1.6, -6.5, -5.8,
    -3.6, 0.8, 6.0, 6.0, 4.4, 11.0, 7.6, 8.7, 5.1, -3.2, 8.6, -2.5, -7.5,
];
const SIDE_DB: [f64; 31] = [
    -54.8, -52.5, -50.5, -47.2, -43.6, -40.4, -36.4, -31.8, -26.9, -21.6, -16.8, -12.9, -8.8, -4.2,
    0.7, 4.9, 4.9, -0.0, -5.4, -10.3, -4.1, 6.9, 5.7, 8.9, 10.3, 8.6, 3.8, -2.4, 8.0, -4.1, -8.4,
];

pub type Paths = [Vec<f64>; 4];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn real(re: f64) -> Self {
        Self { re, im: 0.0 }
    }

    fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }

    fn exp(self) -> Self {
        let magnitude = self.re.exp();
        Self {
            re: magnitude * self.im.cos(),
            im: magnitude * self.im.sin(),
        }
    }
}

impl Add for Complex {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }
}

impl Sub for Complex {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }
}

impl Mul for Complex {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }
}

impl Mul<f64> for Complex {
    type Output = Self;
    fn mul(self, factor: f64) -> Self {
        Self {
            re: self.re * factor,
            im: self.im * factor,
        }
    }
}

#[link(name = "fftw3")]
unsafe extern "C" {
    fn fftw_plan_dft_r2c_1d(
        n: c_int,
        input: *mut f64,
        output: *mut Complex,
        flags: c_uint,
    ) -> *mut c_void;
    fn fftw_plan_dft_c2r_1d(
        n: c_int,
        input: *mut Complex,
        output: *mut f64,
        flags: c_uint,
    ) -> *mut c_void;
    fn fftw_execute(plan: *const c_void);
    fn fftw_destroy_plan(plan: *mut c_void);
}

const FFTW_ESTIMATE: c_uint = 1 << 6;

/// FFTW's planner is not thread-safe; executing a plan is.
static PLANNER: Mutex<()> = Mutex::new(());

/// A real transform of length `n` and its inverse, planned on the buffers
/// they run on.
struct Transform {
    time: Vec<f64>,
    freq: Vec<Complex>,
    forward: *mut c_void,
    inverse: *mut c_void,
}

impl Transform {
    fn new(n: usize) -> Self {
        let mut time = vec![0.0; n];
        let mut freq = vec![Complex::default(); n / 2 + 1];
        let n = c_int::try_from(n).expect("a transform length fits a C int");
        let _planner = PLANNER.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: both buffers hold the n reals and n/2+1 complex values the
        // plans read and write; they live in `Self` until the plans are
        // destroyed, and their heap storage never moves.
        let (forward, inverse) = unsafe {
            (
                fftw_plan_dft_r2c_1d(n, time.as_mut_ptr(), freq.as_mut_ptr(), FFTW_ESTIMATE),
                fftw_plan_dft_c2r_1d(n, freq.as_mut_ptr(), time.as_mut_ptr(), FFTW_ESTIMATE),
            )
        };
        assert!(
            !forward.is_null() && !inverse.is_null(),
            "FFTW plans a 1-D real transform"
        );
        Self {
            time,
            freq,
            forward,
            inverse,
        }
    }

    /// The spectrum of `x`, cut or padded with zeros to the length.
    fn forward(&mut self, x: &[f64]) -> Vec<Complex> {
        let used = x.len().min(self.time.len());
        self.time[..used].copy_from_slice(&x[..used]);
        self.time[used..].fill(0.0);
        // SAFETY: the plan runs on `self.time` and `self.freq`, alive here.
        unsafe { fftw_execute(self.forward) };
        self.freq.clone()
    }

    /// The signal of `spectrum`, scaled as the inverse transform.
    fn inverse(&mut self, spectrum: &[Complex]) -> Vec<f64> {
        self.freq.copy_from_slice(spectrum);
        // SAFETY: as in `forward`; the plan may overwrite `self.freq`.
        unsafe { fftw_execute(self.inverse) };
        let scale = 1.0 / self.time.len() as f64;
        self.time.iter().map(|x| x * scale).collect()
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        let _planner = PLANNER.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the plans came from `Transform::new` and run no more.
        unsafe {
            fftw_destroy_plan(self.forward);
            fftw_destroy_plan(self.inverse);
        }
    }
}

/// The window of the Intense rounds: 1 up to [`INTENSE_KEEP_MS`] after the
/// peak of `direct`, then a squared-cosine fade of [`INTENSE_FADE_MS`].
fn intense_window(direct: &[f64]) -> Vec<f64> {
    let peak = direct
        .iter()
        .enumerate()
        .fold((0, -1.0), |best, (k, x)| {
            if x.abs() > best.1 { (k, x.abs()) } else { best }
        })
        .0;
    let ms = |ms: f64| (ms * f64::from(RATE) / 1000.0).round() as usize;
    let start = peak + ms(INTENSE_KEEP_MS);
    let fade = ms(INTENSE_FADE_MS);
    let mut window = vec![0.0; FFT];
    window[..start.min(FFT)].fill(1.0);
    for (k, angle) in (start..).zip(linspace(0.0, FRAC_PI_2, fade)) {
        if k < FFT {
            window[k] = angle.cos().powi(2);
        }
    }
    window
}

/// `n` values from `start` to `stop`, both included.
fn linspace(start: f64, stop: f64, n: usize) -> Vec<f64> {
    let step = (stop - start) / (n - 1) as f64;
    let mut values: Vec<f64> = (0..n).map(|i| i as f64 * step + start).collect();
    values[n - 1] = stop;
    values
}

/// The running sums of `power`, from 0: entry k sums the first k values.
fn cumulative(power: &[f64]) -> Vec<f64> {
    let mut sums = vec![0.0; power.len() + 1];
    for (k, p) in power.iter().enumerate() {
        sums[k + 1] = sums[k] + p;
    }
    sums
}

/// `x` later by `samples`, or earlier when negative.
fn shifted(x: &[f64], samples: isize) -> Vec<f64> {
    match usize::try_from(samples) {
        Ok(later) => std::iter::repeat_n(0.0, later)
            .chain(x.iter().copied())
            .collect(),
        Err(_) => x.get(samples.unsigned_abs()..).unwrap_or_default().to_vec(),
    }
}

/// `x` cut to `taps` with a half-Hann fade over the last [`FADE`] samples.
fn faded(x: &[f64], taps: usize) -> Vec<f64> {
    let mut out = x[..taps.min(x.len())].to_vec();
    out.resize(taps, 0.0);
    for (sample, angle) in out[taps - FADE..]
        .iter_mut()
        .zip(linspace(0.0, FRAC_PI_2, FADE))
    {
        *sample *= angle.cos().powi(2);
    }
    out
}

/// The value at `x` of the line through the points (`xp`, `fp`), held
/// flat beyond the ends.
fn interpolate(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let last = xp.len() - 1;
    if x <= xp[0] {
        return fp[0];
    }
    if x >= xp[last] {
        return fp[last];
    }
    let j = xp.partition_point(|&p| p <= x) - 1;
    (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]) * (x - xp[j]) + fp[j]
}

pub struct Builder {
    fft: Transform,
    /// Twice [`FFT`] long, for linear convolutions.
    convolution: Transform,
    freqs: Vec<f64>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub fn new() -> Self {
        let step = 1.0 / (FFT as f64 * (1.0 / f64::from(RATE)));
        Self {
            fft: Transform::new(FFT),
            convolution: Transform::new(2 * FFT),
            freqs: (0..BINS).map(|k| k as f64 * step).collect(),
        }
    }

    fn spectrum(&mut self, x: &[f64]) -> Vec<Complex> {
        self.fft.forward(x)
    }

    /// The first [`FFT`] samples of the linear convolution of `a` and `b`,
    /// each at most [`FFT`] long.
    fn convolve(&mut self, a: &[f64], b: &[f64]) -> Vec<f64> {
        let a = self.convolution.forward(a);
        let b = self.convolution.forward(b);
        let product: Vec<Complex> = a.iter().zip(&b).map(|(a, b)| *a * *b).collect();
        let mut out = self.convolution.inverse(&product);
        out.truncate(FFT);
        out
    }

    /// The bin nearest `frequency`.
    fn bin(&self, frequency: f64) -> usize {
        self.freqs
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1 - frequency).abs().total_cmp(&(b.1 - frequency).abs()))
            .map_or(0, |(k, _)| k)
    }

    /// Mean power over the 1/3-octave band centered on each bin.
    fn third_octave(&self, power: &[f64]) -> Vec<f64> {
        self.band_mean(power, 1.0 / 3.0)
    }

    /// Mean power over the band `octaves` wide centered on each bin.
    fn band_mean(&self, power: &[f64], octaves: f64) -> Vec<f64> {
        let cumulative = cumulative(power);
        self.band_edges(octaves)
            .into_iter()
            .map(|(low, high)| (cumulative[high] - cumulative[low]) / (high - low) as f64)
            .collect()
    }

    /// The first bin of the band `octaves` wide centered on each bin, and
    /// the bin past its last.
    fn band_edges(&self, octaves: f64) -> Vec<(usize, usize)> {
        let step = self.freqs[1];
        let (below, above) = (2f64.powf(-octaves / 2.0), 2f64.powf(octaves / 2.0));
        self.freqs
            .iter()
            .map(|f| {
                let low = ((f * below / step).floor() as usize).min(BINS - 1);
                let high = ((f * above / step).ceil() as usize).clamp(low + 1, BINS);
                (low, high)
            })
            .collect()
    }

    fn band_db(&self, power: &[f64], frequency: f64) -> f64 {
        10.0 * self.third_octave(power)[self.bin(frequency)].log10()
    }

    /// Power of L=R (mono) and L=-R (side) input at the ears, both ears
    /// averaged.
    fn mono_side(&mut self, paths: &Paths) -> (Vec<f64>, Vec<f64>) {
        let [ll, rl, lr, rr] = paths.each_ref().map(|x| self.spectrum(x));
        let mono = (0..BINS)
            .map(|k| ((ll[k] + rl[k]).norm_sqr() + (rr[k] + lr[k]).norm_sqr()) / 2.0)
            .collect();
        let side = (0..BINS)
            .map(|k| ((ll[k] - rl[k]).norm_sqr() + (rr[k] - lr[k]).norm_sqr()) / 2.0)
            .collect();
        (mono, side)
    }

    /// Minimum-phase FIR with the given magnitude per bin, by the real
    /// cepstrum.
    fn minimum_phase(&mut self, magnitude: &[f64], taps: usize) -> Vec<f64> {
        let log: Vec<Complex> = magnitude
            .iter()
            .map(|m| Complex::real(m.max(1e-6).ln()))
            .collect();
        let cepstrum = self.fft.inverse(&log);
        let mut fold = vec![0.0; FFT];
        fold[0] = cepstrum[0];
        for k in 1..FFT / 2 {
            fold[k] = 2.0 * cepstrum[k];
        }
        fold[FFT / 2] = cepstrum[FFT / 2];
        let spectrum: Vec<Complex> = self.spectrum(&fold).into_iter().map(Complex::exp).collect();
        faded(&self.fft.inverse(&spectrum), taps)
    }

    /// Regularized inverse of the smoothed mono response, ±6 dB, 100 Hz–16
    /// kHz: held below 100 Hz, where the head is acoustically transparent,
    /// and faded to 0 dB at 20 kHz.
    fn center_equalizer(&mut self, paths: &Paths) -> Vec<f64> {
        let (mono, _) = self.mono_side(paths);
        let mut mono = self.third_octave(&mono);
        let reference = mono[self.bin(1000.0)];
        mono.iter_mut().for_each(|m| *m /= reference);
        // Kirkeby regularization, 30 dB below the 1 kHz level.
        let mut correction: Vec<f64> = mono
            .iter()
            .map(|m| (20.0 * (m.sqrt() / (m + 1e-3)).log10()).clamp(-6.0, 6.0))
            .collect();
        let held = correction[self.bin(100.0)];
        for (c, f) in correction.iter_mut().zip(&self.freqs) {
            if *f < 100.0 {
                *c = held;
            }
            let top = ((f - 16000.0) / 4000.0).clamp(0.0, 1.0);
            *c *= (top * FRAC_PI_2).cos().powi(2);
        }
        let gain: Vec<f64> = correction.iter().map(|c| 10f64.powf(c / 20.0)).collect();
        self.minimum_phase(&gain, NATURAL_TAPS)
    }

    /// 1/3-octave levels interpolated over the bins, flat beyond the ends.
    fn target_power(&self, levels: &[f64; 31]) -> Vec<f64> {
        let centers: Vec<f64> = (-17..14)
            .map(|k| (1000.0 * 2f64.powf(f64::from(k) / 3.0)).log2())
            .collect();
        self.freqs
            .iter()
            .map(|f| 10f64.powf(interpolate(f.max(1.0).log2(), &centers, levels) / 10.0))
            .collect()
    }

    /// The gain per bin that brings the smoothed power of `response` to
    /// `target`, within ±30 dB.
    fn gain_to(&mut self, response: &[f64], target: &[f64]) -> Vec<f64> {
        let power: Vec<f64> = self
            .spectrum(response)
            .iter()
            .map(|c| c.norm_sqr())
            .collect();
        self.power_gain_to(&power, target)
    }

    /// The gain per bin that brings `power`, smoothed, to `target`, within
    /// ±30 dB.
    fn power_gain_to(&self, power: &[f64], target: &[f64]) -> Vec<f64> {
        self.third_octave(power)
            .iter()
            .zip(target)
            .map(|(p, t)| (t / p).sqrt().clamp(10f64.powf(-1.5), 10f64.powf(1.5)))
            .collect()
    }

    /// The Natural set of a measured pair: one minimum-phase equalizer for
    /// a flat mono response, [`NATURAL_TAPS`] long, 0 dB mono at 1 kHz.
    pub fn natural(&mut self, measured: &Paths) -> Paths {
        let equalizer = self.center_equalizer(measured);
        let full = measured.each_ref().map(|x| self.convolve(x, &equalizer));
        self.finished(&full, NATURAL_TAPS, true)
    }

    /// `paths` scaled to 0 dB mono at 1 kHz.
    fn normalized(&mut self, paths: Paths) -> Paths {
        let (mono, _) = self.mono_side(&paths);
        let gain = 10f64.powf(-self.band_db(&mono, 1000.0) / 20.0);
        paths.map(|x| x.into_iter().map(|v| v * gain).collect())
    }

    /// `full` cut to `taps` and moved so that its [`Self::blend_delay`] is
    /// [`DRY_DELAY`]; `scaled` brings it to 0 dB mono at 1 kHz after the
    /// cut.
    fn finished(&mut self, full: &Paths, taps: usize, scaled: bool) -> Paths {
        let cut = |builder: &mut Self, samples: isize| {
            let paths = full.each_ref().map(|x| faded(&shifted(x, samples), taps));
            if scaled {
                builder.normalized(paths)
            } else {
                paths
            }
        };
        let unmoved = cut(self, 0);
        let delay = isize::try_from(self.blend_delay(&unmoved)).expect("a delay under the taps");
        let target = isize::try_from(DRY_DELAY).expect("the dry delay is a few samples");
        cut(self, target - delay)
    }

    /// The delay, in samples, of a dry path that blends with `paths` with
    /// the least cancellation: each ear hears the dry path and the set's
    /// response to mono input in each of [`BLEND_SHARES`], and a blend
    /// cancels where its power, smoothed to 1/3 octave, falls below the
    /// power of its two parts. The delay chosen, among the first
    /// [`NATURAL_TAPS`], is the one whose worst blend keeps the most of it
    /// between [`BLEND_LOW_HZ`] and [`BLEND_HIGH_HZ`].
    pub fn blend_delay(&mut self, paths: &Paths) -> usize {
        let [ll, rl, lr, rr] = paths.each_ref().map(|x| self.spectrum(x));
        let left: Vec<Complex> = ll.iter().zip(&rl).map(|(a, b)| *a + *b).collect();
        let right: Vec<Complex> = rr.iter().zip(&lr).map(|(a, b)| *a + *b).collect();
        let band: Vec<usize> = (0..BINS)
            .filter(|&k| (BLEND_LOW_HZ..=BLEND_HIGH_HZ).contains(&self.freqs[k]))
            .collect();
        let edges = self.band_edges(1.0 / 3.0);
        // The smoothing reads no bin past this one.
        let used = band.iter().map(|&k| edges[k].1).max().unwrap_or(0);
        let smoothed = |power: &[f64]| -> Vec<f64> {
            let cumulative = cumulative(power);
            band.iter()
                .map(|&k| {
                    let (low, high) = edges[k];
                    (cumulative[high] - cumulative[low]) / (high - low) as f64
                })
                .collect()
        };
        let blends: Vec<(f64, &[Complex])> = BLEND_SHARES
            .iter()
            .flat_map(|&share| [(share, &left[..]), (share, &right[..])])
            .collect();
        let parts: Vec<Vec<f64>> = blends
            .iter()
            .map(|&(share, ear)| {
                let power: Vec<f64> = ear[..used]
                    .iter()
                    .map(|h| (1.0 - share).powi(2) + (*h * share).norm_sqr())
                    .collect();
                smoothed(&power)
            })
            .collect();
        let step = self.one_sample_later();
        let mut dry = vec![Complex::real(1.0); used];
        let (mut best, mut best_kept) = (0, f64::NEG_INFINITY);
        let mut power = vec![0.0; used];
        for delay in 0..NATURAL_TAPS {
            let mut kept = f64::INFINITY;
            for (&(share, ear), part) in blends.iter().zip(&parts) {
                for (k, p) in power.iter_mut().enumerate() {
                    *p = (dry[k] * (1.0 - share) + ear[k] * share).norm_sqr();
                }
                for (blend, part) in smoothed(&power).iter().zip(part) {
                    kept = kept.min(blend / part);
                }
            }
            if kept > best_kept {
                (best, best_kept) = (delay, kept);
            }
            for (dry, step) in dry.iter_mut().zip(&step) {
                *dry = *dry * *step;
            }
        }
        best
    }

    /// What each bin of a spectrum is multiplied by when its signal comes a
    /// sample later. [`Self::blend_delay`] rotates the dry path by it from
    /// one delay to the next instead of taking a sine and a cosine per bin
    /// and delay, which took most of the build of a grid.
    fn one_sample_later(&self) -> Vec<Complex> {
        self.freqs
            .iter()
            .map(|f| {
                let angle = -2.0 * std::f64::consts::PI * f / f64::from(RATE);
                Complex {
                    re: angle.cos(),
                    im: angle.sin(),
                }
            })
            .collect()
    }

    /// The Intense set of a measured pair: a symmetric pair whose smoothed
    /// mono and side powers are [`MONO_DB`] and [`SIDE_DB`].
    ///
    /// Each round filters the mono (direct + cross) and side (direct -
    /// cross) paths with the minimum-phase filter that turns their smoothed
    /// power into the target, keeping the measured interaural phase, then
    /// windows both to [`INTENSE_KEEP_MS`] after the direct peak plus an
    /// [`INTENSE_FADE_MS`] fade: separate filters spread the recombined
    /// paths in time, heard as an echo. The next round corrects what the
    /// window took away.
    pub fn intense(&mut self, measured: &Paths) -> Paths {
        let [ll, rl, lr, rr] = measured.each_ref().map(|x| self.spectrum(x));
        let half = |a: &[Complex], b: &[Complex]| -> Vec<Complex> {
            a.iter().zip(b).map(|(a, b)| (*a + *b) * 0.5).collect()
        };
        let mut direct = self.fft.inverse(&half(&ll, &rr));
        let mut cross = self.fft.inverse(&half(&rl, &lr));
        let window = intense_window(&direct);
        let (mono_target, side_target) = (self.target_power(&MONO_DB), self.target_power(&SIDE_DB));
        for _ in 0..INTENSE_ROUNDS {
            let mut eigen = Vec::with_capacity(2);
            for (sign, target) in [(1.0, &mono_target), (-1.0, &side_target)] {
                let response: Vec<f64> = direct
                    .iter()
                    .zip(&cross)
                    .map(|(d, c)| d + sign * c)
                    .collect();
                let gain = self.gain_to(&response, target);
                let filter = self.minimum_phase(&gain, FFT);
                eigen.push(self.convolve(&response, &filter));
            }
            direct = (0..FFT)
                .map(|k| (eigen[0][k] + eigen[1][k]) / 2.0 * window[k])
                .collect();
            cross = (0..FFT)
                .map(|k| (eigen[0][k] - eigen[1][k]) / 2.0 * window[k])
                .collect();
        }
        // The window is too short to hold the side's low-frequency
        // attenuation: correct the side once more, fully below half of
        // INTENSE_SIDE_LF_HZ and fading over the octave up to it. That tail
        // is all below 250 Hz and decays under -60 dB, far from an audible echo.
        let mono: Vec<f64> = direct.iter().zip(&cross).map(|(d, c)| d + c).collect();
        let side: Vec<f64> = direct.iter().zip(&cross).map(|(d, c)| d - c).collect();
        let gain: Vec<f64> = self
            .gain_to(&side, &side_target)
            .iter()
            .zip(&self.freqs)
            .map(|(g, f)| {
                let weight = (INTENSE_SIDE_LF_HZ / f.max(1.0)).log2().clamp(0.0, 1.0);
                (g.ln() * weight).exp()
            })
            .collect();
        let filter = self.minimum_phase(&gain, FFT);
        let side = self.convolve(&side, &filter);
        let direct: Vec<f64> = mono.iter().zip(&side).map(|(m, s)| (m + s) / 2.0).collect();
        let cross: Vec<f64> = mono.iter().zip(&side).map(|(m, s)| (m - s) / 2.0).collect();
        self.finished(
            &[direct.clone(), cross.clone(), cross, direct],
            INTENSE_TAPS,
            false,
        )
    }

    /// The Separated set of a measured pair: the pair under one
    /// minimum-phase filter that turns its smoothed mono power into
    /// [`MONO_DB`]. One filter on all four paths keeps the measured ratio of
    /// cross to direct path, so a sound panned to one side reaches the far
    /// ear no louder than from two real speakers.
    pub fn separated(&mut self, measured: &Paths) -> Paths {
        let (mono, _) = self.mono_side(measured);
        let gain = self.power_gain_to(&mono, &self.target_power(&MONO_DB));
        let equalizer = self.minimum_phase(&gain, FFT);
        let full = measured.each_ref().map(|x| self.convolve(x, &equalizer));
        self.finished(&full, INTENSE_TAPS, false)
    }

    /// The worst deviation, in dB, of the smoothed mono and side levels of
    /// `paths` from those of `reference`, 30 Hz to 16 kHz.
    #[cfg(test)]
    pub fn band_deviation(&mut self, paths: &Paths, reference: &Paths) -> f64 {
        let (mono, side) = self.mono_side(paths);
        let (reference_mono, reference_side) = self.mono_side(reference);
        let mut worst = 0.0f64;
        for (power, reference) in [(mono, reference_mono), (side, reference_side)] {
            let (smoothed, reference) = (self.third_octave(&power), self.third_octave(&reference));
            for (k, f) in self.freqs.iter().enumerate() {
                if (30.0..=16000.0).contains(f) {
                    worst = worst.max((10.0 * (smoothed[k] / reference[k]).log10()).abs());
                }
            }
        }
        worst
    }
}

/// `paths` moved earlier by the same number of samples, so that their first
/// arrival lies at most [`ONSET_LEAD`] samples in, and cut to [`FFT`]. Moving all
/// four together keeps the interaural delays.
pub fn aligned(paths: Paths) -> Paths {
    let peak = paths
        .iter()
        .flatten()
        .fold(0.0f64, |peak, x| peak.max(x.abs()));
    let onset = paths
        .iter()
        .filter_map(|x| x.iter().position(|v| v.abs() >= ONSET * peak))
        .min()
        .unwrap_or(0);
    let shift = onset.saturating_sub(ONSET_LEAD);
    paths.map(|x| x.iter().skip(shift).take(FFT).copied().collect())
}

/// A 4-channel IEEE float WAV at [`RATE`]: path k is channel k.
pub fn wav(paths: &Paths) -> Vec<u8> {
    let taps = paths.iter().map(Vec::len).max().unwrap_or(0);
    let mut data = Vec::with_capacity(taps * 16);
    for t in 0..taps {
        for path in paths {
            let sample = path.get(t).copied().unwrap_or(0.0) as f32;
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    let u32_of = |n: usize| u32::try_from(n).expect("a WAV of the sets fits 4 GiB");
    let mut body = Vec::with_capacity(data.len() + 64);
    body.extend_from_slice(b"WAVEfmt ");
    body.extend_from_slice(&18u32.to_le_bytes());
    for field in [3u16, 4] {
        body.extend_from_slice(&field.to_le_bytes());
    }
    body.extend_from_slice(&RATE.to_le_bytes());
    body.extend_from_slice(&(RATE * 16).to_le_bytes());
    for field in [16u16, 32, 0] {
        body.extend_from_slice(&field.to_le_bytes());
    }
    body.extend_from_slice(b"fact");
    body.extend_from_slice(&4u32.to_le_bytes());
    body.extend_from_slice(&u32_of(taps).to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&u32_of(data.len()).to_le_bytes());
    body.extend_from_slice(&data);
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&u32_of(body.len()).to_le_bytes());
    file.extend_from_slice(&body);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse(at: usize, len: usize) -> Vec<f64> {
        let mut x = vec![0.0; len];
        x[at] = 1.0;
        x
    }

    #[test]
    fn transform_round_trips() {
        let mut builder = Builder::new();
        let x: Vec<f64> = (0..300).map(|k| (f64::from(k) * 0.37).sin()).collect();
        let spectrum = builder.spectrum(&x);
        let back = builder.fft.inverse(&spectrum);
        for (k, v) in back.iter().enumerate() {
            let expected = x.get(k).copied().unwrap_or(0.0);
            assert!((v - expected).abs() < 1e-12, "{k}: {v} vs {expected}");
        }
    }

    #[test]
    fn convolution_is_linear() {
        let mut builder = Builder::new();
        let out = builder.convolve(&[1.0, 2.0, 3.0], &[0.0, 1.0, 0.5]);
        // (1 + 2z + 3z²)(z + 0.5z²) = z + 2.5z² + 4z³ + 1.5z⁴
        for (k, expected) in [0.0, 1.0, 2.5, 4.0, 1.5, 0.0].iter().enumerate() {
            assert!((out[k] - expected).abs() < 1e-12, "{k}: {}", out[k]);
        }
    }

    #[test]
    fn fade_is_half_hann() {
        let out = faded(&[1.0; 100], 64);
        assert_eq!(out.len(), 64);
        assert_eq!(&out[..32], &[1.0; 32]);
        assert!((out[32] - 1.0).abs() < 1e-15);
        assert!(out[63].abs() < 1e-30);
        let middle = (FRAC_PI_2 * 15.0 / 31.0).cos().powi(2);
        assert!((out[47] - middle).abs() < 1e-15);
    }

    #[test]
    fn interpolation_holds_ends() {
        let (xp, fp) = ([1.0, 2.0, 4.0], [10.0, 20.0, 0.0]);
        assert_eq!(interpolate(0.0, &xp, &fp), 10.0);
        assert_eq!(interpolate(1.5, &xp, &fp), 15.0);
        assert_eq!(interpolate(3.0, &xp, &fp), 10.0);
        assert_eq!(interpolate(9.0, &xp, &fp), 0.0);
    }

    #[test]
    fn third_octave_of_flat_power_is_flat() {
        let builder = Builder::new();
        let smoothed = builder.third_octave(&vec![2.0; BINS]);
        assert!(smoothed.iter().all(|p| (p - 2.0).abs() < 1e-12));
    }

    #[test]
    fn minimum_phase_of_flat_magnitude_is_impulse() {
        let mut builder = Builder::new();
        let filter = builder.minimum_phase(&vec![0.5; BINS], 256);
        assert!((filter[0] - 0.5).abs() < 1e-12);
        assert!(filter[1..].iter().all(|x| x.abs() < 1e-12));
    }

    #[test]
    fn minimum_phase_keeps_magnitude() {
        let mut builder = Builder::new();
        // A first-order low shelf: |H| from 2 at DC to 1 at Nyquist.
        let magnitude: Vec<f64> = builder
            .freqs
            .iter()
            .map(|f| 1.0 + 1.0 / (1.0 + (f / 1000.0).powi(2)).sqrt())
            .collect();
        let filter = builder.minimum_phase(&magnitude, FFT);
        let response = builder.spectrum(&filter);
        for k in (0..BINS).step_by(97) {
            let error = (response[k].norm_sqr().sqrt() / magnitude[k]).log10() * 20.0;
            assert!(error.abs() < 0.01, "bin {k}: {error} dB");
        }
        // Minimum phase: the energy sits at the start.
        let energy: f64 = filter.iter().map(|x| x * x).sum();
        let early: f64 = filter[..32].iter().map(|x| x * x).sum();
        assert!(early / energy > 0.99);
    }

    #[test]
    fn natural_flat_pair_keeps_mono_level() {
        let mut builder = Builder::new();
        // Each ear hears its own speaker alone, flat: the mono power is 1
        // in every band, so the equalizer is the regularization's flat
        // 1/(1 + 1e-3) (-0.009 dB), undone by the 0 dB scaling at 1 kHz,
        // and only its fade to 0 dB above 16 kHz is left: within 0.1 %.
        // A dry path blends with an impulse best when it lands on it, so
        // the set moves from sample 10 to the dry delay.
        let natural = builder.natural(&[
            impulse(10, 256),
            vec![0.0; 256],
            vec![0.0; 256],
            impulse(10, 256),
        ]);
        let at = DRY_DELAY;
        assert!((natural[0][at] - 1.0).abs() < 1e-3, "{}", natural[0][at]);
        let rest: f64 = natural[0].iter().map(|x| x * x).sum::<f64>() - natural[0][at].powi(2);
        assert!(rest < 1e-6, "{rest}");
        assert!(natural[1].iter().all(|x| x.abs() < 1e-12));
    }

    #[test]
    fn alignment_moves_late_arrivals_together() {
        let paths = [
            impulse(300, 400),
            impulse(310, 400),
            impulse(320, 400),
            impulse(301, 400),
        ];
        let aligned = aligned(paths);
        let at = |x: &Vec<f64>| x.iter().position(|v| *v == 1.0);
        assert_eq!(
            aligned.each_ref().map(at),
            [ONSET_LEAD, ONSET_LEAD + 10, ONSET_LEAD + 20, ONSET_LEAD + 1].map(Some)
        );
        let early = [
            impulse(20, 64),
            impulse(30, 64),
            impulse(30, 64),
            impulse(20, 64),
        ];
        assert_eq!(super::aligned(early.clone()), early);
    }

    #[test]
    fn wav_has_float_header_and_interleaved_samples() {
        let bytes = wav(&[vec![1.0, 2.0], vec![3.0], vec![], vec![4.0, 5.0]]);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
            bytes.len() - 8
        );
        // Format 3 (IEEE float), 4 channels, 48 kHz, 16-byte frames of 32 bits.
        assert_eq!(&bytes[20..24], &[3, 0, 4, 0]);
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 48000);
        assert_eq!(&bytes[32..36], &[16, 0, 32, 0]);
        let samples: Vec<f32> = bytes[bytes.len() - 32..]
            .chunks(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(samples, [1.0, 3.0, 0.0, 4.0, 2.0, 0.0, 0.0, 5.0]);
    }
}
