use num_complex::Complex;
use sdrmm_dsp::{ERASURE, Soft};
use sdrmm_modem::constellation::{Constellation, ConstellationError, demap::max_log_llrs};
use sdrmm_modem::soft::Llr;

use super::{
    cells::{Kind, PIDS_TRAINING, training_rows},
    layout::{
        BLOCK, BLOCKS, CELL_BITS, CENTRE, COLUMNS, EDGE, FFT, INNER, MIDDLE, Mode, OUTER,
        PARTITION_SOFTS, PIDS_INNER, PIDS_OUTER, PIDS_SOFTS, REFERENCE,
    },
};

/// Blocks in a row whose control word may fail before the lock counts as lost.
const LOST_BLOCKS: u8 = 8;
/// Block counts in a row that must follow on before the receiver locks.
const LOCK_COUNTS: usize = 3;
/// Blocks to wait after moving the block start before looking again.
const ALIGN_WAIT: u8 = 2;
const MIN_NOISE: f64 = 1e-4;
/// Columns on each side whose training a column's channel estimate also averages: two
/// training cells alone leave the estimate half as noisy as the cells it equalises.
const SMOOTH: usize = 4;
/// How far each block moves a partition's noise estimate towards what it measured.
const NOISE_WEIGHT: f64 = 1.0 / 8.0;
/// The reference subcarrier's sync bits (NRSC-5 1012s table 11-1).
const SYNC: [(usize, u8); 11] = [
    (0, 0),
    (1, 1),
    (2, 1),
    (3, 0),
    (4, 0),
    (5, 1),
    (6, 0),
    (9, 1),
    (14, 0),
    (21, 1),
    (22, 1),
];
/// The bit ranges each even parity bit closes.
const PARITY: [(usize, usize); 4] = [(7, 8), (10, 13), (15, 20), (23, 31)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Searching,
    Coarse,
    Locked,
}

/// The system control word the reference subcarrier carries each block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub block: usize,
    pub mode: u8,
    pub reduced_bandwidth: bool,
}

/// What a block taught the tracker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The block's count in its L1 frame, when its soft bits are in `Sync::cells`.
    pub block: Option<usize>,
    /// Symbols to start the next block earlier by, so it starts where a block does.
    pub delay: Option<usize>,
}

/// The four data partitions in the order `Sync::cells` holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    PrimaryLower,
    PrimaryUpper,
    Secondary,
    Tertiary,
}

#[derive(Clone, Copy, Debug)]
struct Partition {
    start: usize,
    lower: bool,
    kind: Kind,
}

impl Partition {
    const fn new(start: usize, lower: bool, kind: Kind) -> Self {
        Self { start, lower, kind }
    }

    const fn carrier(self, col: usize) -> usize {
        if self.lower {
            CENTRE - self.start - col
        } else {
            CENTRE + self.start + col
        }
    }
}

/// Where each partition lies in a service mode (NRSC-5 1012s tables 12-2, 12-3, 12-6, 12-8).
const fn partitions(mode: Mode) -> [Partition; 4] {
    match mode {
        Mode::Ma1 => [
            Partition::new(OUTER, true, Kind::Qam64),
            Partition::new(OUTER, false, Kind::Qam64),
            Partition::new(MIDDLE, false, Kind::Qam16),
            Partition::new(INNER, false, Kind::Qpsk),
        ],
        Mode::Ma3 => [
            Partition::new(INNER, true, Kind::Qam64),
            Partition::new(INNER, false, Kind::Qam64),
            Partition::new(MIDDLE, false, Kind::Qam64),
            Partition::new(MIDDLE, true, Kind::Qam64),
        ],
    }
}

/// The two PIDS subcarriers of a service mode (NRSC-5 1012s tables 12-7 and 12-9).
const fn pids_carriers(mode: Mode) -> [usize; 2] {
    match mode {
        Mode::Ma1 => [CENTRE + PIDS_INNER, CENTRE + PIDS_OUTER],
        Mode::Ma3 => [CENTRE - PIDS_INNER, CENTRE + PIDS_INNER],
    }
}

/// Reads the reference subcarrier block by block: where a block starts, its count and the
/// service mode, then equalises every partition on its training symbols and demaps it to soft
/// bits, measuring the timing drift the training shows.
pub struct Sync {
    pub bins: Vec<Complex<f32>>,
    pub state: State,
    pub mode: Mode,
    pub control: Control,
    pub block: usize,
    counts: [Option<usize>; LOCK_COUNTS],
    align_wait: u8,
    misses: u8,
    pub tracking: Option<i32>,
    pub mer_db: f32,
    /// The MER of the secondary and tertiary partitions, which carry P3.
    pub p3_mer_db: f32,
    noise: [f64; 4],
    pub cells: [Vec<Soft>; 4],
    pub pids: [Soft; PIDS_SOFTS],
    equalized: Vec<Complex<f32>>,
    scope: Vec<Complex<f32>>,
    tables: [Constellation; 3],
}

