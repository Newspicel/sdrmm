//! The symbol loop: each Preamble or data symbol cut from the stream, transformed,
//! equalized and put into frame order.

use num_complex::Complex32;
use sdrmm_modem::{
    atsc3::{FftSize, bootstrap::PreambleStructure, frame::SymbolLayout, signalling::L1Basic},
    dvb::PACKET,
};

use super::{
    Buffers, DecodeError, Equalizer, Grid, Receiver, SEARCH_LEAD, Size, State, Stream, backoff,
    basic_mode, l1::L1Reader, preamble_spec, size_index,
};

impl Receiver {
    pub(super) fn preamble_symbol(
        &mut self,
        next: u64,
        structure: PreambleStructure,
        symbol: usize,
    ) -> Result<bool, DecodeError> {
        let config = structure.config;
        let guard = config.guard.samples();
        let size = &mut self.sizes[size_index(config.fft)];
        if !transform(
            &self.stream,
            size,
            &mut self.buffers.window,
            next,
            config.fft,
            guard,
        ) {
            return Ok(false);
        }
        if symbol == 0 {
            self.plan
                .preamble(preamble_spec(structure, None), &mut self.first_symbol)?;
        }
        let layouts = if symbol == 0 {
            &self.first_symbol
        } else {
            &self.preamble
        };
        let layout = layouts.symbol(symbol).ok_or(DecodeError::Length)?;
        let grid = Grid {
            spacing: usize::from(config.dx),
            history: 1,
            guard,
        };
        let cells = demodulate(
            &mut self.equalizer,
            &mut self.buffers,
            size,
            layout,
            grid,
            Some(symbol),
        )?;
        let buffers = &mut self.buffers;
        buffers.preamble.extend_from_slice(&buffers.cells[..cells]);
        buffers
            .preamble_csi
            .extend_from_slice(&buffers.csi[..cells]);
        if symbol == 0 {
            self.read_basic(structure)?;
        }
        let basic = self.basic.ok_or(DecodeError::Length)?;
        let next = next + (config.fft.points() + guard) as u64;
        if symbol + 1 < usize::from(basic.preamble_symbols) {
            self.state = State::Preamble {
                next,
                structure,
                symbol: symbol + 1,
            };
            return Ok(true);
        }
        self.read_detail(next, structure, basic)?;
        Ok(true)
    }

    fn read_basic(&mut self, structure: PreambleStructure) -> Result<(), DecodeError> {
        let basic = self.l1.basic(
            basic_mode(structure)?,
            &self.buffers.preamble,
            &self.buffers.preamble_csi,
        )?;
        self.basic = Some(basic);
        self.plan
            .preamble(preamble_spec(structure, Some(&basic)), &mut self.preamble)
    }

