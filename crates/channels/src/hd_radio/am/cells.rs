//! The AM constellations and the training symbols that equalise them (NRSC-5 1012s tables
//! 12-1, 12-4, 12-5 and 12-10, as gr-nrsc5's `l1_am_encoder` lists them).

use num_complex::Complex;
use sdrmm_modem::constellation::{Constellation, ConstellationError};

/// The levels of one axis, indexed by that axis's Gray-coded bits.
const QAM64_LEVELS: [f32; 8] = [-3.5, 3.5, -0.5, 0.5, -2.5, 2.5, -1.5, 1.5];
const QAM16_LEVELS: [f32; 4] = [-1.5, 1.5, -0.5, 0.5];
const QPSK_LEVELS: [f32; 2] = [-0.5, 0.5];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Qam64,
    Qam16,
    Qpsk,
}

impl Kind {
    pub const fn bits(self) -> usize {
        match self {
            Self::Qam64 => 6,
            Self::Qam16 => 4,
            Self::Qpsk => 2,
        }
    }

    const fn levels(self) -> &'static [f32] {
        match self {
            Self::Qam64 => &QAM64_LEVELS,
            Self::Qam16 => &QAM16_LEVELS,
            Self::Qpsk => &QPSK_LEVELS,
        }
    }

    /// The point a cell value sends: its low half of bits picks the in-phase level, its high
    /// half the quadrature level.
    pub fn point(self, value: usize) -> Complex<f32> {
        let axis = self.bits() / 2;
        let levels = self.levels();
        Complex::new(levels[value & ((1 << axis) - 1)], levels[value >> axis])
    }

    /// The value the training cells of this constellation carry.
    pub const fn training(self) -> usize {
        match self {
            Self::Qam64 => 0b10_0101,
            Self::Qam16 => 0b1001,
            Self::Qpsk => 0b10,
        }
    }

    /// The average power of the table's points as sent.
    pub fn power(self) -> f32 {
        let levels = self.levels();
        2.0 * levels.iter().map(|level| level * level).sum::<f32>() / levels.len() as f32
    }

    /// The table at unit power, labelled by cell value, for soft demapping.
    pub fn table(self) -> Result<Constellation, ConstellationError> {
        let count = 1usize << self.bits();
        Constellation::from_points(
            (0..count).map(|value| self.point(value)).collect(),
            (0..count as u32).collect(),
        )
    }
}

/// The two symbols of a block in which column `col` of a partition carries training
/// (NRSC-5 1012s section 10.3).
pub const fn training_rows(col: usize) -> [usize; 2] {
    [(5 + 11 * col) % 32, (21 + 11 * col) % 32]
}

/// The two symbols of a block in which a PIDS subcarrier carries training.
pub const PIDS_TRAINING: [usize; 2] = [8, 24];

/// Where interleaver index `k` of a block lands in a partition: its column and its symbol.
pub const fn cell(k: usize) -> (usize, usize) {
    let col = (9 * k) % 25;
    (col, (11 * col + 16 * (k / 25) + 11 * (k / 50)) % 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hd_radio::am::layout::{BLOCK, CELLS, COLUMNS};

    #[test]
    fn the_cells_of_a_block_fill_every_symbol_but_the_training() {
        let mut seen = [[false; BLOCK]; COLUMNS];
        for k in 0..CELLS {
            let (col, row) = cell(k);
            assert!(!seen[col][row], "index {k} reuses a cell");
            assert!(
                !training_rows(col).contains(&row),
                "index {k} lands on training"
            );
            seen[col][row] = true;
        }
        for k in CELLS..CELLS + 2 * COLUMNS {
            let (col, row) = cell(k);
            assert!(training_rows(col).contains(&row));
        }
    }

    #[test]
    fn the_training_points_are_the_ones_nrsc5_equalises_on() {
        assert_eq!(
            Kind::Qam64.point(Kind::Qam64.training()),
            Complex::new(2.5, -2.5)
        );
        assert_eq!(
            Kind::Qam16.point(Kind::Qam16.training()),
            Complex::new(1.5, -0.5)
        );
        assert_eq!(
            Kind::Qpsk.point(Kind::Qpsk.training()),
            Complex::new(-0.5, 0.5)
        );
        assert!((Kind::Qam64.power() - 10.5).abs() < 1e-6);
    }

    #[test]
    fn neighbouring_levels_differ_in_one_bit() {
        for kind in [Kind::Qam64, Kind::Qam16] {
            let levels = kind.levels();
            let mut order: Vec<usize> = (0..levels.len()).collect();
            order.sort_by(|&a, &b| levels[a].total_cmp(&levels[b]));
            for pair in order.windows(2) {
                assert_eq!((pair[0] ^ pair[1]).count_ones(), 1, "{kind:?}");
            }
        }
    }
}
