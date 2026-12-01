use sdrmm_dsp::coding::fec::{Acceptance, chase};

pub const ACCESS_DL: &[u8; 24] = &[
    0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1,
];
pub const ACCESS_UL: &[u8; 24] = &[
    1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0,
];

/// The most bits a burst carries, its access code included.
pub const BURST_BITS: usize = 888;
const ACCESS_BITS: usize = 24;
/// The most 32 bit blocks a burst's payload splits into.
const MOST_BLOCKS: usize = (BURST_BITS - ACCESS_BITS) / 32;

/// Up to `N` items held in place, so a burst comes apart without the heap. Its users size it
/// to the longest burst, so nothing a burst carries is left out.
#[derive(Clone, Copy)]
pub struct Fixed<T, const N: usize> {
    items: [T; N],
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for Fixed<T, N> {
    fn default() -> Self {
        Self {
            items: [T::default(); N],
            len: 0,
        }
    }
}

impl<T: Copy, const N: usize> Fixed<T, N> {
    pub fn push(&mut self, item: T) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = item;
            self.len += 1;
        }
    }

    pub fn extend_from_slice(&mut self, items: &[T]) {
        for &item in items {
            self.push(item);
        }
    }

    pub fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }
}

impl<T, const N: usize> std::ops::Deref for Fixed<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items[..self.len]
    }
}

/// A burst's payload as its 32 bit code blocks.
pub type Blocks = Fixed<[u8; 32], MOST_BLOCKS>;
/// The data bits of a burst's repaired blocks, 21 from each.
pub type Payload = Fixed<u8, { MOST_BLOCKS * 21 }>;

pub const HEADER_MESSAGING: &[u8; 32] = &[
    0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 1, 1,
];

pub const RINGALERT_BCH_POLY: u32 = 1207;
pub const MESSAGING_BCH_POLY: u32 = 1897;
pub const HDR_POLY: u32 = 29;
pub const LCW2_POLY: u32 = 465;
pub const LCW3_POLY: u32 = 41;

const CHASE_BITS: usize = 5;
/// What [`bch_repair`] corrects.
const CORRECTABLE: u32 = 2;
const FILL_A: u32 = 0b1010_0010_0111_0011_1011_1111_0110_1101;
const FILL_B: u32 = 0b0101_0100_0100_0101_1100_0010_1110_0110;

pub const LCW_TABLE: [usize; 46] = [
    40, 39, 36, 35, 32, 31, 28, 27, 24, 23, 20, 19, 16, 15, 12, 11, 8, 7, 4, 3, 41, 38, 37, 34, 33,
    30, 29, 26, 25, 22, 21, 18, 17, 14, 13, 10, 9, 6, 5, 2, 1, 46, 45, 44, 43, 42,
];

pub fn bits_to_u32(bits: &[u8]) -> u32 {
    bits.iter()
        .fold(0u32, |value, &bit| (value << 1) | u32::from(bit))
}

pub fn bits_to_u8(bits: &[u8]) -> u8 {
    bits.iter().fold(0u8, |value, &bit| (value << 1) | bit)
}

pub fn ndivide(poly: u32, bits: &[u8]) -> u32 {
    let num = bits
        .iter()
        .fold(0u64, |value, &bit| (value << 1) | u64::from(bit));
    let poly_bits = 32 - poly.leading_zeros();
    let len = bits.len() as u32;
    if len < poly_bits {
        return num as u32;
    }
    let mut remainder = num;
    for shift in (0..=len - poly_bits).rev() {
        if (remainder >> (shift + poly_bits - 1)) & 1 == 1 {
            remainder ^= u64::from(poly) << shift;
        }
    }
    remainder as u32
}

pub fn bch_repair_soft<const N: usize>(
    poly: u32,
    block: &[u8; N],
    reliability: &[f32; N],
) -> Option<[u8; N]> {
    let word = block.iter().enumerate().fold(0u64, |word, (bit, &value)| {
        word | u64::from(value & 1) << bit
    });
    let repair = |candidate: u64| {
        let mut bits = [0u8; N];
        for (bit, slot) in bits.iter_mut().enumerate() {
            *slot = (candidate >> bit & 1) as u8;
        }
        bch_repair(poly, &mut bits)?;
        Some(
            bits.iter()
                .enumerate()
                .fold(0u64, |word, (bit, &value)| word | u64::from(value) << bit),
        )
    };
    let acceptance = Acceptance::Radius(CORRECTABLE);
    let codeword = chase(word, reliability, CHASE_BITS, acceptance, repair)?;
    Some(std::array::from_fn(|bit| (codeword >> bit & 1) as u8))
}

