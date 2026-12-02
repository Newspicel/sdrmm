use super::*;
use crate::atsc3::{CodeRate, FecFrame, FecType, Modulation, OuterCode, TimeInterleaving};

/// The CRC-32 of A/322 6.1.2.2 one bit at a time, as Figure 6.4 draws it.
fn crc_by_bits(bytes: &[u8]) -> u32 {
    let mut register = u32::MAX;
    for byte in bytes {
        for bit in (0..8).rev() {
            let feedback = (register >> 31) ^ u32::from(byte >> bit & 1);
            register <<= 1;
            if feedback == 1 {
                register ^= CRC_POLY;
            }
        }
    }
    register
}

#[test]
fn the_crc_table_matches_the_shift_register() {
    let bytes: Vec<u8> = (0..300u32).map(|index| (index * 37 + 11) as u8).collect();
    for length in [0, 1, 2, 21, 25, 299] {
        assert_eq!(crc32(&bytes[..length]), crc_by_bits(&bytes[..length]));
    }
}

fn basic() -> L1Basic {
    L1Basic {
        version: 1,
        mimo_null_pilots: true,
        lls: true,
        time_info: TimeInfo::Nanoseconds,
        return_channel: false,
        papr: Papr::Ace,
        frame_length: FrameLength::TimeAligned {
            length: 1023,
            excess_samples: 4321,
        },
        subframes: 2,
        preamble_symbols: 8,
        preamble_reduced_carriers: 4,
        detail_content_tag: 3,
        detail_bytes: 0,
        detail_fec_mode: 7,
        detail_parity: 2,
        detail_cells: 0x7_FFFF,
        first: Waveform {
            mimo: false,
            miso: Miso::Coefficients256,
            fft: FftSize::K32,
            reduced_carriers: 4,
            guard: GuardInterval::G4864,
            symbols: 2048,
            pilots: PilotPattern::Sp32_4,
            pilot_boost: 4,
            sbs_first: true,
            sbs_last: false,
        },
        reserved: 0xBEEF_0000_0001,
    }
}

fn hybrid_plp() -> Plp {
    let mut fec_blocks = [0; 16];
    fec_blocks[..3].copy_from_slice(&[7, 8, 9]);
    Plp {
        id: 63,
        lls: true,
        layer: 0,
        start: 0xFF_FFFF,
        size: 123_456,
        scrambler: 0,
        fec: FecType {
            outer: OuterCode::Crc,
            frame: FecFrame::Long,
        },
        modulation: Modulation::Qpsk,
        rate: CodeRate::R2_15,
        ti: TimeInterleaving::Hybrid,
        fec_block_start: None,
        bonding: Some(Bonding {
            channels: 2,
            format: 1,
            rf_ids: [1, 2, 3, 0, 0, 0, 0, 0],
        }),
        mimo: None,
        core: Some(Core {
            subslicing: Some(Subslicing {
                count: 16_384,
                interval: 99,
            }),
            extended: true,
            cti: None,
            hti: Some(Hti {
                inter_subframe: true,
                ti_blocks: 3,
                fec_blocks_max: 4096,
                fec_blocks,
                cell_interleaver: false,
            }),
        }),
        injection_level: None,
    }
}

