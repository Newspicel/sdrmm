use std::ops::Range;

/// Samples one reading spans, 4 ms of a 240 kHz channel.
const LEN: u32 = 1024;
const HOLD_S: f64 = 0.1;
/// The mean squared power over the squared mean power of noise. FM alone reads 1, and 1.6 when
/// it is only 3 dB over the noise.
const NOISE: Range<f32> = 1.75..2.3;

/// Tells noise from a signal of constant envelope by how much its power fluctuates.
#[derive(Clone, Debug)]
pub(super) struct EnvelopeMeter {
    sum: f32,
    squares: f32,
    filled: u32,
    noisy: u32,
    hold: u32,
}

impl EnvelopeMeter {
    pub(super) fn new(rate: f64) -> Self {
        Self {
            sum: 0.0,
            squares: 0.0,
            filled: 0,
            noisy: 0,
            hold: (HOLD_S * rate / f64::from(LEN)).ceil() as u32,
        }
    }

    pub(super) fn reset(&mut self) {
        self.sum = 0.0;
        self.squares = 0.0;
        self.filled = 0;
        self.noisy = 0;
    }

    /// Takes one sample's power; returns the mean power at the end of each reading once every
    /// one for [`HOLD_S`] was noise.
    pub(super) fn push(&mut self, power: f32) -> Option<f32> {
        self.sum += power;
        self.squares += power * power;
        self.filled += 1;
        if self.filled < LEN {
            return None;
        }
        let mean = self.sum / LEN as f32;
        let spread = self.squares / LEN as f32 / (mean * mean);
        self.sum = 0.0;
        self.squares = 0.0;
        self.filled = 0;
        self.noisy = if NOISE.contains(&spread) {
            self.noisy.saturating_add(1)
        } else {
            0
        };
        (self.noisy >= self.hold).then_some(mean)
    }
}
