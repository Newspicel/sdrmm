use sdrmm_dsp::coding::fec::Bch as FieldBch;
use sdrmm_modem_test_support::ber::rng::Rng;

use super::*;
use crate::atsc3::ldpc::testkit::{awgn, clean, message, reference, seed};

const FEC_TYPES: [FecType; 6] = [
    FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Short,
    },
    FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Long,
    },
    FecType {
        outer: OuterCode::Crc,
        frame: FecFrame::Short,
    },
    FecType {
        outer: OuterCode::Crc,
        frame: FecFrame::Long,
    },
    FecType {
        outer: OuterCode::None,
        frame: FecFrame::Short,
    },
    FecType {
        outer: OuterCode::None,
        frame: FecFrame::Long,
    },
];

fn bytes(bits: &[bool]) -> Vec<u8> {
    let mut out = vec![0; bits.len().div_ceil(8)];
    pack_msb_slice(bits, &mut out);
    out
}

#[test]
fn payload_sizes_follow_tables_6_1_and_6_2() {
    for (frame, rate, sizes) in [
        (FecFrame::Long, CodeRate::R2_15, [8_448, 8_608, 8_640]),
        (FecFrame::Long, CodeRate::R9_15, [38_688, 38_848, 38_880]),
        (FecFrame::Long, CodeRate::R13_15, [55_968, 56_128, 56_160]),
        (FecFrame::Short, CodeRate::R2_15, [1_992, 2_128, 2_160]),
        (FecFrame::Short, CodeRate::R6_15, [6_312, 6_448, 6_480]),
        (FecFrame::Short, CodeRate::R13_15, [13_872, 14_008, 14_040]),
    ] {
        for (outer, size) in [OuterCode::Bch, OuterCode::Crc, OuterCode::None]
            .into_iter()
            .zip(sizes)
        {
            assert_eq!(payload_bits(FecType { outer, frame }, rate), size);
        }
    }
    for fec in FEC_TYPES {
        for rate in CodeRate::ALL {
            assert!(payload_bits(fec, rate).is_multiple_of(8));
        }
    }
}

/// Table 6.3, each polynomial as the powers of its terms.
const TABLE_6_3_LONG: [&[u32]; 12] = [
    &[16, 5, 3, 2, 0],
    &[16, 8, 6, 5, 4, 1, 0],
    &[16, 11, 10, 9, 8, 7, 5, 4, 3, 2, 0],
    &[16, 14, 12, 11, 9, 6, 4, 2, 0],
    &[16, 12, 11, 10, 9, 8, 5, 3, 2, 1, 0],
    &[16, 15, 14, 13, 12, 10, 9, 8, 7, 5, 4, 2, 0],
    &[16, 15, 13, 11, 10, 9, 8, 6, 5, 2, 0],
    &[16, 14, 13, 12, 9, 8, 6, 5, 2, 1, 0],
    &[16, 11, 10, 9, 7, 5, 0],
    &[16, 14, 13, 12, 10, 8, 7, 5, 2, 1, 0],
    &[16, 13, 12, 11, 9, 5, 3, 2, 0],
    &[16, 12, 11, 9, 7, 6, 5, 1, 0],
];
const TABLE_6_3_SHORT: [&[u32]; 12] = [
    &[14, 5, 3, 1, 0],
    &[14, 11, 8, 6, 0],
    &[14, 10, 9, 6, 2, 1, 0],
    &[14, 12, 10, 8, 7, 4, 0],
    &[14, 13, 11, 9, 8, 6, 4, 2, 0],
    &[14, 13, 9, 8, 7, 3, 0],
    &[14, 13, 11, 10, 7, 6, 5, 2, 0],
    &[14, 11, 10, 9, 8, 5, 0],
    &[14, 10, 9, 3, 2, 1, 0],
    &[14, 12, 11, 9, 6, 3, 0],
    &[14, 12, 11, 4, 0],
    &[14, 13, 10, 8, 7, 6, 5, 3, 2, 1, 0],
];

fn product(factors: &[&[u32]]) -> Vec<bool> {
    factors.iter().fold(vec![true], |product, factor| {
        let degree = factor[0] as usize;
        let mut out = vec![false; product.len() + degree];
        for (power, _) in product.iter().enumerate().filter(|(_, term)| **term) {
            for &term in *factor {
                out[power + term as usize] ^= true;
            }
        }
        out
    })
}

