//! NEON half-precision kernels using hardware `fcvtl`/`fcvtl2`, which stable Rust cannot name yet.

/// `out[c] += sum_{i=0..8} a[i] * w[i][c]` over the leading multiple of eight columns that every
/// `w` covers, streaming sequentially through memory with four independent accumulator pairs;
/// returns how many columns were computed.
pub(super) fn eight_rows(out: &mut [f32], w: [&[[u8; 2]]; 8], a: [f32; 8]) -> usize {
    let columns = w
        .iter()
        .fold(out.len(), |least, line| least.min(line.len()))
        / 8
        * 8;
    if columns == 0 {
        return 0;
    }
    unsafe {
        std::arch::asm!(
            "ldp q0, q1, [{a}]",
            "2:",
            "ldp q16, q17, [{out}]",
            "ldr q2, [{w0}], #16",
            "ldr q3, [{w1}], #16",
            "ldr q4, [{w2}], #16",
            "ldr q5, [{w3}], #16",
            "fcvtl v24.4s, v2.4h",
            "fcvtl2 v25.4s, v2.8h",
            "fcvtl v26.4s, v3.4h",
            "fcvtl2 v27.4s, v3.8h",
            "fcvtl v28.4s, v4.4h",
            "fcvtl2 v29.4s, v4.8h",
            "fcvtl v30.4s, v5.4h",
            "fcvtl2 v31.4s, v5.8h",
            "fmla v16.4s, v24.4s, v0.s[0]",
            "fmla v17.4s, v25.4s, v0.s[0]",
            "fmul v18.4s, v26.4s, v0.s[1]",
            "fmul v19.4s, v27.4s, v0.s[1]",
            "fmul v20.4s, v28.4s, v0.s[2]",
            "fmul v21.4s, v29.4s, v0.s[2]",
            "fmul v22.4s, v30.4s, v0.s[3]",
            "fmul v23.4s, v31.4s, v0.s[3]",
            "ldr q2, [{w4}], #16",
            "ldr q3, [{w5}], #16",
            "ldr q4, [{w6}], #16",
            "ldr q5, [{w7}], #16",
            "fcvtl v24.4s, v2.4h",
            "fcvtl2 v25.4s, v2.8h",
            "fcvtl v26.4s, v3.4h",
            "fcvtl2 v27.4s, v3.8h",
            "fcvtl v28.4s, v4.4h",
            "fcvtl2 v29.4s, v4.8h",
            "fcvtl v30.4s, v5.4h",
            "fcvtl2 v31.4s, v5.8h",
            "fmla v16.4s, v24.4s, v1.s[0]",
            "fmla v17.4s, v25.4s, v1.s[0]",
            "fmla v18.4s, v26.4s, v1.s[1]",
            "fmla v19.4s, v27.4s, v1.s[1]",
            "fmla v20.4s, v28.4s, v1.s[2]",
            "fmla v21.4s, v29.4s, v1.s[2]",
            "fmla v22.4s, v30.4s, v1.s[3]",
            "fmla v23.4s, v31.4s, v1.s[3]",
            "fadd v16.4s, v16.4s, v18.4s",
            "fadd v17.4s, v17.4s, v19.4s",
            "fadd v20.4s, v20.4s, v22.4s",
            "fadd v21.4s, v21.4s, v23.4s",
            "fadd v16.4s, v16.4s, v20.4s",
            "fadd v17.4s, v17.4s, v21.4s",
            "stp q16, q17, [{out}], #32",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            a = in(reg) a.as_ptr(),
            out = inout(reg) out.as_mut_ptr() => _,
            w0 = inout(reg) w[0].as_ptr() => _,
            w1 = inout(reg) w[1].as_ptr() => _,
            w2 = inout(reg) w[2].as_ptr() => _,
            w3 = inout(reg) w[3].as_ptr() => _,
            w4 = inout(reg) w[4].as_ptr() => _,
            w5 = inout(reg) w[5].as_ptr() => _,
            w6 = inout(reg) w[6].as_ptr() => _,
            w7 = inout(reg) w[7].as_ptr() => _,
            n = inout(reg) columns / 8 => _,
            out("v0") _, out("v1") _,
            out("v2") _, out("v3") _, out("v4") _, out("v5") _,
            out("v16") _, out("v17") _, out("v18") _, out("v19") _,
            out("v20") _, out("v21") _, out("v22") _, out("v23") _,
            out("v24") _, out("v25") _, out("v26") _, out("v27") _,
            out("v28") _, out("v29") _, out("v30") _, out("v31") _,
            options(nostack),
        );
    }
    columns
}

