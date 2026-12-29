use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use sdrmm_device::{Sample, SampleConverter};

/// The radio sends signed 16-bit pairs, imaginary part first.
const FULL_SCALE: f32 = 32_768.0;
const BYTES_PER_SAMPLE: usize = 4;

#[derive(Clone, Debug)]
pub(crate) struct SampleScale(Arc<AtomicU32>);

impl SampleScale {
    pub(crate) fn new(filter_gain_db: u8) -> Self {
        let scale = Self(Arc::new(AtomicU32::new(0)));
        scale.set(filter_gain_db);
        scale
    }

    pub(crate) fn set(&self, filter_gain_db: u8) {
        let linear = 10f32.powf(-f32::from(filter_gain_db) / 20.0) / FULL_SCALE;
        self.0.store(linear.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

#[derive(Debug)]
pub(crate) struct AirspyHfConverter {
    out: Vec<Sample>,
    carry: Vec<u8>,
    scale: SampleScale,
}

impl AirspyHfConverter {
    pub(crate) fn new(samples: usize, scale: SampleScale) -> Self {
        Self {
            out: Vec::with_capacity(samples),
            carry: Vec::with_capacity(BYTES_PER_SAMPLE),
            scale,
        }
    }
}

fn decode(quad: [u8; BYTES_PER_SAMPLE], scale: f32) -> Sample {
    let im = i16::from_le_bytes([quad[0], quad[1]]);
    let re = i16::from_le_bytes([quad[2], quad[3]]);
    Sample::new(f32::from(re) * scale, f32::from(im) * scale)
}

fn extend_swapped_i16(bytes: &[u8], scale: f32, out: &mut Vec<Sample>) {
    let pairs = bytes.len() / BYTES_PER_SAMPLE;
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
            float32x4x2_t, vcvtq_f32_s32, vdupq_n_f32, vget_low_s16, vld2q_s16, vmovl_high_s16,
            vmovl_s16, vmulq_f32, vst2q_f32,
        };
        let mut done = 0usize;
        let n8 = pairs & !7;
        let sp = bytes.as_ptr();
        let dp = dst.cast::<f32>();
        unsafe {
            let vscale = vdupq_n_f32(scale);
            while done < n8 {
                let raw = vld2q_s16(sp.add(4 * done).cast::<i16>());
                let im0 = vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(raw.0))), vscale);
                let re0 = vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(raw.1))), vscale);
                let im1 = vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(raw.0)), vscale);
                let re1 = vmulq_f32(vcvtq_f32_s32(vmovl_high_s16(raw.1)), vscale);
                vst2q_f32(dp.add(2 * done), float32x4x2_t(re0, im0));
                vst2q_f32(dp.add(2 * (done + 4)), float32x4x2_t(re1, im1));
                done += 8;
            }
        }
        done
    };
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let done = 0usize;

    for (offset, quad) in bytes[4 * done..]
        .as_chunks::<BYTES_PER_SAMPLE>()
        .0
        .iter()
        .enumerate()
    {
        unsafe {
            dst.add(done + offset).write(decode(*quad, scale));
        }
    }
    unsafe {
        out.set_len(start + pairs);
    }
}

