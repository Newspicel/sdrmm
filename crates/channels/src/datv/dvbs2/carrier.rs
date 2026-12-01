use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::frame::Modulation;

/// Symbols a power of the carrier is summed over for one phase at a clear SNR.
pub(super) const POWER_BLOCK: usize = 128;
/// The SNR a fourth power is summed up to before its phase is read: 9 dB.
const POWER_SNR: f32 = 8.0;
/// The SNR known symbols are summed up to before their phase is read: 20 dB.
const KNOWN_SNR: f32 = 96.0;
/// The farthest either side of a sum that its neighbours are summed with it. Beside the turn
/// the whole frame shares, a carrier must hold its phase over twice that.
const LONGEST_REACH: usize = 4_096;
/// The step the turn a frame's sums share is searched in, in radians over the frame: a
/// quarter of the main lobe.
const TURN_STEP: f32 = 1.5;
/// Halvings of that step the best turn is refined by.
const TURN_REFINEMENTS: usize = 6;
const POWER_SPAN: usize = 2;
const SLOPE_GAIN: f32 = 0.2;
const COARSE_BLOCK: usize = 16;
const COARSE_BINS: usize = 4096;
/// How often noise alone may show a carrier: once in a hundred looks.
const COARSE_FALSE: f32 = 0.01;
/// Bins that can peak on their own, to each block of the frame transformed: the transform is
/// padded, so its bins outnumber what a frame can tell apart.
const COARSE_PEAKS: f32 = 2.0;

/// How far the strongest bin of `frames` spectra summed must stand above one spectrum's mean
/// to be a carrier, for frames of `blocks` blocks: where noise reaches [`COARSE_FALSE`] of the
/// time. One frame filling the transform needs 13, two summed 15.8, four 20.5.
fn clear_bar(frames: u32, blocks: usize) -> f32 {
    let peaks = (COARSE_PEAKS * blocks as f32).min(COARSE_BINS as f32);
    let more = frames.saturating_sub(1);
    let ways: f32 = (1..=more).map(|step| (step as f32).ln()).sum();
    let base = (peaks / COARSE_FALSE).ln() - ways;
    (0..4).fold(base, |bar, _| base + more as f32 * bar.max(1.0).ln())
}

pub(super) struct CoarseFrequency {
    transform: Transform,
    bins: Vec<Complex<f32>>,
    power: Vec<f32>,
    /// The spectra of the frames [`Self::add`] took since [`Self::start`], summed.
    summed: Vec<f32>,
    frames: u32,
}

/// The strongest of `power` within `reach` bins either side of none, and how far it stands
/// above the mean of `frames` spectra summed.
fn strongest(power: &[f32], frames: u32, reach: usize) -> (usize, f32) {
    let reach = reach.min(power.len() / 2);
    let peak = (0..=reach)
        .chain(power.len() - reach..power.len())
        .max_by(|&a, &b| power[a].total_cmp(&power[b]))
        .unwrap_or(0);
    let mean = power.iter().sum::<f32>() / (power.len() as f32 * frames.max(1) as f32);
    (peak, power[peak] / mean.max(f32::MIN_POSITIVE))
}

/// The rotation, in radians a symbol, the peak of `power` at bin `peak` stands for when the
/// carrier was raised to `order`.
fn peak_rotation(power: &[f32], peak: usize, order: i32) -> f32 {
    let at = |bin: usize| power[bin % COARSE_BINS].sqrt();
    let (left, centre, right) = (at(peak + COARSE_BINS - 1), at(peak), at(peak + 1));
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
    std::f32::consts::TAU * signed / (COARSE_BINS * COARSE_BLOCK) as f32 / order as f32
}

impl CoarseFrequency {
    pub(super) fn new() -> Self {
        Self {
            transform: Transform::forward(COARSE_BINS),
            bins: vec![Complex::new(0.0, 0.0); COARSE_BINS],
            power: vec![0.0; COARSE_BINS],
            summed: vec![0.0; COARSE_BINS],
            frames: 0,
        }
    }

