//! Wiener interpolation across frequency from pilots on a regular grid, designed for a
//! measured delay span: the first path, the spread, and the pilot noise.

use std::f64::consts::{PI, TAU};

use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

pub const TAPS: usize = 8;
/// The widest pilot spacing a filter is designed for: a DVB-T2 MISO pilot group under PP6 or
/// PP7, which holds every other pilot of a 24 carrier grid.
pub const MAX_SPACING: usize = 48;
const PATH_FLOOR: f32 = 1.0 / 16.0;
const PRECURSOR_SHARE: f32 = 0.1;
const CLASSES: usize = MAX_SPACING * (TAPS - 1) + 1;

#[derive(Clone, Copy, Debug, PartialEq)]
/// The pilot grid and channel a filter is designed for. Delays are in samples of an `fft`
/// long symbol.
pub struct Design {
    pub spacing: usize,
    pub fft: usize,
    pub first: f32,
    pub width: f32,
    pub noise: f32,
}

impl Design {
    fn quantised(self) -> Self {
        Self {
            first: self.first.round(),
            width: (self.width / 4.0).ceil() * 4.0,
            noise: 2f32.powf(self.noise.max(1e-6).log2().round()),
            ..self
        }
    }
}

pub struct FrequencyFilter {
    design: Option<Design>,
    weights_re: Box<[[f32; TAPS]; CLASSES]>,
    weights_im: Box<[[f32; TAPS]; CLASSES]>,
}

