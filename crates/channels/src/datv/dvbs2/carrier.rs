use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::frame::Modulation;

/// Symbols a power of the carrier is summed over for one phase at a clear SNR.
pub(super) const POWER_BLOCK: usize = 128;
/// The longest such block: a carrier must hold its phase over it.
const LONGEST_POWER_BLOCK: usize = 2_048;
/// The SNR a block's fourth power is summed up to before its phase is read: 9 dB.
const POWER_SNR: f32 = 8.0;
const POWER_SPAN: usize = 2;
const SLOPE_GAIN: f32 = 0.2;
const COARSE_BLOCK: usize = 16;
const COARSE_BINS: usize = 4096;
/// How far the strongest bin must stand above the mean to be a carrier: the strongest of
/// 4096 bins of noise reaches 13 once in a hundred frames.
const COARSE_CLEAR: f32 = 13.0;

pub(super) struct CoarseFrequency {
    transform: Transform,
    bins: Vec<Complex<f32>>,
}

impl CoarseFrequency {
    pub(super) fn new() -> Self {
        Self {
            transform: Transform::forward(COARSE_BINS),
            bins: vec![Complex::new(0.0, 0.0); COARSE_BINS],
        }
    }

    /// Takes out the rotation a power of the symbols shows and returns it, in radians a
    /// symbol; none when no bin stands [`COARSE_CLEAR`] of the noise.
    pub(super) fn remove(
        &mut self,
        symbols: &mut [Complex<f32>],
        order: i32,
        reference: Complex<f32>,
    ) -> f32 {
        self.bins.fill(Complex::new(0.0, 0.0));
        for (slot, block) in self.bins.iter_mut().zip(symbols.chunks(COARSE_BLOCK)) {
            *slot = block
                .iter()
                .map(|&symbol| mth_power(symbol, order))
                .sum::<Complex<f32>>()
                * reference.conj();
        }
        self.transform.process(&mut self.bins);
        let power = |bin: usize| self.bins[bin % COARSE_BINS].norm_sqr();
        let peak = (0..COARSE_BINS)
            .max_by(|&a, &b| power(a).total_cmp(&power(b)))
            .unwrap_or(0);
        let mean = self.bins.iter().map(Complex::norm_sqr).sum::<f32>() / COARSE_BINS as f32;
        if power(peak) < COARSE_CLEAR * mean {
            return 0.0;
        }
        let (left, centre, right) = (
            power(peak + COARSE_BINS - 1).sqrt(),
            power(peak).sqrt(),
            power(peak + 1).sqrt(),
        );
        let curvature = left - 2.0 * centre + right;
        let fraction = if curvature.abs() > f32::MIN_POSITIVE {
            (0.5 * (left - right) / curvature).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let signed = if peak > COARSE_BINS / 2 {
            peak as f32 - COARSE_BINS as f32
        } else {
            peak as f32
        } + fraction;
        let rotation =
            std::f32::consts::TAU * signed / (COARSE_BINS * COARSE_BLOCK) as f32 / order as f32;
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let phase = (rotation * index as f32).rem_euclid(std::f32::consts::TAU);
            *symbol *= Complex::from_polar(1.0, -phase);
        }
        rotation
    }
}

fn mth_power(symbol: Complex<f32>, order: i32) -> Complex<f32> {
    let size = symbol.norm();
    if size > 0.0 {
        (symbol / size).powi(order) * size * size
    } else {
        Complex::new(0.0, 0.0)
    }
}

pub(super) fn power_order(modulation: Modulation) -> Option<i32> {
    match modulation {
        Modulation::Qpsk => Some(4),
        Modulation::Psk8 => Some(8),
        _ => None,
    }
}

/// The block a QPSK carrier's fourth power is summed over at a noise power of `noise` against
/// a signal of one: [`POWER_BLOCK`] where that is clear enough, longer under about 6 dB, since
/// the fourth power of a symbol loses 16N + 72N^2 + 96N^3 + 24N^4 to the noise.
pub(super) fn quartic_block(noise: f32) -> usize {
    let loss = noise * (16.0 + noise * (72.0 + noise * (96.0 + noise * 24.0)));
    let wanted = (POWER_SNR * loss).clamp(1.0, LONGEST_POWER_BLOCK as f32) as usize;
    wanted
        .next_power_of_two()
        .clamp(POWER_BLOCK, LONGEST_POWER_BLOCK)
}

