//! The K=7 trellis on 16-bit path metrics, for soft values small enough that they cannot
//! overflow. Every decision and metric is the one the 32-bit butterflies reach.

use super::{MAX_OUTPUTS, STATES};
use crate::coding::fec::conv::Soft;
#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
use crate::coding::fec::conv::pack_flags;

const PAIRS: usize = STATES / 2;
const MAX_ROWS: usize = 4;
/// Steps the metrics climb between rescales.
const RESCALE_EVERY: usize = 32;
/// Steps after which any state is reached from any other, so that two metrics stand at most
/// twice this many branches apart.
pub(super) const SETTLE: usize = 6;

type Rows = [[i16; PAIRS]; MAX_ROWS];

/// The distinct generators of a code, one row of signs each: `1` where the output bit is set
/// for the even predecessor, `-1` where it is clear. Outputs that repeat a generator share a
/// row, as their soft values only add.
#[derive(Clone, Debug)]
pub(super) struct Lanes {
    signs: Rows,
    rows: usize,
    slots: [usize; MAX_OUTPUTS],
    outputs: usize,
}

impl Lanes {
    /// `None` for a code whose generators do not fit the kernels.
    pub(super) fn new(polys: &[u16]) -> Option<Self> {
        let mut distinct = [0u16; MAX_ROWS];
        let mut rows = 0;
        let mut slots = [0; MAX_OUTPUTS];
        for (slot, &poly) in slots.iter_mut().zip(polys) {
            let shared = (polys.len() > MAX_ROWS)
                .then(|| distinct[..rows].iter().position(|&known| known == poly))
                .flatten();
            *slot = shared.unwrap_or(rows);
            if shared.is_none() {
                *distinct.get_mut(rows)? = poly;
                rows += 1;
            }
        }
        let signs = distinct.map(|poly| {
            std::array::from_fn(|pair| {
                if ((2 * pair as u16) & poly).count_ones() % 2 == 1 {
                    1
                } else {
                    -1
                }
            })
        });
        (rows >= 2).then_some(Self {
            signs,
            rows,
            slots,
            outputs: polys.len(),
        })
    }

    /// The most one step of `coded` can move a metric, when that is little enough for 16 bits.
    pub(super) fn swing(&self, coded: &[Soft]) -> Option<i32> {
        let peak = coded
            .iter()
            .fold(0u16, |peak, value| peak.max(value.unsigned_abs()));
        let swing = i32::from(peak) * self.outputs as i32;
        (preferred() && swing * RESCALE_EVERY as i32 <= i32::from(i16::MAX)).then_some(swing)
    }

    /// Whether `metrics` stand close enough together to go on in 16 bits. The best metric never
    /// falls, so the lowest a candidate gets is the spread, the settling and one more branch
    /// under it.
    pub(super) fn holds(metrics: &[i32; STATES], swing: i32) -> bool {
        let (low, high) = metrics
            .iter()
            .fold((i32::MAX, i32::MIN), |(low, high), &metric| {
                (low.min(metric), high.max(metric))
            });
        i64::from(high) - i64::from(low) + i64::from(swing) * (2 * SETTLE as i64 + 1)
            <= i64::from(i16::MAX)
    }

    pub(super) fn run(
        &self,
        metrics: &mut [i32; STATES],
        coded: &[Soft],
        decisions: &mut Vec<u64>,
    ) {
        match (self.rows, self.rows == self.outputs) {
            (2, true) => self.steps::<2>(metrics, coded.as_chunks().0, decisions),
            (3, true) => self.steps::<3>(metrics, coded.as_chunks().0, decisions),
            (4, true) => self.steps::<4>(metrics, coded.as_chunks().0, decisions),
            (2, false) => self.folded::<2>(metrics, coded, decisions),
            (3, false) => self.folded::<3>(metrics, coded, decisions),
            _ => self.folded::<4>(metrics, coded, decisions),
        }
    }

    fn folded<const N: usize>(
        &self,
        metrics: &mut [i32; STATES],
        coded: &[Soft],
        decisions: &mut Vec<u64>,
    ) {
        for block in coded.chunks(RESCALE_EVERY * self.outputs) {
            let mut symbols = [[0; N]; RESCALE_EVERY];
            let mut steps = 0;
            for (symbol, received) in symbols.iter_mut().zip(block.chunks_exact(self.outputs)) {
                for (&slot, &value) in self.slots.iter().zip(received) {
                    symbol[slot] += value;
                }
                steps += 1;
            }
            self.steps(metrics, &symbols[..steps], decisions);
        }
    }