#[test]
fn table_6_3_generators_are_the_shared_dvb_s2_codes() {
    assert_eq!(
        product(&TABLE_6_3_LONG),
        FieldBch::new(16, 0x1_002D, 12).generator()
    );
    assert_eq!(
        product(&TABLE_6_3_SHORT),
        FieldBch::new(14, 0x402B, 12).generator()
    );
}

#[test]
fn outer_codes_match_gr_atsc3_for_all_24_codes() {
    for frame in [FecFrame::Short, FecFrame::Long] {
        for rate in CodeRate::ALL {
            let reference = reference(rate, frame);
            let information = rate.information(frame);
            let bits = message(information - reference.bch.len(), seed(rate, frame));
            let mut coded = Vec::new();
            Bch::new(Frame::of(frame == FecFrame::Short), BCH_ERRORS, bits.len())
                .encode(&bits, &mut coded);
            assert!(coded[bits.len()..] == reference.bch[..], "{}", rate.label());
            let bits = message(information - 32, seed(rate, frame));
            let crc = crc32(&bytes(&bits));
            let sent = reference
                .crc
                .iter()
                .fold(0u32, |crc, &bit| crc << 1 | u32::from(bit));
            assert_eq!(crc, sent, "{} {frame:?}", rate.label());
        }
    }
}

fn round_trip(fec: FecType, rate: CodeRate, snr: f64, rng: &mut Rng) {
    let mut chain = PlpFec::new(fec, rate).expect("codes");
    let packet = bytes(&message(chain.payload_bits(), rate as u32 + 9));
    let mut frame = vec![false; chain.length()];
    chain
        .encode(&packet, Order::ParityInterleaved, &mut frame)
        .expect("lengths");
    let llrs = awgn(&frame, snr, rng);
    let mut decoded = vec![0; packet.len()];
    let report = chain
        .decode(&llrs, Order::ParityInterleaved, &mut decoded)
        .expect("lengths");
    assert!(report.is_valid(), "{fec:?} {}: {report:?}", rate.label());
    assert_eq!(decoded, packet);
    let expected = match fec.outer {
        OuterCode::Bch => OuterStatus::Corrected(0),
        OuterCode::Crc => OuterStatus::Passed,
        OuterCode::None => OuterStatus::Unprotected,
    };
    assert_eq!(report.outer, expected);
}

#[test]
fn every_fec_type_round_trips_through_noise() {
    let mut rng = Rng::new(0xFEC);
    for fec in FEC_TYPES {
        for (rate, snr) in [(CodeRate::R4_15, -4.0), (CodeRate::R10_15, 1.0)] {
            round_trip(fec, rate, snr, &mut rng);
        }
    }
}

fn frame_over(code: &Code, coded: &[bool]) -> Vec<f32> {
    let mut frame = vec![false; code.length()];
    code.encode(coded, Order::Codeword, &mut frame)
        .expect("lengths");
    clean(&frame, 3.0)
}

#[test]
fn a_reused_packet_buffer_holds_only_the_newest_packet() {
    let fec = FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Long,
    };
    let mut chain = PlpFec::new(fec, CodeRate::R9_15).expect("codes");
    let mut decoded = vec![0; chain.payload_bits() / 8];
    for seed in [1, 2] {
        let packet = bytes(&message(chain.payload_bits(), seed));
        let mut frame = vec![false; chain.length()];
        chain
            .encode(&packet, Order::Codeword, &mut frame)
            .expect("lengths");
        let report = chain
            .decode(&clean(&frame, 3.0), Order::Codeword, &mut decoded)
            .expect("lengths");
        assert!(report.is_valid());
        assert_eq!(decoded, packet, "packet {seed}");
    }
}

