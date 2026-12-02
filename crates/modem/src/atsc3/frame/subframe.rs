use super::{
    LayoutError,
    numerology::{Carriers, pattern_usable},
    pilots,
    preamble::PreambleConfig,
    symbol::{Grid, SymbolKind, SymbolLayout},
};

/// The most scattered pilot phases `D_Y` a subframe cycles through.
const MOST_PHASES: usize = 4;
use crate::atsc3::{FftSize, PilotPattern};

/// The L1 fields that shape the Preamble.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PreambleSpec {
    /// From `preamble_structure` in bootstrap symbol 3.
    pub config: PreambleConfig,
    /// `L1B_num_preamble_symbols + 1`.
    pub symbols: usize,
    /// `L1B_preamble_reduced_carriers`, for every Preamble symbol after the first.
    pub reduction: u8,
    /// `L1B_papr_reduction` signals tone reservation.
    pub tone_reservation: bool,
}

/// The Preamble symbols of a frame, built once.
#[derive(Clone, Debug, PartialEq)]
pub struct PreambleLayout {
    spec: PreambleSpec,
    first: SymbolLayout,
    /// Every Preamble symbol after the first; unused with one.
    rest: SymbolLayout,
}

impl PreambleLayout {
    pub fn new(spec: PreambleSpec) -> Result<Self, LayoutError> {
        let mut layout = Self::reserved();
        LayoutBuilder::new().preamble(spec, &mut layout)?;
        Ok(layout)
    }

    /// An empty layout with room for any Preamble, for [`LayoutBuilder::preamble`].
    #[must_use]
    pub fn reserved() -> Self {
        let carriers = Carriers::minimum(PreambleConfig::ALL[0].fft);
        Self {
            spec: PreambleSpec {
                config: PreambleConfig::ALL[0],
                symbols: 0,
                reduction: 0,
                tone_reservation: false,
            },
            first: SymbolLayout::reserved(carriers),
            rest: SymbolLayout::reserved(carriers),
        }
    }

    #[must_use]
    pub const fn spec(&self) -> &PreambleSpec {
        &self.spec
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.spec.symbols
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.spec.symbols == 0
    }

    #[must_use]
    pub fn symbol(&self, l: usize) -> Option<&SymbolLayout> {
        match l {
            _ if l >= self.spec.symbols => None,
            0 => Some(&self.first),
            _ => Some(&self.rest),
        }
    }
}

fn preamble_grid(grid: &mut Grid, carriers: Carriers, dx: usize, amplitude: f32) {
    grid.reset(carriers);
    grid.comb(0, dx, amplitude);
    grid.common_continual();
}

/// The L1-Detail fields that shape one subframe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubframeSpec {
    pub fft: FftSize,
    pub pattern: PilotPattern,
    /// `L1D_scattered_pilot_boost`, 0 to 4.
    pub boost: u8,
    /// `C_red_coeff`: `L1B_first_sub_reduced_carriers` or `L1D_reduced_carriers`.
    pub reduction: u8,
    pub tone_reservation: bool,
    /// `L1D_sbs_first`.
    pub boundary_first: bool,
    /// `L1D_sbs_last`.
    pub boundary_last: bool,
    /// Data and boundary symbols: `L1D_num_ofdm_symbols + 1`.
    pub symbols: usize,
    /// `L1D_sbs_null_cells` as signalled; `None` derives it as Annex F does.
    pub null_cells: Option<usize>,
}

/// The data and boundary symbols of one subframe, built once: one boundary layout and one
/// data layout per scattered pilot phase.
#[derive(Clone, Debug, PartialEq)]
pub struct SubframeLayout {
    spec: SubframeSpec,
    boundary: SymbolLayout,
    /// One layout per scattered pilot phase; the first `phases` are in use.
    data: Vec<SymbolLayout>,
    phases: usize,
}

