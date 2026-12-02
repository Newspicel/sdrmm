use num_complex::Complex;

use super::{MAX_BITS, llr, signed};

/// Points searched side by side; the quadrants of 64 and 256QAM hold whole multiples of it.
const LANES: usize = 8;

/// Label bits that pick a lane.
const LANE_BITS: usize = LANES.trailing_zeros() as usize;

/// The most points a quadrant holds, 256QAM's 64.
const MAX_POINTS: usize = 64;

/// Label bits below the two sign bits, at most 256QAM's six.
const MAX_LOWER: usize = 6;

/// A constellation built from its first quadrant `w` by A/322 6.3.4.2: the label's MSB `y_0`
/// mirrors the quadrant to negative imaginary, `y_1` to negative real, and the lower bits pick
/// a point of `w`. Every `w` lies in the closed first quadrant, so of the four mirror images
/// of a point the one in the received cell's quadrant is the closest; the search therefore runs
/// on `|re| + j|im|` against `w` alone, plus one search each with a sign flipped.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Quadrant {
    re: Box<[f32]>,
    im: Box<[f32]>,
    lower: usize,
}

/// Nearest squared distances of a folded cell: to any point, and to any point across the
/// imaginary or the real axis.
struct Folded {
    best: f32,
    across_re: f32,
    across_im: f32,
}

impl Quadrant {
    pub(super) fn new(w: &[[f32; 2]]) -> Self {
        Self {
            re: w.iter().map(|p| p[0]).collect(),
            im: w.iter().map(|p| p[1]).collect(),
            lower: w.len().trailing_zeros() as usize,
        }
    }

    pub(super) fn point(&self, label: u16) -> Complex<f32> {
        let index = usize::from(label) & (self.re.len() - 1);
        let quarter = usize::from(label) >> self.lower;
        let re = self.re[index];
        let im = self.im[index];
        Complex::new(
            if quarter & 1 == 1 { -re } else { re },
            if quarter & 2 == 2 { -im } else { im },
        )
    }

    pub(super) fn nearest(&self, y: Complex<f32>) -> u16 {
        let (fa, fb) = (y.re.abs(), y.im.abs());
        let mut best = (f32::INFINITY, 0usize);
        for (i, (&re, &im)) in self.re.iter().zip(self.im.iter()).enumerate() {
            let d = (fa - re) * (fa - re) + (fb - im) * (fb - im);
            if d < best.0 {
                best = (d, i);
            }
        }
        let quarter = u16::from(y.im < 0.0) << 1 | u16::from(y.re < 0.0);
        quarter << self.lower | best.1 as u16
    }

    /// Unscaled soft bits in label order.
    pub(super) fn soft(&self, y: Complex<f32>, out: &mut [f32; MAX_BITS]) {
        let (fa, fb) = (y.re.abs(), y.im.abs());
        let mut zero = [f32::INFINITY; MAX_LOWER];
        let mut one = [f32::INFINITY; MAX_LOWER];
        let folded = if self.re.len() >= LANES {
            self.lane_search(fa, fb, &mut zero, &mut one)
        } else {
            self.scan(fa, fb, &mut zero, &mut one)
        };
        out[0] = signed(y.im, folded.best, folded.across_im);
        out[1] = signed(y.re, folded.best, folded.across_re);
        let width = self.lower + 2;
        for (j, (&zero, &one)) in zero.iter().zip(&one).take(self.lower).enumerate() {
            out[width - 1 - j] = llr(zero, one);
        }
    }

    fn scan(
        &self,
        fa: f32,
        fb: f32,
        zero: &mut [f32; MAX_LOWER],
        one: &mut [f32; MAX_LOWER],
    ) -> Folded {
        let mut folded = Folded {
            best: f32::INFINITY,
            across_re: f32::INFINITY,
            across_im: f32::INFINITY,
        };
        for (i, (&re, &im)) in self.re.iter().zip(self.im.iter()).enumerate() {
            let (dr, di, sr, si) = (fa - re, fb - im, fa + re, fb + im);
            let d = dr * dr + di * di;
            folded.best = folded.best.min(d);
            folded.across_re = folded.across_re.min(sr * sr + di * di);
            folded.across_im = folded.across_im.min(dr * dr + si * si);
            for j in 0..self.lower {
                let side = if i >> j & 1 == 1 {
                    &mut one[j]
                } else {
                    &mut zero[j]
                };
                *side = side.min(d);
            }
        }
        folded
    }

    /// The search over eight points at a time: per lane minima settle the three label bits that
    /// pick a lane, per block minima the bits that pick a block of eight.
    fn lane_search(
        &self,
        fa: f32,
        fb: f32,
        zero: &mut [f32; MAX_LOWER],
        one: &mut [f32; MAX_LOWER],
    ) -> Folded {
        let mut lanes = [f32::INFINITY; LANES];
        let mut across_re = [f32::INFINITY; LANES];
        let mut across_im = [f32::INFINITY; LANES];
        let mut blocks = [f32::INFINITY; MAX_POINTS / LANES];
        let (re, _) = self.re.as_chunks::<LANES>();
        let (im, _) = self.im.as_chunks::<LANES>();
        for ((re, im), block) in re.iter().zip(im).zip(blocks.iter_mut()) {
            let mut d = [0.0f32; LANES];
            for l in 0..LANES {
                let (dr, di, sr, si) = (fa - re[l], fb - im[l], fa + re[l], fb + im[l]);
                d[l] = dr * dr + di * di;
                lanes[l] = lanes[l].min(d[l]);
                across_re[l] = across_re[l].min(sr * sr + di * di);
                across_im[l] = across_im[l].min(dr * dr + si * si);
            }
            *block = smallest(&d);
        }
        for j in 0..LANE_BITS {
            (zero[j], one[j]) = split(&lanes, j);
        }
        let blocks = &blocks[..self.re.len() / LANES];
        for j in LANE_BITS..self.lower {
            (zero[j], one[j]) = split(blocks, j - LANE_BITS);
        }
        Folded {
            best: smallest(&lanes),
            across_re: smallest(&across_re),
            across_im: smallest(&across_im),
        }
    }
}

fn smallest(values: &[f32]) -> f32 {
    values.iter().fold(f32::INFINITY, |m, &v| m.min(v))
}

/// The smallest value whose index has bit `bit` clear, and the smallest with it set.
fn split(values: &[f32], bit: usize) -> (f32, f32) {
    values
        .iter()
        .enumerate()
        .fold((f32::INFINITY, f32::INFINITY), |(zero, one), (i, &v)| {
            if i >> bit & 1 == 1 {
                (zero, one.min(v))
            } else {
                (zero.min(v), one)
            }
        })
}
