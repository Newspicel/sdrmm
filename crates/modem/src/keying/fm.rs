use std::f64::consts::TAU;

use num_complex::Complex;

use super::{Burst, QueueFull, TxQueue};

/// Keys queued modulation onto an FM carrier: full scale swings it by the deviation, and the
/// carrier ramps up and down around whatever is queued.
pub struct FmKeyer {
    queue: TxQueue<f32>,
    burst: Burst,
    turn: f64,
    phase: f64,
}

impl FmKeyer {
    #[must_use]
    pub fn new(mode: &'static str, rate: f64, deviation_hz: f64) -> Self {
        Self {
            queue: TxQueue::new(mode, rate),
            burst: Burst::new(rate),
            turn: TAU * deviation_hz / rate,
            phase: 0.0,
        }
    }

    /// Whether `n` more samples fit in the queue.
    pub fn accept(&self, n: usize) -> Result<(), QueueFull> {
        self.queue.accept(n)
    }

    pub fn extend(&mut self, samples: &[f32]) {
        self.queue.extend(samples.iter().copied());
    }

    /// Fills `out` and returns how many samples it wrote, fewer once the queue runs dry.
    pub fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let Some(envelope) = self.burst.next(!self.queue.is_empty()) else {
                break;
            };
            let sample = self.queue.pop().unwrap_or(0.0);
            self.phase = (self.phase + self.turn * f64::from(sample)) % TAU;
            *slot = Complex::from_polar(envelope, self.phase as f32);
            written += 1;
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    #[test]
    fn full_scale_turns_the_carrier_by_the_deviation() {
        let mut keyer = FmKeyer::new("fm", RATE, 3_000.0);
        keyer.accept(480).expect("room");
        keyer.extend(&[1.0; 480]);
        let mut iq = vec![Complex::new(0.0, 0.0); 480];
        assert_eq!(keyer.generate(&mut iq), 480);
        for pair in iq.windows(2) {
            let turned_hz = f64::from((pair[1] * pair[0].conj()).arg()) * RATE / TAU;
            assert!((turned_hz - 3_000.0).abs() < 1.0, "{turned_hz} Hz");
        }
    }

    #[test]
    fn an_empty_queue_radiates_nothing() {
        let mut keyer = FmKeyer::new("fm", RATE, 3_000.0);
        assert_eq!(keyer.generate(&mut [Complex::new(9.0, 9.0); 16]), 0);
    }
}
