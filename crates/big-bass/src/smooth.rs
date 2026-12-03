//! Per-sample control smoothing: a step in a gain clicks and a step in a
//! filter frequency thumps, so every control ramps toward its new value.

/// Time constant of every control ramp.
const SMOOTHING_SEC: f32 = 0.02;

/// A ramp closer than this to its target, relative to the target's size,
/// lands on it, so a settled control is exact and costs one comparison.
const SETTLE: f32 = 1.0e-5;

/// Filter coefficients are recomputed this often while a frequency ramps.
const FREQ_UPDATE_SAMPLES: u32 = 32;

/// One-pole coefficient that closes 63% of the gap in `ms`.
pub fn one_pole_coef(sample_rate: f32, ms: f32) -> f32 {
    (-1.0 / (ms * 0.001 * sample_rate)).exp()
}

/// One-pole ramp, `value += k * (target - value)` with
/// `k = 1 - exp(-1 / (0.02 * fs))` per sample.
#[derive(Clone, Copy, Debug)]
pub struct Smoothed {
    value: f32,
    target: f32,
    coef: f32,
}

impl Smoothed {
    /// Starts settled at `value`.
    pub fn new(sample_rate: f32, value: f32) -> Self {
        Self::stepping(sample_rate, value, 1)
    }

    /// Ramp advanced `step` samples per call.
    fn stepping(sample_rate: f32, value: f32, step: u32) -> Self {
        Self {
            value,
            target: value,
            coef: 1.0 - (-(step as f32) / (SMOOTHING_SEC * sample_rate)).exp(),
        }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self) {
        self.value = self.target;
    }

    /// The ramp has landed on its target.
    pub fn is_settled(&self) -> bool {
        self.value == self.target
    }

    /// Advances one step and returns the current value.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.value != self.target {
            let next = self.value + self.coef * (self.target - self.value);
            // `next == value` once the step is below the float resolution.
            let landed = next == self.value
                || (self.target - next).abs() <= SETTLE * self.target.abs().max(1.0);
            self.value = if landed { self.target } else { next };
        }
        self.value
    }
}

/// Ramp of a control that costs a coefficient calculation: it advances
/// every `every` samples, with the time constant of [`Smoothed`].
#[derive(Clone, Copy, Debug)]
pub struct SteppedRamp {
    ramp: Smoothed,
    every: u32,
    countdown: u32,
}

impl SteppedRamp {
    /// # Panics
    /// When `every` is 0.
    pub fn new(sample_rate: f32, value: f32, every: u32) -> Self {
        assert!(every > 0, "a ramp advances every sample at most");
        Self {
            ramp: Smoothed::stepping(sample_rate, value, every),
            every,
            countdown: every,
        }
    }

    pub fn set(&mut self, target: f32) {
        self.ramp.set(target);
    }

    /// Lands on the target and returns it.
    pub fn snap(&mut self) -> f32 {
        self.ramp.snap();
        self.countdown = self.every;
        self.ramp.target
    }

    pub fn value(&self) -> f32 {
        self.ramp.value
    }

    /// The ramp has landed on its target.
    pub fn is_settled(&self) -> bool {
        self.ramp.is_settled()
    }

    /// Called once per sample: the value to recompute coefficients for,
    /// every `every` samples while the ramp is moving.
    #[inline]
    pub fn tick(&mut self) -> Option<f32> {
        if self.is_settled() {
            return None;
        }
        self.countdown -= 1;
        if self.countdown > 0 {
            return None;
        }
        self.countdown = self.every;
        Some(self.ramp.tick())
    }
}

/// Frequency ramp in the log domain, so every octave takes the same time.
#[derive(Clone, Copy, Debug)]
pub struct SmoothedFreq {
    log2: SteppedRamp,
}

impl SmoothedFreq {
    pub fn new(sample_rate: f32, hz: f32) -> Self {
        Self {
            log2: SteppedRamp::new(sample_rate, hz.log2(), FREQ_UPDATE_SAMPLES),
        }
    }

    pub fn set(&mut self, hz: f32) {
        self.log2.set(hz.log2());
    }

    /// Lands on the target; returns the frequency to compute coefficients for.
    pub fn snap(&mut self) -> f32 {
        self.log2.snap().exp2()
    }

    /// Called once per sample: the frequency to recompute coefficients for,
    /// every `FREQ_UPDATE_SAMPLES` samples while the ramp is moving.
    #[inline]
    pub fn tick(&mut self) -> Option<f32> {
        self.log2.tick().map(f32::exp2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramp_takes_time_constant_then_lands() {
        let mut s = Smoothed::new(48000.0, 0.0);
        s.set(1.0);
        // After one time constant (960 samples) a one-pole is 1 - 1/e there.
        let mut v = 0.0;
        for _ in 0..960 {
            v = s.tick();
        }
        assert!((v - (1.0 - (-1.0_f32).exp())).abs() < 1e-3, "{v}");
        for _ in 0..48000 {
            v = s.tick();
        }
        assert_eq!(v, 1.0);
    }

    #[test]
    fn freq_ramp_recomputes_until_landed() {
        let mut f = SmoothedFreq::new(48000.0, 100.0);
        assert_eq!(f.tick(), None);
        f.set(1600.0);
        let mut updates = Vec::new();
        for _ in 0..48000 {
            if let Some(hz) = f.tick() {
                updates.push(hz);
            }
        }
        // Every 32 samples, rising, ending on the target, then quiet.
        assert!(updates.windows(2).all(|w| w[1] > w[0]));
        assert!((updates.last().copied().unwrap_or(0.0) - 1600.0).abs() < 0.01);
        assert!(updates.len() < 48000 / 32);
        // 1 - 1/e of the four octaves after one time constant.
        let at_tau = updates[960 / 32 - 1];
        let expected = 100.0 * 16.0_f32.powf(1.0 - (-1.0_f32).exp());
        assert!(
            (at_tau / expected - 1.0).abs() < 0.01,
            "{at_tau} vs {expected}"
        );
        assert_eq!(f.tick(), None);
    }
}
