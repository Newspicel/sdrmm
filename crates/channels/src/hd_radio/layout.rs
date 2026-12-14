//! The hybrid FM waveform's geometry at the rate this receiver runs.

/// The NRSC-5 subcarrier spacing, 1 488 375 / 4096 Hz.
pub const SPACING_HZ: f64 = 1_488_375.0 / 4096.0;
/// The transform covers ±279 kHz: the primary sidebands end at ±198 kHz, inside the
/// converter's flat band at this rate, and it is the narrowest rate whose cyclic prefix is
/// still a whole number of samples.
pub const FFT: usize = 1536;
pub const INPUT_RATE_HZ: f64 = SPACING_HZ * FFT as f64;
pub const CP: usize = FFT * 7 / 128;
pub const SYMBOL: usize = FFT + CP;
/// OFDM symbols per L1 block.
pub const BLOCK: usize = 32;
/// L1 blocks per P1 frame.
pub const BLOCKS: usize = 16;
pub const CENTRE: usize = FFT / 2;
/// The outermost reference subcarriers of the lower and upper primary sidebands.
pub const LOWER_EDGE: usize = CENTRE - 546;
pub const UPPER_EDGE: usize = CENTRE + 546;
/// Subcarriers per partition: one reference, then data.
pub const PARTITION: usize = 19;
pub const DATA_CARRIERS: usize = PARTITION - 1;
/// Partitions in each primary main sideband.
pub const MAIN_PARTITIONS: usize = 10;
/// Partitions in each sideband with all four extended partitions on.
pub const MAX_PARTITIONS: usize = 14;
/// Soft bits the primary main sidebands carry per block.
pub const MAIN_BITS: usize = 2 * 2 * MAIN_PARTITIONS * DATA_CARRIERS * BLOCK;
/// Data bits of one P1 frame and one PIDS frame.
pub const P1_BITS: usize = 146_176;
pub const PIDS_BITS: usize = 80;
/// The extended interleaver matrices, PX1 then PX2.
pub const LANES: usize = 2;
/// Extended partitions per sideband a lane takes in MP11.
const LANE_PARTITIONS: usize = 2;
/// Extended partitions per sideband.
const EXTENDED_PARTITIONS: usize = MAX_PARTITIONS - MAIN_PARTITIONS;
/// Soft bits the widest lane, MP6's PX2, carries per block.
pub const LANE_BITS: usize = Lane::backup(MAIN_PARTITIONS, EXTENDED_PARTITIONS).bits();
/// P1 transfer frames per L1 frame where P1 rides one per block pair.
pub const PAIRS: usize = BLOCKS / 2;
/// L1 frames the extended copy of P1, P1', trails P1 in MP5 and MP6 (NRSC-5 1011s, Ndd).
pub const DIVERSITY_FRAMES: usize = 3;

/// What an extended lane carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    /// P3 or P4 frames of their own, through interleaver IV.
    Program,
    /// P1', the delayed rate 1/2 copy of P1, through interleaver I over a block pair.
    Backup,
}

/// Extended partitions carrying one logical channel: `first` counts partitions from the
/// sideband's outer edge, `partitions` is how many each sideband gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane {
    pub first: usize,
    pub partitions: usize,
    pub carries: Carries,
}

impl Lane {
    /// The program lane at `index` as MP11 lays it out, two partitions a sideband.
    pub const fn wide(index: usize) -> Self {
        Self::program(MAIN_PARTITIONS + index * LANE_PARTITIONS, LANE_PARTITIONS)
    }

    pub const fn program(first: usize, partitions: usize) -> Self {
        Self {
            first,
            partitions,
            carries: Carries::Program,
        }
    }

    pub const fn backup(first: usize, partitions: usize) -> Self {
        Self {
            first,
            partitions,
            carries: Carries::Backup,
        }
    }

    /// Soft bits per block. At rate 1/2 over two blocks, also the bits of one frame.
    pub const fn bits(self) -> usize {
        2 * self.partitions * DATA_CARRIERS * 2 * BLOCK
    }
}

/// NRSC-5 table 6-4: the mode an older receiver may treat each service mode as.
pub const fn compatibility(psmi: u8) -> u8 {
    const TABLE: [u8; 16] = [0, 1, 2, 3, 1, 5, 6, 5, 6, 1, 2, 11, 1, 5, 6, 5];
    if psmi == 0 {
        0
    } else {
        TABLE[(psmi % 16) as usize]
    }
}

/// Partitions per sideband for each primary service mode's backwards compatibility class.
pub const fn partitions(psmi: u8) -> usize {
    match compatibility(psmi) {
        2 => 11,
        3 => 12,
        5 | 6 | 11 => 14,
        _ => MAIN_PARTITIONS,
    }
}

/// MP5's PX2: P1' in the two inner extended partitions (NRSC-5 1011s table 12-7).
const MP5_BACKUP: Lane = Lane::backup(MAIN_PARTITIONS + LANE_PARTITIONS, LANE_PARTITIONS);
/// MP6's PX2: P1' in all four extended partitions (NRSC-5 1011s table 12-8).
const MP6_BACKUP: Lane = Lane::backup(MAIN_PARTITIONS, EXTENDED_PARTITIONS);

