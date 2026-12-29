use crate::Sample;

pub trait SampleConverter: Send + 'static {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample];

    fn reset(&mut self);

    fn bytes_per_sample(&self) -> u64 {
        2
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ByteCoding {
    TwosComplement { full_scale: f32 },
    OffsetBinary { offset: f32, full_scale: f32 },
}

impl ByteCoding {
    #[must_use]
    pub fn level(self, code: u8) -> f32 {
        match self {
            Self::TwosComplement { full_scale } => twos_complement(code, full_scale.recip()),
            Self::OffsetBinary { offset, full_scale } => {
                offset_binary(code, offset, full_scale.recip())
            }
        }
    }

    fn sample(self, i: u8, q: u8) -> Sample {
        Sample::new(self.level(i), self.level(q))
    }

    /// Multiplies by the reciprocal, because a small core divides several times slower.
    fn extend(self, pairs: &[[u8; 2]], out: &mut Vec<Sample>) {
        match self {
            Self::TwosComplement { full_scale } => {
                extend_i8(pairs.as_flattened(), full_scale.recip(), out);
            }
            Self::OffsetBinary { offset, full_scale } => {
                extend_u8_offset(pairs.as_flattened(), offset, full_scale.recip(), out);
            }
        }
    }
}

/// Appends interleaved signed 8-bit IQ pairs scaled by `scale` to `out`.
pub fn extend_i8(bytes: &[u8], scale: f32, out: &mut Vec<Sample>) {
    let pairs = bytes.len() / 2;
    if pairs == 0 {
        return;
    }
    let start = out.len();
    out.reserve(pairs);
    let dst = out.spare_capacity_mut().as_mut_ptr().cast::<Sample>();
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            vcvtq_f32_s32, vdupq_n_f32, vget_low_s8, vget_low_s16, vld1q_s8, vmovl_high_s8,
            vmovl_high_s16, vmovl_s8, vmovl_s16, vmulq_f32, vst1q_f32,
        };
        let mut done = 0usize;
        let n16 = pairs & !15;
        let sp = bytes.as_ptr().cast::<i8>();
        let dp = dst.cast::<f32>();
        unsafe {
            let vscale = vdupq_n_f32(scale);
            while done < n16 {
                let r0 = vld1q_s8(sp.add(2 * done));
                let r1 = vld1q_s8(sp.add(2 * done + 16));
                let a0 = vmovl_s8(vget_low_s8(r0));
                let a1 = vmovl_high_s8(r0);
                let b0 = vmovl_s8(vget_low_s8(r1));
                let b1 = vmovl_high_s8(r1);
                let p = dp.add(2 * done);
                vst1q_f32(
                    p,
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(a0))), vscale),
                );
                vst1q_f32(
                    p.add(4),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(a0)), vscale),
                );
                vst1q_f32(
                    p.add(8),
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(a1))), vscale),
                );
                vst1q_f32(
                    p.add(12),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(a1)), vscale),
                );
                vst1q_f32(
                    p.add(16),
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(b0))), vscale),
                );
                vst1q_f32(
                    p.add(20),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(b0)), vscale),
                );
                vst1q_f32(
                    p.add(24),
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(b1))), vscale),
                );
                vst1q_f32(
                    p.add(28),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(b1)), vscale),
                );
                done += 16;
            }
        }
        done
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0usize;

    for (offset, iq) in bytes[2 * done..].as_chunks::<2>().0.iter().enumerate() {
        unsafe {
            dst.add(done + offset).write(Sample::new(
                twos_complement(iq[0], scale),
                twos_complement(iq[1], scale),
            ));
        }
    }
    unsafe {
        out.set_len(start + pairs);
    }
}

/// Appends interleaved offset-binary 8-bit IQ pairs `(code - offset) * scale` to `out`.
pub fn extend_u8_offset(bytes: &[u8], offset: f32, scale: f32, out: &mut Vec<Sample>) {
    let (pairs, _) = bytes.as_chunks::<2>();
    out.extend(pairs.iter().map(|&[i, q]| {
        Sample::new(
            offset_binary(i, offset, scale),
            offset_binary(q, offset, scale),
        )
    }));
}