impl Sync {
    pub fn new() -> Result<Self, ConstellationError> {
        Ok(Self {
            bins: vec![Complex::default(); FFT * BLOCK],
            state: State::Searching,
            mode: Mode::Ma1,
            control: Control::default(),
            block: 0,
            counts: [None; LOCK_COUNTS],
            align_wait: 0,
            misses: 0,
            tracking: None,
            mer_db: 0.0,
            p3_mer_db: 0.0,
            noise: [0.0; 4],
            cells: std::array::from_fn(|_| vec![ERASURE; PARTITION_SOFTS]),
            pids: [ERASURE; PIDS_SOFTS],
            equalized: vec![Complex::default(); BLOCK * COLUMNS],
            scope: vec![Complex::default(); BLOCK * COLUMNS],
            tables: [
                Kind::Qam64.table()?,
                Kind::Qam16.table()?,
                Kind::Qpsk.table()?,
            ],
        })
    }

    fn at(carrier: usize, symbol: usize) -> usize {
        carrier * BLOCK + symbol
    }

    /// Processes the block now in `bins`.
    pub fn process(&mut self) -> Outcome {
        self.complement();
        let bits = self.reference_bits();
        let mut outcome = Outcome::default();
        if self.state == State::Locked {
            if !self.follow(&bits) {
                self.state = State::Searching;
                self.tracking = None;
                return outcome;
            }
        } else {
            self.tracking = None;
            if !self.find_lock(&bits, &mut outcome) {
                return outcome;
            }
        }
        self.demodulate();
        outcome.block = Some(self.block);
        self.block = (self.block + 1) % BLOCKS;
        outcome
    }

    /// Turns each lower subcarrier into its upper twin's form, `-conj`, and in the hybrid
    /// mode adds the complementary pairs so the analog signal between them cancels.
    fn complement(&mut self) {
        for i in REFERENCE..=EDGE {
            for symbol in 0..BLOCK {
                let at = Self::at(CENTRE - i, symbol);
                self.bins[at] = -self.bins[at].conj();
            }
        }
        if self.mode == Mode::Ma3 {
            return;
        }
        for i in REFERENCE..=PIDS_OUTER {
            for symbol in 0..BLOCK {
                let lower = self.bins[Self::at(CENTRE - i, symbol)];
                self.bins[Self::at(CENTRE + i, symbol)] += lower;
            }
        }
    }

    fn reference_bits(&self) -> [u8; BLOCK] {
        std::array::from_fn(|symbol| {
            u8::from(self.bins[Self::at(CENTRE + REFERENCE, symbol)].im > 0.0)
        })
    }

    /// Looks for the block start and for counts that follow on; returns whether it locked.
    fn find_lock(&mut self, bits: &[u8; BLOCK], outcome: &mut Outcome) -> bool {
        let Some(control) = control(bits) else {
            self.counts = [None; LOCK_COUNTS];
            if self.align_wait > 0 {
                self.align_wait -= 1;
            } else if let Some(offset) = find_offset(bits).filter(|&offset| offset != 0) {
                outcome.delay = Some((BLOCK - offset) % BLOCK);
                self.align_wait = ALIGN_WAIT;
            }
            return false;
        };
        self.counts.rotate_left(1);
        self.counts[LOCK_COUNTS - 1] = Some(control.block);
        let follows = self.counts.windows(2).all(|pair| match pair {
            [Some(earlier), Some(later)] => (earlier + 1) % BLOCKS == *later,
            _ => false,
        });
        if !follows {
            return false;
        }
        self.counts = [None; LOCK_COUNTS];
        self.state = State::Locked;
        self.noise = [0.0; 4];
        self.block = control.block;
        self.misses = 0;
        self.take(control);
        true
    }

    /// Checks the locked block's control word; returns whether the lock holds.
    fn follow(&mut self, bits: &[u8; BLOCK]) -> bool {
        match control(bits) {
            Some(control) if control.block == self.block => {
                self.misses = 0;
                self.take(control);
                true
            }
            Some(_) => false,
            None => {
                self.misses += 1;
                self.misses < LOST_BLOCKS
            }
        }
    }

    fn take(&mut self, control: Control) {
        self.control = control;
        if let Some(mode) = Mode::from_indicator(control.mode) {
            self.mode = mode;
        }
    }

