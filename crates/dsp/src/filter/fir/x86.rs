use num_complex::Complex;

use super::plan::Plan;

mod avx2;
mod avx512;
mod sse2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Isa {
    Sse2,
    Avx2,
    Avx512,
}

fn avx2_available() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")
}

fn avx512_at_full_clock() -> bool {
    is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512vbmi2")
}

impl Isa {
    pub(crate) fn detect() -> Self {
        if avx512_at_full_clock() {
            Self::Avx512
        } else if avx2_available() {
            Self::Avx2
        } else {
            Self::Sse2
        }
    }

    #[cfg(test)]
    pub(crate) fn available() -> Vec<Self> {
        [
            (Self::Sse2, true),
            (Self::Avx2, avx2_available()),
            (Self::Avx512, avx512_at_full_clock()),
        ]
        .into_iter()
        .filter_map(|(isa, available)| available.then_some(isa))
        .collect()
    }

    pub(crate) fn real_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<f32>,
        out: &mut [f32],
    ) {
        match self {
            Self::Sse2 => unsafe { sse2::real_blocks::<FOLD>(floats, plan, out) },
            Self::Avx2 => unsafe { avx2::real_blocks::<FOLD>(floats, plan, out) },
            Self::Avx512 => unsafe { avx512::real_blocks::<FOLD>(floats, plan, out) },
        }
    }

    pub(crate) fn complex_real_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<f32>,
        out: &mut [f32],
    ) {
        self.real_blocks::<FOLD>(floats, plan, out);
    }

    pub(crate) fn complex_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<Complex<f32>>,
        out: &mut [f32],
    ) {
        match self {
            Self::Sse2 => unsafe { sse2::complex_blocks::<FOLD>(floats, plan, out) },
            Self::Avx2 => unsafe { avx2::complex_blocks::<FOLD>(floats, plan, out) },
            Self::Avx512 => unsafe { avx512::complex_blocks::<FOLD>(floats, plan, out) },
        }
    }

    pub(crate) unsafe fn plane_dot<const N: usize>(
        self,
        re: [*const f32; N],
        im: [*const f32; N],
        taps: &[f32],
    ) -> [Complex<f32>; N] {
        match self {
            Self::Sse2 => unsafe { sse2::plane_dot(re, im, taps) },
            Self::Avx2 => unsafe { avx2::plane_dot(re, im, taps) },
            Self::Avx512 => unsafe { avx512::plane_dot(re, im, taps) },
        }
    }

    #[expect(clippy::too_many_arguments, reason = "strided SIMD batch dot")]
    pub(crate) unsafe fn plane_dot_strided(
        self,
        mut re_base: *const f32,
        mut im_base: *const f32,
        stride: usize,
        taps: &[f32],
        mut outputs: usize,
        mut out_base: *mut Complex<f32>,
        out_stride: usize,
    ) {
        unsafe {
            while outputs >= 4 {
                let re_ptrs = std::array::from_fn(|i| re_base.add(i * stride));
                let im_ptrs = std::array::from_fn(|i| im_base.add(i * stride));
                let values = self.plane_dot::<4>(re_ptrs, im_ptrs, taps);
                for (i, value) in values.into_iter().enumerate() {
                    out_base.add(i * out_stride).write(value);
                }
                re_base = re_base.add(4 * stride);
                im_base = im_base.add(4 * stride);
                out_base = out_base.add(4 * out_stride);
                outputs -= 4;
            }
            while outputs > 0 {
                let [value] = self.plane_dot::<1>([re_base], [im_base], taps);
                out_base.write(value);
                re_base = re_base.add(stride);
                im_base = im_base.add(stride);
                out_base = out_base.add(out_stride);
                outputs -= 1;
            }
        }
    }

    pub(crate) fn plane_interpolated(
        self,
        re: &[f32],
        im: &[f32],
        lower: &[f32],
        slope: &[f32],
        mu: f32,
    ) -> Complex<f32> {
        match self {
            Self::Sse2 => unsafe { sse2::plane_interpolated(re, im, lower, slope, mu) },
            Self::Avx2 => unsafe { avx2::plane_interpolated(re, im, lower, slope, mu) },
            Self::Avx512 => unsafe { avx512::plane_interpolated(re, im, lower, slope, mu) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Isa;

    #[test]
    fn every_isa_is_tested_where_the_runner_promises_it() {
        if std::env::var_os("SDRMM_REQUIRE_AVX512").is_some() {
            assert_eq!(Isa::available(), [Isa::Sse2, Isa::Avx2, Isa::Avx512]);
        }
    }
}