    fn steps<const N: usize>(
        &self,
        metrics: &mut [i32; STATES],
        symbols: &[[Soft; N]],
        decisions: &mut Vec<u64>,
    ) {
        let mut base = metrics.iter().copied().max().unwrap_or(0);
        let mut narrow = metrics.map(|metric| (metric - base) as i16);
        decisions.reserve(symbols.len());
        for block in symbols.chunks(RESCALE_EVERY) {
            kernel(&mut narrow, &self.signs, block, decisions);
            let peak = narrow.iter().copied().fold(i16::MIN, i16::max);
            for metric in &mut narrow {
                *metric -= peak;
            }
            base += i32::from(peak);
        }
        *metrics = narrow.map(|metric| base + i32::from(metric));
    }
}

/// The 32-bit AVX-512 butterflies already hold as many states a register as 16-bit AVX2 ones.
#[cfg(target_arch = "x86_64")]
fn preferred() -> bool {
    !std::arch::is_x86_feature_detected!("avx512f")
}

#[cfg(not(target_arch = "x86_64"))]
const fn preferred() -> bool {
    true
}

#[cfg(target_arch = "aarch64")]
fn kernel<const N: usize>(
    metrics: &mut [i16; STATES],
    signs: &Rows,
    symbols: &[[Soft; N]],
    decisions: &mut Vec<u64>,
) {
    use std::arch::aarch64::{
        int16x8_t, uint8x16_t, uint16x8_t, vaddq_s16, vandq_u8, vcgtq_s16, vdupq_n_s16,
        vdupq_n_u16, vgetq_lane_u64, vld1q_s16, vld1q_u8, vmaxq_s16, vmlaq_n_s16, vpaddq_u8,
        vreinterpretq_u8_u16, vreinterpretq_u64_u8, vst1q_s16, vsubq_s16, vuzp1q_s16, vuzp1q_u8,
        vuzp2q_s16,
    };
    const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

    #[inline(always)]
    unsafe fn bits(taken: [uint16x8_t; 2], weights: uint8x16_t) -> uint8x16_t {
        unsafe {
            let [low, high] = taken.map(|lanes| vreinterpretq_u8_u16(lanes));
            vandq_u8(vuzp1q_u8(low, high), weights)
        }
    }

    unsafe {
        let weights = vld1q_u8(BIT_WEIGHTS.as_ptr());
        let rows: [[int16x8_t; 4]; N] = std::array::from_fn(|row| {
            std::array::from_fn(|group| vld1q_s16(signs[row].as_ptr().add(8 * group)))
        });
        let mut now: [int16x8_t; 8] =
            std::array::from_fn(|group| vld1q_s16(metrics.as_ptr().add(8 * group)));
        decisions.extend(symbols.iter().map(|symbol| {
            let mut next = now;
            let mut taken = [vdupq_n_u16(0); 8];
            for group in 0..4 {
                let even = vuzp1q_s16(now[2 * group], now[2 * group + 1]);
                let odd = vuzp2q_s16(now[2 * group], now[2 * group + 1]);
                let mut branch = vdupq_n_s16(0);
                for (row, &value) in rows.iter().zip(symbol) {
                    branch = vmlaq_n_s16(branch, row[group], value);
                }
                let a = vaddq_s16(even, branch);
                let b = vsubq_s16(odd, branch);
                let c = vsubq_s16(even, branch);
                let d = vaddq_s16(odd, branch);
                next[group] = vmaxq_s16(a, b);
                next[group + 4] = vmaxq_s16(c, d);
                taken[group] = vcgtq_s16(b, a);
                taken[group + 4] = vcgtq_s16(d, c);
            }
            now = next;
            let [p, q, r, s] =
                std::array::from_fn(|pair| bits([taken[2 * pair], taken[2 * pair + 1]], weights));
            let word = vpaddq_u8(vpaddq_u8(p, q), vpaddq_u8(r, s));
            vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(word, word)))
        }));
        for (group, lanes) in now.into_iter().enumerate() {
            vst1q_s16(metrics.as_mut_ptr().add(8 * group), lanes);
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn kernel<const N: usize>(
    metrics: &mut [i16; STATES],
    signs: &Rows,
    symbols: &[[Soft; N]],
    decisions: &mut Vec<u64>,
) {
    if std::arch::is_x86_feature_detected!("avx2") {
        unsafe { kernel_avx2(metrics, signs, symbols, decisions) }
    } else {
        kernel_sse2(metrics, signs, symbols, decisions);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2<const N: usize>(
    metrics: &mut [i16; STATES],
    signs: &Rows,
    symbols: &[[Soft; N]],
    decisions: &mut Vec<u64>,
) {
    use std::arch::x86_64::{
        __m256i, _mm256_add_epi16, _mm256_and_si256, _mm256_cmpgt_epi16, _mm256_loadu_si256,
        _mm256_max_epi16, _mm256_movemask_epi8, _mm256_mullo_epi16, _mm256_packs_epi16,
        _mm256_packus_epi32, _mm256_permute4x64_epi64, _mm256_set1_epi16, _mm256_set1_epi32,
        _mm256_setzero_si256, _mm256_srli_epi32, _mm256_storeu_si256, _mm256_sub_epi16,
    };
    let even_lanes = _mm256_set1_epi32(0xFFFF);
    let rows: [[__m256i; 2]; N] = std::array::from_fn(|row| {
        std::array::from_fn(|group| unsafe {
            _mm256_loadu_si256(signs[row].as_ptr().add(16 * group).cast())
        })
    });
    let mut now: [__m256i; 4] = std::array::from_fn(|group| unsafe {
        _mm256_loadu_si256(metrics.as_ptr().add(16 * group).cast())
    });
    for symbol in symbols {
        let mut next = now;
        let mut taken = [_mm256_setzero_si256(); 4];
        for group in 0..2 {
            let (p, q) = (now[2 * group], now[2 * group + 1]);
            let even = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi32(
                _mm256_and_si256(p, even_lanes),
                _mm256_and_si256(q, even_lanes),
            ));
            let odd = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi32(
                _mm256_srli_epi32::<16>(p),
                _mm256_srli_epi32::<16>(q),
            ));
            let mut branch = _mm256_setzero_si256();
            for (row, &value) in rows.iter().zip(symbol) {
                branch = _mm256_add_epi16(
                    branch,
                    _mm256_mullo_epi16(row[group], _mm256_set1_epi16(value)),
                );
            }
            let a = _mm256_add_epi16(even, branch);
            let b = _mm256_sub_epi16(odd, branch);
            let c = _mm256_sub_epi16(even, branch);
            let d = _mm256_add_epi16(odd, branch);
            next[group] = _mm256_max_epi16(a, b);
            next[group + 2] = _mm256_max_epi16(c, d);
            taken[group] = _mm256_cmpgt_epi16(b, a);
            taken[group + 2] = _mm256_cmpgt_epi16(d, c);
        }
        now = next;
        let word = |low, high| {
            let bytes = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(low, high));
            u64::from(_mm256_movemask_epi8(bytes) as u32)
        };
        decisions.push(word(taken[0], taken[1]) | word(taken[2], taken[3]) << 32);
    }
    for (group, lanes) in now.into_iter().enumerate() {
        unsafe { _mm256_storeu_si256(metrics.as_mut_ptr().add(16 * group).cast(), lanes) };
    }
}