impl Default for FrequencyFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl FrequencyFilter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            design: None,
            weights_re: Box::new([[0.0; TAPS]; CLASSES]),
            weights_im: Box::new([[0.0; TAPS]; CLASSES]),
        }
    }

    /// Designs the filter; a spacing past [`MAX_SPACING`] leaves it without one, so
    /// [`Self::apply`] gives zeros.
    pub fn prepare(&mut self, design: Design) {
        if design.spacing == 0 || design.spacing > MAX_SPACING {
            self.design = None;
            return;
        }
        let design = design.quantised();
        if self.design == Some(design) {
            return;
        }
        let correlation = Correlation::new(design);
        let inverse = invert(&correlation.gram(design));
        let max_class = design.spacing * (TAPS - 1);
        for class in 0..=max_class.min(CLASSES - 1) {
            let w = correlation.weights(&inverse, class, design.spacing);
            for i in 0..TAPS {
                self.weights_re[class][i] = w[i].re;
                self.weights_im[class][i] = w[i].im;
            }
        }
        self.design = Some(design);
    }

    /// What share of the noise on a pilot is left in its residual against the filtered
    /// channel, for an interior pilot on the grid: `|1 - w_c|^2 + sum |w_i|^2` over the other
    /// taps. Dividing a residual by it gives the pilot noise without the part the filter
    /// follows. None before a design.
    #[must_use]
    pub fn residual_share(&self) -> Option<f32> {
        let design = self.design?;
        let centre = TAPS / 2 - 1;
        let class = centre * design.spacing;
        let share = (0..TAPS)
            .map(|i| {
                let w = Complex::new(self.weights_re[class][i], self.weights_im[class][i]);
                if i == centre {
                    (Complex::new(1.0, 0.0) - w).norm_sqr()
                } else {
                    w.norm_sqr()
                }
            })
            .sum::<f32>();
        (share > 0.0).then_some(share)
    }

    /// The channel at carrier `k` from `count` pilots, the first at carrier `first`.
    #[must_use]
    pub fn at(
        &self,
        anchors: &impl Fn(usize) -> Complex<f32>,
        first: usize,
        count: usize,
        k: usize,
    ) -> Complex<f32> {
        let Some(design) = self.design else {
            return Complex::new(0.0, 0.0);
        };
        if count < TAPS {
            return Complex::new(0.0, 0.0);
        }
        let spacing = design.spacing;
        let nearest = k.saturating_sub(first) / spacing;
        let start = (nearest + 1).saturating_sub(TAPS / 2).min(count - TAPS);
        let class = (k as isize - (first + start * spacing) as isize)
            .clamp(0, (spacing * (TAPS - 1)) as isize) as usize;
        let mut ar = [0.0f32; TAPS];
        let mut ai = [0.0f32; TAPS];
        for i in 0..TAPS {
            let a = anchors(start + i);
            ar[i] = a.re;
            ai[i] = a.im;
        }
        dot8(&self.weights_re[class], &self.weights_im[class], &ar, &ai)
    }

    pub fn apply(
        &self,
        anchors: impl Fn(usize) -> Complex<f32>,
        first: usize,
        count: usize,
        out: &mut [Complex<f32>],
    ) {
        let Some(design) = self.design else {
            out.fill(Complex::new(0.0, 0.0));
            return;
        };
        if count < TAPS || out.is_empty() {
            out.fill(Complex::new(0.0, 0.0));
            return;
        }
        let spacing = design.spacing;
        let max_start = count - TAPS;
        let max_class = spacing * (TAPS - 1);
        let len = out.len();
        let mut ar = [0.0f32; TAPS];
        let mut ai = [0.0f32; TAPS];
        for i in 0..TAPS {
            let a = anchors(i);
            ar[i] = a.re;
            ai[i] = a.im;
        }
        if max_start == 0 {
            for (k, slot) in out.iter_mut().enumerate() {
                let class = if k <= first {
                    0
                } else {
                    (k - first).min(max_class)
                };
                *slot = dot8(&self.weights_re[class], &self.weights_im[class], &ar, &ai);
            }
            return;
        }
        let half = TAPS / 2;
        let interior_start = (first + half * spacing).min(len);
        for (k, slot) in out[..interior_start].iter_mut().enumerate() {
            let class = k.saturating_sub(first);
            *slot = dot8(&self.weights_re[class], &self.weights_im[class], &ar, &ai);
        }
        let interior_groups = max_start.saturating_sub(1);
        let interior_end = (interior_start + interior_groups * spacing).min(len);
        let full_groups = (interior_end - interior_start) / spacing;
        let base_class = (half - 1) * spacing;
        let mut k = interior_start;
        let mut start = 0usize;
        for group in 0..full_groups {
            start = group + 1;
            ar.copy_within(1.., 0);
            ai.copy_within(1.., 0);
            let a = anchors(start + TAPS - 1);
            ar[TAPS - 1] = a.re;
            ai[TAPS - 1] = a.im;
            dot8_block(
                &self.weights_re[base_class..base_class + spacing],
                &self.weights_im[base_class..base_class + spacing],
                &ar,
                &ai,
                &mut out[k..k + spacing],
            );
            k += spacing;
        }
        if k < len {
            let next_start = if k < interior_end {
                start + 1
            } else {
                max_start
            };
            if next_start == start + 1 {
                ar.copy_within(1.., 0);
                ai.copy_within(1.., 0);
                let a = anchors(next_start + TAPS - 1);
                ar[TAPS - 1] = a.re;
                ai[TAPS - 1] = a.im;
            } else if next_start != start {
                for i in 0..TAPS {
                    let a = anchors(next_start + i);
                    ar[i] = a.re;
                    ai[i] = a.im;
                }
            }
            let base = first + next_start * spacing;
            for (offset, slot) in out[k..].iter_mut().enumerate() {
                let idx = k + offset;
                let class = if idx <= base {
                    0
                } else {
                    (idx - base).min(max_class)
                };
                *slot = dot8(&self.weights_re[class], &self.weights_im[class], &ar, &ai);
            }
        }
    }
}