    /// Equalises and demaps every partition and both PIDS subcarriers, and measures the timing
    /// drift from how the primary training turns across the subcarriers.
    fn demodulate(&mut self) {
        let mut turn = Complex::<f32>::default();
        for (index, partition) in partitions(self.mode).into_iter().enumerate() {
            let (partition_turn, measured) = self.equalise(partition);
            let noise = &mut self.noise[index];
            *noise = if *noise > 0.0 {
                *noise + (measured - *noise) * NOISE_WEIGHT
            } else {
                measured
            };
            self.demap(partition, index, self.noise[index]);
            if index < 2 {
                turn += partition_turn;
            }
            if index == Part::PrimaryUpper as usize {
                self.scope.copy_from_slice(&self.equalized);
            }
        }
        self.mer_db = mer_db(self.noise[0], self.noise[1]);
        self.p3_mer_db = mer_db(self.noise[2], self.noise[3]);
        let samples = turn.arg() * FFT as f32 / std::f32::consts::TAU;
        self.tracking = Some(samples.round() as i32);
        self.demap_pids();
    }

    /// Equalises each column into `equalized` on the channel its training and its neighbours'
    /// show; returns how the equaliser turns from one column to the next, and the noise at unit
    /// power the difference of each column's two training cells shows.
    fn equalise(&mut self, partition: Partition) -> (Complex<f32>, f64) {
        let kind = partition.kind;
        let training = kind.point(kind.training());
        let mut channel = [Complex::<f32>::default(); COLUMNS];
        let mut spread = [0.0f32; COLUMNS];
        let mut turn = Complex::<f32>::default();
        for col in 0..COLUMNS {
            let carrier = partition.carrier(col);
            let [first, second] = training_rows(col);
            let (first, second) = (
                self.bins[Self::at(carrier, first)],
                self.bins[Self::at(carrier, second)],
            );
            channel[col] = (first + second) / (training * 2.0);
            spread[col] = (first - second).norm_sqr() / 2.0;
            if col > 0 {
                turn += channel[col - 1] * channel[col].conj();
            }
        }
        let smoothed = smooth(&channel, turn);
        let mut noise = 0.0f64;
        for (col, channel) in smoothed.into_iter().enumerate() {
            let power = channel.norm_sqr() * kind.power();
            noise += f64::from(spread[col] / power.max(f32::MIN_POSITIVE));
            let gain = if channel.norm_sqr() > f32::MIN_POSITIVE {
                channel.inv()
            } else {
                Complex::default()
            };
            let carrier = partition.carrier(col);
            for symbol in 0..BLOCK {
                self.equalized[symbol * COLUMNS + col] =
                    self.bins[Self::at(carrier, symbol)] * gain;
            }
        }
        (turn, noise / COLUMNS as f64)
    }

    fn table(&self, kind: Kind) -> &Constellation {
        &self.tables[match kind {
            Kind::Qam64 => 0,
            Kind::Qam16 => 1,
            Kind::Qpsk => 2,
        }]
    }

    fn demap(&mut self, partition: Partition, index: usize, noise: f64) {
        let kind = partition.kind;
        let scale = kind.power().sqrt().recip();
        let bits = kind.bits();
        let mut llrs = [Llr(0.0); CELL_BITS];
        for cell in 0..BLOCK * COLUMNS {
            let point = self.equalized[cell] * scale;
            max_log_llrs(
                point,
                self.table(kind),
                noise.max(MIN_NOISE),
                &mut llrs[..bits],
            );
            let soft = &mut self.cells[index][cell * CELL_BITS..(cell + 1) * CELL_BITS];
            for (slot, llr) in soft.iter_mut().zip(&llrs[..bits]) {
                *slot = llr.to_fec();
            }
        }
    }

    fn demap_pids(&mut self) {
        let kind = Kind::Qam16;
        let training = kind.point(kind.training());
        let scale = kind.power().sqrt().recip();
        let table = &self.tables[1];
        for (sub, carrier) in pids_carriers(self.mode).into_iter().enumerate() {
            let [first, second] = PIDS_TRAINING;
            let sum = self.bins[Self::at(carrier, first)] + self.bins[Self::at(carrier, second)];
            let gain = if sum.norm_sqr() > f32::MIN_POSITIVE {
                training * 2.0 / sum * scale
            } else {
                Complex::default()
            };
            let mut noise = 0.0f64;
            for symbol in (0..BLOCK).filter(|symbol| !PIDS_TRAINING.contains(symbol)) {
                let point = self.bins[Self::at(carrier, symbol)] * gain;
                noise += f64::from((point - table.nearest(point)).norm_sqr());
            }
            let noise = (noise / (BLOCK - 2) as f64).max(MIN_NOISE);
            let mut llrs = [Llr(0.0); 4];
            for symbol in 0..BLOCK {
                let point = self.bins[Self::at(carrier, symbol)] * gain;
                max_log_llrs(point, table, noise, &mut llrs);
                let at = (symbol * 2 + sub) * 4;
                for (slot, llr) in self.pids[at..at + 4].iter_mut().zip(&llrs) {
                    *slot = llr.to_fec();
                }
            }
        }
    }