fn detail() -> L1Detail {
    let cti_plp = Plp {
        id: 1,
        bonding: Some(Bonding::default()),
        fec_block_start: Some(0x3F_FFFF),
        ti: TimeInterleaving::Convolutional,
        modulation: Modulation::Qam4096,
        core: Some(Core {
            cti: Some(Cti {
                rows: 1024,
                start_row: 2047,
            }),
            ..Core::default()
        }),
        ..Plp::default()
    };
    let layered = Plp {
        id: 2,
        bonding: Some(Bonding {
            channels: 7,
            format: 3,
            rf_ids: [7; 8],
        }),
        layer: 1,
        fec_block_start: Some(77),
        core: None,
        injection_level: Some(31),
        ..Plp::default()
    };
    let bonded = Plp {
        bonding: Some(Bonding::default()),
        mimo: Some(MimoPlp {
            stream_combining: true,
            iq_interleaving: false,
            phase_hopping: true,
        }),
        fec_block_start: Some(5),
        core: Some(Core::default()),
        ..Plp::default()
    };
    L1Detail {
        version: 1,
        bonded: vec![Bonded {
            bsid: 0xABCD,
            reserved: 5,
        }],
        time: Some(Time {
            seconds: u32::MAX,
            milliseconds: 999,
            microseconds: Some(998),
            nanoseconds: Some(997),
        }),
        subframes: vec![
            Subframe {
                waveform: basic().first,
                multiplex: true,
                frequency_interleaver: true,
                sbs_null_cells: Some(8191),
                plps: vec![hybrid_plp(), cti_plp, layered],
            },
            Subframe {
                waveform: Waveform {
                    mimo: true,
                    ..Waveform::default()
                },
                multiplex: false,
                frequency_interleaver: false,
                sbs_null_cells: None,
                plps: vec![bonded],
            },
        ],
        bsid: Some(0x1234),
        reserved: Reserved {
            bits: 11,
            bytes: vec![0xA5, 0xE0],
        },
        ..L1Detail::default()
    }
}

#[test]
fn reading_a_shorter_then_a_longer_detail_keeps_the_storage() {
    let long = detail();
    let mut basic = basic();
    let bytes = long.bytes(&basic).expect("fields that fit");
    basic.detail_bytes = bytes.len() as u16;
    let mut short = long.clone();
    short.subframes.truncate(1);
    short.subframes[0].multiplex = false;
    let mut short_basic = basic;
    short_basic.subframes = 1;
    let short_bytes = short.bytes(&short_basic).expect("fields that fit");
    short_basic.detail_bytes = short_bytes.len() as u16;
    let mut read = L1Detail::default();
    read.reserve(4, 64);
    for (bytes, basic, want) in [
        (&bytes, &basic, &long),
        (&short_bytes, &short_basic, &short),
        (&bytes, &basic, &long),
    ] {
        read.read(bytes, basic).expect("valid");
        assert_eq!(read.subframes, want.subframes);
        assert_eq!(read.spare.len() + read.subframes.len(), 4);
        assert!(
            read.subframes
                .iter()
                .all(|subframe| subframe.plps.capacity() >= 64)
        );
    }
}

#[test]
fn l1_basic_round_trips_and_checks_its_crc() {
    for original in [L1Basic::default(), basic()] {
        let bytes = original.bytes().expect("fields that fit");
        assert_eq!(L1Basic::parse(&bytes), Ok(original));
        let mut broken = bytes;
        broken[7] ^= 0x10;
        assert_eq!(L1Basic::parse(&broken), Err(L1Error::Crc));
    }
    assert_eq!(L1Basic::parse(&[0; 24]), Err(L1Error::Short));
    let too_many = L1Basic {
        preamble_symbols: 9,
        ..L1Basic::default()
    };
    assert!(matches!(too_many.bytes(), Err(L1Error::Range { .. })));
}

#[test]
fn reserved_codes_are_refused() {
    let mut bits = BitWriter::default();
    bits.put(0, 32);
    bits.put(0, 31);
    bits.put(7, 3);
    for _ in 0..4 {
        bits.put(0, 26);
    }
    let mut bytes = bits.into_bytes();
    bytes.truncate(21);
    let crc = crc32(&bytes);
    bytes.extend(crc.to_be_bytes());
    assert_eq!(
        L1Basic::parse(&bytes),
        Err(L1Error::Reserved {
            field: "L1B_L1_Detail_fec_type",
            value: 7
        })
    );
}

#[test]
fn l1_detail_round_trips_every_branch() {
    let original = detail();
    let mut basic = basic();
    basic.subframes = 2;
    let bytes = original.bytes(&basic).expect("fields that fit");
    basic.detail_bytes = bytes.len() as u16;
    let read = L1Detail::parse(&bytes, &basic).expect("a valid L1-Detail");
    assert_eq!(read, original);
    assert_eq!(read.bytes(&basic).expect("fields that fit"), bytes);
    let mut broken = bytes;
    broken[3] ^= 1;
    assert_eq!(L1Detail::parse(&broken, &basic), Err(L1Error::Crc));
}

