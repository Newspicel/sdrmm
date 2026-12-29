use std::f64::consts::TAU;

use num_complex::Complex;

/// Wanted bins are computed in groups of this many lanes.
pub(super) const LANE_GROUP: usize = 4;

/// Real and imaginary parts in separate planes, so the kernels load each with one vector.
#[derive(Clone, Debug)]
pub(super) struct Planes {
    pub(super) re: Vec<f32>,
    pub(super) im: Vec<f32>,
}

impl Planes {
    pub(super) fn zeroed(len: usize) -> Self {
        Self {
            re: vec![0.0; len],
            im: vec![0.0; len],
        }
    }

    /// Zeroes both planes to `len` samples, keeping the storage they have grown.
    pub(super) fn zero(&mut self, len: usize) {
        for plane in [&mut self.re, &mut self.im] {
            plane.clear();
            plane.resize(len, 0.0);
        }
    }

    pub(super) fn push_complex(&mut self, input: &[Complex<f32>]) {
        let add = input.len();
        let base = self.re.len();
        self.re.reserve(add);
        self.im.reserve(add);
        let rp = self.re.spare_capacity_mut().as_mut_ptr().cast::<f32>();
        let ip = self.im.spare_capacity_mut().as_mut_ptr().cast::<f32>();
        let mut done = 0;
        #[cfg(target_arch = "aarch64")]
        {
            use std::arch::aarch64::{vld2q_f32, vst1q_f32};
            let n = add & !3;
            unsafe {
                let sp = input.as_ptr().cast::<f32>();
                while done < n {
                    let v = vld2q_f32(sp.add(done * 2));
                    vst1q_f32(rp.add(done), v.0);
                    vst1q_f32(ip.add(done), v.1);
                    done += 4;
                }
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::{_mm_loadu_ps, _mm_shuffle_ps, _mm_storeu_ps};
            let n = add & !3;
            unsafe {
                let sp = input.as_ptr().cast::<f32>();
                while done < n {
                    let a = _mm_loadu_ps(sp.add(done * 2));
                    let b = _mm_loadu_ps(sp.add(done * 2 + 4));
                    _mm_storeu_ps(rp.add(done), _mm_shuffle_ps::<0x88>(a, b));
                    _mm_storeu_ps(ip.add(done), _mm_shuffle_ps::<0xDD>(a, b));
                    done += 4;
                }
            }
        }
        for sample in &input[done..] {
            unsafe {
                rp.add(done).write(sample.re);
                ip.add(done).write(sample.im);
            }
            done += 1;
        }
        unsafe {
            self.re.set_len(base + add);
            self.im.set_len(base + add);
        }
    }
}

/// For each output phase, the rotation of every branch slot into every wanted bin.
pub(super) fn twiddle_table(bins: usize, wanted: &[i32]) -> Vec<Planes> {
    let padded = wanted.len().next_multiple_of(LANE_GROUP);
    (0..bins)
        .map(|phase| {
            let mut table = Planes::zeroed(bins * padded);
            for slot in 0..bins {
                let step = (phase + slot + 1) % bins;
                for (lane, &bin) in wanted.iter().enumerate() {
                    let turns = f64::from(bin) * step as f64 / bins as f64;
                    let (sin, cos) = (-TAU * turns).sin_cos();
                    table.re[slot * padded + lane] = cos as f32;
                    table.im[slot * padded + lane] = sin as f32;
                }
            }
            table
        })
        .collect()
}
