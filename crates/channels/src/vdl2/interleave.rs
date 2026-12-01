use sdrmm_dsp::ReedSolomon;

const ROW_DATA_OCTETS: usize = 249;
const ROW_OCTETS: usize = 255;
const NPAR: usize = 6;
const PRIMITIVE: u16 = 0x187;
const FIRST_ROOT: u8 = 120;
const MAX_TL_BITS: usize = 131_071;
const SOFT_ERASURES: usize = 2;
const DOUBTFUL_RESIDUAL: f32 = 0.20;

pub fn vdl2_rs() -> ReedSolomon {
    ReedSolomon::new(PRIMITIVE, FIRST_ROOT, NPAR)
}

fn checks_for(n: usize) -> usize {
    match n {
        0..=2 => 0,
        3..=30 => 2,
        31..=67 => 4,
        _ => NPAR,
    }
}

/// How a transmission of some length fills the interleaver's rows.
#[derive(Clone, Copy)]
pub struct Layout {
    octets: usize,
    pub total_tx_bits: usize,
}

impl Layout {
    fn rows(self) -> usize {
        self.octets.div_ceil(ROW_DATA_OCTETS)
    }

    /// The data octets row `row` carries: every row is full but the last.
    fn data(self, row: usize) -> usize {
        self.octets
            .saturating_sub(row * ROW_DATA_OCTETS)
            .min(ROW_DATA_OCTETS)
    }

    fn checks(self, row: usize) -> usize {
        checks_for(self.data(row))
    }

    fn transmitted(self, row: usize, col: usize) -> bool {
        col < self.data(row) || (ROW_DATA_OCTETS..ROW_DATA_OCTETS + self.checks(row)).contains(&col)
    }
}

pub fn layout(tl_bits: usize) -> Option<Layout> {
    if tl_bits == 0 || tl_bits > MAX_TL_BITS {
        return None;
    }
    let mut layout = Layout {
        octets: tl_bits.div_ceil(8),
        total_tx_bits: 0,
    };
    layout.total_tx_bits = (0..layout.rows())
        .map(|row| (layout.data(row) + layout.checks(row)) * 8)
        .sum();
    Some(layout)
}

fn octet_of(bits: &[u8]) -> u8 {
    bits.iter().enumerate().fold(0u8, |b, (i, &v)| b | (v << i))
}

#[cfg(test)]
pub(super) fn bits_to_octets(bits: &[u8]) -> Vec<u8> {
    bits.chunks(8).map(octet_of).collect()
}

fn bits_of(octets: &[u8], nbits: usize) -> impl Iterator<Item = u8> + '_ {
    octets
        .iter()
        .flat_map(|&o| (0..8).map(move |i| (o >> i) & 1))
        .take(nbits)
}

#[cfg(test)]
pub fn interleave(data_bits: &[u8], rs: &ReedSolomon) -> Option<Vec<u8>> {
    let lay = layout(data_bits.len())?;
    let octets = bits_to_octets(data_bits);
    let mut grid: Vec<Vec<u8>> = Vec::with_capacity(lay.rows());
    let mut off = 0;
    for n in (0..lay.rows()).map(|row| lay.data(row)) {
        let mut row = vec![0u8; ROW_DATA_OCTETS];
        row[..n].copy_from_slice(&octets[off..off + n]);
        off += n;
        let mut coded = Vec::with_capacity(ROW_OCTETS);
        rs.encode(&row, &mut coded);
        grid.push(coded);
    }
    let mut out_octets = Vec::new();
    for col in 0..ROW_OCTETS {
        for (r, row) in grid.iter().enumerate() {
            if lay.transmitted(r, col) {
                out_octets.push(row[col]);
            }
        }
    }
    Some(bits_of(&out_octets, out_octets.len() * 8).collect())
}

#[cfg(test)]
pub fn deinterleave(tx_bits: &[u8], tl_bits: usize, rs: &ReedSolomon) -> Option<(Vec<u8>, usize)> {
    let mut scratch = Scratch::default();
    let read = Read {
        tx_bits,
        sym_conf: &[],
        bit_offset: 0,
        tl_bits,
    };
    deinterleave_soft(&read, rs, Erasures::Doubtful, &mut scratch)
        .map(|fixed| (scratch.bits().to_vec(), fixed.corrected))
}

