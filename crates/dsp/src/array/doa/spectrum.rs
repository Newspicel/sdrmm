use std::ops::Range;

use num_complex::Complex;

use crate::array::manifold::SteeringGrid;
use crate::math::linalg::{CMat, Cholesky, Eigen, inner, norm_sqr};

const MUSIC_FLOOR: f32 = 1e-6;

#[derive(Clone, Copy)]
pub enum Pseudospectrum<'a> {
    Bartlett(&'a CMat),
    Capon(&'a Cholesky),
    Music { eigen: &'a Eigen, signals: usize },
}

impl Pseudospectrum<'_> {
    #[must_use]
    pub fn power(&self, a: &[Complex<f32>], scratch: &mut [Complex<f32>]) -> f32 {
        match *self {
            Self::Bartlett(r) => bartlett(r, a),
            Self::Capon(loaded) => capon(loaded, a, scratch),
            Self::Music { eigen, signals } => music(eigen, signals, a),
        }
    }

    pub fn scan(&self, grid: &SteeringGrid, scratch: &mut [Complex<f32>], out: &mut [f32]) {
        let points = grid.points().min(out.len());
        #[cfg(target_arch = "aarch64")]
        let done = match *self {
            Self::Bartlett(r) if r.order() == grid.elements() => {
                scan_bartlett_neon(r, grid, &mut out[..points])
            }
            Self::Capon(loaded) if loaded.order() == grid.elements() => {
                scan_capon_neon(loaded, grid, &mut out[..points])
            }
            Self::Music { eigen, signals } if eigen.order() == grid.elements() => {
                scan_music_neon(eigen, signals, grid, &mut out[..points])
            }
            _ => 0,
        };
        #[cfg(not(target_arch = "aarch64"))]
        let done = 0;
        for (offset, value) in out[done..points].iter_mut().enumerate() {
            *value = self.power(grid.vector(done + offset), scratch);
        }
    }
}

#[must_use]
pub fn bartlett(r: &CMat, a: &[Complex<f32>]) -> f32 {
    let norm = norm_sqr(&a[..r.order()]);
    if norm > 0.0 {
        r.quad(a) / (norm * norm)
    } else {
        0.0
    }
}

#[must_use]
pub fn capon(loaded: &Cholesky, a: &[Complex<f32>], scratch: &mut [Complex<f32>]) -> f32 {
    match loaded.quad_inverse(a, scratch) {
        Ok(inverse) if inverse > 0.0 => inverse.recip(),
        _ => 0.0,
    }
}

#[must_use]
pub fn music(eigen: &Eigen, signals: usize, a: &[Complex<f32>]) -> f32 {
    let m = eigen.order();
    if m < 2 || a.len() < m {
        return 0.0;
    }
    let a = &a[..m];
    let norm = norm_sqr(a);
    if norm <= 0.0 {
        return 0.0;
    }
    let signals = signals.clamp(1, m - 1);
    let projected =
        |range: Range<usize>| -> f32 { range.map(|k| inner(eigen.vector(k), a).norm_sqr()).sum() };
    let residual = if 2 * signals <= m {
        norm - projected(m - signals..m)
    } else {
        projected(0..m - signals)
    };
    norm / residual.max(MUSIC_FLOOR * norm)
}

#[cfg(target_arch = "aarch64")]
fn scan_music_neon(eigen: &Eigen, signals: usize, grid: &SteeringGrid, out: &mut [f32]) -> usize {
    use std::arch::aarch64::{
        vaddq_f32, vbslq_f32, vcgtq_f32, vdivq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32,
        vmaxq_f32, vmulq_f32, vst1q_f32, vsubq_f32,
    };
    let m = eigen.order();
    if m < 2 {
        return 0;
    }
    let signals = signals.clamp(1, m - 1);
    let use_signal = 2 * signals <= m;
    let range = if use_signal {
        m - signals..m
    } else {
        0..m - signals
    };
    let n4 = out.len() & !3;
    let norms = grid.norms();
    let dp = out.as_mut_ptr();
    unsafe {
        let zero = vdupq_n_f32(0.0);
        let floor = vdupq_n_f32(MUSIC_FLOOR);
        let mut p = 0;
        while p < n4 {
            let norm = vld1q_f32(norms.as_ptr().add(p));
            let mut proj = zero;
            for k in range.clone() {
                let vec = eigen.vector(k);
                let mut re = zero;
                let mut im = zero;
                for (e, &v) in vec.iter().enumerate() {
                    let ar = vld1q_f32(grid.element_re(e).as_ptr().add(p));
                    let ai = vld1q_f32(grid.element_im(e).as_ptr().add(p));
                    let vr = vdupq_n_f32(v.re);
                    let vi = vdupq_n_f32(v.im);
                    re = vfmaq_f32(vfmaq_f32(re, ar, vr), ai, vi);
                    im = vfmsq_f32(vfmaq_f32(im, ai, vr), ar, vi);
                }
                proj = vaddq_f32(proj, vfmaq_f32(vmulq_f32(re, re), im, im));
            }
            let residual = if use_signal {
                vsubq_f32(norm, proj)
            } else {
                proj
            };
            let denom = vmaxq_f32(residual, vmulq_f32(floor, norm));
            let val = vbslq_f32(vcgtq_f32(norm, zero), vdivq_f32(norm, denom), zero);
            vst1q_f32(dp.add(p), val);
            p += 4;
        }
    }
    n4
}

#[cfg(target_arch = "aarch64")]
fn scan_bartlett_neon(r: &CMat, grid: &SteeringGrid, out: &mut [f32]) -> usize {
    use std::arch::aarch64::{
        vaddq_f32, vbslq_f32, vcgtq_f32, vdivq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32,
        vmulq_f32, vst1q_f32,
    };
    let n = r.order();
    let n4 = out.len() & !3;
    let norms = grid.norms();
    let dp = out.as_mut_ptr();
    unsafe {
        let zero = vdupq_n_f32(0.0);
        let two = vdupq_n_f32(2.0);
        let mut p = 0;
        while p < n4 {
            let mut diag = zero;
            let mut cross = zero;
            for i in 0..n {
                let ai_re = vld1q_f32(grid.element_re(i).as_ptr().add(p));
                let ai_im = vld1q_f32(grid.element_im(i).as_ptr().add(p));
                let ai_sq = vfmaq_f32(vmulq_f32(ai_re, ai_re), ai_im, ai_im);
                diag = vfmaq_f32(diag, ai_sq, vdupq_n_f32(r.get(i, i).re));
                if i + 1 < n {
                    let mut s_re = zero;
                    let mut s_im = zero;
                    for j in i + 1..n {
                        let rij = r.get(i, j);
                        let rr = vdupq_n_f32(rij.re);
                        let ri = vdupq_n_f32(rij.im);
                        let aj_re = vld1q_f32(grid.element_re(j).as_ptr().add(p));
                        let aj_im = vld1q_f32(grid.element_im(j).as_ptr().add(p));
                        s_re = vfmsq_f32(vfmaq_f32(s_re, rr, aj_re), ri, aj_im);
                        s_im = vfmaq_f32(vfmaq_f32(s_im, rr, aj_im), ri, aj_re);
                    }
                    cross = vaddq_f32(cross, vfmaq_f32(vmulq_f32(ai_re, s_re), ai_im, s_im));
                }
            }
            let quad = vfmaq_f32(diag, cross, two);
            let norm = vld1q_f32(norms.as_ptr().add(p));
            let val = vbslq_f32(
                vcgtq_f32(norm, zero),
                vdivq_f32(quad, vmulq_f32(norm, norm)),
                zero,
            );
            vst1q_f32(dp.add(p), val);
            p += 4;
        }
    }
    n4
}

#[cfg(target_arch = "aarch64")]
fn scan_capon_neon(loaded: &Cholesky, grid: &SteeringGrid, out: &mut [f32]) -> usize {
    use std::arch::aarch64::{
        vbslq_f32, vcgtq_f32, vdivq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vmulq_f32,
        vst1q_f32,
    };
    let Some(lower) = loaded.lower() else {
        return 0;
    };
    let n = loaded.order();
    if n > crate::math::linalg::MAX_ORDER {
        return 0;
    }
    let mut inv_diag = [0.0f32; crate::math::linalg::MAX_ORDER];
    for (i, slot) in inv_diag.iter_mut().enumerate().take(n) {
        *slot = lower[i * n + i].re.recip();
    }
    let n4 = out.len() & !3;
    let dp = out.as_mut_ptr();
    unsafe {
        let zero = vdupq_n_f32(0.0);
        let one = vdupq_n_f32(1.0);
        let mut y_re = [zero; crate::math::linalg::MAX_ORDER];
        let mut y_im = [zero; crate::math::linalg::MAX_ORDER];
        let mut p = 0;
        while p < n4 {
            let mut inv = zero;
            for i in 0..n {
                let mut sr = vld1q_f32(grid.element_re(i).as_ptr().add(p));
                let mut si = vld1q_f32(grid.element_im(i).as_ptr().add(p));
                let row = i * n;
                for j in 0..i {
                    let lij = lower[row + j];
                    let lr = vdupq_n_f32(lij.re);
                    let li = vdupq_n_f32(lij.im);
                    sr = vfmaq_f32(vfmsq_f32(sr, lr, y_re[j]), li, y_im[j]);
                    si = vfmsq_f32(vfmsq_f32(si, lr, y_im[j]), li, y_re[j]);
                }
                let scale = vdupq_n_f32(inv_diag[i]);
                y_re[i] = vmulq_f32(sr, scale);
                y_im[i] = vmulq_f32(si, scale);
                inv = vfmaq_f32(vfmaq_f32(inv, y_re[i], y_re[i]), y_im[i], y_im[i]);
            }
            let val = vbslq_f32(vcgtq_f32(inv, zero), vdivq_f32(one, inv), zero);
            vst1q_f32(dp.add(p), val);
            p += 4;
        }
    }
    n4
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::doa::testing::{FREQ, noise, steering};
    use crate::array::manifold::{GridSpec, Manifold, testing::half_wave_uca5};
    use crate::math::linalg::HermitianEigen;

    #[test]
    fn bartlett_and_capon_give_signal_plus_noise_share_at_the_source() {
        let geometry = half_wave_uca5();
        let a = steering(&geometry, 37.0);
        let mut r = noise(5, 1.0);
        r.add_outer(&a, 4.0);
        let want = 4.0 + 1.0 / 5.0;
        assert!((bartlett(&r, &a) - want).abs() < 1e-4);
        let mut chol = Cholesky::new(5).unwrap();
        chol.factor_cmat(&r).unwrap();
        let mut scratch = [Complex::new(0.0f32, 0.0); 5];
        assert!((capon(&chol, &a, &mut scratch) - want).abs() < 1e-3);
        assert_eq!(bartlett(&r, &[Complex::new(0.0, 0.0); 5]), 0.0);
    }

    #[test]
    fn music_peaks_at_the_sources_with_either_projection() {
        let geometry = half_wave_uca5();
        let a = steering(&geometry, 137.0);
        let b = steering(&geometry, 250.0);
        let c = steering(&geometry, 170.0);
        let mut r = noise(5, 0.1);
        r.add_outer(&a, 10.0);
        r.add_outer(&b, 3.0);
        let mut solver = HermitianEigen::new(5).unwrap();
        let mut eigen = Eigen::new();
        solver.solve(&r, &mut eigen).unwrap();
        for signals in [2, 3] {
            let at_source = music(&eigen, signals, &a);
            let beside = music(&eigen, signals, &c);
            assert!(
                at_source > 100.0 * beside,
                "{signals}: {at_source} {beside}"
            );
        }
        let two = music(&eigen, 2, &b);
        let three = music(&eigen, 3, &b);
        assert!(two > 100.0 && three > 100.0, "{two} {three}");
        assert_eq!(music(&eigen, 2, &[Complex::new(0.0, 0.0); 5]), 0.0);
    }

    #[test]
    fn scan_fills_every_grid_point() {
        let manifold = Manifold::ideal(half_wave_uca5());
        let grid = SteeringGrid::new(&manifold, GridSpec::ring(2.0), FREQ).unwrap();
        let a = steering(manifold.geometry(), 90.0);
        let mut r = noise(5, 0.01);
        r.add_outer(&a, 1.0);
        let mut out = vec![0.0f32; grid.points()];
        let mut scratch = [Complex::new(0.0f32, 0.0); 5];
        Pseudospectrum::Bartlett(&r).scan(&grid, &mut scratch, &mut out);
        let best = out
            .iter()
            .enumerate()
            .max_by(|x, y| x.1.total_cmp(y.1))
            .map(|(point, _)| point)
            .unwrap();
        assert_eq!(best, 45);
    }
}
