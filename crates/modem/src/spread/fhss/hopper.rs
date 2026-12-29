use std::f64::consts::TAU;

use num_complex::Complex;

use super::sequence::HopSequence;

#[derive(Clone, Debug)]
pub struct FhssMod {
    sequence: HopSequence,
}

#[derive(Clone, Debug)]
pub struct FhssDemod {
    sequence: HopSequence,
}

impl FhssMod {
    #[must_use]
    pub fn new(sequence: HopSequence) -> Self {
        Self { sequence }
    }

    #[must_use]
    pub fn sequence(&self) -> &HopSequence {
        &self.sequence
    }

    pub fn hop(&self, wave: &mut [Complex<f32>]) {
        apply(&self.sequence, wave, 1.0);
    }
}

impl FhssDemod {
    #[must_use]
    pub fn new(sequence: HopSequence) -> Self {
        Self { sequence }
    }

    #[must_use]
    pub fn sequence(&self) -> &HopSequence {
        &self.sequence
    }

    pub fn dehop(&self, wave: &mut [Complex<f32>]) {
        apply(&self.sequence, wave, -1.0);
    }

    #[must_use]
    pub fn dwells_on(&self, channel: usize, hops: usize) -> usize {
        (0..hops)
            .filter(|&hop| self.sequence.channel(hop) == channel)
            .count()
    }
}

const REANCHOR_BLOCK: usize = 64;

fn apply(sequence: &HopSequence, wave: &mut [Complex<f32>], sign: f64) {
    let dwell = sequence.dwell_samples();
    for (hop, chunk) in wave.chunks_mut(dwell).enumerate() {
        let offset = sign * sequence.offset_cycles(sequence.channel(hop));
        if offset == 0.0 {
            continue;
        }
        mix_chunk(chunk, hop * dwell, offset);
    }
}

fn mix_chunk(chunk: &mut [Complex<f32>], start_index: usize, offset: f64) {
    let (s1, c1) = (TAU * offset).sin_cos();
    let step1 = Complex::new(c1, s1);
    let step2 = step1 * step1;
    let step3 = step2 * step1;
    let step4 = step2 * step2;
    let (c4, s4) = (step4.re as f32, step4.im as f32);
    let mut base = 0;
    while base < chunk.len() {
        let end = (base + REANCHOR_BLOCK).min(chunk.len());
        let block = &mut chunk[base..end];
        let turns = offset * (start_index + base) as f64;
        let (s0, c0) = (TAU * (turns - turns.floor())).sin_cos();
        let p0 = Complex::new(c0, s0);
        let p1 = p0 * step1;
        let p2 = p0 * step2;
        let p3 = p0 * step3;
        let mut pr = [p0.re as f32, p1.re as f32, p2.re as f32, p3.re as f32];
        let mut pi = [p0.im as f32, p1.im as f32, p2.im as f32, p3.im as f32];
        let done = mix_block_simd(block, &mut pr, &mut pi, c4, s4);
        let mut rot = if done == 0 {
            p0
        } else {
            let t = offset * (start_index + base + done) as f64;
            let (si, co) = (TAU * (t - t.floor())).sin_cos();
            Complex::new(co, si)
        };
        for sample in &mut block[done..] {
            let re = f64::from(sample.re);
            let im = f64::from(sample.im);
            *sample = Complex::new(
                (re * rot.re - im * rot.im) as f32,
                (re * rot.im + im * rot.re) as f32,
            );
            rot *= step1;
        }
        base = end;
    }
}

#[cfg(target_arch = "aarch64")]
fn mix_block_simd(
    block: &mut [Complex<f32>],
    pr: &mut [f32; 4],
    pi: &mut [f32; 4],
    c4: f32,
    s4: f32,
) -> usize {
    use std::arch::aarch64::{
        float32x4x2_t, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vld2q_f32, vmulq_f32,
        vst2q_f32,
    };
    let n = block.len() & !3;
    let mut i = 0;
    unsafe {
        let mut vr = vld1q_f32(pr.as_ptr());
        let mut vi = vld1q_f32(pi.as_ptr());
        let vc4 = vdupq_n_f32(c4);
        let vs4 = vdupq_n_f32(s4);
        let ptr = block.as_mut_ptr().cast::<f32>();
        while i < n {
            let xy = vld2q_f32(ptr.add(2 * i));
            let yr = vfmsq_f32(vmulq_f32(xy.0, vr), xy.1, vi);
            let yi = vfmaq_f32(vmulq_f32(xy.0, vi), xy.1, vr);
            vst2q_f32(ptr.add(2 * i), float32x4x2_t(yr, yi));
            let nr = vfmsq_f32(vmulq_f32(vr, vc4), vi, vs4);
            let ni = vfmaq_f32(vmulq_f32(vr, vs4), vi, vc4);
            vr = nr;
            vi = ni;
            i += 4;
        }
    }
    n
}

#[cfg(not(target_arch = "aarch64"))]
fn mix_block_simd(
    block: &mut [Complex<f32>],
    pr: &mut [f32; 4],
    pi: &mut [f32; 4],
    c4: f32,
    s4: f32,
) -> usize {
    let n = block.len() & !3;
    let mut i = 0;
    while i < n {
        for k in 0..4 {
            let s = block[i + k];
            let (r, im) = (pr[k], pi[k]);
            block[i + k] = Complex::new(s.re * r - s.im * im, s.re * im + s.im * r);
            pr[k] = r * c4 - im * s4;
            pi[k] = r * s4 + im * c4;
        }
        i += 4;
    }
    n
}