#[inline(always)]
fn dot8(wr: &[f32; TAPS], wi: &[f32; TAPS], ar: &[f32; TAPS], ai: &[f32; TAPS]) -> Complex<f32> {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vaddvq_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vmulq_f32};
        unsafe {
            let wr0 = vld1q_f32(wr.as_ptr());
            let wr1 = vld1q_f32(wr.as_ptr().add(4));
            let wi0 = vld1q_f32(wi.as_ptr());
            let wi1 = vld1q_f32(wi.as_ptr().add(4));
            let ar0 = vld1q_f32(ar.as_ptr());
            let ar1 = vld1q_f32(ar.as_ptr().add(4));
            let ai0 = vld1q_f32(ai.as_ptr());
            let ai1 = vld1q_f32(ai.as_ptr().add(4));
            let re = vfmsq_f32(
                vfmaq_f32(vfmsq_f32(vmulq_f32(wr0, ar0), wi0, ai0), wr1, ar1),
                wi1,
                ai1,
            );
            let im = vfmaq_f32(
                vfmaq_f32(vfmaq_f32(vmulq_f32(wr0, ai0), wi0, ar0), wr1, ai1),
                wi1,
                ar1,
            );
            Complex::new(vaddvq_f32(re), vaddvq_f32(im))
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        for i in 0..TAPS {
            re = sdrmm_dsp::madd(wr[i], ar[i], re);
            re = sdrmm_dsp::madd(-wi[i], ai[i], re);
            im = sdrmm_dsp::madd(wr[i], ai[i], im);
            im = sdrmm_dsp::madd(wi[i], ar[i], im);
        }
        Complex::new(re, im)
    }
}

#[inline(always)]
fn dot8_block(
    wr: &[[f32; TAPS]],
    wi: &[[f32; TAPS]],
    ar: &[f32; TAPS],
    ai: &[f32; TAPS],
    out: &mut [Complex<f32>],
) {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vaddvq_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vmulq_f32};
        unsafe {
            let ar0 = vld1q_f32(ar.as_ptr());
            let ar1 = vld1q_f32(ar.as_ptr().add(4));
            let ai0 = vld1q_f32(ai.as_ptr());
            let ai1 = vld1q_f32(ai.as_ptr().add(4));
            for ((slot, r), m) in out.iter_mut().zip(wr).zip(wi) {
                let wr0 = vld1q_f32(r.as_ptr());
                let wr1 = vld1q_f32(r.as_ptr().add(4));
                let wi0 = vld1q_f32(m.as_ptr());
                let wi1 = vld1q_f32(m.as_ptr().add(4));
                let re = vfmsq_f32(
                    vfmaq_f32(vfmsq_f32(vmulq_f32(wr0, ar0), wi0, ai0), wr1, ar1),
                    wi1,
                    ai1,
                );
                let im = vfmaq_f32(
                    vfmaq_f32(vfmaq_f32(vmulq_f32(wr0, ai0), wi0, ar0), wr1, ai1),
                    wi1,
                    ar1,
                );
                *slot = Complex::new(vaddvq_f32(re), vaddvq_f32(im));
            }
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for ((slot, r), m) in out.iter_mut().zip(wr).zip(wi) {
            *slot = dot8(r, m, ar, ai);
        }
    }
}

/// The first and last path delay of a pilot response, `None` for silence.
pub fn measure_span(
    profile: &mut [Complex<f32>],
    inverse: &mut Transform,
    values: impl Fn(usize) -> Complex<f32>,
    count: usize,
    period: f32,
    guard: usize,
) -> Option<(f32, f32)> {
    if count < profile.len() {
        profile[count..].fill(Complex::new(0.0, 0.0));
    }
    if count > 0 {
        let step_angle = TAU / count as f64;
        let (sin_s, cos_s) = step_angle.sin_cos();
        let (sin_0, cos_0) = (0.5 * step_angle).sin_cos();
        let mut cr = cos_0;
        let mut ci = sin_0;
        for (m, slot) in profile.iter_mut().take(count).enumerate() {
            let taper = 0.5 - 0.5 * cr as f32;
            *slot = values(m) * taper;
            let next_r = cr * cos_s - ci * sin_s;
            ci = cr * sin_s + ci * cos_s;
            cr = next_r;
        }
    }
    inverse.process(profile);
    let strongest = max_norm_sqr(profile);
    if !(strongest > 0.0 && strongest.is_finite()) {
        return None;
    }
    let len = profile.len();
    let per_index = period / len as f32;
    let early = ((period - guard as f32) / 2.0).max(period * PRECURSOR_SHARE);
    let first_late = (((period - early) / per_index).ceil() as usize).min(len);
    let delay = |j: usize| {
        let delay = j as f32 * per_index;
        if j >= first_late {
            delay - period
        } else {
            delay
        }
    };
    let strong = |j: &usize| profile[*j].norm_sqr() >= strongest * PATH_FLOOR;
    let first = (first_late..len).chain(0..first_late).find(strong)?;
    let last = (0..first_late)
        .rev()
        .chain((first_late..len).rev())
        .find(strong)?;
    Some((delay(first), delay(last).max(delay(first))))
}