    /// The spectrum of a power of `symbols` into `self.power`.
    fn transform(&mut self, symbols: &[Complex<f32>], order: i32) {
        self.bins.fill(Complex::new(0.0, 0.0));
        for (slot, block) in self.bins.iter_mut().zip(symbols.chunks(COARSE_BLOCK)) {
            *slot = block.iter().map(|&symbol| mth_power(symbol, order)).sum();
        }
        self.transform.process(&mut self.bins);
        for (power, bin) in self.power.iter_mut().zip(&self.bins) {
            *power = bin.norm_sqr();
        }
    }

    /// Takes out the rotation a power of the symbols shows and returns it, in radians a
    /// symbol; none when no bin within `widest` of none stands clear of the noise. The phase
    /// the symbols were turned to was read `lead` symbols before the first, so the turn
    /// starts there.
    pub(super) fn remove(
        &mut self,
        symbols: &mut [Complex<f32>],
        order: i32,
        lead: f32,
        widest: f32,
    ) -> f32 {
        self.transform(symbols, order);
        let bin = std::f32::consts::TAU / (COARSE_BINS * COARSE_BLOCK) as f32 / order as f32;
        let reach = (widest / bin).ceil().min(COARSE_BINS as f32) as usize;
        let (peak, clear) = strongest(&self.power, 1, reach);
        if clear < clear_bar(1, symbols.len().div_ceil(COARSE_BLOCK)) {
            return 0.0;
        }
        let rotation = peak_rotation(&self.power, peak, order);
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let phase = (rotation * (index as f32 + lead)).rem_euclid(std::f32::consts::TAU);
            *symbol *= Complex::from_polar(1.0, -phase);
        }
        rotation
    }

    /// Starts a sum of spectra over the frames [`Self::add`] takes next.
    pub(super) fn start(&mut self) {
        self.summed.fill(0.0);
        self.frames = 0;
    }

    /// Adds the spectrum of one more frame, of the same kind and read at the same guess of
    /// the carrier as those before it, and returns the rotation they show together once a
    /// bin stands clear of the noise. A frame too short or too faint to show its carrier
    /// alone shows it with its neighbours.
    pub(super) fn add(&mut self, symbols: &[Complex<f32>], order: i32) -> Option<f32> {
        self.transform(symbols, order);
        for (sum, power) in self.summed.iter_mut().zip(&self.power) {
            *sum += power;
        }
        self.frames += 1;
        let (peak, clear) = strongest(&self.summed, self.frames, COARSE_BINS);
        let bar = clear_bar(self.frames, symbols.len().div_ceil(COARSE_BLOCK));
        (clear >= bar).then(|| peak_rotation(&self.summed, peak, order))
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

/// What the fourth power of a symbol loses to a noise power of `noise` against a signal of
/// one: 16N + 72N^2 + 96N^3 + 24N^4.
fn quartic_loss(noise: f32) -> f32 {
    noise * (16.0 + noise * (72.0 + noise * (96.0 + noise * 24.0)))
}

/// How far either side of a block of a QPSK carrier its neighbours' fourth powers are summed
/// with its own at a noise power of `noise`. None where one [`POWER_BLOCK`] is clear enough to
/// stand alone, down to about 5 dB.
pub(super) fn quartic_reach(noise: f32) -> Option<usize> {
    let wanted = POWER_SNR * quartic_loss(noise);
    (wanted > POWER_BLOCK as f32).then(|| (wanted / 2.0).min(LONGEST_REACH as f32) as usize)
}

/// The weight a phase read off `known` symbols carries among sums of fourth powers of symbols
/// of power `signal`: the size of the sum that says as much of the phase.
pub(super) fn quartic_weight(known: usize, noise: f32, signal: f32) -> f32 {
    signal * signal * quartic_loss(noise) * known as f32 / (16.0 * noise.max(f32::MIN_POSITIVE))
}

/// How far either side of a block of known symbols its neighbours are summed with it, where
/// such blocks fill `share` of a frame received at an SNR of `snr`.
pub(super) fn known_reach(snr: f32, share: f32) -> usize {
    let wanted = KNOWN_SNR / (2.0 * (snr * share).max(f32::MIN_POSITIVE));
    wanted.min(LONGEST_REACH as f32) as usize
}

/// Appends the `order`th power of `symbols` summed over each [`POWER_BLOCK`], with where the
/// block's middle sits when the first symbol sits at `origin`. The plain power, which says
/// the most of a faint carrier's phase.
pub(super) fn power_sums(
    symbols: &[Complex<f32>],
    order: i32,
    reference: Complex<f32>,
    origin: usize,
    out: &mut Vec<(usize, Complex<f32>)>,
) {
    out.extend(symbols.chunks(POWER_BLOCK).enumerate().map(|(block, run)| {
        let sum: Complex<f32> = run.iter().map(|symbol| symbol.powi(order)).sum();
        (
            origin + block * POWER_BLOCK + run.len() / 2,
            sum * reference.conj(),
        )
    }));
}

fn lined_up(sums: &[(usize, Complex<f32>)], turn: f32) -> f32 {
    sums.iter()
        .fold(Complex::new(0.0f32, 0.0), |sum, &(position, value)| {
            sum + value * Complex::from_polar(1.0, -turn * position as f32)
        })
        .norm_sqr()
}

/// The turn, at most `widest` radians a symbol either way, that lines up the most of `sums`.
fn shared_turn(sums: &[(usize, Complex<f32>)], widest: f32) -> f32 {
    let span = match (sums.first(), sums.last()) {
        (Some(first), Some(last)) if last.0 > first.0 => (last.0 - first.0) as f32,
        _ => return 0.0,
    };
    let mut step = TURN_STEP / span;
    let steps = (widest / step).ceil() as i32;
    let mut best = (0.0f32, f32::NEG_INFINITY);
    for turn in (-steps..=steps).map(|index| index as f32 * step) {
        let power = lined_up(sums, turn);
        if power > best.1 {
            best = (turn, power);
        }
    }
    for _ in 0..TURN_REFINEMENTS {
        step /= 2.0;
        for turn in [best.0 - step, best.0 + step] {
            let power = lined_up(sums, turn);
            if power > best.1 {
                best = (turn, power);
            }
        }
    }
    best.0
}

/// Reads a phase at each of `sums`, the sums of stretches of a frame against what was sent
/// there and where their middles sit, too faint to give one each. Each is read off every sum
/// within `reach` of it, once the turn the frame shares is taken out of them all. Sums are
/// added, not their phases, so no step from one faint phase to the next can slip a cycle.
/// Returns the shared turn, in radians a symbol.
pub(super) fn follow(
    sums: &[(usize, Complex<f32>)],
    reach: usize,
    widest: f32,
    turned: &mut Vec<Complex<f32>>,
    out: &mut Vec<(usize, f32)>,
) -> f32 {
    let turn = shared_turn(sums, widest);
    turned.clear();
    turned.extend(
        sums.iter()
            .map(|&(position, sum)| sum * Complex::from_polar(1.0, -turn * position as f32)),
    );
    out.clear();
    let (mut low, mut high) = (0, 0);
    let mut previous = 0.0f32;
    for &(position, _) in sums {
        while sums[low].0 + reach < position {
            low += 1;
        }
        while high < sums.len() && sums[high].0 <= position + reach {
            high += 1;
        }
        let near: Complex<f32> = turned[low..high].iter().sum();
        let raw = near.arg();
        previous = raw + ((previous - raw) / std::f32::consts::TAU).round() * std::f32::consts::TAU;
        out.push((position, previous + turn * position as f32));
    }
    turn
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

/// The slope of the least squares line through phase anchors, in radians a symbol.
pub(super) fn anchored_drift(anchors: &[(usize, f32)]) -> f32 {
    let count = anchors.len() as f32;
    if count < 2.0 {
        return 0.0;
    }
    let position = anchors.iter().map(|a| a.0 as f32).sum::<f32>() / count;
    let phase = anchors.iter().map(|a| a.1).sum::<f32>() / count;
    let (covariance, spread) = anchors
        .iter()
        .fold((0.0f32, 0.0f32), |(c, s), &(at, anchor)| {
            let offset = at as f32 - position;
            (c + offset * (anchor - phase), s + offset * offset)
        });
    if spread > 0.0 {
        covariance / spread
    } else {
        0.0
    }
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

    struct Hiss(u32);

    impl Hiss {
        fn uniform(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            (self.0 >> 8) as f32 / (1 << 24) as f32
        }

        /// Complex noise of power `power`.
        fn next(&mut self, power: f32) -> Complex<f32> {
            let size = (-power * self.uniform().max(1e-9).ln()).sqrt();
            Complex::from_polar(size, std::f32::consts::TAU * self.uniform())
        }
    }

    /// A phase that wanders: a turn that speeds up over the frame.
    fn wander(position: usize) -> f32 {
        let at = position as f32;
        0.3 + 2e-4 * at + 1e-9 * at * at
    }

    #[test]
    fn a_fainter_carrier_is_summed_with_more_of_its_neighbours() {
        assert_eq!(quartic_reach(0.0), None);
        assert_eq!(quartic_reach(0.2), None);
        assert_eq!(quartic_reach(0.5), Some(158));
        assert_eq!(quartic_reach(1.0), Some(832));
        assert_eq!(quartic_reach(1.8), Some(LONGEST_REACH));
        assert_eq!(quartic_reach(f32::INFINITY), Some(LONGEST_REACH));
        assert_eq!(known_reach(10.0, 0.05), 96);
        assert_eq!(known_reach(0.1, 0.05), LONGEST_REACH);
        assert_eq!(known_reach(0.0, 0.05), LONGEST_REACH);
    }

    #[test]
    fn summed_neighbours_hold_a_carrier_single_blocks_lose() {
        let mut hiss = Hiss(0x9e37_79b9);
        let turn = |index: usize| 0.3 + 1.5e-5 * index as f32;
        let reference = Complex::from_polar(1.0, std::f32::consts::FRAC_PI_4).powi(4);
        let noisy: Vec<Complex<f32>> = (0..32_400)
            .map(|index| {
                let quadrant = (hiss.uniform() * 4.0) as i32;
                let point = Complex::from_polar(
                    1.0,
                    std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * quadrant as f32,
                );
                point * Complex::from_polar(1.0, turn(index)) + hiss.next(1.6)
            })
            .collect();
        let reach = quartic_reach(1.6).expect("a faint carrier");
        let mut sums = vec![(0, Complex::new(quartic_weight(90, 1.6, 1.0), 0.0))];
        power_sums(&noisy, 4, reference, 45, &mut sums);
        let (mut turned, mut anchors) = (Vec::new(), Vec::new());
        let shared = follow(&sums, reach, 4e-4, &mut turned, &mut anchors) / 4.0;
        assert!((shared - 1.5e-5).abs() < 1e-5, "{shared}");
        for &(position, phase) in &anchors[1..] {
            let off = phase / 4.0 - turn(position - 45);
            assert!(off.abs() < 0.25, "{off} at {position}");
        }
        let mut phases = Vec::new();
        power_phases(&noisy, 4, reference, POWER_BLOCK, &mut phases);
        let worst = (0..noisy.len())
            .step_by(97)
            .map(|index| (phase_at(&phases, POWER_BLOCK, index) - turn(index)).abs())
            .fold(0.0f32, f32::max);
        assert!(worst > 0.7, "{worst}");
    }

    #[test]
    fn faint_pilots_are_followed_through_a_wandering_carrier_without_a_slip() {
        for seed in 1..=20u32 {
            let mut hiss = Hiss(seed.wrapping_mul(0x1234_5678) | 1);
            let sums: Vec<(usize, Complex<f32>)> = (0..46)
                .map(|block| {
                    let position = 495 + block * 738;
                    let (size, noise) = if block == 0 {
                        (986.0, 9_860.0)
                    } else {
                        (36.0, 360.0)
                    };
                    (
                        position,
                        Complex::from_polar(size, wander(position)) + hiss.next(noise),
                    )
                })
                .collect();
            let (mut turned, mut anchors) = (Vec::new(), Vec::new());
            let shared = follow(
                &sums,
                known_reach(0.1, 0.047),
                2e-3,
                &mut turned,
                &mut anchors,
            );
            assert!((shared - 2.3e-4).abs() < 5e-5, "seed {seed}: {shared}");
            for &(position, phase) in &anchors {
                let off = phase - wander(position);
                assert!(off.abs() < 0.6, "seed {seed}: {off} at {position}");
            }
        }
    }

    /// A faint QPSK frame of `symbols` symbols turning `turn` radians a symbol.
    fn faint_frame(hiss: &mut Hiss, symbols: usize, turn: f32, noise: f32) -> Vec<Complex<f32>> {
        (0..symbols)
            .map(|index| {
                let quadrant = (hiss.uniform() * 4.0) as i32;
                let point = Complex::from_polar(
                    1.0,
                    std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * quadrant as f32,
                );
                point * Complex::from_polar(1.0, turn * index as f32) + hiss.next(noise)
            })
            .collect()
    }

    #[test]
    fn more_frames_summed_set_a_higher_bar_and_a_shorter_frame_a_lower_one() {
        assert!(
            (clear_bar(1, 2_025) - 12.9).abs() < 0.1,
            "{}",
            clear_bar(1, 2_025)
        );
        assert!(
            (clear_bar(2, 2_025) - 15.7).abs() < 0.2,
            "{}",
            clear_bar(2, 2_025)
        );
        assert!(
            (clear_bar(4, 2_025) - 20.4).abs() < 0.3,
            "{}",
            clear_bar(4, 2_025)
        );
        assert!(
            (clear_bar(1, 518) - 11.5).abs() < 0.1,
            "{}",
            clear_bar(1, 518)
        );
    }

    #[test]
    fn short_faint_frames_show_together_the_carrier_none_shows_alone() {
        let mut coarse = CoarseFrequency::new();
        let mut alone = 0;
        let mut together = 0;
        for seed in 1..=40u32 {
            let mut hiss = Hiss(seed.wrapping_mul(0x9e37_79b9) | 1);
            coarse.start();
            let mut shown = None;
            for frame in 0..4 {
                let symbols = faint_frame(&mut hiss, 8_280, 0.02, 1.6);
                shown = coarse.add(&symbols, 4);
                if frame == 0 {
                    alone += usize::from(shown.is_some());
                }
                if shown.is_some() {
                    break;
                }
            }
            if let Some(turn) = shown {
                together += 1;
                assert!((turn - 0.02).abs() < 1e-4, "seed {seed}: {turn}");
            }
        }
        assert!(alone < 30, "{alone} of 40 alone");
        assert!(together >= 39, "{together} of 40 together");
    }

    #[test]
    fn noise_seldom_shows_a_carrier_and_never_one_far_off_a_locked_one() {
        let mut coarse = CoarseFrequency::new();
        let mut hiss = Hiss(0x0bad_5eed);
        let mut shown = 0;
        for _ in 0..200 {
            let mut noise: Vec<Complex<f32>> = (0..8_280).map(|_| hiss.next(1.0)).collect();
            coarse.start();
            shown += usize::from(coarse.add(&noise, 4).is_some());
            let turn = coarse.remove(&mut noise, 4, 45.5, 2e-3);
            assert!(turn.abs() <= 2.1e-3, "{turn}");
        }
        assert!(shown <= 8, "{shown} of 200");
    }

    #[test]
    fn clear_sums_stand_alone() {
        let sums: Vec<(usize, Complex<f32>)> = (0..10)
            .map(|block| {
                (
                    45 + block * 1_476,
                    Complex::from_polar(36.0, 0.1 * block as f32),
                )
            })
            .collect();
        let (mut turned, mut anchors) = (Vec::new(), Vec::new());
        follow(
            &sums,
            known_reach(10.0, 0.024),
            2e-3,
            &mut turned,
            &mut anchors,
        );
        for (block, &(_, phase)) in anchors.iter().enumerate() {
            assert!((phase - 0.1 * block as f32).abs() < 1e-3, "{phase}");
        }
    }
}