#[cfg(target_arch = "x86_64")]
fn kernel_sse2<const N: usize>(
    metrics: &mut [i16; STATES],
    signs: &Rows,
    symbols: &[[Soft; N]],
    decisions: &mut Vec<u64>,
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_cmpgt_epi16, _mm_loadu_si128, _mm_max_epi16, _mm_movemask_epi8,
        _mm_mullo_epi16, _mm_packs_epi16, _mm_packs_epi32, _mm_set1_epi16, _mm_setzero_si128,
        _mm_slli_epi32, _mm_srai_epi32, _mm_storeu_si128, _mm_sub_epi16,
    };
    unsafe {
        let rows: [[__m128i; 4]; N] = std::array::from_fn(|row| {
            std::array::from_fn(|group| _mm_loadu_si128(signs[row].as_ptr().add(8 * group).cast()))
        });
        let mut now: [__m128i; 8] =
            std::array::from_fn(|group| _mm_loadu_si128(metrics.as_ptr().add(8 * group).cast()));
        for symbol in symbols {
            let mut next = now;
            let mut taken = [_mm_setzero_si128(); 8];
            for group in 0..4 {
                let (p, q) = (now[2 * group], now[2 * group + 1]);
                let even = _mm_packs_epi32(
                    _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(p)),
                    _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(q)),
                );
                let odd = _mm_packs_epi32(_mm_srai_epi32::<16>(p), _mm_srai_epi32::<16>(q));
                let mut branch = _mm_setzero_si128();
                for (row, &value) in rows.iter().zip(symbol) {
                    branch =
                        _mm_add_epi16(branch, _mm_mullo_epi16(row[group], _mm_set1_epi16(value)));
                }
                let a = _mm_add_epi16(even, branch);
                let b = _mm_sub_epi16(odd, branch);
                let c = _mm_sub_epi16(even, branch);
                let d = _mm_add_epi16(odd, branch);
                next[group] = _mm_max_epi16(a, b);
                next[group + 4] = _mm_max_epi16(c, d);
                taken[group] = _mm_cmpgt_epi16(b, a);
                taken[group + 4] = _mm_cmpgt_epi16(d, c);
            }
            now = next;
            decisions.push((0..4).fold(0u64, |word, pair| {
                let bytes = _mm_packs_epi16(taken[2 * pair], taken[2 * pair + 1]);
                word | u64::from(_mm_movemask_epi8(bytes) as u32) << (16 * pair)
            }));
        }
        for (group, lanes) in now.into_iter().enumerate() {
            _mm_storeu_si128(metrics.as_mut_ptr().add(8 * group).cast(), lanes);
        }
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
use portable as kernel;

