use num_complex::Complex;

#[cfg(target_arch = "aarch64")]
pub(crate) use sliding::RealToComplex;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) use split::RealToComplex;

/// Complex taps over a real delay line, one sliding pass per row for both tap parts.
#[cfg(target_arch = "aarch64")]
mod sliding {
    use super::Complex;
    use crate::filter::fir::{Sample, neon::real_to_complex_blocks};

    #[derive(Clone, Debug)]
    pub(crate) struct RealToComplex {
        rows: Vec<(usize, std::ops::Range<usize>)>,
        re: Vec<f32>,
        im: Vec<f32>,
        reach: usize,
    }

    impl RealToComplex {
        pub(crate) fn new(taps: &[Complex<f32>], phases: usize, stride: usize) -> Self {
            let reversed: Vec<Complex<f32>> = taps.iter().rev().copied().collect();
            let zero = Complex::new(0.0, 0.0);
            let mut rows = Vec::with_capacity(phases);
            let mut re = Vec::with_capacity(taps.len());
            let mut im = Vec::with_capacity(taps.len());
            let mut farthest = 0usize;
            for phase in 0..phases.min(taps.len()) {
                let row: Vec<Complex<f32>> =
                    reversed[phase..].iter().step_by(phases).copied().collect();
                let Some(first) = row.iter().position(|&tap| tap != zero) else {
                    continue;
                };
                let last = row.iter().rposition(|&tap| tap != zero).unwrap_or(first);
                let start = re.len();
                re.extend(row[first..=last].iter().map(|tap| tap.re));
                im.extend(row[first..=last].iter().map(|tap| tap.im));
                let offset = phase * stride + first;
                farthest = farthest.max(offset + (last - first));
                rows.push((offset, start..re.len()));
            }
            Self {
                rows,
                re,
                im,
                reach: farthest + f32::LANES,
            }
        }

        pub(crate) fn process(&self, window: &[f32], out: &mut [Complex<f32>]) {
            real_to_complex_blocks(window, &self.rows, &self.re, &self.im, self.reach, out);
        }
    }
}

/// Complex taps over a real delay line, as one real filter per tap part.
#[cfg(not(target_arch = "aarch64"))]
mod split {
    use super::Complex;
    use crate::filter::fir::{
        Accumulate, Isa,
        kernel::{BLOCK_FLOATS, GROUP_BLOCKS},
        plan::Plan,
    };

    const GROUP: usize = GROUP_BLOCKS * BLOCK_FLOATS;

    #[derive(Clone, Debug)]
    pub(crate) struct RealToComplex {
        re: Plan<f32>,
        im: Plan<f32>,
        isa: Isa,
    }

    impl RealToComplex {
        pub(crate) fn new(taps: &[Complex<f32>], phases: usize, stride: usize) -> Self {
            let plan = |part: fn(&Complex<f32>) -> f32| {
                let taps: Vec<f32> = taps.iter().map(part).collect();
                Plan::new::<f32>(&taps, phases, stride, false)
            };
            Self {
                re: plan(|tap| tap.re),
                im: plan(|tap| tap.im),
                isa: Isa::detect(),
            }
        }

        pub(crate) fn process(&self, window: &[f32], out: &mut [Complex<f32>]) {
            let mut re = [0.0; GROUP];
            let mut im = [0.0; GROUP];
            for (index, group) in out.chunks_mut(GROUP).enumerate() {
                let window = &window[index * GROUP..];
                let (re, im) = (&mut re[..group.len()], &mut im[..group.len()]);
                f32::blocks::<false>(self.isa, window, &self.re, re);
                f32::blocks::<false>(self.isa, window, &self.im, im);
                for (slot, (&re, &im)) in group.iter_mut().zip(re.iter().zip(im.iter())) {
                    *slot = Complex::new(re, im);
                }
            }
        }
    }
}