#[test]
fn bch_repairs_what_ldpc_leaves() {
    let fec = FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Long,
    };
    let mut chain = PlpFec::new(fec, CodeRate::R8_15).expect("codes");
    let bits = message(chain.payload_bits(), 3);
    let mut coded = Vec::new();
    Bch::new(Frame::Normal, BCH_ERRORS, bits.len()).encode(&bits, &mut coded);
    for index in [5, 900, 17_000, 30_001, 34_500] {
        coded[index] ^= true;
    }
    let llrs = frame_over(
        Code::shared(CodeRate::R8_15, FecFrame::Long).expect("code"),
        &coded,
    );
    let mut packet = vec![0; bits.len() / 8];
    let report = chain
        .decode(&llrs, Order::Codeword, &mut packet)
        .expect("lengths");
    assert_eq!(report.outer, OuterStatus::Corrected(5));
    assert_eq!(packet, bytes(&bits));
    for index in 0..13 {
        coded[index * 97] ^= true;
    }
    let llrs = frame_over(
        Code::shared(CodeRate::R8_15, FecFrame::Long).expect("code"),
        &coded,
    );
    let report = chain
        .decode(&llrs, Order::Codeword, &mut packet)
        .expect("lengths");
    assert_eq!(report.outer, OuterStatus::Failed);
    assert!(!report.is_valid());
}

#[test]
fn a_corrupted_crc_fails_the_packet() {
    let fec = FecType {
        outer: OuterCode::Crc,
        frame: FecFrame::Short,
    };
    let mut chain = PlpFec::new(fec, CodeRate::R11_15).expect("codes");
    let packet = bytes(&message(chain.payload_bits(), 8));
    let mut frame = vec![false; chain.length()];
    chain
        .encode(&packet, Order::Codeword, &mut frame)
        .expect("lengths");
    let mut coded = frame[..CodeRate::R11_15.information(FecFrame::Short)].to_vec();
    coded[100] ^= true;
    let llrs = frame_over(
        Code::shared(CodeRate::R11_15, FecFrame::Short).expect("code"),
        &coded,
    );
    let mut decoded = vec![0; packet.len()];
    let report = chain
        .decode(&llrs, Order::Codeword, &mut decoded)
        .expect("lengths");
    assert!(report.ldpc.converged);
    assert_eq!(report.outer, OuterStatus::Failed);
    assert!(!report.is_valid());
}

#[test]
fn wrong_lengths_are_refused() {
    let fec = FecType {
        outer: OuterCode::None,
        frame: FecFrame::Short,
    };
    let mut chain = PlpFec::new(fec, CodeRate::R5_15).expect("codes");
    let mut frame = vec![false; chain.length()];
    assert!(chain.encode(&[0; 3], Order::Codeword, &mut frame).is_err());
    let mut packet = vec![0; chain.payload_bits() / 8];
    assert!(
        chain
            .decode(&[0.0; 5], Order::Codeword, &mut packet)
            .is_err()
    );
}

#[test]
fn switching_configurations_allocates_nothing() {
    let mut rng = Rng::new(4);
    let mut chain = PlpFec::new(FEC_TYPES[0], CodeRate::R2_15).expect("codes");
    let mut frames = Vec::new();
    for (fec, rate) in [
        (FEC_TYPES[1], CodeRate::R9_15),
        (FEC_TYPES[2], CodeRate::R6_15),
        (FEC_TYPES[5], CodeRate::R13_15),
        (FEC_TYPES[0], CodeRate::R3_15),
    ] {
        chain.configure(fec, rate).expect("code");
        let packet = bytes(&message(chain.payload_bits(), 21));
        let mut frame = vec![false; chain.length()];
        chain
            .encode(&packet, Order::Codeword, &mut frame)
            .expect("lengths");
        frames.push((fec, rate, awgn(&frame, 6.0, &mut rng), packet));
    }
    let mut decoded: Vec<Vec<u8>> = frames.iter().map(|frame| vec![0; frame.3.len()]).collect();
    sdrmm_test_support::assert_no_alloc("atsc3 plp fec", || {
        for ((fec, rate, llrs, _), out) in frames.iter().zip(&mut decoded) {
            chain.configure(*fec, *rate).expect("code");
            let report = chain.decode(llrs, Order::Codeword, out);
            assert!(report.is_ok_and(|report| report.is_valid()));
        }
    });
    for ((.., packet), out) in frames.iter().zip(&decoded) {
        assert_eq!(packet, out);
    }
}
