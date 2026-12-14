use super::*;
use crate::hd_radio::{
    decode::Decoder,
    layout::{BLOCKS, MAIN_BITS, PIDS_BITS, backup, main},
    transmit::Station,
};

const FRAMES: usize = 5;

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

fn station(psmi: u8) -> Station {
    let mut seed = 0xd1ce_u64 + u64::from(psmi);
    let main = main(psmi);
    Station {
        psmi,
        p1: (0..(FRAMES + DIVERSITY_FRAMES) * PAIRS)
            .map(|_| random_bits(main.p1_bits, &mut seed))
            .collect(),
        p2: (0..FRAMES)
            .map(|_| random_bits(main.p2_bits, &mut seed))
            .collect(),
        lanes: [Vec::new(), Vec::new()],
        pids: [0; PIDS_BITS],
    }
}

fn soft(bits: &[u8], level: Soft) -> Vec<Soft> {
    bits.iter()
        .map(|&bit| if bit == 1 { level } else { -level })
        .collect()
}

/// About one soft bit in `every` turned the wrong way, picked at random.
fn damage(soft: &mut [Soft], every: usize, seed: &mut u64) {
    for value in soft.iter_mut() {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        if seed.is_multiple_of(every as u64) {
            *value = -*value;
        }
    }
}

struct Heard {
    /// Each P1 frame with the pair it closed and whether both copies made it.
    p1: Vec<(usize, Vec<u8>, bool)>,
    p2: Vec<(usize, Vec<u8>)>,
}

/// Runs the main sidebands' decoder and P1' side by side over clean soft bits, P1''s
/// damaged every `every`th bit when `every` is set.
fn receive(station: &Station, every: Option<usize>) -> Heard {
    let lane = backup(station.psmi).expect("P1'");
    let main_bits = station.main_bits();
    let stream = station.lane_stream(1);
    let mut decoder = Decoder::new();
    decoder.set_main(main(station.psmi));
    let mut backup = Backup::new();
    backup.reset(Some(lane));
    let mut heard = Heard {
        p1: Vec::new(),
        p2: Vec::new(),
    };
    let mut seed = 0xbad_u64;
    for block in 0..station.blocks() {
        let index = block % BLOCKS;
        let done = decoder.push(
            index,
            &soft(&main_bits[block * MAIN_BITS..][..MAIN_BITS], 64),
        );
        let mut extended = soft(&stream[block * lane.bits()..][..lane.bits()], 64);
        if let Some(every) = every {
            damage(&mut extended, every, &mut seed);
        }
        if backup.push(index, &extended) {
            heard
                .p1
                .push((block / 2, backup.bits.clone(), backup.combined));
        }
        if index + 1 == BLOCKS {
            backup.end_frame(done.then(|| decoder.p1_mother()).flatten());
        }
        if done {
            heard.p2.push((block / BLOCKS, decoder.p2.clone()));
        }
    }
    heard
}

#[test]
fn p1_comes_back_alone_then_beside_its_held_copy() {
    for psmi in [5, 6] {
        let station = station(psmi);
        let heard = receive(&station, None);
        assert_eq!(heard.p1.len(), FRAMES * PAIRS, "MP{psmi}");
        for (pair, bits, combined) in &heard.p1 {
            assert!(*bits == station.p1[*pair], "MP{psmi} pair {pair}");
            assert_eq!(
                *combined,
                *pair >= DIVERSITY_FRAMES * PAIRS,
                "MP{psmi} pair {pair}"
            );
        }
        assert_eq!(heard.p2.len(), FRAMES);
        for (frame, bits) in &heard.p2 {
            assert!(*bits == station.p2[*frame], "MP{psmi} P2 frame {frame}");
        }
    }
}

#[test]
fn the_held_copy_carries_p1_through_a_damaged_p1_prime() {
    for psmi in [5, 6] {
        let station = station(psmi);
        let heard = receive(&station, Some(6));
        let alone_lost = heard
            .p1
            .iter()
            .filter(|(pair, bits, _)| *bits != station.p1[*pair])
            .count();
        assert!(alone_lost > 0, "MP{psmi}: P1' alone survived the damage");
        for (pair, bits, combined) in &heard.p1 {
            if *combined {
                assert!(*bits == station.p1[*pair], "MP{psmi} pair {pair}");
            }
        }
        assert!(heard.p1.iter().filter(|heard| heard.2).count() >= 2 * PAIRS);
    }
}

#[test]
fn a_frame_the_main_sidebands_missed_leaves_p1_prime_alone() {
    let mut backup = Backup::new();
    backup.reset(backup_lane());
    for _ in 0..DIVERSITY_FRAMES {
        backup.end_frame(None);
    }
    assert!(backup.kept.iter().all(|&kept| !kept));
    let lane = backup_lane().expect("P1'");
    let held = vec![1; PAIRS * 3 * lane.bits()];
    backup.end_frame(Some(&held));
    assert_eq!(backup.kept.iter().filter(|&&kept| kept).count(), PAIRS);
    backup.end_frame(Some(&held[1..]));
    assert_eq!(backup.kept.iter().filter(|&&kept| kept).count(), PAIRS);
}

fn backup_lane() -> Option<Lane> {
    backup(5)
}
