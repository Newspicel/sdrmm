use std::collections::HashMap;

use sdrmm_modem_test_support::ber::rng::Rng;

use super::*;
use crate::atsc3::ldpc::testkit::{awgn, clean, message};

const BASIC: [&[u8]; 7] = [
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_1.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_2.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_3.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_4.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_5.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_6.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_basic_7.u8"),
];
const DETAIL: [&[u8]; 7] = [
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_1.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_2.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_3.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_4.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_5.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_6.u8"),
    include_bytes!("../../../../../fixtures/atsc3/ldpc/l1_detail_7.u8"),
];
/// The L1-Detail mode of every L1-Basic fixture.
const FIXTURE_DETAIL_MODE: L1Mode = L1Mode::M3;

fn field(bits: &[bool], offset: usize, len: usize) -> usize {
    bits[offset..offset + len]
        .iter()
        .fold(0, |value, &bit| value << 1 | usize::from(bit))
}

/// QPSK labels as the fixtures hold them, `c(0)` the high bit.
fn qpsk_llrs(cells: &[u8]) -> Vec<f32> {
    let bits: Vec<bool> = cells
        .iter()
        .flat_map(|&label| [label & 2 != 0, label & 1 != 0])
        .collect();
    clean(&bits, 4.0)
}

fn decode(codec: &mut L1Codec, block: &L1Block, llrs: &[f32]) -> Vec<bool> {
    let mut signalling = vec![false; block.signalling()];
    let report = codec
        .decode(block, llrs, &[], &mut signalling)
        .expect("decodes");
    assert!(report.ldpc.converged);
    assert_eq!(report.corrected, 0);
    signalling
}

fn encode(codec: &mut L1Codec, block: &L1Block, signalling: &[bool]) -> Vec<bool> {
    let mut out = vec![false; block.bits()];
    codec.encode(block, signalling, &mut out).expect("lengths");
    out
}

/// Whether the cells' bit labels and the fixture's point classes map one to one.
fn one_to_one(bits: &[bool], modulation: usize, classes: &[u8]) -> bool {
    let mut forward = HashMap::new();
    let mut backward = HashMap::new();
    bits.chunks_exact(modulation)
        .map(|cell| {
            cell.iter()
                .fold(0usize, |label, &bit| label << 1 | usize::from(bit))
        })
        .zip(classes)
        .all(|(label, &class)| {
            *forward.entry(label).or_insert(class) == class
                && *backward.entry(class).or_insert(label) == label
        })
        && bits.len() / modulation == classes.len()
}

/// The L1-Basic bits of the QPSK fixture of `mode` and the L1-Detail bits all fixtures carry.
fn fixture_signalling(codec: &mut L1Codec, mode: L1Mode) -> (Vec<bool>, Vec<bool>) {
    let basic = L1Block::basic(mode);
    let basic_bits = decode(codec, &basic, &qpsk_llrs(BASIC[mode as usize]));
    let size = field(&basic_bits, 50, 13);
    let segments = Segmentation::new(FIXTURE_DETAIL_MODE, size).expect("a size");
    assert_eq!(segments.blocks, 1);
    let detail = decode(
        codec,
        &segments.block(),
        &qpsk_llrs(DETAIL[FIXTURE_DETAIL_MODE as usize]),
    );
    (basic_bits, detail)
}

#[test]
fn basic_cells_follow_table_6_17() {
    let cells: Vec<usize> = L1Mode::ALL
        .iter()
        .map(|&mode| L1Block::basic(mode).cells())
        .collect();
    assert_eq!(cells, [3_820, 934, 484, 259, 163, 112, 69]);
}

/// gr-atsc3 shifts a 32 bit `1` to place the 48 reserved bits of L1-Basic, so the first 16
/// come out as whatever the machine leaves there and differ from run to run.
const UNDEFINED: std::ops::Range<usize> = 120..136;
const CRC_START: usize = 168;

fn with_crc(mut basic: Vec<bool>) -> Vec<bool> {
    let mut bytes = [0u8; CRC_START / 8];
    sdrmm_dsp::coding::bits::pack_msb_slice(&basic[..CRC_START], &mut bytes);
    let crc = crate::atsc3::signalling::crc32(&bytes);
    for (index, bit) in basic[CRC_START..].iter_mut().enumerate() {
        *bit = crc >> (31 - index) & 1 == 1;
    }
    basic
}

#[test]
fn qpsk_basic_matches_gr_atsc3() {
    let mut codec = L1Codec::new().expect("codes");
    let (first, _) = fixture_signalling(&mut codec, L1Mode::M1);
    assert_eq!(field(&first, 63, 3), FIXTURE_DETAIL_MODE as usize);
    for mode in [L1Mode::M1, L1Mode::M2, L1Mode::M3] {
        let block = L1Block::basic(mode);
        let cells = BASIC[mode as usize];
        assert_eq!(block.cells(), cells.len());
        let basic = decode(&mut codec, &block, &qpsk_llrs(cells));
        assert_eq!(basic[..UNDEFINED.start], first[..UNDEFINED.start]);
        assert!(basic[UNDEFINED.end..CRC_START].iter().all(|&bit| bit));
        assert_eq!(with_crc(basic.clone()), basic);
        let labels: Vec<u8> = encode(&mut codec, &block, &basic)
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[high, low]| u8::from(high) << 1 | u8::from(low))
            .collect();
        assert_eq!(labels, cells, "mode {}", mode.number());
    }
}

