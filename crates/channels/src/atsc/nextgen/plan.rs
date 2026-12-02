//! The symbols of one frame as its L1 signalling shapes them, built into layouts reserved up
//! front and rebuilt only when the signalling changes.

use sdrmm_modem::atsc3::{
    FftSize,
    frame::{
        LayoutBuilder, PreambleLayout, PreambleSpec, SubframeLayout, SubframeSpec, SymbolLayout,
    },
    signalling::{FrameLength, L1Basic, L1Detail, Papr, Subframe},
};

use super::{DecodeError, equalize::Grid};

/// Distinct subframe shapes one frame may use: broadcasters alternate one or two.
const MOST_SHAPES: usize = 4;
/// Subframes one frame may hold here, of the 256 A/322 allows.
const MOST_SUBFRAMES: usize = 64;

/// One subframe's symbols.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubframePlan {
    /// Which of the plan's layouts the subframe uses.
    shape: usize,
    pub fft: FftSize,
    /// Guard interval samples, excess samples included.
    pub guard: usize,
    pub grid: Grid,
    pub frequency_interleaver: bool,
    /// Data cells before this subframe's first symbol: the Preamble cells L1 leaves free,
    /// which open the first subframe.
    pub lead_cells: usize,
}

impl SubframePlan {
    #[must_use]
    pub const fn symbol_samples(&self) -> usize {
        self.fft.points() + self.guard
    }
}

pub struct Plan {
    basic: Option<L1Basic>,
    shapes: Vec<SubframeLayout>,
    used: usize,
    pub subframes: Vec<SubframePlan>,
    builder: LayoutBuilder,
}

impl Plan {
    pub fn new() -> Self {
        Self {
            basic: None,
            shapes: (0..MOST_SHAPES)
                .map(|_| SubframeLayout::reserved())
                .collect(),
            used: 0,
            subframes: Vec::with_capacity(MOST_SUBFRAMES),
            builder: LayoutBuilder::new(),
        }
    }

    /// Lays out the Preamble `spec` describes into `layout`, unless it holds it already.
    pub fn preamble(
        &mut self,
        spec: PreambleSpec,
        layout: &mut PreambleLayout,
    ) -> Result<(), DecodeError> {
        if *layout.spec() == spec {
            return Ok(());
        }
        self.builder
            .preamble(spec, layout)
            .map_err(DecodeError::Layout)
    }

    #[must_use]
    pub fn layout(&self, subframe: &SubframePlan) -> &SubframeLayout {
        &self.shapes[subframe.shape]
    }

    /// True when `basic` is the L1-Basic this plan was built from, content tag and all, so
    /// the L1-Detail it was built with still holds: a frame whose own L1-Detail fails can be
    /// read with it.
    #[must_use]
    pub fn same_basic(&self, basic: &L1Basic) -> bool {
        self.basic == Some(*basic)
    }

    /// True when `basic` and `detail` shape the frame as this plan does.
    #[must_use]
    pub fn fits(&self, basic: &L1Basic, detail: &L1Detail) -> bool {
        self.same_basic(basic)
            && detail.subframes.len() == self.subframes.len()
            && detail
                .subframes
                .iter()
                .zip(&self.subframes)
                .all(|(signalled, plan)| {
                    let (spec, shape) = describe(basic, signalled, plan.lead_cells);
                    *self.shapes[plan.shape].spec() == spec && shape.with_shape(plan.shape) == *plan
                })
    }

    /// Rebuilds the plan for `basic` and `detail` in the layouts it holds.
    pub fn build(
        &mut self,
        basic: &L1Basic,
        detail: &L1Detail,
        preamble: &PreambleLayout,
        basic_cells: usize,
    ) -> Result<(), DecodeError> {
        self.basic = None;
        self.subframes.clear();
        self.used = 0;
        if detail.subframes.len() > MOST_SUBFRAMES {
            return Err(DecodeError::Unsupported("more than 64 subframes"));
        }
        let lead = leftover_cells(preamble, basic_cells + basic.detail_cells as usize)?;
        for (index, signalled) in detail.subframes.iter().enumerate() {
            let (spec, plan) = describe(basic, signalled, if index == 0 { lead } else { 0 });
            let shape = self.shape(spec)?;
            self.subframes.push(plan.with_shape(shape));
        }
        self.basic = Some(*basic);
        Ok(())
    }

    /// The layout of `spec`, built into the next free one if no layout holds it yet.
    fn shape(&mut self, spec: SubframeSpec) -> Result<usize, DecodeError> {
        if let Some(found) = self.shapes[..self.used]
            .iter()
            .position(|layout| *layout.spec() == spec)
        {
            return Ok(found);
        }
        let layout = self
            .shapes
            .get_mut(self.used)
            .ok_or(DecodeError::Unsupported("more than 4 subframe shapes"))?;
        self.builder
            .subframe(spec, layout)
            .map_err(DecodeError::Layout)?;
        self.used += 1;
        Ok(self.used - 1)
    }
}

impl SubframePlan {
    const fn with_shape(self, shape: usize) -> Self {
        Self { shape, ..self }
    }
}

/// The layout a subframe needs and its plan, its shape not yet placed.
fn describe(
    basic: &L1Basic,
    subframe: &Subframe,
    lead_cells: usize,
) -> (SubframeSpec, SubframePlan) {
    let excess = match basic.frame_length {
        FrameLength::TimeAligned { excess_samples, .. } => usize::from(excess_samples),
        FrameLength::SymbolAligned { .. } => 0,
    };
    let waveform = subframe.waveform;
    let spec = SubframeSpec {
        fft: waveform.fft,
        pattern: waveform.pilots,
        boost: waveform.pilot_boost,
        reduction: waveform.reduced_carriers,
        tone_reservation: matches!(basic.papr, Papr::ToneReservation | Papr::Both),
        boundary_first: waveform.sbs_first,
        boundary_last: waveform.sbs_last,
        symbols: usize::from(waveform.symbols),
        null_cells: subframe.sbs_null_cells.map(usize::from),
    };
    let plan = SubframePlan {
        shape: 0,
        fft: waveform.fft,
        guard: waveform.guard.samples() + excess,
        grid: Grid {
            spacing: waveform.pilots.dx(),
            history: waveform.pilots.dy() as u32,
            guard: waveform.guard.samples(),
        },
        frequency_interleaver: subframe.frequency_interleaver,
        lead_cells,
    };
    (spec, plan)
}

/// The Preamble cells L1 leaves free; they open the first subframe. A/322 7.2.5.2 puts them
/// in the last Preamble symbol, which holds as long as L1 fills the ones before; a
/// transmitter that sends more Preamble symbols than L1 needs fills the gap with data too.
fn leftover_cells(preamble: &PreambleLayout, used: usize) -> Result<usize, DecodeError> {
    let cells = |l| preamble.symbol(l).map_or(0, SymbolLayout::cells);
    let total: usize = (0..preamble.len()).map(cells).sum();
    total.checked_sub(used).ok_or(DecodeError::Length)
}
