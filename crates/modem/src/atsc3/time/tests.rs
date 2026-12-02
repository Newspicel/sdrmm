use std::time::Instant;

use num_complex::Complex32;

use super::*;
use crate::atsc3::signalling::{BASIC_BYTES, L1Basic, L1Detail};

const UNSET: u32 = u32::MAX;

fn marker(id: usize) -> Complex32 {
    Complex32::new(id as f32, 0.0)
}

fn id(cell: Complex32) -> u32 {
    if cell.re < 0.0 { UNSET } else { cell.re as u32 }
}

fn fixture(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect()
}

#[test]
fn the_shift_sequence_matches_the_a322_example() {
    let shifts: Vec<usize> = shifts(10_800).take(8).collect();
    assert_eq!(shifts, [0, 8192, 4096, 2048, 10_240, 6144, 1024, 9216]);
}

#[test]
fn every_fec_block_size_gets_a_permutation() {
    for cells in [32_400, 16_200, 10_800, 8100, 6480, 5400, 4050, 2700, 2025] {
        let interleaver = CellInterleaver::new(cells, 3);
        let mut seen = vec![false; cells];
        for q in 0..cells {
            let source = interleaver.source(2, q);
            assert!(!seen[source], "{cells}: {source} twice");
            seen[source] = true;
        }
        assert_eq!(interleaver.cells(), cells);
    }
}

