use num_complex::Complex;
use sdrmm_wire::{ArrayGeometry, ArrayTuningMode, Coherence, SurfaceFrame};

use super::{
    ArrayBlock, ArrayCtx, CalView, CorrectionView, LaneBuffer, OutputSlots, OutputTally, Pose,
    ProcessorOutput, Reading,
};

pub(crate) struct Bench {
    pub(crate) node: String,
    pub(crate) rate: f64,
    pub(crate) center_hz: f64,
    pub(crate) centers: Vec<f64>,
    pub(crate) geometry: ArrayGeometry,
    pub(crate) max_block: usize,
    positions: Vec<[f64; 3]>,
}

impl Bench {
    pub(crate) fn spread(node: &str, rate: f64, offsets: &[f64], max_block: usize) -> Self {
        let center_hz = 100e6;
        let geometry = ArrayGeometry::default();
        let positions = geometry.positions(offsets.len()).unwrap_or_default();
        Self {
            node: node.to_owned(),
            rate,
            center_hz,
            centers: offsets.iter().map(|offset| center_hz + offset).collect(),
            geometry,
            max_block,
            positions,
        }
    }

    pub(crate) fn together(node: &str, lanes: usize, rate: f64, max_block: usize) -> Self {
        Self::spread(node, rate, &vec![0.0; lanes], max_block)
    }

    pub(crate) fn with_geometry(mut self, geometry: ArrayGeometry) -> Self {
        self.positions = geometry.positions(self.centers.len()).unwrap_or_default();
        self.geometry = geometry;
        self
    }

    pub(crate) fn ctx(&self) -> ArrayCtx<'_> {
        ArrayCtx {
            node: &self.node,
            lanes: self.centers.len(),
            sample_rate: self.rate,
            center_hz: self.center_hz,
            lane_centers_hz: &self.centers,
            geometry: &self.geometry,
            positions_m: &self.positions,
            manifold: None,
            tier: Coherence::PhaseCoherent,
            tuning: ArrayTuningMode::Together,
            max_block: self.max_block,
        }
    }
}

pub(crate) fn block<'a>(lanes: &'a [&'a [Complex<f32>]], unix_ns: u64) -> ArrayBlock<'a> {
    ArrayBlock {
        lanes,
        corrected: true,
        correction: CorrectionView::identity(),
        first_index: 0,
        unix_ns,
        generation: 0,
        gap_before: false,
        centers_hz: &[],
        cal: CalView::default(),
        pose: Pose::default(),
    }
}

/// Every seed gets its own stream: `complex_noise` gives an even seed the stream of the odd
/// one after it.
pub(crate) fn noise(len: usize, seed: u32) -> Vec<Complex<f32>> {
    sdrmm_modem_test_support::noise::complex_noise(2 * seed + 1, 0.5, len)
}

/// The built-in descriptor of `type_id`.
pub(crate) fn descriptor(type_id: &str) -> Option<super::Descriptor> {
    crate::descriptor(type_id)
}

/// `params` built as the registry builds them.
pub(crate) fn create(
    ctx: &ArrayCtx<'_>,
    params: &super::Params,
) -> Result<Box<dyn super::ArrayProcessor>, sdrmm_decoder::ChannelError> {
    super::create_processor(ctx, params)
}

/// The reading slot a processor of `type_id` fills.
pub(crate) fn reserved(type_id: &str) -> Option<Reading> {
    crate::descriptor(type_id)?.reading()
}

pub(crate) struct Sink {
    pub(crate) report: Option<Reading>,
    pub(crate) surface: Option<SurfaceFrame>,
    pub(crate) bearings_slots: Vec<sdrmm_wire::fusion::DfBearing>,
    pub(crate) lanes: Vec<LaneBuffer>,
    pub(crate) events: Option<super::EventBytes>,
}

impl Sink {
    pub(crate) fn new(type_id: &str, lane_capacities: &[usize]) -> Self {
        Self {
            report: reserved(type_id),
            surface: None,
            bearings_slots: (0..2).map(|_| crate::df::reserved_bearing(8)).collect(),
            lanes: lane_capacities
                .iter()
                .map(|capacity| LaneBuffer::new(*capacity))
                .collect(),
            events: crate::descriptor(type_id)
                .map(|descriptor| descriptor.event_bytes())
                .filter(|room| *room > 0)
                .map(super::EventBytes::with_capacity),
        }
    }

    pub(crate) fn run(&mut self, work: impl FnOnce(&mut ProcessorOutput<'_>)) -> OutputTally {
        for lane in &mut self.lanes {
            lane.clear();
        }
        let mut out = ProcessorOutput::new(OutputSlots {
            report: self.report.as_mut(),
            surface: self.surface.as_mut(),
            bearings: &mut self.bearings_slots,
            lanes: &mut self.lanes,
        })
        .with_events(self.events.as_mut());
        work(&mut out);
        out.tally()
    }
}