/// Appends interleaved little-endian signed 16-bit IQ pairs scaled by `scale` to `out`.
pub fn extend_i16_le(bytes: &[u8], scale: f32, out: &mut Vec<Sample>) {
    let pairs = bytes.len() / 4;
    if pairs == 0 {
        return;
    }
    let start = out.len();
    out.reserve(pairs);
    let dst = out.spare_capacity_mut().as_mut_ptr().cast::<Sample>();
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[expect(clippy::cast_ptr_alignment, reason = "NEON loads take any alignment")]
    let done = {
        use std::arch::aarch64::{
            vcvtq_f32_s32, vdupq_n_f32, vget_low_s16, vld1q_s16, vmovl_high_s16, vmovl_s16,
            vmulq_f32, vst1q_f32,
        };
        let mut done = 0usize;
        let n8 = pairs & !7;
        let sp = bytes.as_ptr();
        let dp = dst.cast::<f32>();
        unsafe {
            let vscale = vdupq_n_f32(scale);
            while done < n8 {
                let r0 = vld1q_s16(sp.add(4 * done).cast::<i16>());
                let r1 = vld1q_s16(sp.add(4 * done + 16).cast::<i16>());
                let p = dp.add(2 * done);
                vst1q_f32(
                    p,
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(r0))), vscale),
                );
                vst1q_f32(
                    p.add(4),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(r0)), vscale),
                );
                vst1q_f32(
                    p.add(8),
                    vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(r1))), vscale),
                );
                vst1q_f32(
                    p.add(12),
                    vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(r1)), vscale),
                );
                done += 8;
            }
        }
        done
    };
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let done = 0usize;

    for (offset, iq) in bytes[4 * done..].as_chunks::<4>().0.iter().enumerate() {
        unsafe {
            dst.add(done + offset).write(Sample::new(
                f32::from(i16::from_le_bytes([iq[0], iq[1]])) * scale,
                f32::from(i16::from_le_bytes([iq[2], iq[3]])) * scale,
            ));
        }
    }
    unsafe {
        out.set_len(start + pairs);
    }
}

/// Appends planar signed 16-bit I/Q slices scaled by `scale` as complex samples to `out`.
pub fn extend_i16_planar(xi: &[i16], xq: &[i16], scale: f32, out: &mut Vec<Sample>) {
    let pairs = xi.len().min(xq.len());
    if pairs == 0 {
        return;
    }
    let start = out.len();
    out.reserve(pairs);
    let dst = out.spare_capacity_mut().as_mut_ptr().cast::<Sample>();
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            float32x4x2_t, vcvtq_f32_s32, vdupq_n_f32, vget_low_s16, vld1q_s16, vmovl_high_s16,
            vmovl_s16, vmulq_f32, vst2q_f32,
        };
        let mut done = 0usize;
        let n8 = pairs & !7;
        let ip = xi.as_ptr();
        let qp = xq.as_ptr();
        let dp = dst.cast::<f32>();
        unsafe {
            let vscale = vdupq_n_f32(scale);
            while done < n8 {
                let vi = vld1q_s16(ip.add(done));
                let vq = vld1q_s16(qp.add(done));
                let i0 = vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(vi))), vscale);
                let q0 = vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(vq))), vscale);
                let i1 = vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(vi)), vscale);
                let q1 = vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(vq)), vscale);
                vst2q_f32(dp.add(2 * done), float32x4x2_t(i0, q0));
                vst2q_f32(dp.add(2 * (done + 4)), float32x4x2_t(i1, q1));
                done += 8;
            }
        }
        done
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0usize;

    for (offset, (&i, &q)) in xi[done..pairs].iter().zip(&xq[done..pairs]).enumerate() {
        unsafe {
            dst.add(done + offset)
                .write(Sample::new(f32::from(i) * scale, f32::from(q) * scale));
        }
    }
    unsafe {
        out.set_len(start + pairs);
    }
}