/// The extended lanes of a service mode, PX1 then PX2 (NRSC-5 1011s section 12.3.1): P3 in
/// one or two partitions beside the primary main ones in MP2 and MP3, then P4 in two more in
/// MP11. MP5 has P3 outside and P1' inside, MP6 P1' in all four. A reserved mode an older
/// receiver treats as MP5 or MP6 keeps only P1' (table 6-4).
pub const fn lanes(psmi: u8) -> [Option<Lane>; LANES] {
    match (psmi, compatibility(psmi)) {
        (_, 2) => [Some(Lane::program(MAIN_PARTITIONS, 1)), None],
        (_, 3) => [Some(Lane::wide(0)), None],
        (_, 11) => [Some(Lane::wide(0)), Some(Lane::wide(1))],
        (5, _) => [Some(Lane::wide(0)), Some(MP5_BACKUP)],
        (_, 5) => [None, Some(MP5_BACKUP)],
        (_, 6) => [None, Some(MP6_BACKUP)],
        _ => [None, None],
    }
}

/// The primary main sidebands' logical channels: `p1_frames` P1 transfer frames of `p1_bits`
/// each, then a P2 frame of `p2_bits`. Zero where the mode has none or an older receiver may
/// not read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Main {
    pub p1_bits: usize,
    pub p1_frames: usize,
    pub p2_bits: usize,
}

/// How a service mode fills the primary main sidebands (NRSC-5 1011s tables 7-7, 7-8 and 6-4,
/// figure 10-5): one P1 frame in the hybrid modes; in MP5 and MP6 eight P1 frames, one a
/// block pair, then P2. MP13 and MP14 keep only P1 there, MP7, MP8 and MP15 neither.
pub const fn main(psmi: u8) -> Main {
    let (p1_frames, p2_bits) = match psmi {
        5 => (PAIRS, 109_312),
        6 => (PAIRS, 72_448),
        13 | 14 => (PAIRS, 0),
        _ => (0, 0),
    };
    match compatibility(psmi) {
        5 => Main {
            p1_bits: MP5_BACKUP.bits(),
            p1_frames,
            p2_bits,
        },
        6 => Main {
            p1_bits: MP6_BACKUP.bits(),
            p1_frames,
            p2_bits,
        },
        _ => Main {
            p1_bits: P1_BITS,
            p1_frames: 1,
            p2_bits: 0,
        },
    }
}

/// The lane P1' rides in where a mode has it: PX2.
pub const BACKUP_LANE: usize = 1;

/// The lane carrying P1' in a service mode, if any.
pub const fn backup(psmi: u8) -> Option<Lane> {
    match lanes(psmi)[BACKUP_LANE] {
        Some(lane) if matches!(lane.carries, Carries::Backup) => Some(lane),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_modes_use_ten_partitions_and_extended_ones_more() {
        assert_eq!(partitions(1), 10);
        assert_eq!(partitions(2), 11);
        assert_eq!(partitions(3), 12);
        assert_eq!(partitions(5), 14);
    }

    #[test]
    fn extended_lanes_fill_the_partitions_their_mode_adds() {
        for psmi in [1, 2, 3, 11] {
            let used: usize = lanes(psmi)
                .iter()
                .flatten()
                .map(|lane| lane.partitions)
                .sum();
            assert_eq!(MAIN_PARTITIONS + used, partitions(psmi), "MP{psmi}");
        }
        assert_eq!(lanes(2)[0].map(Lane::bits), Some(2304));
        assert_eq!(lanes(3)[0].map(Lane::bits), Some(4608));
        assert_eq!(lanes(11)[1].map(|lane| lane.first), Some(12));
        assert_eq!(lanes(1), [None, None]);
    }

    #[test]
    fn mp5_and_mp6_fill_the_primary_main_sidebands_as_mp1_does() {
        for psmi in [5, 6] {
            let main = main(psmi);
            let coded = (main.p1_frames * main.p1_bits + main.p2_bits) * 5 / 2;
            assert_eq!(coded, (P1_BITS * 5 / 2), "MP{psmi}");
            let backup = backup(psmi).expect("P1'");
            assert_eq!(backup.bits(), main.p1_bits, "MP{psmi}");
            let used: usize = lanes(psmi).iter().flatten().map(|l| l.partitions).sum();
            assert_eq!(MAIN_PARTITIONS + used, partitions(psmi), "MP{psmi}");
        }
        assert_eq!(lanes(6)[1].map(Lane::bits), Some(LANE_BITS));
        assert_eq!(lanes(5)[1].map(|lane| lane.first), Some(12));
        assert_eq!(main(1).p1_frames, 1);
        assert_eq!(
            main(7),
            Main {
                p1_bits: 4608,
                p1_frames: 0,
                p2_bits: 0
            }
        );
        assert_eq!(lanes(7)[0], None);
        assert_eq!(main(14).p1_frames, PAIRS);
        assert_eq!(backup(11), None);
    }
}