/// The remainder a lone set bit leaves at each position of a block, as [`ndivide`] reads it.
fn position_syndromes(poly: u32, syndromes: &mut [u32]) {
    let degree = poly.ilog2();
    let mut remainder = 1u64;
    for slot in syndromes.iter_mut().rev() {
        if remainder >> degree & 1 == 1 {
            remainder ^= u64::from(poly);
        }
        *slot = remainder as u32;
        remainder <<= 1;
    }
}

/// Flips the one or two bits whose syndrome matches the block's, trying them in the order a
/// search flipping every single and pair of bits would.
pub fn bch_repair(poly: u32, block: &mut [u8]) -> Option<u32> {
    let syndrome = ndivide(poly, block);
    if syndrome == 0 {
        return Some(0);
    }
    let mut table = [0u32; 64];
    let positions = table.get_mut(..block.len())?;
    position_syndromes(poly, positions);
    for (i, &single) in positions.iter().enumerate() {
        if single == syndrome {
            block[i] ^= 1;
            return Some(1);
        }
        let rest = syndrome ^ single;
        if let Some(offset) = positions[i + 1..].iter().position(|&other| other == rest) {
            block[i] ^= 1;
            block[i + 1 + offset] ^= 1;
            return Some(2);
        }
    }
    None
}

#[cfg(test)]
pub fn symbol_reverse(bits: &[u8]) -> Vec<u8> {
    let mut out = bits.to_vec();
    for pair in out.as_chunks_mut::<2>().0.iter_mut() {
        pair.swap(0, 1);
    }
    out
}

/// The `N` bits of every `step`th symbol of `group`, backwards from its `skip`th last, the
/// two bits of each symbol swapped.
fn every_nth_backwards<T: Copy + Default, const N: usize>(
    group: &[T],
    skip: usize,
    step: usize,
) -> [T; N] {
    let mut out = [T::default(); N];
    let picked = group
        .as_chunks::<2>()
        .0
        .iter()
        .rev()
        .skip(skip)
        .step_by(step);
    for (slot, pair) in out.as_chunks_mut::<2>().0.iter_mut().zip(picked) {
        *slot = [pair[1], pair[0]];
    }
    out
}

/// The two blocks of `N` bits each that `group`, 2 `N` bits long, interleaves.
pub fn de_interleave2<T: Copy + Default, const N: usize>(group: &[T]) -> [[T; N]; 2] {
    std::array::from_fn(|skip| every_nth_backwards(group, skip, 2))
}

pub fn de_interleave3(group: &[u8]) -> [[u8; 32]; 3] {
    std::array::from_fn(|skip| every_nth_backwards(group, skip, 3))
}

pub fn ecc_blocks(blocks: &[[u8; 32]], poly: u32) -> (Payload, u32) {
    let mut data = Payload::default();
    let mut fixed = 0u32;
    for block in blocks {
        let (mut repaired, parity) = (*block, block[31]);
        let Some(errors) = bch_repair(poly, &mut repaired[..31]) else {
            break;
        };
        let ones = repaired[..31]
            .iter()
            .map(|&bit| u32::from(bit))
            .sum::<u32>();
        if (ones + u32::from(parity)) % 2 == 1 && errors >= 2 {
            break;
        }
        if errors > 0 {
            fixed += 1;
        }
        data.extend_from_slice(&repaired[..21]);
    }
    (data, fixed)
}

pub fn strip_fill(blocks: &mut Blocks) {
    while blocks.len() >= 2 {
        let a = bits_to_u32(&blocks[blocks.len() - 2]);
        let b = bits_to_u32(&blocks[blocks.len() - 1]);
        if (a ^ FILL_A).count_ones() > 2 || (b ^ FILL_B).count_ones() > 2 {
            break;
        }
        blocks.truncate(blocks.len() - 2);
    }
}

fn add_pairs(data: &[u8], blocks: &mut Blocks) {
    for chunk in data.as_chunks::<64>().0 {
        blocks.extend_from_slice(&de_interleave2(chunk));
    }
}

pub fn pair_blocks(data: &[u8]) -> Blocks {
    let mut blocks = Blocks::default();
    add_pairs(data, &mut blocks);
    blocks
}

pub fn ra_blocks(data: &[u8]) -> Blocks {
    let mut blocks = Blocks::default();
    blocks.extend_from_slice(&de_interleave3(&data[..96]));
    add_pairs(&data[96..], &mut blocks);
    blocks
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Ra,
    Bc,
    Ms,
    Itl,
    Lw,
    Unknown,
}

