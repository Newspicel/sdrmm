//! Interleaver I of NRSC-5 1011s section 10.2.3: it spreads a logical channel's coded bits
//! over a matrix of 32-row blocks, each row a run of partitions of 36 columns.

use super::ORDER;
use crate::hd_radio::layout::{BLOCK, Lane};

/// Columns per partition: 18 data subcarriers of two bits each.
pub const COLUMNS: usize = 36;

/// One interleaver I matrix, by the standard's parameters.
#[derive(Clone, Copy, Debug)]
pub struct InterleaverI {
    /// J: partitions in a row.
    pub partitions: usize,
    /// B: blocks the matrix spans.
    pub blocks: usize,
    /// M: bits one partition takes before the next.
    pub factor: usize,
    /// v: the order the partitions are filled in.
    pub order: &'static [usize],
}

/// The primary main sidebands' matrix (table 10-12).
pub const PM: InterleaverI = InterleaverI {
    partitions: 20,
    blocks: 16,
    factor: 1,
    order: &ORDER,
};
/// P1' in MP5's PX2, two partitions a sideband (table 10-17).
pub const PX2_MP5: InterleaverI = InterleaverI {
    partitions: 4,
    blocks: 2,
    factor: 2,
    order: &[0, 1, 2, 3],
};
/// P1' in MP6's PX2, four partitions a sideband (table 10-19).
pub const PX2_MP6: InterleaverI = InterleaverI {
    partitions: 8,
    blocks: 2,
    factor: 1,
    order: &[0, 1, 3, 2, 4, 5, 7, 6],
};

/// P1''s matrix in `lane`: MP6's across four partitions a sideband, else MP5's.
pub const fn backup(lane: Lane) -> InterleaverI {
    if lane.partitions > 2 {
        PX2_MP6
    } else {
        PX2_MP5
    }
}

impl InterleaverI {
    /// Bits the matrix holds.
    #[cfg(test)]
    pub const fn len(&self) -> usize {
        self.blocks * BLOCK * self.partitions * COLUMNS
    }

    /// Where coded bit `i` lands, counted along the matrix's rows.
    pub const fn cell(&self, i: usize) -> usize {
        let (j, b, m) = (self.partitions, self.blocks, self.factor);
        let partition = self.order[((i + 2 * (m / 4)) / m) % j];
        let block = if m == 1 {
            (i / j + partition * 7) % b
        } else {
            (i + i / (j * b)) % b
        };
        self.place(block, partition, i / (j * b))
    }

    /// Where index `k` of `partition` in `block` sits, the row and column shared with
    /// interleaver II.
    pub const fn place(&self, block: usize, partition: usize, k: usize) -> usize {
        let row = (k * 11) % BLOCK;
        let column = (k * 11 + k / (BLOCK * 9)) % COLUMNS;
        (block * BLOCK + row) * self.partitions * COLUMNS + partition * COLUMNS + column
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_matrix_takes_every_cell_once() {
        for interleaver in [PM, PX2_MP5, PX2_MP6] {
            let mut seen = vec![false; interleaver.len()];
            let filled = if interleaver.blocks == 16 {
                super::super::P1_CODED
            } else {
                interleaver.len()
            };
            for i in 0..filled {
                let at = interleaver.cell(i);
                assert!(!seen[at], "{interleaver:?} index {i} reused {at}");
                seen[at] = true;
            }
        }
    }

    #[test]
    fn mp5_alternates_blocks_and_takes_partitions_two_bits_at_a_time() {
        let row = PX2_MP5.partitions * COLUMNS;
        let cells: Vec<(usize, usize)> = (0..8)
            .map(|i| {
                let at = PX2_MP5.cell(i);
                (at / (BLOCK * row), at % row / COLUMNS)
            })
            .collect();
        assert_eq!(
            cells,
            [
                (0, 0),
                (1, 0),
                (0, 1),
                (1, 1),
                (0, 2),
                (1, 2),
                (0, 3),
                (1, 3)
            ]
        );
    }
}