fn max_norm_sqr(samples: &[Complex<f32>]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vdupq_n_f32, vfmaq_f32, vld2q_f32, vmaxnmq_f32, vmaxnmvq_f32, vmulq_f32,
        };
        let (blocks, rest) = samples.as_chunks::<8>();
        let mut best = unsafe {
            let mut m0 = vdupq_n_f32(0.0);
            let mut m1 = vdupq_n_f32(0.0);
            for block in blocks {
                let p = block.as_ptr().cast::<f32>();
                let v0 = vld2q_f32(p);
                let v1 = vld2q_f32(p.add(8));
                let n0 = vfmaq_f32(vmulq_f32(v0.1, v0.1), v0.0, v0.0);
                let n1 = vfmaq_f32(vmulq_f32(v1.1, v1.1), v1.0, v1.0);
                m0 = vmaxnmq_f32(m0, n0);
                m1 = vmaxnmq_f32(m1, n1);
            }
            let (quads, tail) = rest.as_chunks::<4>();
            for quad in quads {
                let v = vld2q_f32(quad.as_ptr().cast());
                m0 = vmaxnmq_f32(m0, vfmaq_f32(vmulq_f32(v.1, v.1), v.0, v.0));
            }
            let mut peak = vmaxnmvq_f32(vmaxnmq_f32(m0, m1));
            for sample in tail {
                peak = peak.max(sample.norm_sqr());
            }
            peak
        };
        if best < 0.0 {
            best = 0.0;
        }
        best
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        samples.iter().map(Complex::norm_sqr).fold(0.0f32, f32::max)
    }
}

type Matrix = [[Complex<f64>; TAPS]; TAPS];

/// How a carrier relates to one `distance` carriers above it, for every distance two taps or a
/// tap and a carrier can stand apart. Below it the relation is the conjugate.
struct Correlation {
    turns: [Complex<f64>; CLASSES],
    shares: [f64; CLASSES],
}

impl Correlation {
    fn new(design: Design) -> Self {
        let width = f64::from(design.width.max(1.0));
        let centre = f64::from(design.first) + width / 2.0;
        let fft = design.fft as f64;
        let used = design.spacing * (TAPS - 1) + 1;
        let mut turns = [Complex::new(1.0, 0.0); CLASSES];
        let mut shares = [1.0; CLASSES];
        for (distance, (turn, share)) in turns.iter_mut().zip(&mut shares).enumerate().take(used) {
            let distance = distance as f64;
            *turn = Complex::from_polar(1.0, -TAU * distance * centre / fft);
            let x = PI * distance * width / fft;
            if x > 1e-9 {
                *share = x.sin() / x;
            }
        }
        Self { turns, shares }
    }

    /// The turn the channel's centre delay gives over `from` to `to`, and how much of the
    /// channel is still alike.
    fn between(&self, from: usize, to: usize) -> (Complex<f64>, f64) {
        let distance = from.abs_diff(to);
        let turn = self.turns[distance];
        let turn = if to < from { turn.conj() } else { turn };
        (turn, self.shares[distance])
    }

