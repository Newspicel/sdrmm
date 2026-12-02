use sdrmm_test_support::assert_no_alloc;

use super::*;

const MODULATIONS: [Modulation; 6] = [
    Modulation::Qpsk,
    Modulation::Qam16,
    Modulation::Qam64,
    Modulation::Qam256,
    Modulation::Qam1024,
    Modulation::Qam4096,
];

/// gr-atsc3 cell words for 16 frames whose bit `i` is bit `b` of `i`, FNV-1a hashed, in the
/// order long then short, modulation, code rate.
const ORACLE: &[u8] = include_bytes!("../../../../../fixtures/atsc3/bicm/interleave.u64");

fn combinations() -> impl Iterator<Item = (FecFrame, Modulation, CodeRate)> {
    [FecFrame::Long, FecFrame::Short]
        .into_iter()
        .flat_map(|frame| {
            let count = if frame == FecFrame::Long { 6 } else { 4 };
            MODULATIONS[..count]
                .iter()
                .flat_map(move |&m| CodeRate::ALL.into_iter().map(move |r| (frame, m, r)))
        })
}

fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn oracle_digest(interleaver: &BitInterleaver) -> u64 {
    let bits = interleaver.modulation().bits();
    let mut interleaved = vec![0u8; interleaver.len()];
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for plane in 0..16 {
        let codeword: Vec<u8> = (0..interleaver.len())
            .map(|i| (i >> plane & 1) as u8)
            .collect();
        interleaver.interleave(&codeword, &mut interleaved).unwrap();
        for cell in interleaved.chunks_exact(bits) {
            let word = cell.iter().fold(0u16, |w, &b| w << 1 | u16::from(b));
            hash = fnv1a(hash, &word.to_le_bytes());
        }
    }
    hash
}

#[test]
fn every_mode_matches_gr_atsc3_bit_for_bit() {
    let digests: Vec<u64> = ORACLE
        .as_chunks::<8>()
        .0
        .iter()
        .copied()
        .map(u64::from_le_bytes)
        .collect();
    assert_eq!(digests.len(), 120);
    for ((frame, modulation, rate), &expected) in combinations().zip(&digests) {
        let interleaver = BitInterleaver::new(frame, rate, modulation).unwrap();
        assert_eq!(
            oracle_digest(&interleaver),
            expected,
            "{frame:?} {} {}",
            rate.label(),
            modulation.label()
        );
    }
}

#[test]
fn every_mode_is_a_permutation() {
    for (frame, modulation, rate) in combinations() {
        let interleaver = BitInterleaver::new(frame, rate, modulation).unwrap();
        let mut seen = vec![false; frame.bits()];
        for &source in interleaver.sources() {
            assert!(!std::mem::replace(&mut seen[usize::from(source)], true));
        }
        assert!(seen.iter().all(|&s| s));
        assert_eq!(interleaver.cells() * modulation.bits(), frame.bits());
    }
}

#[test]
fn annex_b_orders_are_permutations() {
    for row in tables::LONG.iter().flatten() {
        let mut sorted = *row;
        sorted.sort_unstable();
        assert!(sorted.iter().enumerate().all(|(i, &g)| usize::from(g) == i));
    }
    for row in tables::SHORT.iter().flatten() {
        let mut sorted = *row;
        sorted.sort_unstable();
        assert!(sorted.iter().enumerate().all(|(i, &g)| usize::from(g) == i));
    }
}

#[test]
fn type_a_rows_follow_table_6_10() {
    let long = [
        (32_400, 0),
        (16_200, 0),
        (10_800, 0),
        (7_920, 180),
        (6_480, 0),
        (5_400, 0),
    ];
    let short = [(7_920, 180), (3_960, 90), (2_520, 180), (1_800, 225)];
    for (m, &(rows1, rows2)) in long.iter().enumerate() {
        let layout = Layout::new(FecFrame::Long, CodeRate::R2_15, MODULATIONS[m]);
        assert_eq!((layout.rows1, layout.rows2), (rows1, rows2));
    }
    for (m, &(rows1, rows2)) in short.iter().enumerate() {
        let layout = Layout::new(FecFrame::Short, CodeRate::R2_15, MODULATIONS[m]);
        assert_eq!((layout.rows1, layout.rows2), (rows1, rows2));
    }
}

#[test]
fn type_b_parts_follow_table_6_11() {
    let long = [64_800, 64_800, 64_800, 63_360, 64_800, 64_800];
    let short = [15_840, 15_840, 15_120, 14_400];
    for (m, &part1) in long.iter().enumerate() {
        assert_eq!(
            Layout::new(FecFrame::Long, CodeRate::R6_15, MODULATIONS[m]).part1,
            part1
        );
    }
    for (m, &part1) in short.iter().enumerate() {
        assert_eq!(
            Layout::new(FecFrame::Short, CodeRate::R6_15, MODULATIONS[m]).part1,
            part1
        );
    }
}

