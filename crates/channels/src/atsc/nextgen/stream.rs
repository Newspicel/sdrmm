//! The samples not yet read, by stream position, and the carrier offset taken out of every
//! window cut from them.

use std::f64::consts::TAU;

use num_complex::{Complex, Complex32};

/// Samples kept before the oldest position still wanted, so a block never moves memory for
/// every sample read.
const SLACK: usize = 1 << 16;

pub struct Stream {
    pending: Vec<Complex32>,
    origin: u64,
    /// Carrier offset in radians a sample, and the phase it had at `anchor`.
    frequency: f64,
    phase: f64,
    anchor: u64,
}

impl Stream {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            pending: Vec::with_capacity(capacity + SLACK),
            origin: 0,
            frequency: 0.0,
            phase: 0.0,
            anchor: 0,
        }
    }

    pub fn reset(&mut self) {
        self.origin += self.pending.len() as u64;
        self.pending.clear();
        self.frequency = 0.0;
        self.phase = 0.0;
        self.anchor = self.origin;
    }

    /// The stream position one past the newest sample.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.origin + self.pending.len() as u64
    }

    #[must_use]
    pub const fn origin(&self) -> u64 {
        self.origin
    }

    /// Appends as many of `samples` as fit without growing, and returns how many it took.
    pub fn extend(&mut self, samples: &[Complex32]) -> usize {
        let room = self.pending.capacity() - self.pending.len();
        let taken = samples.len().min(room);
        self.pending.extend_from_slice(&samples[..taken]);
        taken
    }

    /// Drops the samples before `position` once they fill the slack, so memory moves seldom.
    pub fn release(&mut self, position: u64) {
        let drop = position
            .saturating_sub(self.origin)
            .min(self.pending.len() as u64) as usize;
        if drop < SLACK / 2 && self.pending.len() < self.pending.capacity() {
            return;
        }
        self.pending.drain(..drop);
        self.origin += drop as u64;
    }

    /// The raw samples from `position` on, as far as they have arrived.
    #[must_use]
    pub fn from(&self, position: u64) -> &[Complex32] {
        let at = position.saturating_sub(self.origin) as usize;
        self.pending.get(at..).unwrap_or(&[])
    }

    #[must_use]
    pub const fn frequency(&self) -> f64 {
        self.frequency
    }

    /// Sets the carrier offset from `position` on, the phase there unchanged.
    pub fn retune(&mut self, position: u64, frequency: f64) {
        self.phase = self.phase_at(position);
        self.anchor = position;
        self.frequency = frequency;
    }

    fn phase_at(&self, position: u64) -> f64 {
        let elapsed = position as f64 - self.anchor as f64;
        (self.phase + self.frequency * elapsed).rem_euclid(TAU)
    }

    /// Copies `out.len()` samples from `position` with the carrier offset taken out, or
    /// returns false while they have not all arrived.
    pub fn window(&self, position: u64, out: &mut [Complex32]) -> bool {
        let Some(at) = position.checked_sub(self.origin) else {
            return false;
        };
        let at = at as usize;
        let Some(samples) = self.pending.get(at..at + out.len()) else {
            return false;
        };
        let mut turn = Complex::<f64>::from_polar(1.0, -self.phase_at(position));
        let step = Complex::<f64>::from_polar(1.0, -self.frequency);
        for (slot, &sample) in out.iter_mut().zip(samples) {
            *slot = sample * Complex32::new(turn.re as f32, turn.im as f32);
            turn *= step;
        }
        true
    }
}