#[test]
fn the_bsid_only_follows_version_one() {
    let mut original = detail();
    original.version = 0;
    original.bsid = None;
    let mut basic = basic();
    let bytes = original.bytes(&basic).expect("fields that fit");
    basic.detail_bytes = bytes.len() as u16;
    let read = L1Detail::parse(&bytes, &basic).expect("a valid L1-Detail");
    assert_eq!(read.bsid, None);
    assert_eq!(read.reserved, original.reserved);
    original.bsid = Some(1);
    assert!(original.bytes(&basic).is_err());
}

#[test]
fn reading_again_reuses_storage() {
    let original = detail();
    let mut basic = basic();
    let bytes = original.bytes(&basic).expect("fields that fit");
    basic.detail_bytes = bytes.len() as u16;
    let mut read = L1Detail::parse(&bytes, &basic).expect("a valid L1-Detail");
    sdrmm_test_support::assert_no_alloc("L1-Detail", || {
        read.read(&bytes, &basic).expect("a valid L1-Detail");
    });
    assert_eq!(read, original);
}

fn gr_atsc3(bytes: &[u8]) -> (L1Basic, L1Detail) {
    let basic = L1Basic::parse(&bytes[..BASIC_BYTES]).expect("gr-atsc3 L1-Basic");
    assert_eq!(
        basic.bytes().expect("fields that fit")[..],
        bytes[..BASIC_BYTES]
    );
    let detail = L1Detail::parse(&bytes[BASIC_BYTES..], &basic).expect("gr-atsc3 L1-Detail");
    assert_eq!(
        detail.bytes(&basic).expect("fields that fit")[..],
        bytes[BASIC_BYTES..]
    );
    assert_eq!(basic.preamble_symbols, 2);
    assert_eq!(basic.detail_cells, 2787);
    assert_eq!(basic.first.fft, FftSize::K8);
    assert_eq!(basic.first.guard, GuardInterval::G1024);
    assert_eq!(basic.first.pilots, PilotPattern::Sp6_2);
    assert_eq!(detail.subframes.len(), 1);
    let plp = &detail.subframes[0].plps[0];
    assert_eq!(
        (plp.modulation, plp.rate),
        (Modulation::Qam256, CodeRate::R9_15)
    );
    assert_eq!(plp.fec_block_cells(), 2025);
    (basic, detail)
}

#[test]
fn gr_atsc3_hybrid_signalling_parses_and_round_trips() {
    let (_, detail) = gr_atsc3(include_bytes!(
        "../../../../../fixtures/atsc3/link/hti_l1.bin"
    ));
    let plp = &detail.subframes[0].plps[0];
    assert_eq!((plp.ti, plp.size), (TimeInterleaving::Hybrid, 6075));
    let hti = plp.core.and_then(|core| core.hti).expect("HTI fields");
    assert!(!hti.inter_subframe && hti.cell_interleaver);
    assert_eq!((hti.ti_blocks, hti.fec_blocks_max), (2, 4));
    assert_eq!(hti.sent_fec_blocks(), [3]);
}

#[test]
fn gr_atsc3_convolutional_signalling_parses_and_round_trips() {
    let (_, detail) = gr_atsc3(include_bytes!(
        "../../../../../fixtures/atsc3/link/cti_l1.bin"
    ));
    let plp = &detail.subframes[0].plps[0];
    assert_eq!(
        (plp.ti, plp.size),
        (TimeInterleaving::Convolutional, 40_500)
    );
    let cti = plp.core.and_then(|core| core.cti).expect("CTI fields");
    assert_eq!(cti.rows, 512);
    assert_eq!(usize::from(cti.start_row), 10 * 40_500 % 512);
    let signalled = plp.fec_block_start.expect("a FEC block start") as usize;
    let start = 10 * 40_500usize.next_multiple_of(2025) - 10 * 40_500;
    let row = (usize::from(cti.start_row) + start) % 512;
    assert_eq!(signalled, start + 512 * row);
}
