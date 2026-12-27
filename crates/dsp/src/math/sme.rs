//! Matrix products on the Arm Scalable Matrix Extension: the outer-product unit beside each
//! cluster of cores on Apple M4 and later, several times the throughput of the cores' own
//! vector units.

/// The side of the square [`Sme::block`] computes.
pub const BLOCK: usize = 32;
/// The streaming vector length, in bytes, [`Sme::block`] is written for.
#[cfg(target_arch = "aarch64")]
const VECTOR_BYTES: usize = 64;

/// Proof that this CPU runs SME with 512-bit streaming vectors; only [`Sme::detect`] makes one.
#[derive(Clone, Copy, Debug)]
pub struct Sme(Present);

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, Debug)]
struct Present;

/// None can exist off Arm, so neither can an [`Sme`].
#[cfg(not(target_arch = "aarch64"))]
#[derive(Clone, Copy, Debug)]
enum Present {}

impl Sme {
    pub fn detect() -> Option<Self> {
        #[cfg(target_arch = "aarch64")]
        {
            static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            FOUND.get_or_init(supported).then_some(Self(Present))
        }
        #[cfg(not(target_arch = "aarch64"))]
        None
    }

    /// `out = sum over k of left[k] (outer) right[k]`, `left` and `right` each `depth` runs of
    /// [`BLOCK`] values; `out` is row-major, a row for each value of a `left` run. Runs past
    /// either slice's end count as absent.
    pub fn block(self, left: &[f32], right: &[f32], depth: usize, out: &mut [f32; BLOCK * BLOCK]) {
        let depth = depth.min(left.len() / BLOCK).min(right.len() / BLOCK);
        if depth == 0 {
            out.fill(0.0);
            return;
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            outer_products(left.as_ptr(), right.as_ptr(), out.as_mut_ptr(), depth);
        }
        #[cfg(not(target_arch = "aarch64"))]
        match self.0 {}
    }

