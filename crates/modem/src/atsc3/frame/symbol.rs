use std::ops::Range;

use num_complex::Complex32;

use super::{LayoutError, numerology::Carriers, pilots, reference::ReferenceSequence};
use crate::atsc3::PilotPattern;

/// What a symbol is, which fixes its pilots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    /// A Preamble symbol; the first one has the fewest carriers and no reserved tones.
    Preamble { first: bool },
    /// A subframe boundary symbol.
    Boundary,
    /// A data symbol whose scattered pilots sit at `phase = l mod D_Y`.
    Data { phase: usize },
}

/// A pilot cell: its relative carrier and the value sent on it, boost included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pilot {
    pub carrier: u32,
    pub value: Complex32,
}

/// Where one symbol's pilots, reserved tones and data cells sit, as relative carriers in
/// ascending order. The data carriers are the cells the frequency interleaver works on; in a
/// boundary symbol the cells outside [`SymbolLayout::active_cells`] are null cells.
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolLayout {
    kind: SymbolKind,
    carriers: Carriers,
    pilots: Vec<Pilot>,
    data: Vec<u32>,
    reserved: Vec<u32>,
    active: Range<usize>,
}

/// Pilots a symbol of [`MOST_CARRIERS`] can hold: a comb every third carrier, the continual
/// pilots and the edges.
const MOST_PILOTS: usize = MOST_CARRIERS / 3 + 1_024;
/// More reserved tones than Tables G.1.2 and G.1.3 list for any FFT size.
const MOST_RESERVED: usize = 512;
/// The carriers of an unreduced 32K symbol, the most any symbol has.
pub(super) const MOST_CARRIERS: usize = 27_649;

