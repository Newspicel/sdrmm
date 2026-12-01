const MIN_COEFF: f64 = 1e-4;
const MAX_COEFF: f64 = 0.5;

/// Smoothed lock quality in [0, 1]: one when the phase error sits at zero, zero when it
/// spreads evenly over `range`.
#[derive(Clone, Debug)]
pub(super) struct LockDetector {
    value: f64,
    coeff: f64,
    scale: f64,
}

impl LockDetector {
    pub(super) fn new(loop_bw: f64, range: f64) -> Self {
        Self {
            value: 0.0,
            coeff: loop_bw.clamp(MIN_COEFF, MAX_COEFF),
            scale: 2.0 / range,
        }
    }

    #[inline]
    pub(super) fn update(&mut self, error: Option<f64>) {
        let quality = error.map_or(0.0, |e| 1.0 - e.abs() * self.scale);
        self.value += self.coeff * (quality - self.value);
    }

    pub(super) fn value(&self) -> f32 {
        self.value.clamp(0.0, 1.0) as f32
    }
}

/// Whether a loop holds lock, read from a lock quality near one while it does and near zero
/// while it slips: the quality is smoothed and held with hysteresis, so noise near a threshold
/// does not flip it. An aid that pulls a loop in from far off acts only while this is open, so
/// its noise never rides a locked loop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockGate {
    smoothing: f32,
    enter: f32,
    leave: f32,
    level: f32,
    locked: bool,
}

impl LockGate {
    /// A gate that locks once the smoothed quality passes `enter` and lets go when it falls to
    /// `leave`, each update moving it `smoothing` of the way to the newest quality.
    ///
    /// # Panics
    /// When `smoothing` is outside (0, 1] or `leave` is not below `enter`.
    #[must_use]
    pub const fn new(smoothing: f32, enter: f32, leave: f32) -> Self {
        assert!(
            smoothing > 0.0 && smoothing <= 1.0,
            "lock smoothing lies in (0, 1]"
        );
        assert!(leave < enter, "a lock gate leaves below where it enters");
        Self {
            smoothing,
            enter,
            leave,
            level: 0.0,
            locked: false,
        }
    }

    /// Takes the newest lock quality; whether the loop now holds lock.
    pub fn update(&mut self, quality: f32) -> bool {
        if quality.is_finite() {
            self.level += (quality - self.level) * self.smoothing;
        }
        self.locked = if self.locked {
            self.level > self.leave
        } else {
            self.level > self.enter
        };
        self.locked
    }

    #[must_use]
    pub const fn locked(&self) -> bool {
        self.locked
    }

    /// The smoothed quality.
    #[must_use]
    pub const fn level(&self) -> f32 {
        self.level
    }

    pub const fn reset(&mut self) {
        self.level = 0.0;
        self.locked = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_holds_between_its_thresholds() {
        let mut gate = LockGate::new(0.5, 0.6, 0.2);
        assert!(!gate.update(1.0));
        assert!(gate.update(1.0));
        assert!(gate.update(0.0));
        assert!(!gate.update(0.0));
        assert!(!gate.update(0.4));
        gate.reset();
        assert_eq!((gate.locked(), gate.level()), (false, 0.0));
    }

    #[test]
    fn a_non_finite_quality_leaves_the_level_alone() {
        let mut gate = LockGate::new(0.5, 0.6, 0.2);
        let _ = gate.update(0.8);
        assert!(!gate.update(f32::NAN));
        assert!((gate.level() - 0.4).abs() < f32::EPSILON);
    }
}