#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
fn portable<const N: usize>(
    metrics: &mut [i16; STATES],
    signs: &Rows,
    symbols: &[[Soft; N]],
    decisions: &mut Vec<u64>,
) {
    for symbol in symbols {
        let mut branch = [0i16; PAIRS];
        for (row, &value) in signs.iter().zip(symbol) {
            for (sum, &sign) in branch.iter_mut().zip(row) {
                *sum += sign * value;
            }
        }
        let even: [i16; PAIRS] = std::array::from_fn(|pair| metrics[2 * pair]);
        let odd: [i16; PAIRS] = std::array::from_fn(|pair| metrics[2 * pair + 1]);
        let mut taken = [0u8; STATES];
        let (low, high) = metrics.split_at_mut(PAIRS);
        let (taken_low, taken_high) = taken.split_at_mut(PAIRS);
        for pair in 0..PAIRS {
            let (a, b) = (even[pair] + branch[pair], odd[pair] - branch[pair]);
            low[pair] = a.max(b);
            taken_low[pair] = u8::from(b > a);
        }
        for pair in 0..PAIRS {
            let (c, d) = (even[pair] - branch[pair], odd[pair] + branch[pair]);
            high[pair] = c.max(d);
            taken_high[pair] = u8::from(d > c);
        }
        let mut word = [0u8; STATES / 8];
        for (byte, &flags) in word.iter_mut().zip(taken.as_chunks::<8>().0) {
            *byte = pack_flags(flags);
        }
        decisions.push(u64::from_le_bytes(word));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::rng::Rng;

    type Kernel<const N: usize> = fn(&mut [i16; STATES], &Rows, &[[Soft; N]], &mut Vec<u64>);

    fn assert_kernels_agree<const N: usize>(polys: [u16; N], kernels: &[Kernel<N>]) {
        let lanes = Lanes::new(&polys).expect("a code the kernels take");
        let limit = 1023 / N as i64;
        let mut rng = Rng::mixed(0x16b1);
        let symbols: Vec<[Soft; N]> = (0..RESCALE_EVERY)
            .map(|_| {
                std::array::from_fn(|_| {
                    ((rng.bits() % (2 * limit as u64 + 1)) as i64 - limit) as Soft
                })
            })
            .collect();
        let start = std::array::from_fn(|_| -((rng.bits() % 12_000) as i16));
        let mut expected = (start, Vec::new());
        portable(&mut expected.0, &lanes.signs, &symbols, &mut expected.1);
        for kernel in kernels {
            let mut got = (start, Vec::new());
            kernel(&mut got.0, &lanes.signs, &symbols, &mut got.1);
            assert_eq!(got, expected);
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn kernels<const N: usize>() -> [Kernel<N>; 2] {
        [kernel, kernel_sse2]
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn kernels<const N: usize>() -> [Kernel<N>; 1] {
        [kernel]
    }

    #[test]
    fn every_kernel_takes_the_portable_decisions() {
        assert_kernels_agree([0o171, 0o133], &kernels());
        assert_kernels_agree([0o133, 0o171, 0o165], &kernels());
        assert_kernels_agree([0o133, 0o171, 0o145, 0o133], &kernels());
    }

    #[test]
    fn repeated_generators_share_a_row_only_past_the_kernels_width() {
        let rows = |polys: &[u16]| Lanes::new(polys).map(|lanes| lanes.rows);
        assert_eq!(rows(&[0o133, 0o171, 0o145, 0o133]), Some(4));
        assert_eq!(rows(&[0o133, 0o171, 0o145, 0o133, 0o171, 0o145]), Some(3));
        assert_eq!(rows(&[0o133, 0o171, 0o145, 0o165, 0o155]), None);
        assert_eq!(rows(&[0o133]), None);
    }
}
