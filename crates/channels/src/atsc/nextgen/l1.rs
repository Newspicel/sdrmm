//! L1 signalling out of the Preamble: L1-Basic from the first cells of the first symbol,
//! L1-Detail block deinterleaved from the cells after it (A/322 6.5 and 7.2.5.2).

use num_complex::Complex32;
use sdrmm_modem::atsc3::{
    CodeRate,
    constellation::Constellation,
    l1fec::{BASIC_BITS, L1Block, L1Codec, L1Mode, Segmentation},
    signalling::{L1Basic, L1Detail},
};

use super::DecodeError;

/// The most L1-Detail bytes `L1B_L1_Detail_size_bytes` can name.
const MAX_DETAIL_BYTES: usize = 1 << 13;
/// Subframes and PLPs per subframe a frame is read into without allocating.
const MOST_SUBFRAMES: usize = 64;
const MOST_PLPS: usize = 64;

pub struct L1Reader {
    codec: L1Codec,
    llrs: Vec<f32>,
    bits: Vec<bool>,
    bytes: Vec<u8>,
    cells: Vec<Complex32>,
    csi: Vec<f32>,
    pub detail: L1Detail,
}

impl L1Reader {
    pub fn new() -> Result<Self, DecodeError> {
        let mut detail = L1Detail::default();
        detail.reserve(MOST_SUBFRAMES, MOST_PLPS);
        Ok(Self {
            codec: L1Codec::new().ok_or(DecodeError::Tables)?,
            llrs: Vec::with_capacity(64_800),
            bits: Vec::with_capacity(8 * MAX_DETAIL_BYTES),
            bytes: Vec::with_capacity(MAX_DETAIL_BYTES),
            cells: Vec::with_capacity(8 * 27_649),
            csi: Vec::with_capacity(8 * 27_649),
            detail,
        })
    }

    /// The cells L1-Basic takes at the start of the first Preamble symbol.
    #[must_use]
    pub fn basic_cells(mode: L1Mode) -> usize {
        L1Block::basic(mode).cells()
    }

    /// Decodes L1-Basic from the frame order cells of the first Preamble symbol.
    pub fn basic(
        &mut self,
        mode: L1Mode,
        cells: &[Complex32],
        csi: &[f32],
    ) -> Result<L1Basic, DecodeError> {
        let block = L1Block::basic(mode);
        let used = block.cells();
        let (Some(cells), Some(csi)) = (cells.get(..used), csi.get(..used)) else {
            return Err(DecodeError::Length);
        };
        demap(mode, cells, csi, &mut self.llrs);
        self.bits.clear();
        self.bits.resize(BASIC_BITS, false);
        self.codec
            .decode(&block, &self.llrs, &[], &mut self.bits)
            .map_err(DecodeError::L1Fec)?;
        pack(&self.bits, &mut self.bytes);
        L1Basic::parse(&self.bytes).map_err(DecodeError::Signalling)
    }

    /// Decodes L1-Detail from the Preamble cells after L1-Basic, in frame order across every
    /// Preamble symbol, into [`Self::detail`].
    pub fn detail(
        &mut self,
        basic: &L1Basic,
        cells: &[Complex32],
        csi: &[f32],
    ) -> Result<(), DecodeError> {
        let mode = L1Mode::from_signalled(basic.detail_fec_mode.saturating_sub(1))
            .ok_or(DecodeError::Unsupported("L1-Detail FEC type"))?;
        let segments = Segmentation::new(mode, usize::from(basic.detail_bytes))
            .ok_or(DecodeError::Unsupported("L1-Detail size"))?;
        let total = basic.detail_cells as usize;
        if total < segments.cells() || cells.len() < total || csi.len() < total {
            return Err(DecodeError::Length);
        }
        self.deinterleave(
            usize::from(basic.preamble_symbols),
            &cells[..total],
            &csi[..total],
        );
        let block = segments.block();
        let width = block.cells();
        self.bits.clear();
        let mut signalling = [false; 8 * 2_048];
        for index in 0..segments.blocks {
            let span = index * width..(index + 1) * width;
            demap(
                mode,
                &self.cells[span.clone()],
                &self.csi[span],
                &mut self.llrs,
            );
            let out = signalling
                .get_mut(..block.signalling())
                .ok_or(DecodeError::Length)?;
            self.codec
                .decode(&block, &self.llrs, &[], out)
                .map_err(DecodeError::L1Fec)?;
            self.bits.extend_from_slice(out);
        }
        self.bits.truncate(8 * usize::from(basic.detail_bytes));
        pack(&self.bits, &mut self.bytes);
        self.detail
            .read(&self.bytes, basic)
            .map_err(DecodeError::Signalling)
    }

    /// Undoes the L1-Detail block interleaver: `L_c` columns of the Preamble symbols, written
    /// by rows and read by columns, the tail past `L_r × L_c` left in place.
    fn deinterleave(&mut self, columns: usize, cells: &[Complex32], csi: &[f32]) {
        let columns = columns.max(1);
        let rows = cells.len() / columns;
        self.cells.clear();
        self.cells.extend_from_slice(cells);
        self.csi.clear();
        self.csi.extend_from_slice(csi);
        for row in 0..rows {
            for column in 0..columns {
                let written = row * columns + column;
                let read = column * rows + row;
                self.cells[written] = cells[read];
                self.csi[written] = csi[read];
            }
        }
    }
}

fn demap(mode: L1Mode, cells: &[Complex32], csi: &[f32], llrs: &mut Vec<f32>) {
    let constellation = Constellation::shared(
        mode.modulation(),
        mode.constellation_rate().unwrap_or(CodeRate::R2_15),
    );
    let width = mode.bits();
    llrs.clear();
    for (&cell, &precision) in cells.iter().zip(csi) {
        llrs.extend_from_slice(&constellation.soft(cell, precision)[..width]);
    }
}

fn pack(bits: &[bool], bytes: &mut Vec<u8>) {
    bytes.clear();
    bytes.extend(bits.chunks(8).map(|byte| {
        byte.iter()
            .fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit))
    }));
}