/// Appends masked little-endian unsigned 16-bit real ADC codes `(word & mask - offset) * scale`.
pub fn extend_masked_u16_real_le(
    bytes: &[u8],
    mask: u16,
    offset: f32,
    scale: f32,
    out: &mut Vec<f32>,
) {
    let count = bytes.len() / 2;
    if count == 0 {
        return;
    }
    let start = out.len();
    out.reserve(count);
    let dst = out.spare_capacity_mut().as_mut_ptr().cast::<f32>();
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[expect(clippy::cast_ptr_alignment, reason = "NEON loads take any alignment")]
    let done = {
        use std::arch::aarch64::{
            vandq_u16, vcvtq_f32_u32, vdupq_n_f32, vdupq_n_u16, vget_low_u16, vld1q_u16,
            vmovl_high_u16, vmovl_u16, vmulq_f32, vst1q_f32, vsubq_f32,
        };
        let mut done = 0usize;
        let n16 = count & !15;
        let sp = bytes.as_ptr();
        unsafe {
            let vmask = vdupq_n_u16(mask);
            let voff = vdupq_n_f32(offset);
            let vscale = vdupq_n_f32(scale);
            while done < n16 {
                let r0 = vandq_u16(vld1q_u16(sp.add(2 * done).cast::<u16>()), vmask);
                let r1 = vandq_u16(vld1q_u16(sp.add(2 * done + 16).cast::<u16>()), vmask);
                vst1q_f32(
                    dst.add(done),
                    vmulq_f32(
                        vsubq_f32(vcvtq_f32_u32(vmovl_u16(vget_low_u16(r0))), voff),
                        vscale,
                    ),
                );
                vst1q_f32(
                    dst.add(done + 4),
                    vmulq_f32(vsubq_f32(vcvtq_f32_u32(vmovl_high_u16(r0)), voff), vscale),
                );
                vst1q_f32(
                    dst.add(done + 8),
                    vmulq_f32(
                        vsubq_f32(vcvtq_f32_u32(vmovl_u16(vget_low_u16(r1))), voff),
                        vscale,
                    ),
                );
                vst1q_f32(
                    dst.add(done + 12),
                    vmulq_f32(vsubq_f32(vcvtq_f32_u32(vmovl_high_u16(r1)), voff), vscale),
                );
                done += 16;
            }
        }
        done
    };
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let done = 0usize;

    for (offset_i, pair) in bytes[2 * done..].as_chunks::<2>().0.iter().enumerate() {
        let word = u16::from_le_bytes([pair[0], pair[1]]) & mask;
        unsafe {
            dst.add(done + offset_i)
                .write((f32::from(word) - offset) * scale);
        }
    }
    unsafe {
        out.set_len(start + count);
    }
}

#[inline(always)]
fn twos_complement(code: u8, scale: f32) -> f32 {
    f32::from(code.cast_signed()) * scale
}

#[inline(always)]
fn offset_binary(code: u8, offset: f32, scale: f32) -> f32 {
    (f32::from(code) - offset) * scale
}

#[derive(Debug)]
pub struct ByteConverter {
    coding: ByteCoding,
    out: Vec<Sample>,
    carry: Option<u8>,
}

impl ByteConverter {
    #[must_use]
    pub fn new(coding: ByteCoding, samples: usize) -> Self {
        Self {
            coding,
            out: Vec::with_capacity(samples),
            carry: None,
        }
    }
}