/// The values of the undefined bits under which `block` maps one to one onto `classes`.
/// Coding is affine, so each undefined bit adds a fixed pattern, walked in Gray code order.
fn undefined_values(
    codec: &mut L1Codec,
    block: &L1Block,
    basic: &[bool],
    classes: &[u8],
) -> Vec<usize> {
    let mut known = basic.to_vec();
    known[UNDEFINED].fill(false);
    let mut bits = encode(codec, block, &with_crc(known.clone()));
    let patterns: Vec<Vec<bool>> = UNDEFINED
        .map(|index| {
            let mut flipped = known.clone();
            flipped[index] = true;
            let mut pattern = encode(codec, block, &with_crc(flipped));
            for (bit, &base) in pattern.iter_mut().zip(&bits) {
                *bit ^= base;
            }
            pattern
        })
        .collect();
    let width = UNDEFINED.len();
    let mut found = Vec::new();
    for step in 0usize..1 << width {
        if step > 0 {
            let changed = step.trailing_zeros() as usize;
            for (bit, &flip) in bits.iter_mut().zip(&patterns[changed]) {
                *bit ^= flip;
            }
        }
        if one_to_one(&bits, block.mode().bits(), classes) {
            let gray = step ^ step >> 1;
            found.push((0..width).fold(0, |value, bit| value << 1 | gray >> bit & 1));
        }
    }
    found
}

/// gr-atsc3 punctures L1-Basic mode 7 with `B = 12766` where Table 6.24 has 12776, so its
/// blocks are two cells longer than A/322's and are left out.
#[test]
fn nuc_basic_matches_gr_atsc3() {
    let mut codec = L1Codec::new().expect("codes");
    let (basic, _) = fixture_signalling(&mut codec, L1Mode::M1);
    for mode in [L1Mode::M4, L1Mode::M5, L1Mode::M6] {
        let block = L1Block::basic(mode);
        let classes = BASIC[mode as usize];
        assert_eq!(block.cells(), classes.len());
        let values = undefined_values(&mut codec, &block, &basic, classes);
        assert_eq!(values.len(), 1, "mode {}: {values:?}", mode.number());
    }
    assert_eq!(BASIC[6].len(), L1Block::basic(L1Mode::M7).cells() + 2);
}

#[test]
fn detail_matches_gr_atsc3_in_every_mode() {
    let mut codec = L1Codec::new().expect("codes");
    let (basic, detail) = fixture_signalling(&mut codec, FIXTURE_DETAIL_MODE);
    let size = field(&basic, 50, 13);
    for mode in L1Mode::ALL {
        let segments = Segmentation::new(mode, size).expect("a size");
        let block = segments.block();
        let cells = DETAIL[mode as usize];
        assert_eq!(segments.cells(), cells.len(), "mode {}", mode.number());
        let bits = encode(&mut codec, &block, &detail);
        assert!(
            one_to_one(&bits, mode.bits(), cells),
            "mode {}",
            mode.number()
        );
        if mode.bits() == 2 {
            assert_eq!(decode(&mut codec, &block, &qpsk_llrs(cells)), detail);
        }
    }
}

#[test]
fn segmentation_follows_6_5_3_1() {
    let segments = Segmentation::new(L1Mode::M3, 1_000).expect("a size");
    assert_eq!(
        (segments.blocks, segments.signalling, segments.padding),
        (2, 4_000, 0)
    );
    let segments = Segmentation::new(L1Mode::M3, 1_001).expect("a size");
    assert_eq!(
        (segments.blocks, segments.signalling, segments.padding),
        (2, 4_008, 8)
    );
    let segments = Segmentation::new(L1Mode::M1, 294).expect("a size");
    assert_eq!((segments.blocks, segments.signalling), (1, 2_352));
    let segments = Segmentation::new(L1Mode::M1, 295).expect("a size");
    assert_eq!(
        (segments.blocks, segments.signalling, segments.padding),
        (2, 1_184, 8)
    );
    assert_eq!(Segmentation::new(L1Mode::M2, 0), None);
    assert_eq!(L1Block::detail(L1Mode::M2, 3_073), None);
}

fn noisy_round_trip(block: &L1Block, parity: AdditionalParity, snr: f64, rng: &mut Rng) {
    let mut codec = L1Codec::new().expect("codes");
    let signalling = message(block.signalling(), block.cells() as u32);
    let sent = encode(&mut codec, block, &signalling);
    let mut ahead = vec![false; block.additional_bits(parity)];
    codec
        .encode_additional(block, parity, &signalling, &mut ahead)
        .expect("lengths");
    let mut decided = vec![false; block.signalling()];
    let report = codec.decode(
        block,
        &awgn(&sent, snr, rng),
        &awgn(&ahead, snr, rng),
        &mut decided,
    );
    assert!(
        report.is_ok(),
        "{:?} mode {} {parity:?}: {report:?}",
        block.part(),
        block.mode().number()
    );
    assert_eq!(decided, signalling);
}