#[test]
fn ti_blocks_put_the_smaller_ones_first() {
    assert_eq!(ti_block_sizes(3, 2).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(ti_block_sizes(14, 4).collect::<Vec<_>>(), [3, 3, 4, 4]);
    assert_eq!(ti_block_sizes(8, 1).collect::<Vec<_>>(), [8]);
}

#[test]
fn convolutional_deinterleaving_undoes_interleaving() {
    for rows in [1, 2, 7, 512] {
        let mut interleaver = ConvolutionalInterleaver::new(rows).expect("rows in range");
        let mut deinterleaver = ConvolutionalDeinterleaver::new(rows).expect("rows in range");
        let total = rows * rows * 3 + 17;
        let mut cells: Vec<Complex32> = (0..total).map(marker).collect();
        let mut csi = vec![1.0; total];
        for (cells, csi) in cells.chunks_mut(997).zip(csi.chunks_mut(997)) {
            interleaver.process(cells);
            deinterleaver.process(cells, csi).expect("matching lengths");
        }
        let delay = deinterleaver.delay();
        assert_eq!(delay, (rows - 1) * rows);
        for (index, (cell, state)) in cells.iter().zip(&csi).enumerate() {
            if index < delay {
                assert!(
                    *state == 0.0 || *cell == Complex32::default(),
                    "{rows}: cell {index}"
                );
            } else {
                assert_eq!(*cell, marker(index - delay), "{rows}: cell {index}");
                assert_eq!(*state, 1.0);
            }
        }
    }
}

#[test]
fn a_deinterleaver_joining_late_aligns_on_the_start_row() {
    let rows = 64;
    let mut interleaver = ConvolutionalInterleaver::new(rows).expect("rows in range");
    let mut cells: Vec<Complex32> = (0..20_000).map(marker).collect();
    interleaver.process(&mut cells);
    let join = 7_777;
    let mut deinterleaver = ConvolutionalDeinterleaver::new(rows).expect("rows in range");
    assert!(!deinterleaver.align(join % rows));
    let mut late = cells[join..].to_vec();
    let mut csi = vec![1.0; late.len()];
    deinterleaver
        .process(&mut late, &mut csi)
        .expect("matching lengths");
    let delay = deinterleaver.delay();
    for (index, cell) in late.iter().enumerate().skip(delay) {
        assert_eq!(*cell, marker(join + index - delay));
    }
    assert!(csi[..delay].contains(&0.0));
    assert!(csi[delay..].iter().all(|&state| state == 1.0));
}

#[test]
fn gr_atsc3_convolutional_interleaving_matches() {
    let rows = 512;
    let plp = 40_500;
    let ids = fixture(include_bytes!(
        "../../../../../fixtures/atsc3/link/cti_cells.u32"
    ));
    let (first, later) = ids.split_at(ids.len() / 2);
    let mut interleaver = ConvolutionalInterleaver::new(rows).expect("rows in range");
    interleaver.fill(std::iter::repeat(Complex32::new(-1.0, 0.0)));
    let mut cells: Vec<Complex32> = (0..10 * plp + 2025 + rows * rows).map(marker).collect();
    interleaver.process(&mut cells);
    let ours = |from: usize, count: usize| {
        cells[from..from + count]
            .iter()
            .map(|&cell| id(cell))
            .collect::<Vec<_>>()
    };
    assert_eq!(ours(0, first.len()), first);
    assert_eq!(ours(10 * plp, later.len()), later);

    let bytes = include_bytes!("../../../../../fixtures/atsc3/link/cti_l1.bin");
    let basic = L1Basic::parse(bytes).expect("L1-Basic");
    let detail = L1Detail::parse(&bytes[BASIC_BYTES..], &basic).expect("L1-Detail");
    let signalled = &detail.subframes[0].plps[0];
    let cti = signalled
        .core
        .and_then(|core| core.cti)
        .expect("CTI fields");
    let mut deinterleaver =
        ConvolutionalDeinterleaver::new(usize::from(cti.rows)).expect("rows in range");
    deinterleaver.align(usize::from(cti.start_row));
    let start = deinterleaver.fec_block_start(
        signalled.fec_block_start.expect("a start") as usize,
        usize::from(cti.start_row),
    );
    let mut frame = cells[10 * plp..].to_vec();
    let mut csi = vec![1.0; frame.len()];
    deinterleaver
        .process(&mut frame, &mut csi)
        .expect("matching lengths");
    let first_block = id(frame[start]) as usize;
    assert_eq!(first_block % 2025, 0);
    assert!(first_block >= 10 * plp && first_block < 10 * plp + 2025);
    assert_eq!(csi[start], 1.0);
}

fn ramp(from: usize, count: usize) -> Vec<Complex32> {
    (from..from + count).map(marker).collect()
}

#[test]
fn gr_atsc3_hybrid_interleaving_matches() {
    let bytes = include_bytes!("../../../../../fixtures/atsc3/link/hti_l1.bin");
    let basic = L1Basic::parse(bytes).expect("L1-Basic");
    let detail = L1Detail::parse(&bytes[BASIC_BYTES..], &basic).expect("L1-Detail");
    let config = HybridConfig::from_plp(&detail.subframes[0].plps[0]).expect("an HTI PLP");
    assert_eq!(
        config,
        HybridConfig {
            cells: 2025,
            fec_blocks_max: 2,
            units: 1,
            cell_interleaver: true,
        }
    );
    let expected = fixture(include_bytes!(
        "../../../../../fixtures/atsc3/link/hti_cells.u32"
    ));
    let mut interleaver = HybridInterleaver::new(config, []).expect("a valid config");
    let mut sent = Vec::new();
    let mut from = 6075;
    for blocks in ti_block_sizes(3, 2) {
        interleaver
            .push(&ramp(from, blocks * 2025), &mut sent)
            .expect("whole FEC blocks");
        from += blocks * 2025;
    }
    assert_eq!(
        sent.iter().map(|&cell| id(cell)).collect::<Vec<_>>(),
        expected
    );

    let mut deinterleaver = HybridDeinterleaver::new(config).expect("a valid config");
    let mut at = 0;
    let mut next = 6075;
    for blocks in ti_block_sizes(3, 2) {
        let count = blocks * 2025;
        let cells: Vec<Complex32> = expected[at..at + count]
            .iter()
            .map(|&id| marker(id as usize))
            .collect();
        let block = deinterleaver
            .push(&[blocks as u16], &cells, &vec![1.0; count])
            .expect("a TI block");
        assert!(block.complete);
        assert_eq!(block.cells, ramp(next, count));
        at += count;
        next += count;
    }
}

fn round_trip(config: HybridConfig, sizes: &[usize]) {
    let mut interleaver =
        HybridInterleaver::new(config, std::iter::repeat(Complex32::new(-1.0, 0.0)))
            .expect("valid");
    let mut deinterleaver = HybridDeinterleaver::new(config).expect("valid");
    let units = config.units;
    let mut history = vec![1u16; units];
    let mut from = 0;
    let mut starts = Vec::new();
    for (index, &blocks) in sizes.iter().enumerate() {
        history.rotate_right(1);
        history[0] = blocks as u16;
        starts.push(from);
        let mut sent = Vec::new();
        interleaver
            .push(&ramp(from, blocks * config.cells), &mut sent)
            .expect("whole FEC blocks");
        from += blocks * config.cells;
        assert_eq!(
            sent.len(),
            config.subframe_cells(&history).expect("a valid history")
        );
        let csi = vec![1.0; sent.len()];
        let block = deinterleaver
            .push(&history, &sent, &csi)
            .expect("a TI block");
        assert_eq!(block.complete, index + 1 >= units);
        assert_eq!(block.fec_blocks, usize::from(history[units - 1]));
        if block.complete {
            let begun = index + 1 - units;
            let count = sizes[begun] * config.cells;
            assert_eq!(
                block.cells,
                ramp(starts[begun], count),
                "{config:?} block {begun}"
            );
            assert!(block.csi.iter().all(|&state| state == 1.0));
        }
    }
}

#[test]
fn hybrid_deinterleaving_undoes_intra_subframe_interleaving() {
    for cell_interleaver in [false, true] {
        let config = HybridConfig {
            cells: 2025,
            fec_blocks_max: 5,
            units: 1,
            cell_interleaver,
        };
        round_trip(config, &[5, 1, 3, 4, 2, 5]);
    }
}

#[test]
fn hybrid_deinterleaving_undoes_inter_subframe_interleaving() {
    for (units, cells) in [(2, 2025), (3, 2025), (4, 2700), (16, 8100)] {
        let config = HybridConfig {
            cells,
            fec_blocks_max: 4,
            units,
            cell_interleaver: units % 2 == 0,
        };
        let sizes: Vec<usize> = (0..units + 5).map(|index| 1 + (index * 7) % 4).collect();
        round_trip(config, &sizes);
    }
}

#[test]
fn wrong_lengths_and_configs_are_refused() {
    let config = HybridConfig {
        cells: 2025,
        fec_blocks_max: 2,
        units: 2,
        cell_interleaver: true,
    };
    let mut deinterleaver = HybridDeinterleaver::new(config).expect("valid");
    let cells = vec![Complex32::default(); 100];
    assert!(matches!(
        deinterleaver.push(&[1, 1], &cells, &[0.0; 100]),
        Err(TimeError::Length { .. })
    ));
    assert!(matches!(
        deinterleaver.push(&[3, 1], &cells, &[0.0; 100]),
        Err(TimeError::Config(_))
    ));
    assert!(matches!(
        deinterleaver.push(&[1], &cells, &[0.0; 100]),
        Err(TimeError::Config(_))
    ));
    assert!(
        HybridDeinterleaver::new(HybridConfig {
            cells: 100,
            ..config
        })
        .is_err()
    );
    assert!(ConvolutionalDeinterleaver::new(1449).is_err());
    let mut cti = ConvolutionalDeinterleaver::new(4).expect("rows in range");
    assert!(
        cti.process(&mut [Complex32::default(); 3], &mut [0.0; 2])
            .is_err()
    );
}

#[test]
fn deinterleaving_does_not_allocate() {
    let config = HybridConfig {
        cells: 8100,
        fec_blocks_max: 8,
        units: 3,
        cell_interleaver: true,
    };
    let history = [8, 8, 8];
    let length = config.subframe_cells(&history).expect("a valid history");
    let cells = vec![Complex32::new(1.0, 1.0); length];
    let csi = vec![1.0; length];
    let mut hybrid = HybridDeinterleaver::new(config).expect("valid");
    let mut cti = ConvolutionalDeinterleaver::new(1024).expect("rows in range");
    let mut stream = cells.clone();
    let mut stream_csi = csi.clone();
    sdrmm_test_support::assert_no_alloc("time deinterleaving", || {
        for _ in 0..3 {
            let _ = hybrid.push(&history, &cells, &csi);
        }
        let _ = cti.process(&mut stream, &mut stream_csi);
    });
}

#[test]
#[ignore = "throughput, run with --release --ignored --nocapture"]
fn throughput() {
    let config = HybridConfig {
        cells: 16_200,
        fec_blocks_max: 16,
        units: 4,
        cell_interleaver: true,
    };
    let history = [16; 4];
    let length = config.subframe_cells(&history).expect("a valid history");
    let cells = vec![Complex32::new(1.0, 1.0); length];
    let csi = vec![1.0; length];
    let mut hybrid = HybridDeinterleaver::new(config).expect("valid");
    let rounds = 40;
    let start = Instant::now();
    for _ in 0..rounds {
        let block = hybrid.push(&history, &cells, &csi).expect("a TI block");
        std::hint::black_box(block.cells[0]);
    }
    let rate = (rounds * length) as f64 / start.elapsed().as_secs_f64();
    println!("HTI deinterleaver: {:.0} Mcells/s", rate / 1e6);

    let mut cti = ConvolutionalDeinterleaver::new(1024).expect("rows in range");
    let mut stream = vec![Complex32::new(1.0, 1.0); 1 << 20];
    let mut stream_csi = vec![1.0; 1 << 20];
    let start = Instant::now();
    for _ in 0..20 {
        cti.process(&mut stream, &mut stream_csi)
            .expect("matching lengths");
    }
    let rate = f64::from(20 << 20) / start.elapsed().as_secs_f64();
    println!("CTI deinterleaver: {:.0} Mcells/s", rate / 1e6);
}

#[test]
fn one_memory_serves_each_mode_in_turn_without_growing() {
    let mut memory = TimeMemory::with_cells(1 << 16);
    let held = memory.slots.as_ptr();
    let hybrid = HybridConfig {
        cells: 4050,
        fec_blocks_max: 4,
        units: 2,
        cell_interleaver: true,
    };
    let mut cti = ConvolutionalDeinterleaver::within(64, &mut memory).expect("rows in range");
    let mut fresh = ConvolutionalDeinterleaver::new(64).expect("rows in range");
    let mut cells: Vec<Complex32> = (0..5_000).map(marker).collect();
    let mut csi = vec![1.0; cells.len()];
    let (mut fresh_cells, mut fresh_csi) = (cells.clone(), csi.clone());
    cti.process(&mut cells, &mut csi).expect("lengths");
    fresh
        .process(&mut fresh_cells, &mut fresh_csi)
        .expect("lengths");
    assert_eq!(cells, fresh_cells);
    let mut memory = cti.into_memory();
    assert!(memory.cells() >= hybrid.memory_cells());
    let hti = HybridDeinterleaver::within(hybrid, &mut memory).expect("valid");
    let mut memory = hti.into_memory();
    assert_eq!(memory.slots.as_ptr(), held);
    assert!(ConvolutionalDeinterleaver::within(2_000, &mut memory).is_err());
    assert_eq!(memory.slots.as_ptr(), held);
}

#[test]
fn feeding_a_subframe_piecewise_matches_pushing_it_whole() {
    let config = HybridConfig {
        cells: 2025,
        fec_blocks_max: 3,
        units: 2,
        cell_interleaver: true,
    };
    let mut whole = HybridDeinterleaver::new(config).expect("valid");
    let mut pieces = HybridDeinterleaver::new(config).expect("valid");
    let history = [3u16, 2];
    let count = config.subframe_cells(&history).expect("valid");
    for round in 0..3 {
        let cells: Vec<Complex32> = (0..count).map(|i| marker(i + round * count)).collect();
        let csi = vec![1.0; count];
        let want = whole
            .push(&history, &cells, &csi)
            .expect("a TI block")
            .cells
            .to_vec();
        for (cells, csi) in cells.chunks(997).zip(csi.chunks(997)) {
            pieces.feed(&history, cells, csi).expect("in range");
        }
        assert_eq!(pieces.close(&history).expect("a TI block").cells, &want[..]);
    }
    pieces
        .feed(&history, &[marker(0)], &[1.0])
        .expect("in range");
    assert!(pieces.close(&history).is_err());
}