    fn gram(&self, design: Design) -> Matrix {
        std::array::from_fn(|row| {
            std::array::from_fn(|col| {
                let (turn, share) = self.between(row * design.spacing, col * design.spacing);
                let noise = if row == col {
                    f64::from(design.noise)
                } else {
                    0.0
                };
                turn * share + noise
            })
        })
    }

    /// The taps for the carrier `class` above the first pilot, scaled so a channel at the
    /// centre delay comes through at its own level.
    fn weights(&self, inverse: &Matrix, class: usize, spacing: usize) -> [Complex<f32>; TAPS] {
        let paths: [(Complex<f64>, f64); TAPS] =
            std::array::from_fn(|tap| self.between(tap * spacing, class));
        let weights: [Complex<f64>; TAPS] = std::array::from_fn(|row| {
            inverse[row]
                .iter()
                .zip(&paths)
                .map(|(entry, (turn, share))| entry * turn * share)
                .sum()
        });
        let response: Complex<f64> = weights
            .iter()
            .zip(&paths)
            .map(|(weight, (turn, _))| weight * turn.conj())
            .sum();
        let gain = if response.norm_sqr() < 0.25 {
            Complex::new(1.0, 0.0)
        } else {
            response.inv()
        };
        weights.map(|weight| {
            let scaled = weight * gain;
            Complex::new(scaled.re as f32, scaled.im as f32)
        })
    }
}