impl SubframeLayout {
    pub fn new(spec: SubframeSpec) -> Result<Self, LayoutError> {
        let mut layout = Self::reserved();
        LayoutBuilder::new().subframe(spec, &mut layout)?;
        Ok(layout)
    }

    /// An empty layout with room for any subframe, for [`LayoutBuilder::subframe`].
    #[must_use]
    pub fn reserved() -> Self {
        let carriers = Carriers::minimum(FftSize::K8);
        Self {
            spec: SubframeSpec {
                fft: FftSize::K8,
                pattern: PilotPattern::Sp3_2,
                boost: 0,
                reduction: 0,
                tone_reservation: false,
                boundary_first: false,
                boundary_last: false,
                symbols: 0,
                null_cells: None,
            },
            boundary: SymbolLayout::reserved(carriers),
            data: (0..MOST_PHASES)
                .map(|_| SymbolLayout::reserved(carriers))
                .collect(),
            phases: 0,
        }
    }

    #[must_use]
    pub const fn spec(&self) -> &SubframeSpec {
        &self.spec
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.spec.symbols
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.spec.symbols == 0
    }

    /// Symbol `l` of the subframe, counted from its first data or boundary symbol.
    #[must_use]
    pub fn symbol(&self, l: usize) -> Option<&SymbolLayout> {
        if l >= self.spec.symbols {
            None
        } else if self.is_boundary(l) {
            Some(&self.boundary)
        } else {
            self.data.get(l % self.phases.max(1))
        }
    }

    /// The null cells of each boundary symbol.
    #[must_use]
    pub fn null_cells(&self) -> usize {
        self.boundary.cells() - self.boundary.active_cells().len()
    }

    /// The payload cells of the whole subframe.
    #[must_use]
    pub fn cells(&self) -> usize {
        (0..self.spec.symbols)
            .filter_map(|l| self.symbol(l))
            .map(|symbol| symbol.active_cells().len())
            .sum()
    }

    fn is_boundary(&self, l: usize) -> bool {
        (l == 0 && self.spec.boundary_first)
            || (l + 1 == self.spec.symbols && self.spec.boundary_last)
    }
}

fn validate(spec: &SubframeSpec) -> Result<Carriers, LayoutError> {
    let carriers =
        Carriers::new(spec.fft, spec.reduction).ok_or(LayoutError::Reduction(spec.reduction))?;
    if !pattern_usable(spec.fft, spec.pattern) {
        return Err(LayoutError::Pattern {
            fft: spec.fft,
            pattern: spec.pattern,
        });
    }
    let boundaries = usize::from(spec.boundary_first) + usize::from(spec.boundary_last);
    if spec.symbols == 0 || spec.symbols < boundaries {
        return Err(LayoutError::Symbols(spec.symbols));
    }
    Ok(carriers)
}

fn data_grid(
    grid: &mut Grid,
    carriers: Carriers,
    pattern: PilotPattern,
    phase: usize,
    amplitude: f32,
) {
    let (dx, dy) = (pattern.dx(), pattern.dy());
    grid.reset(carriers);
    grid.comb(dx * phase, dx * dy, amplitude);
    grid.extra_continual(pattern, amplitude);
    grid.common_continual();
    grid.edges(amplitude);
}

fn boundary_grid(grid: &mut Grid, carriers: Carriers, pattern: PilotPattern, amplitude: f32) {
    grid.reset(carriers);
    grid.comb(0, pattern.dx(), amplitude);
    grid.extra_continual(pattern, amplitude);
    grid.common_continual();
    grid.edges(amplitude);
}

/// Builds Preamble and subframe layouts into layouts made by `reserved`, so a receiver that
/// meets a new configuration rebuilds them without allocating.
#[derive(Clone, Debug)]
pub struct LayoutBuilder {
    grid: Grid,
}