pub fn classify(data: &[u8]) -> FrameKind {
    if data.len() >= 32 && data[..32] == HEADER_MESSAGING[..] {
        FrameKind::Ms
    } else if is_itl(data) {
        FrameKind::Itl
    } else if is_bc(data) {
        FrameKind::Bc
    } else if is_lcw(data) {
        FrameKind::Lw
    } else if is_ra(data) {
        FrameKind::Ra
    } else {
        FrameKind::Unknown
    }
}

fn is_itl(data: &[u8]) -> bool {
    if data.len() < 96 {
        return false;
    }
    let diff = u32::from(data[0] == 0)
        + u32::from(data[1] == 0)
        + data[2..96].iter().map(|&bit| u32::from(bit)).sum::<u32>();
    diff <= 3
}

fn is_bc(data: &[u8]) -> bool {
    if data.len() <= 6 + 64 || ndivide(HDR_POLY, &data[..6]) != 0 {
        return false;
    }
    de_interleave2::<u8, 32>(&data[6..6 + 64])
        .iter()
        .all(|block| ndivide(RINGALERT_BCH_POLY, &block[..31]) == 0)
}

pub fn lcw_bits(data: &[u8]) -> [u8; 46] {
    LCW_TABLE.map(|index| data[index - 1])
}

fn is_lcw(data: &[u8]) -> bool {
    if data.len() <= 64 {
        return false;
    }
    let lcw = lcw_bits(data);
    if ndivide(HDR_POLY, &lcw[..7]) != 0 || ndivide(LCW3_POLY, &lcw[20..]) != 0 {
        return false;
    }
    [0u8, 1].iter().any(|&missing| {
        let mut completed = [missing; 14];
        completed[..13].copy_from_slice(&lcw[7..20]);
        ndivide(LCW2_POLY, &completed) == 0
    })
}

fn is_ra(data: &[u8]) -> bool {
    if data.len() < 96 {
        return false;
    }
    let mut clean = 0u32;
    let mut errors = 0u32;
    for mut block in de_interleave3(&data[..96]) {
        if ndivide(RINGALERT_BCH_POLY, &block[..31]) == 0 {
            clean += 1;
        }
        let Some(fixed) = bch_repair(RINGALERT_BCH_POLY, &mut block[..31]) else {
            return false;
        };
        errors += fixed;
    }
    clean >= 1 && errors <= 3
}

#[cfg(test)]
mod tests {
    use super::super::encode::{bch_encode, interleave2, interleave3};
    use super::*;