impl SampleConverter for AirspyHfConverter {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
        self.out.clear();
        let scale = self.scale.get();
        let mut rest = bytes;
        if !self.carry.is_empty() {
            let wanted = BYTES_PER_SAMPLE - self.carry.len();
            let take = wanted.min(rest.len());
            self.carry.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if let Ok(quad) = <[u8; BYTES_PER_SAMPLE]>::try_from(self.carry.as_slice()) {
                self.carry.clear();
                self.out.push(decode(quad, scale));
            }
        }
        let (quads, remainder) = rest.as_chunks::<BYTES_PER_SAMPLE>();
        extend_swapped_i16(quads.as_flattened(), scale, &mut self.out);
        self.carry.extend_from_slice(remainder);
        &self.out
    }

    fn reset(&mut self) {
        self.out.clear();
        self.carry.clear();
    }

    fn bytes_per_sample(&self) -> u64 {
        BYTES_PER_SAMPLE as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converter(samples: usize) -> AirspyHfConverter {
        AirspyHfConverter::new(samples, SampleScale::new(0))
    }

    fn quad(re: i16, im: i16) -> [u8; 4] {
        let mut bytes = [0u8; 4];
        bytes[..2].copy_from_slice(&im.to_le_bytes());
        bytes[2..].copy_from_slice(&re.to_le_bytes());
        bytes
    }

    #[test]
    fn the_imaginary_part_arrives_first() {
        let mut converter = converter(4);
        let out = converter.convert(&quad(1000, -2000));
        assert_eq!(out.len(), 1);
        assert!((out[0].re - 1000.0 / FULL_SCALE).abs() < 1e-9);
        assert!((out[0].im + 2000.0 / FULL_SCALE).abs() < 1e-9);
    }

    #[test]
    fn the_rails_reach_full_scale() {
        let mut converter = converter(4);
        let out = converter.convert(&quad(i16::MIN, i16::MAX));
        assert!((out[0].re + 1.0).abs() < 1e-9);
        assert!((out[0].im - 0.99997).abs() < 1e-4);
    }

    #[test]
    fn every_edge_code_converts_exactly_as_before() {
        let codes = [i16::MIN, i16::MIN + 1, -1, 0, 1, i16::MAX - 1, i16::MAX];
        let scale = SampleScale::new(6);
        let factor = scale.get();
        let bytes: Vec<u8> = codes
            .iter()
            .flat_map(|&re| codes.iter().flat_map(move |&im| quad(re, im)))
            .collect();
        let mut converter = AirspyHfConverter::new(64, scale);
        let mut got = Vec::new();
        for chunk in bytes.chunks(7) {
            got.extend_from_slice(converter.convert(chunk));
        }
        let expected = codes
            .iter()
            .flat_map(|&re| codes.iter().map(move |&im| (re, im)))
            .map(|(re, im)| {
                (
                    (f32::from(re) * factor).to_bits(),
                    (f32::from(im) * factor).to_bits(),
                )
            });
        assert!(
            got.iter()
                .map(|s| (s.re.to_bits(), s.im.to_bits()))
                .eq(expected)
        );
    }

    #[test]
    fn four_bytes_of_input_become_one_sample() {
        let bytes: Vec<u8> = (0..256).flat_map(|n| quad(n, -n)).collect();
        let mut converter = converter(256);
        assert_eq!(converter.convert(&bytes).len(), 256);
    }

    #[test]
    fn a_sample_takes_as_many_bytes_as_the_converter_claims() {
        let bytes: Vec<u8> = (0..256).flat_map(|n| quad(n, -n)).collect();
        let mut converter = converter(256);
        let samples = converter.convert(&bytes).len() as u64;
        assert_eq!(samples * converter.bytes_per_sample(), bytes.len() as u64);
    }

    #[test]
    fn a_transfer_split_inside_a_sample_loses_none_of_it() {
        let bytes: Vec<u8> = (0..512).flat_map(|n| quad(n, -n)).collect();
        let mut whole = converter(512);
        let expected = whole.convert(&bytes).to_vec();

        let mut split = converter(512);
        let mut got = Vec::new();
        let mut at = 0;
        for len in [1usize, 2, 3, 5, 7, 129, 1023].iter().cycle() {
            if at >= bytes.len() {
                break;
            }
            let end = (at + len).min(bytes.len());
            got.extend_from_slice(split.convert(&bytes[at..end]));
            at = end;
        }
        assert_eq!(expected, got);
    }

    #[test]
    fn a_trailing_part_sample_waits_for_the_rest_rather_than_being_dropped() {
        let bytes = quad(7, 9);
        let mut converter = converter(4);
        assert!(converter.convert(&bytes[..3]).is_empty());
        let out = converter.convert(&bytes[3..]);
        assert_eq!(out.len(), 1);
        assert!((out[0].re - 7.0 / FULL_SCALE).abs() < 1e-9);
    }

    #[test]
    fn a_reset_converter_forgets_a_part_sample() {
        let bytes = quad(7, 9);
        let mut converter = converter(4);
        assert!(converter.convert(&bytes[..3]).is_empty());
        converter.reset();
        assert!(converter.convert(&bytes[..2]).is_empty());
        assert_eq!(converter.convert(&bytes[2..]).len(), 1);
    }

    #[test]
    fn the_filter_gain_of_the_rate_is_divided_out() {
        let scale = SampleScale::new(20);
        let mut converter = AirspyHfConverter::new(4, scale);
        let out = converter.convert(&quad(10_000, 0));
        assert!((out[0].re - 1_000.0 / FULL_SCALE).abs() < 1e-6);
    }

    #[test]
    fn a_new_rate_reaches_a_running_converter() {
        let scale = SampleScale::new(0);
        let mut converter = AirspyHfConverter::new(4, scale.clone());
        let before = converter.convert(&quad(16_000, 0))[0].re;
        scale.set(6);
        let after = converter.convert(&quad(16_000, 0))[0].re;
        assert!((before / after - 10f32.powf(0.3)).abs() < 1e-4);
    }
}