pub(super) fn track_power(
    symbols: &mut [Complex<f32>],
    order: i32,
    reference: Complex<f32>,
    block: usize,
    phases: &mut Vec<f32>,
) -> f32 {
    let residual = power_phases(symbols, order, reference, block, phases);
    for (index, symbol) in symbols.iter_mut().enumerate() {
        *symbol *= Complex::from_polar(1.0, -phase_at(phases, block, index));
    }
    residual
}

pub(super) fn power_phases(
    symbols: &[Complex<f32>],
    order: i32,
    reference: Complex<f32>,
    block: usize,
    phases: &mut Vec<f32>,
) -> f32 {
    let step = std::f32::consts::TAU / order as f32;
    phases.clear();
    let (mut previous, mut slope) = (0.0f32, 0.0f32);
    for run in symbols.chunks(block) {
        let sum: Complex<f32> = run.iter().map(|&symbol| mth_power(symbol, order)).sum();
        let raw = (sum * reference.conj()).arg() / order as f32;
        let predicted = previous + slope;
        let phase = raw + ((predicted - raw) / step).round() * step;
        if !phases.is_empty() {
            slope += SLOPE_GAIN * ((phase - previous) - slope);
        }
        phases.push(phase);
        previous = phase;
    }
    let residual = drift(phases) / block as f32;
    smooth_blocks(phases);
    residual
}

pub(super) fn anchored_drift(anchors: &[(usize, f32)]) -> f32 {
    fit_line(anchors).map_or(0.0, |line| line.slope)
}

/// The least squares line through phase anchors.
struct Line {
    position: f32,
    phase: f32,
    slope: f32,
}

impl Line {
    fn at(&self, position: usize) -> f32 {
        self.phase + self.slope * (position as f32 - self.position)
    }
}

fn fit_line(anchors: &[(usize, f32)]) -> Option<Line> {
    let count = anchors.len() as f32;
    if count < 2.0 {
        return None;
    }
    let position = anchors.iter().map(|a| a.0 as f32).sum::<f32>() / count;
    let phase = anchors.iter().map(|a| a.1).sum::<f32>() / count;
    let (covariance, spread) = anchors
        .iter()
        .fold((0.0f32, 0.0f32), |(c, s), &(at, anchor)| {
            let offset = at as f32 - position;
            (c + offset * (anchor - phase), s + offset * offset)
        });
    Some(Line {
        position,
        phase,
        slope: if spread > 0.0 {
            covariance / spread
        } else {
            0.0
        },
    })
}

/// Anchors within this many of each other share a line when smoothed.
const ANCHOR_REACH: usize = 2;

/// Moves each anchor onto the line fitted through it and its [`ANCHOR_REACH`] neighbours each
/// side, so short pilot blocks far below 0 dB stop throwing the phase about while a carrier
/// that wanders over a frame is still followed.
pub(super) fn smooth_anchors(anchors: &[(usize, f32)], out: &mut Vec<(usize, f32)>) {
    out.clear();
    out.extend(
        anchors
            .iter()
            .enumerate()
            .map(|(index, &(position, phase))| {
                let near = &anchors[index.saturating_sub(ANCHOR_REACH)
                    ..(index + ANCHOR_REACH + 1).min(anchors.len())];
                (
                    position,
                    fit_line(near).map_or(phase, |line| line.at(position)),
                )
            }),
    );
}

fn drift(phases: &[f32]) -> f32 {
    let count = phases.len() as f32;
    if count < 2.0 {
        return 0.0;
    }
    let centre = (count - 1.0) / 2.0;
    let mean = phases.iter().sum::<f32>() / count;
    let (covariance, spread) =
        phases
            .iter()
            .enumerate()
            .fold((0.0f32, 0.0f32), |(c, s), (i, &phase)| {
                let offset = i as f32 - centre;
                (c + offset * (phase - mean), s + offset * offset)
            });
    covariance / spread
}

fn smooth_blocks(phases: &mut [f32]) {
    let count = phases.len();
    let mut ring = [0.0f32; POWER_SPAN];
    for block in 0..count {
        let fitted = {
            let original = |i: usize| {
                if i < block {
                    ring[i % POWER_SPAN]
                } else {
                    phases[i]
                }
            };
            let (low, high) = (
                block.saturating_sub(POWER_SPAN),
                (block + POWER_SPAN).min(count - 1),
            );
            let samples = (high - low + 1) as f32;
            let centre = (low + high) as f32 / 2.0;
            let mean = (low..=high).map(original).sum::<f32>() / samples;
            let (covariance, spread) = (low..=high).fold((0.0f32, 0.0f32), |(c, s), i| {
                let offset = i as f32 - centre;
                (c + offset * (original(i) - mean), s + offset * offset)
            });
            let slope = if spread > 0.0 {
                covariance / spread
            } else {
                0.0
            };
            mean + slope * (block as f32 - centre)
        };
        ring[block % POWER_SPAN] = phases[block];
        phases[block] = fitted;
    }
}

