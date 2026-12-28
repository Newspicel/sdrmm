use std::sync::atomic::{AtomicU64, Ordering};

/// How far above its centre a lane's DSP last heard, for the control plane to read.
#[derive(Debug, Default)]
pub(crate) struct LaneShift(AtomicU64);

impl LaneShift {
    pub(crate) fn hz(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub(crate) fn set(&self, by_hz: f64) {
        self.0.store(by_hz.to_bits(), Ordering::Relaxed);
    }
}