/// All zeros for a singular matrix, which leaves the filter silent.
fn invert(matrix: &Matrix) -> Matrix {
    let zero = Complex::new(0.0, 0.0);
    let mut left = *matrix;
    let mut right: Matrix = std::array::from_fn(|row| {
        std::array::from_fn(|col| Complex::new(f64::from(u8::from(row == col)), 0.0))
    });
    for pivot in 0..TAPS {
        let best = (pivot..TAPS)
            .max_by(|&x, &y| {
                left[x][pivot]
                    .norm_sqr()
                    .total_cmp(&left[y][pivot].norm_sqr())
            })
            .unwrap_or(pivot);
        left.swap(pivot, best);
        right.swap(pivot, best);
        let lead = left[pivot][pivot];
        if lead.norm_sqr() < 1e-300 {
            return [[zero; TAPS]; TAPS];
        }
        let scale = lead.inv();
        for value in left[pivot].iter_mut().chain(&mut right[pivot]) {
            *value *= scale;
        }
        let (lead_left, lead_right) = (left[pivot], right[pivot]);
        for row in (0..TAPS).filter(|&row| row != pivot) {
            let factor = left[row][pivot];
            for (value, lead) in left[row].iter_mut().zip(&lead_left) {
                *value -= factor * lead;
            }
            for (value, lead) in right[row].iter_mut().zip(&lead_right) {
                *value -= factor * lead;
            }
        }
    }
    right
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(paths: &[(f64, Complex<f64>)], k: usize, fft: usize) -> Complex<f32> {
        let value: Complex<f64> = paths
            .iter()
            .map(|&(delay, gain)| {
                gain * Complex::from_polar(1.0, -TAU * k as f64 * delay / fft as f64)
            })
            .sum();
        Complex::new(value.re as f32, value.im as f32)
    }

    fn worst_error(spacing: usize, paths: &[(f64, Complex<f64>)], first: f32, width: f32) -> f32 {
        let (fft, carriers) = (2048, 1705);
        let mut filter = FrequencyFilter::new();
        filter.prepare(Design {
            spacing,
            fft,
            first,
            width,
            noise: 1e-4,
        });
        let count = (carriers - 1) / spacing + 1;
        let mut out = vec![Complex::new(0.0, 0.0); carriers];
        filter.apply(|m| channel(paths, m * spacing, fft), 0, count, &mut out);
        out.iter()
            .enumerate()
            .skip(TAPS * spacing)
            .take(carriers - 2 * TAPS * spacing)
            .map(|(k, &h)| (h - channel(paths, k, fft)).norm())
            .fold(0.0, f32::max)
    }

    #[test]
    fn the_residual_share_is_the_noise_a_residual_keeps() {
        let (fft, spacing, count) = (8192, 12, 4000);
        let mut filter = FrequencyFilter::new();
        filter.prepare(Design {
            spacing,
            fft,
            first: -4.0,
            width: 200.0,
            noise: 0.1,
        });
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut uniform = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let noise: Vec<Complex<f32>> = (0..count)
            .map(|_| {
                let radius = (-uniform().ln()).sqrt();
                let angle = TAU * uniform();
                Complex::new((radius * angle.cos()) as f32, (radius * angle.sin()) as f32)
            })
            .collect();
        let mut out = vec![Complex::new(0.0, 0.0); (count - 1) * spacing + 1];
        filter.apply(|m| noise[m], 0, count, &mut out);
        let interior = TAPS..count - TAPS;
        let kept = interior
            .clone()
            .map(|m| (noise[m] - out[m * spacing]).norm_sqr())
            .sum::<f32>()
            / interior.len() as f32;
        let share = filter.residual_share().expect("designed");
        assert!(
            (kept / share - 1.0).abs() < 0.08,
            "kept {kept} share {share}"
        );
        assert!(share < 1.0);
    }

    #[test]
    fn the_inverse_undoes_the_pilot_correlation() {
        for (spacing, noise) in [(3, 1e-6), (12, 0.01), (48, 1.0)] {
            let design = Design {
                spacing,
                fft: 8192,
                first: -8.0,
                width: 120.0,
                noise,
            };
            let gram = Correlation::new(design).gram(design);
            let inverse = invert(&gram);
            for (row, weights) in gram.iter().enumerate() {
                for col in 0..TAPS {
                    let value: Complex<f64> = weights
                        .iter()
                        .zip(&inverse)
                        .map(|(weight, line)| weight * line[col])
                        .sum();
                    let expected = f64::from(u8::from(row == col));
                    assert!((value - expected).norm() < 1e-7, "{spacing} {row} {col}");
                }
            }
        }
    }

    #[test]
    fn a_singular_design_gives_a_silent_filter() {
        let zero = Complex::new(0.0, 0.0);
        let inverse = invert(&[[zero; TAPS]; TAPS]);
        assert!(inverse.as_flattened().iter().all(|&value| value == zero));
    }

    #[test]
    fn a_long_echo_is_followed_between_pilots_three_carriers_apart() {
        let paths = [
            (0.0, Complex::new(1.0, 0.0)),
            (300.0, Complex::new(0.0, 0.9)),
        ];
        let worst = worst_error(3, &paths, -4.0, 312.0);
        assert!(worst < 0.05, "worst error {worst}");
    }

    #[test]
    fn a_short_channel_is_followed_on_the_sparse_grid() {
        let paths = [
            (0.0, Complex::new(0.8, 0.2)),
            (40.0, Complex::new(-0.4, 0.1)),
        ];
        let worst = worst_error(12, &paths, -4.0, 52.0);
        assert!(worst < 0.05, "worst error {worst}");
    }

    #[test]
    fn the_edges_stay_close_to_the_channel() {
        let (fft, carriers, spacing) = (2048, 1705, 3);
        let paths = [(5.0, Complex::new(1.0, 0.0))];
        let mut filter = FrequencyFilter::new();
        filter.prepare(Design {
            spacing,
            fft,
            first: 0.0,
            width: 16.0,
            noise: 1e-4,
        });
        let mut out = vec![Complex::new(0.0, 0.0); carriers];
        filter.apply(
            |m| channel(&paths, m * spacing, fft),
            0,
            (carriers - 1) / spacing + 1,
            &mut out,
        );
        for k in [0, 1, 2, carriers - 2, carriers - 1] {
            let error = (out[k] - channel(&paths, k, fft)).norm();
            assert!(error < 0.05, "carrier {k}: error {error}");
        }
    }
}