    /// The first `symbols` symbols of the upper primary partition's equalised data cells, at
    /// unit power.
    pub fn points(&self, symbols: usize) -> impl Iterator<Item = Complex<f32>> + '_ {
        let scale = Kind::Qam64.power().sqrt().recip();
        (0..symbols.min(BLOCK)).flat_map(move |symbol| {
            (0..COLUMNS)
                .filter(move |&col| !training_rows(col).contains(&symbol))
                .map(move |col| self.scope[symbol * COLUMNS + col] * scale)
        })
    }
}

/// The control word in `bits` when its sync bits and parity hold.
pub fn control(bits: &[u8; BLOCK]) -> Option<Control> {
    let synced = SYNC.iter().all(|&(at, bit)| bits[at] == bit);
    let even = PARITY
        .iter()
        .all(|&(from, to)| bits[from..=to].iter().fold(0, |acc, bit| acc ^ bit) == 0);
    if !synced || !even {
        return None;
    }
    let field = |range: std::ops::RangeInclusive<usize>| {
        bits[range].iter().fold(0u8, |acc, &bit| acc << 1 | bit)
    };
    Some(Control {
        block: usize::from(field(17..=19)),
        mode: field(26..=30),
        reduced_bandwidth: bits[15] == 1,
    })
}

/// The symbol at which a block's control word starts in `bits`.
fn find_offset(bits: &[u8; BLOCK]) -> Option<usize> {
    (0..BLOCK).find(|&offset| {
        let rotated: [u8; BLOCK] = std::array::from_fn(|i| bits[(offset + i) % BLOCK]);
        control(&rotated).is_some()
    })
}

/// The MER of two partitions with noise `a` and `b` at unit power.
fn mer_db(a: f64, b: f64) -> f32 {
    (-10.0 * f64::midpoint(a, b).max(MIN_NOISE).log10()) as f32
}

/// Each column's channel averaged with its `SMOOTH` neighbours on either side, each turned back
/// by `turn`, how the equaliser turns from one column to the next, so a timing offset's phase
/// slope does not cancel the average.
fn smooth(channel: &[Complex<f32>; COLUMNS], turn: Complex<f32>) -> [Complex<f32>; COLUMNS] {
    let step = if turn.norm_sqr() > f32::MIN_POSITIVE {
        (turn / turn.norm()).conj()
    } else {
        Complex::new(1.0, 0.0)
    };
    std::array::from_fn(|col| {
        let from = col.saturating_sub(SMOOTH);
        let to = (col + SMOOTH).min(COLUMNS - 1);
        let sum: Complex<f32> = (from..=to)
            .map(|neighbour| channel[neighbour] * step.powi(col as i32 - neighbour as i32))
            .sum();
        sum / (to - from + 1) as f32
    })
}

/// The control word gr-nrsc5's `sc_data_seq` sends, the other flags clear.
#[cfg(test)]
pub(super) fn word(block: usize, mode: u8) -> [u8; BLOCK] {
    let mut bits = [0u8; BLOCK];
    for &(at, bit) in &SYNC {
        bits[at] = bit;
    }
    for (i, at) in (17..=19).enumerate() {
        bits[at] = (block >> (2 - i) & 1) as u8;
    }
    for (i, at) in (26..=30).enumerate() {
        bits[at] = mode >> (4 - i) & 1;
    }
    for &(from, to) in &PARITY {
        bits[to] = bits[from..to].iter().fold(0, |acc, bit| acc ^ bit);
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_word_reads_its_count_and_mode() {
        let read = control(&word(5, 2)).expect("a control word");
        assert_eq!((read.block, read.mode), (5, 2));
        let mut broken = word(5, 2);
        broken[18] ^= 1;
        assert_eq!(control(&broken), None);
    }

    #[test]
    fn a_block_is_found_where_it_starts() {
        let sent = word(3, 1);
        let late: [u8; BLOCK] = std::array::from_fn(|i| sent[(i + BLOCK - 9) % BLOCK]);
        assert_eq!(find_offset(&late), Some(9));
        assert_eq!(find_offset(&sent), Some(0));
    }

    #[test]
    fn three_counts_in_a_row_lock() {
        let mut sync = Sync::new().expect("tables");
        let mut outcome = Outcome::default();
        assert!(!sync.find_lock(&word(6, 1), &mut outcome));
        assert!(!sync.find_lock(&word(7, 1), &mut outcome));
        assert!(sync.find_lock(&word(0, 2), &mut outcome));
        assert_eq!(
            (sync.state, sync.block, sync.mode),
            (State::Locked, 0, Mode::Ma3)
        );
    }
}