/// What a burst is deinterleaved in, kept from one burst to the next so none allocates.
#[derive(Default)]
pub struct Scratch {
    octets: Vec<u8>,
    confidence: Vec<f32>,
    grid: Vec<[u8; ROW_OCTETS]>,
    certainty: Vec<[f32; ROW_OCTETS]>,
    data: Vec<u8>,
    bits: Vec<u8>,
    ranked: Vec<usize>,
}

impl Scratch {
    /// Scratch with room for a transmission of `tl_bits`, so none that long grows it.
    pub fn holding(tl_bits: usize) -> Self {
        let Some(layout) = layout(tl_bits) else {
            return Self::default();
        };
        let sent = layout.total_tx_bits / 8;
        Self {
            octets: Vec::with_capacity(sent),
            confidence: Vec::with_capacity(sent),
            grid: Vec::with_capacity(layout.rows()),
            certainty: Vec::with_capacity(layout.rows()),
            data: Vec::with_capacity(layout.octets),
            bits: Vec::with_capacity(tl_bits),
            ranked: Vec::with_capacity(ROW_OCTETS),
        }
    }

    /// The data bits of the burst last deinterleaved.
    pub fn bits(&self) -> &[u8] {
        &self.bits
    }
}

/// How uncertain each sent octet is: the largest residual among the symbols that carry it.
fn octet_confidence(octet_count: usize, read: &Read<'_>, out: &mut Vec<f32>) {
    out.clear();
    out.extend((0..octet_count).map(|o| {
        let first_sym = (read.bit_offset + o * 8) / 3;
        let last_sym = (read.bit_offset + o * 8 + 7) / 3;
        (first_sym..=last_sym)
            .map(|s| read.sym_conf.get(s).copied().unwrap_or(0.0))
            .fold(0.0f32, f32::max)
    }));
}

#[derive(Clone, Copy)]
pub enum Erasures {
    Doubtful,
    Least(usize),
}

/// What mending a burst took.
#[derive(Clone, Copy)]
pub struct Fixed {
    pub corrected: usize,
    pub soft_assisted: bool,
}

/// The columns to erase in a row sent with `checks` check octets: the checks left out, then
/// the first `extra` of `ranked`. Together they never pass the code's `NPAR`.
fn erased(checks: usize, ranked: &[usize], extra: usize) -> ([usize; NPAR], usize) {
    let mut columns = [0; NPAR];
    let unsent = ROW_DATA_OCTETS + checks..ROW_OCTETS;
    let mut count = 0;
    for column in unsent.chain(ranked.iter().take(extra).copied()).take(NPAR) {
        columns[count] = column;
        count += 1;
    }
    (columns, count)
}

fn correct_row(
    row: &mut [u8],
    confidence: &[f32],
    (data, checks): (usize, usize),
    rs: &ReedSolomon,
    erasures: Erasures,
    ranked: &mut Vec<usize>,
) -> Option<Fixed> {
    let unsent = NPAR - checks;
    let budget = NPAR.saturating_sub(unsent);
    ranked.clear();
    ranked.extend(
        (0..ROW_OCTETS).filter(|&col| {
            col < data || (ROW_DATA_OCTETS..ROW_DATA_OCTETS + checks).contains(&col)
        }),
    );
    ranked.sort_unstable_by(|&a, &b| confidence[b].total_cmp(&confidence[a]).then(a.cmp(&b)));
    let mend = |row: &mut [u8], extra: usize, soft_assisted: bool| {
        let (columns, count) = erased(checks, ranked, extra);
        let fixed = rs.decode_with_erasures(row, &columns[..count])?;
        Some(Fixed {
            corrected: (fixed as usize).saturating_sub(unsent),
            soft_assisted,
        })
    };
    if let Erasures::Least(count) = erasures
        && count + 2 <= budget
        && ranked.len() >= count
    {
        return mend(row, count, true);
    }
    for extra in [0usize, SOFT_ERASURES] {
        if extra > budget {
            break;
        }
        let doubtful = ranked.len() >= extra
            && ranked
                .iter()
                .take(extra)
                .all(|&p| confidence[p] >= DOUBTFUL_RESIDUAL);
        if !doubtful {
            break;
        }
        if let Some(fixed) = mend(row, extra, extra > 0) {
            return Some(fixed);
        }
    }
    None
}

