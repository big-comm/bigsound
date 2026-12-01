// SPDX-License-Identifier: GPL-3.0-or-later
//! Seeded inputs for the round-trip properties: Marsaglia's xorshift32, so
//! every run draws the same cases and a failure reproduces from its seed.

/// The generator's state. Never zero: zero is the one state xorshift cannot
/// leave.
pub(crate) struct Xorshift(pub(crate) u32);

impl Xorshift {
    pub(crate) fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// Uniform between `low` and `high`, both included.
    pub(crate) fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * f64::from(self.next_u32()) / f64::from(u32::MAX)
    }

    /// One of `0..count`.
    pub(crate) fn below(&mut self, count: usize) -> usize {
        self.next_u32() as usize % count
    }

    pub(crate) fn coin(&mut self) -> bool {
        self.next_u32() & 1 == 1
    }
}