#[test]
fn every_mode_round_trips_through_noise() {
    let mut rng = Rng::new(0x11);
    for mode in L1Mode::ALL {
        let snr = if mode == L1Mode::M7 { 3.0 } else { 0.0 };
        noisy_round_trip(&L1Block::basic(mode), AdditionalParity::K0, snr, &mut rng);
        for signalling in [200, 1_000, 2_352] {
            let block = L1Block::detail(mode, signalling).expect("a block");
            noisy_round_trip(&block, AdditionalParity::K0, snr, &mut rng);
            noisy_round_trip(&block, AdditionalParity::K2, snr, &mut rng);
        }
    }
}

#[test]
fn additional_parity_follows_6_5_3_2() {
    let block = L1Block::detail(L1Mode::M3, 2_000).expect("a block");
    assert_eq!(block.additional_bits(AdditionalParity::K0), 0);
    assert_eq!(
        block.additional_bits(AdditionalParity::K1),
        block.bits() / 2 / 2 * 2
    );
    assert_eq!(block.additional_bits(AdditionalParity::K2), block.bits());
    assert_eq!(
        L1Block::basic(L1Mode::M3).additional_bits(AdditionalParity::K2),
        0
    );
    let block = L1Block::detail(L1Mode::M7, 200).expect("a block");
    assert_eq!(block.additional_bits(AdditionalParity::K2) % 8, 0);
}

/// At an SNR where a block alone fails, the punctured parity sent a frame early rescues it.
#[test]
fn additional_parity_lowers_the_threshold() {
    let block = L1Block::detail(L1Mode::M7, 2_000).expect("a block");
    let mut codec = L1Codec::new().expect("codes");
    let signalling = message(block.signalling(), 3);
    let sent = encode(&mut codec, &block, &signalling);
    let mut ahead = vec![false; block.additional_bits(AdditionalParity::K2)];
    codec
        .encode_additional(&block, AdditionalParity::K2, &signalling, &mut ahead)
        .expect("lengths");
    let mut rng = Rng::new(77);
    let (mut alone, mut helped) = (0, 0);
    for _ in 0..10 {
        let llrs = awgn(&sent, -1.0, &mut rng);
        let extra = awgn(&ahead, -1.0, &mut rng);
        let mut decided = vec![false; block.signalling()];
        alone += usize::from(codec.decode(&block, &llrs, &[], &mut decided).is_ok());
        let fixed = codec.decode(&block, &llrs, &extra, &mut decided);
        helped += usize::from(fixed.is_ok() && decided == signalling);
    }
    assert_eq!((alone, helped), (0, 10));
}

#[test]
fn a_hopeless_block_is_an_error() {
    let block = L1Block::basic(L1Mode::M7);
    let mut codec = L1Codec::new().expect("codes");
    codec.set_limit(5);
    let llrs = awgn(&vec![false; block.bits()], -6.0, &mut Rng::new(2));
    let mut decided = vec![false; block.signalling()];
    assert!(matches!(
        codec.decode(&block, &llrs, &[], &mut decided),
        Err(L1Error::Uncorrectable(_))
    ));
    assert!(matches!(
        codec.decode(&block, &llrs[1..], &[], &mut decided),
        Err(L1Error::Length(_))
    ));
}

#[test]
fn decoding_allocates_nothing() {
    let mut codec = L1Codec::new().expect("codes");
    let mut rng = Rng::new(8);
    let blocks: Vec<_> = [
        L1Block::basic(L1Mode::M1),
        L1Block::detail(L1Mode::M1, 2_352).expect("a block"),
        L1Block::detail(L1Mode::M7, 6_312).expect("a block"),
    ]
    .into_iter()
    .map(|block| {
        let signalling = message(block.signalling(), 5);
        let sent = encode(&mut codec, &block, &signalling);
        let mut ahead = vec![false; block.additional_bits(AdditionalParity::K2)];
        codec
            .encode_additional(&block, AdditionalParity::K2, &signalling, &mut ahead)
            .expect("lengths");
        (
            block,
            signalling,
            awgn(&sent, 3.0, &mut rng),
            awgn(&ahead, 3.0, &mut rng),
        )
    })
    .collect();
    let mut decided: Vec<Vec<bool>> = blocks
        .iter()
        .map(|block| vec![false; block.1.len()])
        .collect();
    sdrmm_test_support::assert_no_alloc("atsc3 l1 decode", || {
        for ((block, _, llrs, ahead), out) in blocks.iter().zip(&mut decided) {
            assert!(codec.decode(block, llrs, ahead, out).is_ok());
        }
    });
    for ((_, signalling, ..), out) in blocks.iter().zip(&decided) {
        assert_eq!(signalling, out);
    }
}