/// `out[c] += sum_{i=0..4} a[i] * w[i][c]` over the leading multiple of eight columns that every
/// `w` covers; returns how many columns were computed.
pub(super) fn four_rows(out: &mut [f32], w: [&[[u8; 2]]; 4], a: [f32; 4]) -> usize {
    let columns = w
        .iter()
        .fold(out.len(), |least, line| least.min(line.len()))
        / 8
        * 8;
    if columns == 0 {
        return 0;
    }
    unsafe {
        std::arch::asm!(
            "ldr q0, [{a}]",
            "2:",
            "ldp q16, q17, [{out}]",
            "ldr q2, [{w0}], #16",
            "ldr q3, [{w1}], #16",
            "ldr q4, [{w2}], #16",
            "ldr q5, [{w3}], #16",
            "fcvtl v24.4s, v2.4h",
            "fcvtl2 v25.4s, v2.8h",
            "fcvtl v26.4s, v3.4h",
            "fcvtl2 v27.4s, v3.8h",
            "fcvtl v28.4s, v4.4h",
            "fcvtl2 v29.4s, v4.8h",
            "fcvtl v30.4s, v5.4h",
            "fcvtl2 v31.4s, v5.8h",
            "fmla v16.4s, v24.4s, v0.s[0]",
            "fmla v17.4s, v25.4s, v0.s[0]",
            "fmul v18.4s, v26.4s, v0.s[1]",
            "fmul v19.4s, v27.4s, v0.s[1]",
            "fmla v16.4s, v28.4s, v0.s[2]",
            "fmla v17.4s, v29.4s, v0.s[2]",
            "fmla v18.4s, v30.4s, v0.s[3]",
            "fmla v19.4s, v31.4s, v0.s[3]",
            "fadd v16.4s, v16.4s, v18.4s",
            "fadd v17.4s, v17.4s, v19.4s",
            "stp q16, q17, [{out}], #32",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            a = in(reg) a.as_ptr(),
            out = inout(reg) out.as_mut_ptr() => _,
            w0 = inout(reg) w[0].as_ptr() => _,
            w1 = inout(reg) w[1].as_ptr() => _,
            w2 = inout(reg) w[2].as_ptr() => _,
            w3 = inout(reg) w[3].as_ptr() => _,
            n = inout(reg) columns / 8 => _,
            out("v0") _,
            out("v2") _, out("v3") _, out("v4") _, out("v5") _,
            out("v16") _, out("v17") _, out("v18") _, out("v19") _,
            out("v24") _, out("v25") _, out("v26") _, out("v27") _,
            out("v28") _, out("v29") _, out("v30") _, out("v31") _,
            options(nostack),
        );
    }
    columns
}

/// Widens the leading multiple of eight halves from `halves` into `out`; returns how many.
pub(super) fn pack_line(halves: &[[u8; 2]], out: &mut [f32]) -> usize {
    let count = halves.len().min(out.len()) / 8 * 8;
    if count == 0 {
        return 0;
    }
    unsafe {
        std::arch::asm!(
            "2:",
            "ldr q16, [{src}], #16",
            "fcvtl v24.4s, v16.4h",
            "fcvtl2 v25.4s, v16.8h",
            "stp q24, q25, [{dst}], #32",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            src = inout(reg) halves.as_ptr() => _,
            dst = inout(reg) out.as_mut_ptr() => _,
            n = inout(reg) count / 8 => _,
            out("v16") _, out("v24") _, out("v25") _,
            options(nostack),
        );
    }
    count
}