pub(super) fn phase_at(phases: &[f32], block: usize, index: usize) -> f32 {
    let position = (index as f32 + 0.5) / block as f32 - 0.5;
    let low = (position.floor().max(0.0) as usize).min(phases.len().saturating_sub(1));
    let high = (low + 1).min(phases.len().saturating_sub(1));
    let fraction = (position - low as f32).clamp(0.0, 1.0);
    phases[low] + fraction * (phases[high] - phases[low])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phase that wanders: a turn that speeds up over the frame.
    fn wander(position: usize) -> f32 {
        let at = position as f32;
        2e-4 * at + 4e-9 * at * at
    }

    fn spread(anchors: &[(usize, f32)]) -> f32 {
        anchors
            .iter()
            .map(|&(position, phase)| (phase - wander(position)).powi(2))
            .sum::<f32>()
            / anchors.len() as f32
    }

    #[test]
    fn a_fainter_carrier_is_summed_over_a_longer_block() {
        assert_eq!(quartic_block(0.0), POWER_BLOCK);
        assert_eq!(quartic_block(0.2), POWER_BLOCK);
        assert_eq!(quartic_block(0.5), 512);
        assert_eq!(quartic_block(0.8), 1_024);
        assert_eq!(quartic_block(1.7), LONGEST_POWER_BLOCK);
        assert_eq!(quartic_block(f32::INFINITY), LONGEST_POWER_BLOCK);
    }

    #[test]
    fn a_long_block_holds_a_carrier_a_short_one_loses() {
        let mut state = 0x9e37_79b9u32;
        let mut uniform = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 8) as f32 / (1 << 24) as f32
        };
        let turn = |index: usize| 0.3 + 1.5e-5 * index as f32;
        let reference = Complex::from_polar(1.0, std::f32::consts::FRAC_PI_4).powi(4);
        let noisy: Vec<Complex<f32>> = (0..32_400)
            .map(|index| {
                let quadrant = (uniform() * 4.0) as i32;
                let point = Complex::from_polar(
                    1.0,
                    std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * quadrant as f32,
                );
                let size = 0.707 * (-2.0 * uniform().max(1e-9).ln()).sqrt();
                let hiss = Complex::from_polar(size, std::f32::consts::TAU * uniform());
                point * Complex::from_polar(1.0, turn(index)) + hiss
            })
            .collect();
        let worst = |block: usize| {
            let mut phases = Vec::new();
            power_phases(&noisy, 4, reference, block, &mut phases);
            (0..noisy.len())
                .step_by(97)
                .map(|index| (phase_at(&phases, block, index) - turn(index)).abs())
                .fold(0.0f32, f32::max)
        };
        assert_eq!(quartic_block(1.0), LONGEST_POWER_BLOCK);
        assert!(
            worst(LONGEST_POWER_BLOCK) < 0.25,
            "{}",
            worst(LONGEST_POWER_BLOCK)
        );
        assert!(worst(POWER_BLOCK) > 0.7, "{}", worst(POWER_BLOCK));
    }

    #[test]
    fn smoothing_quiets_noisy_anchors_and_still_follows_a_wandering_carrier() {
        let mut state = 0x1234_5678u32;
        let noisy: Vec<(usize, f32)> = (0..22)
            .map(|block| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let jitter = (state >> 8) as f32 / (1 << 24) as f32 - 0.5;
                let position = 45 + block * 1_476;
                (position, wander(position) + 0.6 * jitter)
            })
            .collect();
        let mut smoothed = Vec::new();
        smooth_anchors(&noisy, &mut smoothed);
        assert_eq!(smoothed.len(), noisy.len());
        assert!(spread(&smoothed) < spread(&noisy) / 2.0);
        let line = fit_line(&noisy).expect("a line");
        let straight: Vec<(usize, f32)> = noisy
            .iter()
            .map(|&(position, _)| (position, line.at(position)))
            .collect();
        assert!(spread(&smoothed) < spread(&straight));
    }
}