#[test]
fn parity_groups_follow_table_6_7() {
    let long = [108, 0, 84, 72, 60, 48, 36, 24];
    let short = [27, 24, 21, 18, 15, 12, 9, 6];
    for (k, rate) in CodeRate::ALL[4..].iter().enumerate() {
        let q = |frame| Layout::new(frame, *rate, Modulation::Qpsk).parity_groups;
        assert_eq!(q(FecFrame::Long), (long[k] > 0).then_some(long[k]));
        assert_eq!(q(FecFrame::Short), Some(short[k]));
    }
    for rate in &CodeRate::ALL[..4] {
        assert!(!parity_interleaved(FecFrame::Long, *rate));
        assert!(!parity_interleaved(FecFrame::Short, *rate));
    }
}

#[test]
fn type_a_256qam_reads_the_order_of_the_6_2_3_1_example() {
    let layout = Layout::new(FecFrame::Long, CodeRate::R2_15, Modulation::Qam256);
    assert_eq!(layout.block, BlockType::A);
    let start: Vec<usize> = (0..16).map(|j| layout.block_source(j)).collect();
    assert_eq!(
        start,
        [
            0, 7920, 15840, 23760, 31680, 39600, 47520, 55440, 1, 7921, 15841, 23761, 31681, 39601,
            47521, 55441
        ]
    );
    let seam: Vec<usize> = (63_352..63_368).map(|j| layout.block_source(j)).collect();
    assert_eq!(
        seam,
        [
            7919, 15839, 23759, 31679, 39599, 47519, 55439, 63359, 63360, 63540, 63720, 63900,
            64080, 64260, 64440, 64620
        ]
    );
    assert_eq!(layout.block_source(64_799), 64_799);
}

#[test]
fn type_b_reads_one_bit_of_each_group_per_cell() {
    let layout = Layout::new(FecFrame::Long, CodeRate::R5_15, Modulation::Qam256);
    assert_eq!(layout.block, BlockType::B);
    let first: Vec<usize> = (0..10).map(|j| layout.block_source(j)).collect();
    assert_eq!(first, [0, 360, 720, 1080, 1440, 1800, 2160, 2520, 1, 361]);
    assert_eq!(layout.block_source(2880), 2880);
    assert_eq!(layout.block_source(63_360), 63_360);
}

#[test]
fn deinterleave_undoes_interleave() {
    let interleaver =
        BitInterleaver::new(FecFrame::Short, CodeRate::R9_15, Modulation::Qam64).unwrap();
    let codeword: Vec<f32> = (0..16_200).map(|i| i as f32).collect();
    let mut sent = vec![0.0; 16_200];
    let mut back = vec![0.0; 16_200];
    interleaver.interleave(&codeword, &mut sent).unwrap();
    assert_ne!(sent, codeword);
    assert_no_alloc("deinterleave", || {
        interleaver.deinterleave(&sent, &mut back).unwrap();
    });
    assert_eq!(back, codeword);
    assert_eq!(interleaver.cell_sources(1), &interleaver.sources()[6..12],);
    assert!(interleaver.cell_sources(2700).is_empty());
}

#[test]
fn lengths_and_modes_are_checked() {
    let interleaver =
        BitInterleaver::new(FecFrame::Short, CodeRate::R2_15, Modulation::Qpsk).unwrap();
    let mut out = vec![0u8; 16_200];
    assert_eq!(
        interleaver.interleave(&[0u8; 100], &mut out),
        Err(InterleaveError::Length {
            expected: 16_200,
            got: 100
        })
    );
    assert!(matches!(
        BitInterleaver::new(FecFrame::Short, CodeRate::R8_15, Modulation::Qam1024),
        Err(InterleaveError::Unsupported { .. })
    ));
    assert!(block_type(FecFrame::Short, CodeRate::R8_15, Modulation::Qam4096).is_err());
}

#[test]
fn shared_interleavers_are_built_once() {
    let a = BitInterleaver::shared(FecFrame::Long, CodeRate::R10_15, Modulation::Qam4096).unwrap();
    let b = BitInterleaver::shared(FecFrame::Long, CodeRate::R10_15, Modulation::Qam4096).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(
        *a,
        BitInterleaver::new(FecFrame::Long, CodeRate::R10_15, Modulation::Qam4096).unwrap()
    );
    let short =
        BitInterleaver::shared(FecFrame::Short, CodeRate::R13_15, Modulation::Qam256).unwrap();
    assert_eq!(short.len(), 16_200);
}

#[test]
fn rebuilding_matches_a_new_interleaver_in_the_same_storage() {
    let mut interleaver = BitInterleaver::reserved();
    let held = interleaver.sources.as_ptr();
    for (frame, rate, modulation) in [
        (FecFrame::Long, CodeRate::R9_15, Modulation::Qam256),
        (FecFrame::Short, CodeRate::R6_15, Modulation::Qam16),
        (FecFrame::Long, CodeRate::R11_15, Modulation::Qam1024),
    ] {
        interleaver.rebuild(frame, rate, modulation).unwrap();
        assert_eq!(
            interleaver,
            BitInterleaver::new(frame, rate, modulation).unwrap()
        );
        assert_eq!(interleaver.sources.as_ptr(), held);
    }
    assert!(
        interleaver
            .rebuild(FecFrame::Short, CodeRate::R8_15, Modulation::Qam1024)
            .is_err()
    );
}