    pub fn rand_bits(n: usize, mut s: u64) -> Vec<u8> {
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((s >> 33) & 1) as u8
            })
            .collect()
    }

    #[test]
    fn interleave_roundtrips() {
        let odd = rand_bits(32, 1);
        let even = rand_bits(32, 2);
        let [o, e] = de_interleave2::<u8, 32>(&interleave2(&odd, &even));
        assert_eq!(o[..], odd[..]);
        assert_eq!(e[..], even[..]);
        let b1 = rand_bits(32, 3);
        let b2 = rand_bits(32, 4);
        let b3 = rand_bits(32, 5);
        let [r1, r2, r3] = de_interleave3(&interleave3(&b1, &b2, &b3));
        assert_eq!(r1[..], b1[..]);
        assert_eq!(r2[..], b2[..]);
        assert_eq!(r3[..], b3[..]);
    }

    fn coded(seed: u64) -> [u8; 32] {
        let block = bch_encode(RINGALERT_BCH_POLY, &rand_bits(21, seed));
        std::array::from_fn(|bit| block[bit])
    }

    #[test]
    fn a_burst_of_the_longest_length_keeps_every_block() {
        let data = rand_bits(BURST_BITS - ACCESS_BITS, 9);
        assert_eq!(ra_blocks(&data).len(), MOST_BLOCKS);
        assert_eq!(pair_blocks(&data).len(), MOST_BLOCKS - 1);
        let blocks = [coded(1); MOST_BLOCKS];
        assert_eq!(
            ecc_blocks(&blocks, RINGALERT_BCH_POLY).0.len(),
            21 * MOST_BLOCKS
        );
    }

    #[test]
    fn bch_roundtrip_and_repair() {
        let data = rand_bits(21, 7);
        let block = bch_encode(RINGALERT_BCH_POLY, &data);
        assert_eq!(block.len(), 32);
        assert_eq!(ndivide(RINGALERT_BCH_POLY, &block[..31]), 0);
        let mut b31: Vec<u8> = block[..31].to_vec();
        b31[3] ^= 1;
        b31[17] ^= 1;
        assert_eq!(bch_repair(RINGALERT_BCH_POLY, &mut b31), Some(2));
        assert_eq!(&b31[..21], &data[..]);
    }

    fn bch_repair_by_search(poly: u32, block: &mut [u8]) -> Option<u32> {
        if ndivide(poly, block) == 0 {
            return Some(0);
        }
        for i in 0..block.len() {
            block[i] ^= 1;
            if ndivide(poly, block) == 0 {
                return Some(1);
            }
            for j in i + 1..block.len() {
                block[j] ^= 1;
                if ndivide(poly, block) == 0 {
                    return Some(2);
                }
                block[j] ^= 1;
            }
            block[i] ^= 1;
        }
        None
    }

    #[test]
    fn syndrome_repair_matches_the_bit_flip_search() {
        let codes = [
            (RINGALERT_BCH_POLY, 31),
            (MESSAGING_BCH_POLY, 31),
            (super::super::lcw::ACCH_BCH_POLY, 31),
            (HDR_POLY, 7),
            (LCW2_POLY, 14),
            (LCW3_POLY, 26),
        ];
        for (poly, length) in codes {
            for seed in 0..400u64 {
                let block = rand_bits(length, seed * 31 + u64::from(poly));
                let mut fast = block.clone();
                let mut slow = block;
                assert_eq!(
                    bch_repair(poly, &mut fast),
                    bch_repair_by_search(poly, &mut slow),
                    "poly {poly} seed {seed}"
                );
                assert_eq!(fast, slow, "poly {poly} seed {seed}");
            }
        }
    }

    #[test]
    fn itl_header_classifies_as_itl_not_ra() {
        let mut data = vec![0u8; 96 + 64];
        data[0] = 1;
        data[1] = 1;
        for (i, bit) in data.iter_mut().enumerate().skip(96) {
            *bit = u8::from((i * 7) % 3 == 0);
        }
        assert_eq!(classify(&data), FrameKind::Itl);
        let mut noisy = data.clone();
        noisy[40] = 1;
        noisy[71] = 1;
        assert_eq!(classify(&noisy), FrameKind::Itl);
        assert_ne!(classify(&[0u8; 96 + 64]), FrameKind::Ra);
    }

    #[test]
    fn ira_header_still_classifies_as_ra() {
        let b1 = bch_encode(RINGALERT_BCH_POLY, &rand_bits(21, 101));
        let b2 = bch_encode(RINGALERT_BCH_POLY, &rand_bits(21, 102));
        let b3 = bch_encode(RINGALERT_BCH_POLY, &rand_bits(21, 103));
        let mut data = interleave3(&b1, &b2, &b3);
        data.extend([0u8; 64]);
        assert_eq!(classify(&data), FrameKind::Ra);
    }

    #[test]
    fn bch_min_distance_is_5() {
        let weight = |data: &[u8]| -> u32 {
            bch_encode(RINGALERT_BCH_POLY, data)
                .iter()
                .take(31)
                .map(|&b| u32::from(b))
                .sum()
        };
        let mut min = u32::MAX;
        for i in 0..21usize {
            let mut single = vec![0u8; 21];
            single[i] = 1;
            min = min.min(weight(&single));
            for j in i + 1..21 {
                let mut double = single.clone();
                double[j] = 1;
                min = min.min(weight(&double));
            }
        }
        assert_eq!(min, 5);
    }

    #[test]
    fn ecc_blocks_tolerates_flipped_parity_bit() {
        let mut blocks = [coded(11), coded(12), coded(13)];
        blocks[2][5] ^= 1;
        blocks[2][31] ^= 1;
        let (payload, fixed) = ecc_blocks(&blocks, RINGALERT_BCH_POLY);
        assert_eq!(payload.len(), 63);
        assert!(fixed >= 1);
    }

    #[test]
    fn ecc_blocks_stops_at_a_three_error_block() {
        let mut blocks = [coded(21), coded(22)];
        for position in [4, 13, 27] {
            blocks[1][position] ^= 1;
        }
        let (payload, _) = ecc_blocks(&blocks, RINGALERT_BCH_POLY);
        assert!(payload.len() <= 42);
        assert_eq!(&payload[..21], &rand_bits(21, 21)[..]);
    }
}