impl SymbolLayout {
    /// An empty layout with room for any symbol, so rebuilding it never allocates.
    pub(super) fn reserved(carriers: Carriers) -> Self {
        Self {
            kind: SymbolKind::Boundary,
            carriers,
            pilots: Vec::with_capacity(MOST_PILOTS),
            data: Vec::with_capacity(MOST_CARRIERS),
            reserved: Vec::with_capacity(MOST_RESERVED),
            active: 0..0,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> SymbolKind {
        self.kind
    }

    #[must_use]
    pub const fn carriers(&self) -> Carriers {
        self.carriers
    }

    #[must_use]
    pub fn pilots(&self) -> &[Pilot] {
        &self.pilots
    }

    #[must_use]
    pub fn data_carriers(&self) -> &[u32] {
        &self.data
    }

    #[must_use]
    pub fn reserved_carriers(&self) -> &[u32] {
        &self.reserved
    }

    /// Data cells, null cells included: `N_data` of the frequency interleaver.
    #[must_use]
    pub fn cells(&self) -> usize {
        self.data.len()
    }

    /// The data cells, in frame order, that carry payload; the rest are null cells.
    #[must_use]
    pub fn active_cells(&self) -> Range<usize> {
        self.active.clone()
    }

    /// Copies the data cells out of an FFT output with DC in bin 0, in carrier order.
    pub fn gather(
        &self,
        spectrum: &[Complex32],
        cells: &mut [Complex32],
    ) -> Result<(), LayoutError> {
        self.check(spectrum.len(), cells.len())?;
        for (cell, &k) in cells.iter_mut().zip(&self.data) {
            *cell = spectrum[self.carriers.bin(k as usize)];
        }
        Ok(())
    }

    /// [`SymbolLayout::gather`] with a channel state lane that travels with every cell.
    pub fn gather_with_csi(
        &self,
        spectrum: &[Complex32],
        state: &[f32],
        cells: &mut [Complex32],
        csi: &mut [f32],
    ) -> Result<(), LayoutError> {
        self.check(spectrum.len(), cells.len())?;
        self.check(state.len(), csi.len())?;
        for ((cell, weight), &k) in cells.iter_mut().zip(csi.iter_mut()).zip(&self.data) {
            let bin = self.carriers.bin(k as usize);
            *cell = spectrum[bin];
            *weight = state[bin];
        }
        Ok(())
    }

    /// Writes pilots and data cells into an FFT input with DC in bin 0; every other bin,
    /// reserved tones included, is zero.
    pub fn scatter(
        &self,
        cells: &[Complex32],
        spectrum: &mut [Complex32],
    ) -> Result<(), LayoutError> {
        self.check(spectrum.len(), cells.len())?;
        spectrum.fill(Complex32::ZERO);
        for pilot in &self.pilots {
            spectrum[self.carriers.bin(pilot.carrier as usize)] = pilot.value;
        }
        for (&cell, &k) in cells.iter().zip(&self.data) {
            spectrum[self.carriers.bin(k as usize)] = cell;
        }
        Ok(())
    }

    fn check(&self, bins: usize, cells: usize) -> Result<(), LayoutError> {
        let points = self.carriers.fft().points();
        if bins != points {
            return Err(LayoutError::Length {
                expected: points,
                got: bins,
            });
        }
        if cells != self.data.len() {
            return Err(LayoutError::Length {
                expected: self.data.len(),
                got: cells,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cell {
    Data,
    Pilot(f32),
    Reserved,
}

/// One symbol under construction. A carrier keeps the first role it gets.
#[derive(Clone, Debug)]
pub(super) struct Grid {
    carriers: Carriers,
    cells: Vec<Cell>,
}

impl Grid {
    /// A grid with room for any symbol, so [`Self::reset`] never allocates.
    pub(super) fn reserved(carriers: Carriers) -> Self {
        Self {
            carriers,
            cells: Vec::with_capacity(MOST_CARRIERS),
        }
    }

    /// Starts a symbol of `carriers` afresh, every carrier data.
    pub(super) fn reset(&mut self, carriers: Carriers) {
        self.carriers = carriers;
        self.cells.clear();
        self.cells.resize(carriers.count(), Cell::Data);
    }

    fn pilot(&mut self, k: usize, amplitude: f32) {
        if self.cells[k] == Cell::Data {
            self.cells[k] = Cell::Pilot(amplitude);
        }
    }

    /// Pilots on every carrier `k` with `k mod step = start`.
    pub(super) fn comb(&mut self, start: usize, step: usize, amplitude: f32) {
        for k in (start..self.cells.len()).step_by(step) {
            self.pilot(k, amplitude);
        }
    }

    /// Edge pilots on the outermost carriers (A/322 8.1.5).
    pub(super) fn edges(&mut self, amplitude: f32) {
        let last = self.cells.len() - 1;
        self.pilot(0, amplitude);
        self.pilot(last, amplitude);
    }

    pub(super) fn common_continual(&mut self) {
        let amplitude = pilots::continual_amplitude();
        for k in pilots::common_continual(self.carriers) {
            self.pilot(k, amplitude);
        }
    }

    pub(super) fn extra_continual(&mut self, pattern: PilotPattern, amplitude: f32) {
        for k in pilots::extra_continual(self.carriers, pattern) {
            self.pilot(k, amplitude);
        }
    }

    /// Reserves tones given as absolute carriers, moved up by `shift` (A/322 8.4.1).
    pub(super) fn reserve(&mut self, tones: &[u16], shift: usize) -> Result<(), LayoutError> {
        for &tone in tones {
            let carrier = usize::from(tone) + shift;
            let k = self
                .carriers
                .relative(carrier)
                .ok_or(LayoutError::ReservedTone { carrier })?;
            if self.cells[k] != Cell::Data {
                return Err(LayoutError::ReservedTone { carrier });
            }
            self.cells[k] = Cell::Reserved;
        }
        Ok(())
    }

    pub(super) fn data_count(&self) -> usize {
        self.cells
            .iter()
            .filter(|&&cell| cell == Cell::Data)
            .count()
    }

    /// Writes the layout into `out`, keeping its storage, with `nulls` null cells split as
    /// Figure 7.14 places them: the lower half rounded down, the upper half rounded up.
    pub(super) fn finish_into(&self, kind: SymbolKind, nulls: usize, out: &mut SymbolLayout) {
        out.pilots.clear();
        out.data.clear();
        out.reserved.clear();
        for ((k, cell), r) in self.cells.iter().enumerate().zip(ReferenceSequence::new()) {
            let carrier = k as u32;
            match *cell {
                Cell::Data => out.data.push(carrier),
                Cell::Reserved => out.reserved.push(carrier),
                Cell::Pilot(amplitude) => out.pilots.push(Pilot {
                    carrier,
                    value: Complex32::new(if r { -amplitude } else { amplitude }, 0.0),
                }),
            }
        }
        let nulls = nulls.min(out.data.len());
        out.active = nulls / 2..out.data.len() - nulls.div_ceil(2);
        out.kind = kind;
        out.carriers = self.carriers;
    }
}
