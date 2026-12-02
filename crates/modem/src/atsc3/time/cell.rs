/// The cell interleaver of HTI mode (A/322 7.1.5.2): `L_r(q) = (L_0(q) + P(r)) mod N_cells`.
#[derive(Clone, Debug, Default)]
pub struct CellInterleaver {
    basic: Vec<u32>,
    shifts: Vec<u32>,
}

impl CellInterleaver {
    /// The permutations for FEC blocks of `cells` cells, for up to `blocks` blocks a TI block.
    #[must_use]
    pub fn new(cells: usize, blocks: usize) -> Self {
        let mut interleaver = Self::default();
        interleaver.rebuild(cells, blocks);
        interleaver
    }

    /// Room for any FEC block and TI block, so [`Self::rebuild`] never allocates.
    pub(super) fn reserve(&mut self, cells: usize, blocks: usize) {
        self.basic.reserve(cells.saturating_sub(self.basic.len()));
        self.shifts
            .reserve(blocks.saturating_sub(self.shifts.len()));
    }

    /// [`Self::new`] in the storage this one holds.
    pub fn rebuild(&mut self, cells: usize, blocks: usize) {
        basic_permutation(cells, &mut self.basic);
        self.shifts.clear();
        self.shifts
            .extend(shifts(cells).take(blocks).map(|shift| shift as u32));
    }

    #[must_use]
    pub fn cells(&self) -> usize {
        self.basic.len()
    }

    /// `L_r(q)`: which input cell of FEC block `block` becomes output cell `q`.
    #[must_use]
    #[inline]
    pub fn source(&self, block: usize, q: usize) -> usize {
        let cells = self.basic.len() as u32;
        let index = self.basic[q] + self.shifts[block];
        (if index >= cells { index - cells } else { index }) as usize
    }
}

/// `N_d = ceil(log2 N_cells)`.
fn width(cells: usize) -> u32 {
    (cells.max(2) - 1).bit_width()
}

/// The feedback bit `S_i[N_d - 2]` from `S_{i-1}`, for the widths A/322 lists.
fn feedback(word: u32, width: u32) -> u32 {
    let bit = |index: u32| word >> index & 1;
    match width {
        11 => bit(0) ^ bit(3),
        12 => bit(0) ^ bit(2),
        13 => bit(0) ^ bit(1) ^ bit(4) ^ bit(6),
        14 => bit(0) ^ bit(1) ^ bit(4) ^ bit(5) ^ bit(9) ^ bit(11),
        _ => bit(0) ^ bit(1) ^ bit(2) ^ bit(12),
    }
}

/// `L_0`: the words `S_i` below `N_cells`, in order.
fn basic_permutation(cells: usize, permutation: &mut Vec<u32>) {
    let width = width(cells);
    permutation.clear();
    let mut lower = 0u32;
    for i in 0..1u32 << width {
        lower = match i {
            0 | 1 => 0,
            2 => 1,
            _ => lower >> 1 | feedback(lower, width) << (width - 2),
        };
        let word = (i & 1) << (width - 1) | lower;
        if (word as usize) < cells {
            permutation.push(word);
        }
    }
}

/// `P(r)` for `r = 0, 1, ...`: a counter bit reversed over `N_d` bits, skipping values
/// that are not below `N_cells`.
pub fn shifts(cells: usize) -> impl Iterator<Item = usize> {
    let width = width(cells);
    (0usize..).filter_map(move |k| {
        let reversed = (k as u32).reverse_bits() >> (32 - width);
        ((reversed as usize) < cells).then_some(reversed as usize)
    })
}