impl Default for LayoutBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            grid: Grid::reserved(Carriers::minimum(FftSize::K8)),
        }
    }

    /// Lays out the Preamble `spec` describes into `layout`. On an error `layout` is left
    /// with no symbols.
    pub fn preamble(
        &mut self,
        spec: PreambleSpec,
        layout: &mut PreambleLayout,
    ) -> Result<(), LayoutError> {
        layout.spec.symbols = 0;
        let config = spec.config;
        let amplitude = config.amplitude().ok_or(LayoutError::Preamble(config))?;
        if spec.symbols == 0 {
            return Err(LayoutError::Symbols(0));
        }
        let carriers = Carriers::new(config.fft, spec.reduction)
            .ok_or(LayoutError::Reduction(spec.reduction))?;
        let dx = usize::from(config.dx);
        let grid = &mut self.grid;
        preamble_grid(grid, Carriers::minimum(config.fft), dx, amplitude);
        grid.finish_into(SymbolKind::Preamble { first: true }, 0, &mut layout.first);
        if spec.symbols > 1 {
            preamble_grid(grid, carriers, dx, amplitude);
            if spec.tone_reservation {
                grid.reserve(
                    pilots::reserved_tones(config.fft, pilots::dense_tones(dx)),
                    0,
                )?;
            }
            grid.finish_into(SymbolKind::Preamble { first: false }, 0, &mut layout.rest);
        }
        layout.spec = spec;
        Ok(())
    }

    /// Lays out the subframe `spec` describes into `layout`. On an error `layout` is left
    /// with no symbols.
    pub fn subframe(
        &mut self,
        spec: SubframeSpec,
        layout: &mut SubframeLayout,
    ) -> Result<(), LayoutError> {
        layout.spec.symbols = 0;
        let carriers = validate(&spec)?;
        let amplitude = pilots::scattered_amplitude(spec.pattern, spec.boost)
            .ok_or(LayoutError::Boost(spec.boost))?;
        let dx = spec.pattern.dx();
        let phases = spec.pattern.dy();
        if layout.data.len() < phases {
            layout
                .data
                .resize_with(phases, || SymbolLayout::reserved(carriers));
        }
        let grid = &mut self.grid;
        let mut data_cells = 0;
        for (phase, out) in layout.data.iter_mut().enumerate().take(phases) {
            data_grid(grid, carriers, spec.pattern, phase, amplitude);
            data_cells = grid.data_count();
            if spec.tone_reservation {
                grid.reserve(pilots::reserved_tones(spec.fft, false), dx * phase)?;
            }
            grid.finish_into(SymbolKind::Data { phase }, 0, out);
        }
        boundary_grid(grid, carriers, spec.pattern, amplitude);
        let boundary_cells = grid.data_count();
        let derived = boundary_cells
            - boundary_active(carriers, spec.pattern, spec.boost, data_cells).min(boundary_cells);
        let nulls = spec.null_cells.unwrap_or(derived);
        if spec.tone_reservation {
            grid.reserve(pilots::reserved_tones(spec.fft, pilots::dense_tones(dx)), 0)?;
        }
        if nulls > grid.data_count() {
            return Err(LayoutError::NullCells {
                signalled: nulls,
                cells: grid.data_count(),
            });
        }
        grid.finish_into(SymbolKind::Boundary, nulls, &mut layout.boundary);
        layout.phases = phases;
        layout.spec = spec;
        Ok(())
    }
}

/// Active cells of a boundary symbol without reserved tones (A/322 Annex F.2):
/// `ceil(N_D - (N_SBS - NoC + N_D + N_CP) A_SP^2)`, which reproduces Tables F.1.1 to F.1.10.
fn boundary_active(
    carriers: Carriers,
    pattern: PilotPattern,
    boost: u8,
    data_cells: usize,
) -> usize {
    let power = pilots::scattered_power(pattern, boost).unwrap_or(1.0);
    let count = carriers.count();
    let boundary_pilots = (count - 1) / pattern.dx() + 1;
    let common = pilots::common_continual(carriers).count();
    let data = data_cells as f64;
    let excess = (boundary_pilots + data_cells + common) as f64 - count as f64;
    (data - excess * power).ceil().max(0.0) as usize
}