    /// As [`Sme::block`] with the right side read as little-endian half floats where they lie:
    /// run `k` is the first `cols` (at most [`BLOCK`]) halves at byte `k * stride` of
    /// `right`, the rest of it zero. Runs past `right`'s end count as absent.
    pub fn block_halves(
        self,
        left: &[f32],
        (right, stride, cols): (&[u8], usize, usize),
        depth: usize,
        out: &mut [f32; BLOCK * BLOCK],
    ) {
        let cols = cols.min(BLOCK);
        let reach = |runs: usize| (runs - 1) * stride + 2 * cols;
        let mut depth = depth.min(left.len() / BLOCK);
        while depth > 0 && reach(depth) > right.len() {
            depth -= 1;
        }
        if depth == 0 || cols == 0 {
            out.fill(0.0);
            return;
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            half_outer_products(
                left.as_ptr(),
                (right.as_ptr(), stride, cols),
                out.as_mut_ptr(),
                depth,
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        match self.0 {}
    }

    /// Computes a `rows x cols` strip (`rows <= BLOCK`) of `left * right` where `right` holds
    /// row-major little-endian half floats with byte stride `right_stride`, writing directly into
    /// `out` with float stride `out_stride` in one streaming-mode session.
    ///
    /// # Safety
    /// `out` must be valid for writes of `cols` floats at each of `rows` rows `out_stride` apart,
    /// and no other thread may access those cells.
    pub unsafe fn strip_halves(
        self,
        left: &[f32],
        (right, right_stride): (&[u8], usize),
        depth: usize,
        (out, out_stride, rows, cols): (*mut f32, usize, usize, usize),
    ) {
        let rows = rows.min(BLOCK);
        if rows == 0 || cols == 0 {
            return;
        }
        let reach = |runs: usize| (runs - 1) * right_stride + 2 * cols;
        let mut depth = depth.min(left.len() / BLOCK);
        while depth > 0 && reach(depth) > right.len() {
            depth -= 1;
        }
        if depth == 0 {
            for r in 0..rows {
                unsafe { std::slice::from_raw_parts_mut(out.add(r * out_stride), cols) }.fill(0.0);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            half_outer_products_strip(
                left.as_ptr(),
                (right.as_ptr(), right_stride),
                depth,
                (out, out_stride * size_of::<f32>(), rows, cols),
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        match self.0 {}
    }

    /// Computes a `rows x cols` strip (`rows <= BLOCK`) of `left * right` where `right` holds
    /// row-major single floats with float stride `right_stride`, writing directly into `out` with
    /// float stride `out_stride` in one streaming-mode session.
    pub fn strip_f32(
        self,
        left: &[f32],
        (right, right_stride): (&[f32], usize),
        depth: usize,
        (out, out_stride, rows, cols): (&mut [f32], usize, usize, usize),
    ) {
        let rows = rows.min(BLOCK);
        if rows == 0 || cols == 0 {
            return;
        }
        let out_needed = (rows - 1) * out_stride + cols;
        if out.len() < out_needed {
            return;
        }
        let reach = |runs: usize| (runs - 1) * right_stride + cols;
        let mut depth = depth.min(left.len() / BLOCK);
        while depth > 0 && reach(depth) > right.len() {
            depth -= 1;
        }
        if depth == 0 {
            for r in 0..rows {
                out[r * out_stride..r * out_stride + cols].fill(0.0);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            f32_outer_products_strip(
                left.as_ptr(),
                (right.as_ptr(), right_stride * size_of::<f32>()),
                depth,
                (out.as_mut_ptr(), out_stride * size_of::<f32>(), rows, cols),
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        match self.0 {}
    }
}

#[cfg(target_arch = "aarch64")]
fn supported() -> bool {
    feature_present() && streaming_vector_bytes() == VECTOR_BYTES
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn feature_present() -> bool {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            value: *mut std::ffi::c_void,
            length: *mut usize,
            new_value: *mut std::ffi::c_void,
            new_length: usize,
        ) -> std::ffi::c_int;
    }
    let mut value: u32 = 0;
    let mut length = size_of::<u32>();
    let status = unsafe {
        sysctlbyname(
            c"hw.optional.arm.FEAT_SME".as_ptr(),
            (&raw mut value).cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    status == 0 && value == 1
}

#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
fn feature_present() -> bool {
    const AT_HWCAP2: std::ffi::c_ulong = 26;
    const HWCAP2_SME: std::ffi::c_ulong = 1 << 23;
    unsafe extern "C" {
        fn getauxval(kind: std::ffi::c_ulong) -> std::ffi::c_ulong;
    }
    unsafe { getauxval(AT_HWCAP2) & HWCAP2_SME != 0 }
}

#[cfg(all(
    target_arch = "aarch64",
    not(any(target_os = "macos", target_os = "linux"))
))]
fn feature_present() -> bool {
    false
}

#[cfg(target_arch = "aarch64")]
fn streaming_vector_bytes() -> usize {
    let bytes: usize;
    unsafe {
        std::arch::asm!(
            ".arch_extension sme",
            "rdsvl {bytes}, #1",
            bytes = out(reg) bytes,
            options(nomem, nostack, preserves_flags),
        );
    }
    bytes
}

/// Accumulates the four 16 x 16 tiles of ZA over `depth` steps of two 16-value loads from each
/// side, then stores them row by row. Entering and leaving streaming mode zeroes every vector
/// register, so all of them are clobbered.
///
/// # Safety
/// SME with 64-byte streaming vectors must be present, `left` and `right` must hold
/// `depth * BLOCK` values, `out` `BLOCK * BLOCK`, and `depth` must be at least one.
#[cfg(target_arch = "aarch64")]
unsafe fn outer_products(left: *const f32, right: *const f32, out: *mut f32, depth: usize) {
    unsafe {
        std::arch::asm!(
            ".arch_extension sme",
            "smstart",
            "ptrue p0.s",
            "zero {{za}}",
            "2:",
            "ld1w {{z0.s}}, p0/z, [{left}]",
            "ld1w {{z1.s}}, p0/z, [{left}, #1, mul vl]",
            "ld1w {{z2.s}}, p0/z, [{right}]",
            "ld1w {{z3.s}}, p0/z, [{right}, #1, mul vl]",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "add {left}, {left}, #128",
            "add {right}, {right}, #128",
            "subs {depth}, {depth}, #1",
            "b.ne 2b",
            "mov w12, #0",
            "add {top_right}, {out}, #64",
            "add {bottom_left}, {out}, #2048",
            "add {bottom_right}, {out}, #2112",
            "3:",
            "st1w {{za0h.s[w12, 0]}}, p0, [{out}]",
            "st1w {{za1h.s[w12, 0]}}, p0, [{top_right}]",
            "st1w {{za2h.s[w12, 0]}}, p0, [{bottom_left}]",
            "st1w {{za3h.s[w12, 0]}}, p0, [{bottom_right}]",
            "add {out}, {out}, #128",
            "add {top_right}, {top_right}, #128",
            "add {bottom_left}, {bottom_left}, #128",
            "add {bottom_right}, {bottom_right}, #128",
            "add w12, w12, #1",
            "cmp w12, #16",
            "b.ne 3b",
            "smstop",
            left = inout(reg) left => _,
            right = inout(reg) right => _,
            out = inout(reg) out => _,
            depth = inout(reg) depth => _,
            top_right = out(reg) _,
            bottom_left = out(reg) _,
            bottom_right = out(reg) _,
            out("x12") _,
            out("v0") _,
            out("v1") _,
            out("v2") _,
            out("v3") _,
            out("v4") _,
            out("v5") _,
            out("v6") _,
            out("v7") _,
            out("v8") _,
            out("v9") _,
            out("v10") _,
            out("v11") _,
            out("v12") _,
            out("v13") _,
            out("v14") _,
            out("v15") _,
            out("v16") _,
            out("v17") _,
            out("v18") _,
            out("v19") _,
            out("v20") _,
            out("v21") _,
            out("v22") _,
            out("v23") _,
            out("v24") _,
            out("v25") _,
            out("v26") _,
            out("v27") _,
            out("v28") _,
            out("v29") _,
            out("v30") _,
            out("v31") _,
            options(nostack),
        );
    }
}

/// As [`outer_products`], each right-hand run loaded as `cols` halves widened in place.
///
/// # Safety
/// As [`outer_products`], with `right` readable for `(depth - 1) * stride + 2 * cols` bytes and
/// `cols` between one and [`BLOCK`].
#[cfg(target_arch = "aarch64")]
unsafe fn half_outer_products(
    left: *const f32,
    (right, stride, cols): (*const u8, usize, usize),
    out: *mut f32,
    depth: usize,
) {
    unsafe {
        std::arch::asm!(
            ".arch_extension sme",
            "smstart",
            "ptrue p0.s",
            "whilelt p2.s, xzr, {cols}",
            "sub {top_right}, {cols}, #16",
            "whilelt p3.s, xzr, {top_right}",
            "zero {{za}}",
            "add {right_high}, {right}, #32",
            "2:",
            "ld1w {{z0.s}}, p0/z, [{left}]",
            "ld1w {{z1.s}}, p0/z, [{left}, #1, mul vl]",
            "ld1h {{z2.s}}, p2/z, [{right}]",
            "ld1h {{z3.s}}, p3/z, [{right_high}]",
            "fcvt z2.s, p0/m, z2.h",
            "fcvt z3.s, p0/m, z3.h",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "add {left}, {left}, #128",
            "add {right}, {right}, {stride}",
            "add {right_high}, {right_high}, {stride}",
            "subs {depth}, {depth}, #1",
            "b.ne 2b",
            "mov w12, #0",
            "add {top_right}, {out}, #64",
            "add {bottom_left}, {out}, #2048",
            "add {bottom_right}, {out}, #2112",
            "3:",
            "st1w {{za0h.s[w12, 0]}}, p0, [{out}]",
            "st1w {{za1h.s[w12, 0]}}, p0, [{top_right}]",
            "st1w {{za2h.s[w12, 0]}}, p0, [{bottom_left}]",
            "st1w {{za3h.s[w12, 0]}}, p0, [{bottom_right}]",
            "add {out}, {out}, #128",
            "add {top_right}, {top_right}, #128",
            "add {bottom_left}, {bottom_left}, #128",
            "add {bottom_right}, {bottom_right}, #128",
            "add w12, w12, #1",
            "cmp w12, #16",
            "b.ne 3b",
            "smstop",
            left = inout(reg) left => _,
            right = inout(reg) right => _,
            right_high = out(reg) _,
            stride = in(reg) stride,
            cols = in(reg) cols,
            out = inout(reg) out => _,
            depth = inout(reg) depth => _,
            top_right = out(reg) _,
            bottom_left = out(reg) _,
            bottom_right = out(reg) _,
            out("x12") _,
            out("v0") _,
            out("v1") _,
            out("v2") _,
            out("v3") _,
            out("v4") _,
            out("v5") _,
            out("v6") _,
            out("v7") _,
            out("v8") _,
            out("v9") _,
            out("v10") _,
            out("v11") _,
            out("v12") _,
            out("v13") _,
            out("v14") _,
            out("v15") _,
            out("v16") _,
            out("v17") _,
            out("v18") _,
            out("v19") _,
            out("v20") _,
            out("v21") _,
            out("v22") _,
            out("v23") _,
            out("v24") _,
            out("v25") _,
            out("v26") _,
            out("v27") _,
            out("v28") _,
            out("v29") _,
            out("v30") _,
            out("v31") _,
            options(nostack),
        );
    }
}

/// # Safety
/// SME with 64-byte streaming vectors must be present, `left` must hold `depth * BLOCK` floats,
/// `right` must be readable for `(depth - 1) * right_stride + 2 * cols` bytes, `out` must be
/// writable for `(rows - 1) * (out_stride_bytes / 4) + cols` floats, `1 <= rows <= BLOCK`,
/// `cols >= 1`, and `depth >= 1`.
#[cfg(target_arch = "aarch64")]
unsafe fn half_outer_products_strip(
    left_base: *const f32,
    (right_col, right_stride): (*const u8, usize),
    depth: usize,
    (out_col, out_stride_bytes, rows, cols_left): (*mut f32, usize, usize, usize),
) {
    let rows_top = rows.min(16);
    let rows_bot = rows.saturating_sub(16);
    unsafe {
        std::arch::asm!(
            ".arch_extension sme",
            "smstart",
            "ptrue p0.s",
            "1:",
            "whilelt p2.s, xzr, {cols_left}",
            "subs {tmp}, {cols_left}, #16",
            "whilelt p3.s, xzr, {tmp}",
            "zero {{za}}",
            "mov {l}, {left_base}",
            "mov {r0}, {right_col}",
            "add {r1}, {r0}, #32",
            "lsr {k}, {depth}, #1",
            "cbz {k}, 4f",
            "2:",
            "ld1w {{z0.s}}, p0/z, [{l}]",
            "ld1w {{z1.s}}, p0/z, [{l}, #1, mul vl]",
            "ld1h {{z2.s}}, p2/z, [{r0}]",
            "ld1h {{z3.s}}, p3/z, [{r1}]",
            "add {r0}, {r0}, {right_stride}",
            "add {r1}, {r1}, {right_stride}",
            "fcvt z2.s, p0/m, z2.h",
            "fcvt z3.s, p0/m, z3.h",
            "ld1w {{z4.s}}, p0/z, [{l}, #2, mul vl]",
            "ld1w {{z5.s}}, p0/z, [{l}, #3, mul vl]",
            "ld1h {{z6.s}}, p2/z, [{r0}]",
            "ld1h {{z7.s}}, p3/z, [{r1}]",
            "add {l}, {l}, #256",
            "add {r0}, {r0}, {right_stride}",
            "add {r1}, {r1}, {right_stride}",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "fcvt z6.s, p0/m, z6.h",
            "fcvt z7.s, p0/m, z7.h",
            "fmopa za0.s, p0/m, p0/m, z4.s, z6.s",
            "fmopa za1.s, p0/m, p0/m, z4.s, z7.s",
            "fmopa za2.s, p0/m, p0/m, z5.s, z6.s",
            "fmopa za3.s, p0/m, p0/m, z5.s, z7.s",
            "subs {k}, {k}, #1",
            "b.ne 2b",
            "4:",
            "tbz {depth}, #0, 5f",
            "ld1w {{z0.s}}, p0/z, [{l}]",
            "ld1w {{z1.s}}, p0/z, [{l}, #1, mul vl]",
            "ld1h {{z2.s}}, p2/z, [{r0}]",
            "ld1h {{z3.s}}, p3/z, [{r1}]",
            "fcvt z2.s, p0/m, z2.h",
            "fcvt z3.s, p0/m, z3.h",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "5:",
            "mov w12, #0",
            "mov {r0}, {out_col}",
            "add {r1}, {r0}, #64",
            "6:",
            "st1w {{za0h.s[w12, 0]}}, p2, [{r0}]",
            "st1w {{za1h.s[w12, 0]}}, p3, [{r1}]",
            "add {r0}, {r0}, {out_stride_bytes}",
            "add {r1}, {r1}, {out_stride_bytes}",
            "add w12, w12, #1",
            "cmp x12, {rows_top}",
            "b.ne 6b",
            "cbz {rows_bot}, 8f",
            "mov w12, #0",
            "7:",
            "st1w {{za2h.s[w12, 0]}}, p2, [{r0}]",
            "st1w {{za3h.s[w12, 0]}}, p3, [{r1}]",
            "add {r0}, {r0}, {out_stride_bytes}",
            "add {r1}, {r1}, {out_stride_bytes}",
            "add w12, w12, #1",
            "cmp x12, {rows_bot}",
            "b.ne 7b",
            "8:",
            "add {right_col}, {right_col}, #64",
            "add {out_col}, {out_col}, #128",
            "subs {cols_left}, {cols_left}, #32",
            "b.gt 1b",
            "smstop",
            left_base = in(reg) left_base,
            right_col = inout(reg) right_col => _,
            right_stride = in(reg) right_stride,
            depth = in(reg) depth,
            out_col = inout(reg) out_col => _,
            out_stride_bytes = in(reg) out_stride_bytes,
            rows_top = in(reg) rows_top,
            rows_bot = in(reg) rows_bot,
            cols_left = inout(reg) cols_left => _,
            l = out(reg) _,
            r0 = out(reg) _,
            r1 = out(reg) _,
            k = out(reg) _,
            tmp = out(reg) _,
            out("x12") _,
            out("v0") _, out("v1") _, out("v2") _, out("v3") _,
            out("v4") _, out("v5") _, out("v6") _, out("v7") _,
            out("v8") _, out("v9") _, out("v10") _, out("v11") _,
            out("v12") _, out("v13") _, out("v14") _, out("v15") _,
            out("v16") _, out("v17") _, out("v18") _, out("v19") _,
            out("v20") _, out("v21") _, out("v22") _, out("v23") _,
            out("v24") _, out("v25") _, out("v26") _, out("v27") _,
            out("v28") _, out("v29") _, out("v30") _, out("v31") _,
            options(nostack),
        );
    }
}

/// # Safety
/// As [`half_outer_products_strip`], with `right` holding row-major `f32` values.
#[cfg(target_arch = "aarch64")]
unsafe fn f32_outer_products_strip(
    left_base: *const f32,
    (right_col, right_stride_bytes): (*const f32, usize),
    depth: usize,
    (out_col, out_stride_bytes, rows, cols_left): (*mut f32, usize, usize, usize),
) {
    let rows_top = rows.min(16);
    let rows_bot = rows.saturating_sub(16);
    unsafe {
        std::arch::asm!(
            ".arch_extension sme",
            "smstart",
            "ptrue p0.s",
            "1:",
            "whilelt p2.s, xzr, {cols_left}",
            "subs {tmp}, {cols_left}, #16",
            "whilelt p3.s, xzr, {tmp}",
            "zero {{za}}",
            "mov {l}, {left_base}",
            "mov {r0}, {right_col}",
            "add {r1}, {r0}, #64",
            "lsr {k}, {depth}, #1",
            "cbz {k}, 4f",
            "2:",
            "ld1w {{z0.s}}, p0/z, [{l}]",
            "ld1w {{z1.s}}, p0/z, [{l}, #1, mul vl]",
            "ld1w {{z2.s}}, p2/z, [{r0}]",
            "ld1w {{z3.s}}, p3/z, [{r1}]",
            "add {r0}, {r0}, {right_stride_bytes}",
            "add {r1}, {r1}, {right_stride_bytes}",
            "ld1w {{z4.s}}, p0/z, [{l}, #2, mul vl]",
            "ld1w {{z5.s}}, p0/z, [{l}, #3, mul vl]",
            "ld1w {{z6.s}}, p2/z, [{r0}]",
            "ld1w {{z7.s}}, p3/z, [{r1}]",
            "add {l}, {l}, #256",
            "add {r0}, {r0}, {right_stride_bytes}",
            "add {r1}, {r1}, {right_stride_bytes}",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "fmopa za0.s, p0/m, p0/m, z4.s, z6.s",
            "fmopa za1.s, p0/m, p0/m, z4.s, z7.s",
            "fmopa za2.s, p0/m, p0/m, z5.s, z6.s",
            "fmopa za3.s, p0/m, p0/m, z5.s, z7.s",
            "subs {k}, {k}, #1",
            "b.ne 2b",
            "4:",
            "tbz {depth}, #0, 5f",
            "ld1w {{z0.s}}, p0/z, [{l}]",
            "ld1w {{z1.s}}, p0/z, [{l}, #1, mul vl]",
            "ld1w {{z2.s}}, p2/z, [{r0}]",
            "ld1w {{z3.s}}, p3/z, [{r1}]",
            "fmopa za0.s, p0/m, p0/m, z0.s, z2.s",
            "fmopa za1.s, p0/m, p0/m, z0.s, z3.s",
            "fmopa za2.s, p0/m, p0/m, z1.s, z2.s",
            "fmopa za3.s, p0/m, p0/m, z1.s, z3.s",
            "5:",
            "mov w12, #0",
            "mov {r0}, {out_col}",
            "add {r1}, {r0}, #64",
            "6:",
            "st1w {{za0h.s[w12, 0]}}, p2, [{r0}]",
            "st1w {{za1h.s[w12, 0]}}, p3, [{r1}]",
            "add {r0}, {r0}, {out_stride_bytes}",
            "add {r1}, {r1}, {out_stride_bytes}",
            "add w12, w12, #1",
            "cmp x12, {rows_top}",
            "b.ne 6b",
            "cbz {rows_bot}, 8f",
            "mov w12, #0",
            "7:",
            "st1w {{za2h.s[w12, 0]}}, p2, [{r0}]",
            "st1w {{za3h.s[w12, 0]}}, p3, [{r1}]",
            "add {r0}, {r0}, {out_stride_bytes}",
            "add {r1}, {r1}, {out_stride_bytes}",
            "add w12, w12, #1",
            "cmp x12, {rows_bot}",
            "b.ne 7b",
            "8:",
            "add {right_col}, {right_col}, #128",
            "add {out_col}, {out_col}, #128",
            "subs {cols_left}, {cols_left}, #32",
            "b.gt 1b",
            "smstop",
            left_base = in(reg) left_base,
            right_col = inout(reg) right_col => _,
            right_stride_bytes = in(reg) right_stride_bytes,
            depth = in(reg) depth,
            out_col = inout(reg) out_col => _,
            out_stride_bytes = in(reg) out_stride_bytes,
            rows_top = in(reg) rows_top,
            rows_bot = in(reg) rows_bot,
            cols_left = inout(reg) cols_left => _,
            l = out(reg) _,
            r0 = out(reg) _,
            r1 = out(reg) _,
            k = out(reg) _,
            tmp = out(reg) _,
            out("x12") _,
            out("v0") _, out("v1") _, out("v2") _, out("v3") _,
            out("v4") _, out("v5") _, out("v6") _, out("v7") _,
            out("v8") _, out("v9") _, out("v10") _, out("v11") _,
            out("v12") _, out("v13") _, out("v14") _, out("v15") _,
            out("v16") _, out("v17") _, out("v18") _, out("v19") _,
            out("v20") _, out("v21") _, out("v22") _, out("v23") _,
            out("v24") _, out("v25") _, out("v26") _, out("v27") _,
            out("v28") _, out("v29") _, out("v30") _, out("v31") _,
            options(nostack),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(left: &[f32], right: &[f32], depth: usize) -> Vec<f32> {
        let mut out = vec![0.0f64; BLOCK * BLOCK];
        for k in 0..depth {
            for i in 0..BLOCK {
                for j in 0..BLOCK {
                    out[i * BLOCK + j] +=
                        f64::from(left[k * BLOCK + i]) * f64::from(right[k * BLOCK + j]);
                }
            }
        }
        out.into_iter().map(|v| v as f32).collect()
    }

    fn values(count: usize, seed: usize) -> Vec<f32> {
        (0..count)
            .map(|i| ((i * 7919 + seed * 104_729) % 1000) as f32 / 500.0 - 1.0)
            .collect()
    }

    #[test]
    fn block_matches_the_plain_sum() {
        let Some(sme) = Sme::detect() else {
            return;
        };
        for depth in [1, 3, 64, 1027] {
            let left = values(depth * BLOCK, 1);
            let right = values(depth * BLOCK, 2);
            let mut out = [0.0; BLOCK * BLOCK];
            sme.block(&left, &right, depth, &mut out);
            let expected = reference(&left, &right, depth);
            let worst = out
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-4 * depth as f32, "depth {depth}: {worst}");
        }
    }

    fn half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xff) as i32 - 112;
        if exponent <= 0 {
            return sign;
        }
        sign | ((exponent as u16) << 10) | ((bits >> 13) & 0x3ff) as u16
    }

    #[test]
    fn halves_match_the_widened_sum() {
        let Some(sme) = Sme::detect() else {
            return;
        };
        let (depth, matrix_cols) = (257, 100);
        let left = values(depth * BLOCK, 5);
        let weights: Vec<u16> = values(depth * matrix_cols, 6)
            .into_iter()
            .map(half)
            .collect();
        let bytes: Vec<u8> = weights.iter().flat_map(|w| w.to_le_bytes()).collect();
        for (first, cols) in [(0, 32), (40, 32), (80, 20), (96, 4)] {
            let mut right = vec![0.0; depth * BLOCK];
            for k in 0..depth {
                for c in 0..cols {
                    right[k * BLOCK + c] =
                        crate::audio::speech::half_to_single(weights[k * matrix_cols + first + c]);
                }
            }
            let mut out = [0.0; BLOCK * BLOCK];
            let tail = &bytes[2 * first..];
            sme.block_halves(&left, (tail, 2 * matrix_cols, cols), depth, &mut out);
            let expected = reference(&left, &right, depth);
            let worst = out
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-3, "columns {first}+{cols}: {worst}");
        }
    }

    #[test]
    fn short_inputs_read_no_further_than_they_reach() {
        let Some(sme) = Sme::detect() else {
            return;
        };
        let left = values(2 * BLOCK, 3);
        let right = values(5 * BLOCK, 4);
        let mut out = [1.0; BLOCK * BLOCK];
        sme.block(&left, &right, 5, &mut out);
        let expected = reference(&left, &right, 2);
        assert!(out.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-4));
        sme.block(&[], &right, 5, &mut out);
        assert!(out.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn strip_halves_and_f32_match_plain_products_for_ragged_shapes() {
        let Some(sme) = Sme::detect() else {
            return;
        };
        for (rows, depth, total_cols, col_start, cols) in [
            (1, 1, 40, 0, 4),
            (7, 2, 40, 8, 20),
            (16, 3, 70, 0, 32),
            (17, 65, 100, 16, 68),
            (32, 128, 130, 32, 98),
        ] {
            let left = values(depth * BLOCK, 11);
            let right_f32 = values(depth * total_cols, 12);
            let weights: Vec<u16> = right_f32.iter().copied().map(half).collect();
            let bytes: Vec<u8> = weights.iter().flat_map(|w| w.to_le_bytes()).collect();

            let mut out_h = vec![f32::NAN; rows * total_cols];
            unsafe {
                sme.strip_halves(
                    &left,
                    (&bytes[2 * col_start..], 2 * total_cols),
                    depth,
                    (out_h[col_start..].as_mut_ptr(), total_cols, rows, cols),
                );
            }
            let mut out_f = vec![f32::NAN; rows * total_cols];
            sme.strip_f32(
                &left,
                (&right_f32[col_start..], total_cols),
                depth,
                (&mut out_f[col_start..], total_cols, rows, cols),
            );
            for r in 0..rows {
                for c in 0..cols {
                    let want_h: f64 = (0..depth)
                        .map(|k| {
                            f64::from(left[k * BLOCK + r])
                                * f64::from(crate::audio::speech::half_to_single(
                                    weights[k * total_cols + col_start + c],
                                ))
                        })
                        .sum();
                    let want_f: f64 = (0..depth)
                        .map(|k| {
                            f64::from(left[k * BLOCK + r])
                                * f64::from(right_f32[k * total_cols + col_start + c])
                        })
                        .sum();
                    let got_h = out_h[r * total_cols + col_start + c];
                    let got_f = out_f[r * total_cols + col_start + c];
                    assert!(
                        (f64::from(got_h) - want_h).abs() < 1e-3,
                        "halves ({rows},{depth},{cols}) at ({r},{c}): {got_h} vs {want_h}"
                    );
                    assert!(
                        (f64::from(got_f) - want_f).abs() < 1e-3,
                        "f32 ({rows},{depth},{cols}) at ({r},{c}): {got_f} vs {want_f}"
                    );
                }
            }
        }
    }
}