/// A burst as it was read: its sent bits after the header, how far each symbol sat from its
/// point, the bit the first of them is in the burst, and the length its header gives.
pub struct Read<'a> {
    pub tx_bits: &'a [u8],
    pub sym_conf: &'a [f32],
    pub bit_offset: usize,
    pub tl_bits: usize,
}

/// Deinterleaves and mends a burst into `scratch`, whose [`Scratch::bits`] then hold its data.
pub fn deinterleave_soft(
    read: &Read<'_>,
    rs: &ReedSolomon,
    erasures: Erasures,
    scratch: &mut Scratch,
) -> Option<Fixed> {
    let lay = layout(read.tl_bits)?;
    let sent = read.tx_bits.get(..lay.total_tx_bits)?;
    scratch.octets.clear();
    scratch.octets.extend(sent.chunks(8).map(octet_of));
    octet_confidence(scratch.octets.len(), read, &mut scratch.confidence);
    let row_count = lay.rows();
    scratch.grid.clear();
    scratch.grid.resize(row_count, [0u8; ROW_OCTETS]);
    scratch.certainty.clear();
    scratch.certainty.resize(row_count, [0.0f32; ROW_OCTETS]);
    let mut it = scratch.octets.iter().zip(&scratch.confidence);
    for col in 0..ROW_OCTETS {
        for r in 0..row_count {
            if lay.transmitted(r, col) {
                let (&o, &cf) = it.next()?;
                scratch.grid[r][col] = o;
                scratch.certainty[r][col] = cf;
            }
        }
    }
    let mut fixed = Fixed {
        corrected: 0,
        soft_assisted: false,
    };
    scratch.data.clear();
    for (r, row) in scratch.grid.iter_mut().enumerate() {
        let shape = (lay.data(r), lay.checks(r));
        if shape.1 > 0 {
            let certainty = &scratch.certainty[r];
            let row_fix = correct_row(row, certainty, shape, rs, erasures, &mut scratch.ranked)?;
            fixed.corrected += row_fix.corrected;
            fixed.soft_assisted |= row_fix.soft_assisted;
        }
        scratch.data.extend_from_slice(&row[..shape.0]);
    }
    scratch.bits.clear();
    scratch.bits.extend(bits_of(&scratch.data, read.tl_bits));
    Some(fixed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_bits(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s & 1) as u8
            })
            .collect()
    }

    #[test]
    fn roundtrip_various_lengths() {
        let rs = vdl2_rs();
        for tl in [10usize, 100, 600, 1500, 1992, 1993, 5000, 8000] {
            let data = pattern_bits(tl, tl as u64 + 1);
            let tx = interleave(&data, &rs).unwrap();
            let lay = layout(tl).unwrap();
            assert_eq!(tx.len(), lay.total_tx_bits, "tl={tl}");
            let (back, fixed) = deinterleave(&tx, tl, &rs).expect("roundtrip");
            assert_eq!(back, data, "tl={tl}");
            assert_eq!(fixed, 0);
        }
    }

    #[test]
    fn corrects_octet_errors() {
        let rs = vdl2_rs();
        let data = pattern_bits(5000, 99);
        let mut tx = interleave(&data, &rs).unwrap();
        for b in &mut tx[1000..1008] {
            *b ^= 1;
        }
        let (back, fixed) = deinterleave(&tx, 5000, &rs).expect("must correct");
        assert_eq!(back, data);
        assert!(fixed >= 1);
    }

    #[test]
    fn shortening_rules() {
        let checks = |tl_bits| layout(tl_bits).unwrap().checks(0);
        assert_eq!(checks(16), 0);
        assert_eq!(checks(17), 2);
        assert_eq!(checks(30 * 8), 2);
        assert_eq!(checks(31 * 8), 4);
        assert_eq!(checks(67 * 8), 4);
        assert_eq!(checks(68 * 8), 6);
        let l = layout(1992 + 24).unwrap();
        assert_eq!((l.rows(), l.data(0), l.data(1)), (2, 249, 3));
        assert_eq!((l.checks(0), l.checks(1)), (6, 2));
    }
}