/// `sum of a[c] * w[c]` over the leading multiple of eight columns both cover, and how many
/// columns that was.
pub(super) fn dot_halves(a: &[f32], w: &[[u8; 2]]) -> (f32, usize) {
    use std::arch::aarch64::{float32x4_t, vaddq_f32, vaddvq_f32};
    let columns = a.len().min(w.len()) / 8 * 8;
    if columns == 0 {
        return (0.0, 0);
    }
    let low: float32x4_t;
    let high: float32x4_t;
    unsafe {
        std::arch::asm!(
            "movi {low:v}.4s, #0",
            "movi {high:v}.4s, #0",
            "2:",
            "ldr q16, [{w}], #16",
            "ldp q17, q18, [{a}], #32",
            "fcvtl v24.4s, v16.4h",
            "fcvtl2 v25.4s, v16.8h",
            "fmla {low:v}.4s, v24.4s, v17.4s",
            "fmla {high:v}.4s, v25.4s, v18.4s",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            a = inout(reg) a.as_ptr() => _,
            w = inout(reg) w.as_ptr() => _,
            n = inout(reg) columns / 8 => _,
            low = out(vreg) low,
            high = out(vreg) high,
            out("v16") _, out("v17") _, out("v18") _, out("v24") _, out("v25") _,
            options(nostack),
        );
    }
    (unsafe { vaddvq_f32(vaddq_f32(low, high)) }, columns)
}

/// Four simultaneous dot products reusing each load of `a` across four rows of `w`.
pub(super) fn dot_4_halves(a: &[f32], w: [&[[u8; 2]]; 4]) -> ([f32; 4], usize) {
    use std::arch::aarch64::{float32x4_t, vaddq_f32, vaddvq_f32};
    let columns = w.iter().fold(a.len(), |least, row| least.min(row.len())) / 8 * 8;
    if columns == 0 {
        return ([0.0; 4], 0);
    }
    let (l0, h0, l1, h1): (float32x4_t, float32x4_t, float32x4_t, float32x4_t);
    let (l2, h2, l3, h3): (float32x4_t, float32x4_t, float32x4_t, float32x4_t);
    unsafe {
        std::arch::asm!(
            "movi {l0:v}.4s, #0", "movi {h0:v}.4s, #0",
            "movi {l1:v}.4s, #0", "movi {h1:v}.4s, #0",
            "movi {l2:v}.4s, #0", "movi {h2:v}.4s, #0",
            "movi {l3:v}.4s, #0", "movi {h3:v}.4s, #0",
            "2:",
            "ldp q16, q17, [{a}], #32",
            "ldr q18, [{w0}], #16",
            "ldr q19, [{w1}], #16",
            "ldr q20, [{w2}], #16",
            "ldr q21, [{w3}], #16",
            "fcvtl v24.4s, v18.4h",
            "fcvtl2 v25.4s, v18.8h",
            "fcvtl v26.4s, v19.4h",
            "fcvtl2 v27.4s, v19.8h",
            "fmla {l0:v}.4s, v24.4s, v16.4s",
            "fmla {h0:v}.4s, v25.4s, v17.4s",
            "fmla {l1:v}.4s, v26.4s, v16.4s",
            "fmla {h1:v}.4s, v27.4s, v17.4s",
            "fcvtl v24.4s, v20.4h",
            "fcvtl2 v25.4s, v20.8h",
            "fcvtl v26.4s, v21.4h",
            "fcvtl2 v27.4s, v21.8h",
            "fmla {l2:v}.4s, v24.4s, v16.4s",
            "fmla {h2:v}.4s, v25.4s, v17.4s",
            "fmla {l3:v}.4s, v26.4s, v16.4s",
            "fmla {h3:v}.4s, v27.4s, v17.4s",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            a = inout(reg) a.as_ptr() => _,
            w0 = inout(reg) w[0].as_ptr() => _,
            w1 = inout(reg) w[1].as_ptr() => _,
            w2 = inout(reg) w[2].as_ptr() => _,
            w3 = inout(reg) w[3].as_ptr() => _,
            n = inout(reg) columns / 8 => _,
            l0 = out(vreg) l0, h0 = out(vreg) h0,
            l1 = out(vreg) l1, h1 = out(vreg) h1,
            l2 = out(vreg) l2, h2 = out(vreg) h2,
            l3 = out(vreg) l3, h3 = out(vreg) h3,
            out("v16") _, out("v17") _,
            out("v18") _, out("v19") _, out("v20") _, out("v21") _,
            out("v24") _, out("v25") _, out("v26") _, out("v27") _,
            options(nostack),
        );
    }
    let sums = unsafe {
        [
            vaddvq_f32(vaddq_f32(l0, h0)),
            vaddvq_f32(vaddq_f32(l1, h1)),
            vaddvq_f32(vaddq_f32(l2, h2)),
            vaddvq_f32(vaddq_f32(l3, h3)),
        ]
    };
    (sums, columns)
}