    fn read_detail(
        &mut self,
        next: u64,
        structure: PreambleStructure,
        basic: L1Basic,
    ) -> Result<(), DecodeError> {
        let basic_cells = L1Reader::basic_cells(basic_mode(structure)?);
        let buffers = &self.buffers;
        let read = self.l1.detail(
            &basic,
            buffers
                .preamble
                .get(basic_cells..)
                .ok_or(DecodeError::Length)?,
            buffers
                .preamble_csi
                .get(basic_cells..)
                .ok_or(DecodeError::Length)?,
        );
        match read {
            Ok(()) => {}
            Err(error @ DecodeError::L1Fec(_)) if self.plan.same_basic(&basic) => {
                self.errors = self.errors.wrapping_add(1);
                self.last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
        if !self.plan.fits(&basic, &self.l1.detail) {
            self.plan
                .build(&basic, &self.l1.detail, &self.preamble, basic_cells)?;
        }
        let lead = self
            .plan
            .subframes
            .first()
            .map_or(0, |subframe| subframe.lead_cells);
        self.plp.frame(&self.l1.detail)?;
        let from = self.buffers.preamble.len() - lead;
        self.plp.cells(
            0,
            0,
            &self.buffers.preamble[from..],
            &self.buffers.preamble_csi[from..],
        )?;
        self.locked = true;
        self.frames = self.frames.wrapping_add(1);
        self.state = State::Subframe {
            next,
            subframe: 0,
            symbol: 0,
            cell: lead,
        };
        Ok(())
    }

    pub(super) fn data_symbol(
        &mut self,
        next: u64,
        subframe: usize,
        symbol: usize,
        cell: usize,
        packets: &mut Vec<[u8; PACKET]>,
    ) -> Result<bool, DecodeError> {
        let preamble_symbols = self
            .basic
            .map_or(0, |basic| usize::from(basic.preamble_symbols));
        let plan = &self.plan;
        let part = *plan.subframes.get(subframe).ok_or(DecodeError::Length)?;
        let shape = plan.layout(&part);
        let size = &mut self.sizes[size_index(part.fft)];
        if !transform(
            &self.stream,
            size,
            &mut self.buffers.window,
            next,
            part.fft,
            part.guard,
        ) {
            return Ok(false);
        }
        let layout = shape.symbol(symbol).ok_or(DecodeError::Length)?;
        let index = if subframe == 0 {
            preamble_symbols + symbol
        } else {
            symbol
        };
        demodulate(
            &mut self.equalizer,
            &mut self.buffers,
            size,
            layout,
            part.grid,
            part.frequency_interleaver.then_some(index),
        )?;
        let active = layout.active_cells();
        let count = active.len();
        self.plp.cells(
            subframe,
            cell,
            &self.buffers.cells[active.clone()],
            &self.buffers.csi[active],
        )?;
        self.plp.drain(packets);
        let next = next + part.symbol_samples() as u64;
        if symbol + 1 < shape.len() {
            self.state = State::Subframe {
                next,
                subframe,
                symbol: symbol + 1,
                cell: cell + count,
            };
        } else if subframe + 1 < plan.subframes.len() {
            self.plp.end_subframe(subframe)?;
            self.state = State::Subframe {
                next,
                subframe: subframe + 1,
                symbol: 0,
                cell: 0,
            };
        } else {
            self.plp.end_subframe(subframe)?;
            self.plp.drain(packets);
            self.search.reset(next.saturating_sub(SEARCH_LEAD));
            self.state = State::Search;
        }
        Ok(true)
    }
}

/// Transforms the symbol whose guard interval starts at `next`; false while its samples
/// have not all arrived.
fn transform(
    stream: &Stream,
    size: &mut Size,
    window: &mut [Complex32],
    next: u64,
    fft: FftSize,
    guard: usize,
) -> bool {
    let window = &mut window[..fft.points()];
    let opens = next + (guard - backoff(guard)) as u64;
    if !stream.window(opens, window) {
        return false;
    }
    size.transform.process(window);
    true
}

/// Equalizes the transformed symbol and puts its cells in frame order, undoing the
/// frequency interleaver of symbol `interleaved` if there is one. Returns the cell count.
fn demodulate(
    equalizer: &mut Equalizer,
    buffers: &mut Buffers,
    size: &Size,
    layout: &SymbolLayout,
    grid: Grid,
    interleaved: Option<usize>,
) -> Result<usize, DecodeError> {
    let count = layout.cells();
    let points = layout.carriers().fft().points();
    equalizer
        .equalize(
            &buffers.window[..points],
            layout,
            grid,
            &mut buffers.carriers[..count],
            &mut buffers.carrier_csi[..count],
        )
        .map_err(DecodeError::Layout)?;
    if let Some(symbol) = interleaved {
        size.interleaver
            .deinterleave_with_csi(
                symbol,
                &buffers.carriers[..count],
                &buffers.carrier_csi[..count],
                &mut buffers.cells[..count],
                &mut buffers.csi[..count],
            )
            .map_err(DecodeError::Interleave)?;
    } else {
        buffers.cells[..count].copy_from_slice(&buffers.carriers[..count]);
        buffers.csi[..count].copy_from_slice(&buffers.carrier_csi[..count]);
    }
    Ok(count)
}
