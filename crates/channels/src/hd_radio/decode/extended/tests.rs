use super::*;
use crate::hd_radio::{
    layout::{BLOCKS, LANES, PIDS_BITS, lanes},
    transmit::Station,
};

fn random_bits(len: usize, seed: &mut u64) -> Vec<u8> {
    (0..len)
        .map(|_| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed & 1) as u8
        })
        .collect()
}

fn station(psmi: u8, p1_frames: usize) -> Station {
    let mut seed = 0x5eed_u64 + u64::from(psmi);
    let pairs = p1_frames * BLOCKS / 2;
    Station {
        psmi,
        p1: vec![Vec::new(); p1_frames],
        p2: Vec::new(),
        lanes: std::array::from_fn(|lane| {
            lanes(psmi)[lane].map_or_else(Vec::new, |lane| {
                (0..pairs)
                    .map(|_| random_bits(lane.bits(), &mut seed))
                    .collect()
            })
        }),
        pids: [0; PIDS_BITS],
    }
}

/// Feeds lane `lane`'s blocks from `first` on, as clean soft bits; returns the frames
/// decoded with the pair each closed.
fn receive(station: &Station, lane: usize, first: usize) -> Vec<(usize, Vec<u8>)> {
    let shape = lanes(station.psmi)[lane].expect("a lane");
    let stream = station.lane_stream(lane);
    let mut extended = Extended::new();
    extended.reset(lanes(station.psmi));
    let mut frames = Vec::new();
    for block in first..station.blocks() {
        let soft: Vec<Soft> = stream[block * shape.bits()..(block + 1) * shape.bits()]
            .iter()
            .map(|&bit| if bit == 1 { 64 } else { -64 })
            .collect();
        if extended.push(lane, block % BLOCKS, &soft) {
            assert_eq!(extended.errors[lane], 0.0);
            frames.push((block / 2, extended.bits[lane].clone()));
        }
    }
    frames
}

#[test]
fn a_lane_frame_comes_back_once_the_interleaver_has_filled() {
    for (psmi, lane) in [(2, 0), (3, 0), (11, 0), (11, 1)] {
        let station = station(psmi, 3);
        let frames = receive(&station, lane, 0);
        assert_eq!(
            frames.len(),
            3 * BLOCKS / 2 - SPAN / 2,
            "MP{psmi} lane {lane}"
        );
        for (pair, bits) in frames {
            assert_eq!(bits, station.lanes[lane][pair], "MP{psmi} pair {pair}");
        }
    }
}

#[test]
fn a_receiver_starting_later_reads_the_same_frames() {
    let station = station(3, 4);
    let frames = receive(&station, 0, 6);
    assert!(!frames.is_empty());
    for (pair, bits) in frames {
        assert_eq!(bits, station.lanes[0][pair], "pair {pair}");
    }
}

#[test]
fn a_span_reads_every_held_soft_bit_once() {
    for psmi in [2, 3] {
        let mut reads = Reads::new(lanes(psmi)[0].expect("a lane"));
        let mut seen = vec![false; reads.span()];
        for _ in 0..reads.span() {
            let (cell, _) = reads.next();
            assert!(!seen[cell], "MP{psmi} cell {cell} read twice");
            seen[cell] = true;
        }
    }
    assert_eq!(LANES, 2);
}