impl SampleConverter for ByteConverter {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
        self.out.clear();
        let Some((&first, tail)) = bytes.split_first() else {
            return &self.out;
        };
        let rest = match self.carry.take() {
            Some(i) => {
                self.out.push(self.coding.sample(i, first));
                tail
            }
            None => bytes,
        };
        let (pairs, remainder) = rest.as_chunks::<2>();
        self.coding.extend(pairs, &mut self.out);
        self.carry = remainder.first().copied();
        &self.out
    }

    fn reset(&mut self) {
        self.carry = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: ByteCoding = ByteCoding::OffsetBinary {
        offset: 0.0,
        full_scale: 1.0,
    };

    const SIGNED: ByteCoding = ByteCoding::TwosComplement { full_scale: 128.0 };

    const OFFSET: ByteCoding = ByteCoding::OffsetBinary {
        offset: 127.4,
        full_scale: 127.5,
    };

    static SIGNED_TABLE: [f32; 256] = {
        let mut table = [0.0f32; 256];
        let mut code = 0usize;
        while code < table.len() {
            table[code] = (code as u8 as i8) as f32 / 128.0;
            code += 1;
        }
        table
    };

    static OFFSET_TABLE: [f32; 256] = {
        let mut table = [0.0f32; 256];
        let mut code = 0usize;
        while code < table.len() {
            table[code] = (code as f32 - 127.4) * (1.0 / 127.5);
            code += 1;
        }
        table
    };

    fn converter() -> ByteConverter {
        ByteConverter::new(IDENTITY, 8)
    }

    fn bits(samples: &[Sample]) -> Vec<(u32, u32)> {
        samples
            .iter()
            .map(|s| (s.re.to_bits(), s.im.to_bits()))
            .collect()
    }

    fn by_table(bytes: &[u8], table: &[f32; 256]) -> Vec<Sample> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|iq| Sample::new(table[iq[0] as usize], table[iq[1] as usize]))
            .collect()
    }

    fn stream(len: usize) -> Vec<u8> {
        (0..len)
            .map(|n| (n as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3])
            .collect()
    }

    #[test]
    fn every_code_matches_the_table_it_replaces_bit_for_bit() {
        let codes: Vec<u8> = (0..=255u8).chain(0..=255u8).collect();
        for (coding, table) in [(SIGNED, &SIGNED_TABLE), (OFFSET, &OFFSET_TABLE)] {
            for code in 0..=255u8 {
                assert_eq!(
                    coding.level(code).to_bits(),
                    table[code as usize].to_bits(),
                    "{coding:?} code {code}"
                );
            }
            for skew in [0, 1] {
                let bytes = &codes[skew..];
                let got = ByteConverter::new(coding, 256).convert(bytes).to_vec();
                assert_eq!(bits(&got), bits(&by_table(bytes, table)), "{coding:?}");
            }
        }
    }

    #[test]
    fn the_reciprocal_stays_within_a_millionth_of_the_quotient() {
        for code in 0..=255u8 {
            let quotient = (f64::from(code) - 127.4) / 127.5;
            let off = (f64::from(OFFSET.level(code)) - quotient).abs();
            assert!(off < 1e-6, "code {code} is {off} off");
            let signed = f32::from(code.cast_signed()) / 128.0;
            assert_eq!(SIGNED.level(code).to_bits(), signed.to_bits());
        }
    }

    #[test]
    fn ragged_blocks_match_the_table_bit_for_bit() {
        let bytes = stream(4099);
        for (coding, table) in [(SIGNED, &SIGNED_TABLE), (OFFSET, &OFFSET_TABLE)] {
            let whole = by_table(&bytes, table);
            for split in [1, 3, 15, 17, 33, 4095] {
                let mut converter = ByteConverter::new(coding, 4096);
                let mut pieces = Vec::new();
                for chunk in bytes.chunks(split) {
                    pieces.extend_from_slice(converter.convert(chunk));
                }
                assert_eq!(bits(&pieces), bits(&whole), "{coding:?} split {split}");
            }
        }
    }

    #[test]
    fn a_block_becomes_interleaved_complex_samples() {
        let mut converter = converter();
        let samples = converter.convert(&[1, 2, 3, 4]);
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0], Sample::new(1.0, 2.0));
        assert_eq!(samples[1], Sample::new(3.0, 4.0));
    }

    #[test]
    fn an_empty_block_converts_to_nothing() {
        assert!(converter().convert(&[]).is_empty());
    }

    #[test]
    fn an_odd_block_carries_its_last_byte_into_the_next() {
        let mut converter = converter();
        let samples = converter.convert(&[1, 2, 3]);
        assert_eq!(samples, [Sample::new(1.0, 2.0)]);
        let samples = converter.convert(&[4, 5, 6]);
        assert_eq!(samples, [Sample::new(3.0, 4.0), Sample::new(5.0, 6.0)]);
    }

    #[test]
    fn a_reset_drops_the_half_sample_a_restart_orphaned() {
        let mut converter = converter();
        converter.convert(&[1, 2, 3]);
        converter.reset();
        let samples = converter.convert(&[4, 5]);
        assert_eq!(
            samples,
            [Sample::new(4.0, 5.0)],
            "the orphaned byte must not lead the fresh stream"
        );
    }

    #[test]
    fn a_single_byte_block_yields_nothing_and_holds_it() {
        let mut converter = converter();
        assert!(converter.convert(&[7]).is_empty());
        assert_eq!(converter.convert(&[8]), [Sample::new(7.0, 8.0)]);
    }

    #[test]
    fn any_split_of_a_stream_yields_the_same_samples() {
        let bytes: Vec<u8> = (0..64u16).map(|b| b as u8).collect();
        let whole = converter().convert(&bytes).to_vec();
        for split in [7, 5, 1] {
            let mut converter = converter();
            let mut pieces = Vec::new();
            for chunk in bytes.chunks(split) {
                pieces.extend_from_slice(converter.convert(chunk));
            }
            assert_eq!(pieces, whole, "split into {split}-byte blocks");
        }
    }

    #[test]
    fn an_empty_block_preserves_a_pending_carry() {
        let mut converter = converter();
        assert!(converter.convert(&[9]).is_empty());
        assert!(converter.convert(&[]).is_empty());
        assert_eq!(converter.convert(&[11]), [Sample::new(9.0, 11.0)]);
    }

    #[test]
    fn the_output_buffer_is_reused_across_blocks() {
        let mut converter = converter();
        let address = converter.convert(&[1, 2]).as_ptr();
        assert_eq!(
            converter.convert(&[3, 4]).as_ptr(),
            address,
            "conversion must not allocate per block"
        );
    }

    #[test]
    fn i16_and_u12_converters_match_scalar_bit_for_bit() {
        let scale = 1.0 / 32_768.0;
        let samples_i16: Vec<i16> = (0..67)
            .map(|n| ((n * 1973) as i16).wrapping_sub(15_000))
            .collect();
        let bytes: Vec<u8> = samples_i16.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut got = Vec::new();
        extend_i16_le(&bytes, scale, &mut got);
        let want: Vec<Sample> = samples_i16
            .as_chunks::<2>()
            .0
            .iter()
            .map(|iq| Sample::new(f32::from(iq[0]) * scale, f32::from(iq[1]) * scale))
            .collect();
        assert_eq!(bits(&got), bits(&want));

        let xi: Vec<i16> = (0..37).map(|n| (n * 911 - 12_000) as i16).collect();
        let xq: Vec<i16> = (0..37).map(|n| (17_000 - n * 733) as i16).collect();
        let mut got_planar = Vec::new();
        extend_i16_planar(&xi, &xq, scale, &mut got_planar);
        let want_planar: Vec<Sample> = xi
            .iter()
            .zip(&xq)
            .map(|(&i, &q)| Sample::new(f32::from(i) * scale, f32::from(q) * scale))
            .collect();
        assert_eq!(bits(&got_planar), bits(&want_planar));

        let u12_bytes: Vec<u8> = (0..39u16)
            .flat_map(|n| ((n * 317) | 0xa000).to_le_bytes())
            .collect();
        let mut got_real = Vec::new();
        extend_masked_u16_real_le(&u12_bytes, 0x0fff, 2048.0, 1.0 / 2048.0, &mut got_real);
        let want_real: Vec<f32> = u12_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| (f32::from(u16::from_le_bytes([p[0], p[1]]) & 0x0fff) - 2048.0) / 2048.0)
            .collect();
        assert_eq!(
            got_real.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            want_real.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
    }
}
