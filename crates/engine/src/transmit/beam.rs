use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_dsp::{
    array::{
        beamform::{BeamError, WeightRamp, WeightSet},
        manifold::{Direction, Manifold},
        transmit::{
            BandPower, RevError, element_drive, layer_weights, rev_chains, rev_drive,
            rev_far_field, rev_step, rev_steps, transmit_weights,
        },
    },
    math::linalg::MAX_ORDER,
};
use sdrmm_wire::{
    CalProgress, LaneWeight, MAX_TRANSMIT_NULLS, PatternView, TRANSMIT_PATTERN_POINTS,
    TransmitArrayParams, TransmitArrayStatus,
};

use super::worker::{Band, read};
use crate::{EngineError, array::SteerMailbox};

type Sample = Complex<f32>;

const ONE: Sample = Complex::new(1.0, 0.0);
const ZERO: Sample = Complex::new(0.0, 0.0);
/// How far the aim moves before the weights are solved again.
const AIM_STEP_DEG: f64 = 0.1;
/// How far, as a share of the carrier, the frequency moves before the weights are solved again
/// or a calibration no longer holds. A low orbit's Doppler stays inside it for a whole pass.
const FREQUENCY_STEP: f64 = 1e-4;
const GLIDE_S: f64 = 0.005;
/// How long a calibration stretch runs before the probe is believed: the radio's transmit
/// buffer and the probe lane's own delay both lie inside it.
const SETTLE: Duration = Duration::from_millis(300);
/// What is left to settle once the probe is seen to follow the array.
const MARGIN: Duration = Duration::from_millis(100);
/// How far the first antenna must lift the probe over its silent floor to count as heard.
const RISE: f32 = 4.0;
const RISE_WINDOW_S: f64 = 0.01;
const MEASURE_S: f64 = 0.1;
const DEAF: Duration = Duration::from_secs(2);
/// How often a calibration is measured before a radio that keeps running dry, or a reading
/// that keeps moving, ends it.
const TRIES: u8 = 3;
const PROBE_RING_S: f64 = 0.5;
const PROBE_WIDTH_HZ: f64 = 20_000.0;
/// The source rate over the pilot tone's distance from the carrier.
const PILOT_TONE_SHARE: f64 = 4.0;
const PROBE_BLOCK: usize = 1_024;
const MAX_STEPS: usize = rev_steps(MAX_ORDER);
/// The stretch in which the first antenna sends alone.
const ALONE: usize = 1;
/// How far a measured chain may sit from the first before the element counts as unheard.
const CHAIN_SPAN: std::ops::RangeInclusive<f32> = 0.03..=30.0;
const FLOOR_DB: f32 = -60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Fault {
    None,
    Nulls,
    NullInBeam,
    Solve,
    ProbeBand,
    ProbeQuiet,
    ProbeLost,
    Interrupted,
    Unsteady,
    Starved,
}

impl Fault {
    const ALL: [Self; 10] = [
        Self::None,
        Self::Nulls,
        Self::NullInBeam,
        Self::Solve,
        Self::ProbeBand,
        Self::ProbeQuiet,
        Self::ProbeLost,
        Self::Interrupted,
        Self::Unsteady,
        Self::Starved,
    ];

    fn of(code: u8) -> Self {
        Self::ALL
            .get(usize::from(code))
            .copied()
            .unwrap_or(Self::None)
    }

    const fn text(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Nulls => Some("Too many nulls for this array"),
            Self::NullInBeam => Some("A null sits in the beam"),
            Self::Solve => Some("No weights for this aim"),
            Self::ProbeBand => Some("The probe lane does not cover the transmit frequency"),
            Self::ProbeQuiet => Some("The probe does not hear every antenna"),
            Self::ProbeLost => Some("The probe lane stopped"),
            Self::Interrupted => Some("Calibration interrupted"),
            Self::Unsteady => Some("The probe's reading was not steady"),
            Self::Starved => Some("The radio ran out of samples"),
        }
    }

    const fn solving(error: BeamError) -> Self {
        match error {
            BeamError::TooManyConstraints(_) => Self::Nulls,
            BeamError::NullInMainLobe(_) => Self::NullInBeam,
            _ => Self::Solve,
        }
    }
}

/// A transmit array's settings as the worker holds them, with nothing on the heap.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BeamAim {
    manifold: Manifold,
    forward_deg: f64,
    azimuth_deg: f64,
    nulls: [f64; MAX_TRANSMIT_NULLS],
    null_count: usize,
    trim: [Sample; MAX_ORDER],
    probe_deg: f64,
}

impl BeamAim {
    pub(crate) fn of(params: &TransmitArrayParams, lanes: usize) -> Result<Self, EngineError> {
        if let Some(problem) = params.problem() {
            return Err(EngineError::Transmit(problem.to_owned()));
        }
        let geometry = sdrmm_array::geometry_of(&params.geometry, lanes)
            .map_err(|error| EngineError::Transmit(error.to_string()))?;
        let mut nulls = [0.0; MAX_TRANSMIT_NULLS];
        for (slot, null) in nulls.iter_mut().zip(&params.nulls_deg) {
            *slot = *null;
        }
        let mut trim = [ONE; MAX_ORDER];
        for (index, chain) in trim.iter_mut().enumerate().take(lanes) {
            let (phase_deg, gain_db) = params.trim(index);
            *chain = Complex::from_polar(
                10f64.powf(gain_db / 20.0) as f32,
                phase_deg.to_radians() as f32,
            );
        }
        Ok(Self {
            manifold: Manifold::ideal(geometry),
            forward_deg: params.forward_deg,
            azimuth_deg: params.azimuth_deg,
            nulls,
            null_count: params.nulls_deg.len().min(MAX_TRANSMIT_NULLS),
            trim,
            probe_deg: params.probe_deg,
        })
    }

    const fn elements(&self) -> usize {
        self.manifold.len()
    }

    fn nulls_deg(&self) -> Vec<f32> {
        self.nulls[..self.null_count]
            .iter()
            .map(|null| *null as f32)
            .collect()
    }
}

/// What a calibration measured of every chain, and on which frequency.
#[derive(Clone, Copy)]
struct Measured {
    chains: [Sample; MAX_ORDER],
    freq_hz: f64,
}

fn apart(from_hz: f64, to_hz: f64) -> bool {
    (to_hz - from_hz).abs() > FREQUENCY_STEP * from_hz.abs()
}

/// What the worker reports about its beam, read by snapshots without stopping it.
pub(crate) struct BeamShared {
    weights: [AtomicU64; MAX_ORDER],
    drive: [AtomicU64; MAX_ORDER],
    steer: AtomicU64,
    fault: AtomicU8,
    cal_fault: AtomicU8,
    calibrated: AtomicBool,
    /// What the last calibration measured of every chain, while `calibrated` holds.
    chains: [AtomicU64; MAX_ORDER],
    calibrated_hz: AtomicU64,
    /// The calibration stretch under way, counted from one. Zero while none runs.
    step: AtomicU32,
}

impl Default for BeamShared {
    fn default() -> Self {
        Self {
            weights: Default::default(),
            drive: Default::default(),
            steer: AtomicU64::new(f64::NAN.to_bits()),
            fault: AtomicU8::new(0),
            cal_fault: AtomicU8::new(0),
            calibrated: AtomicBool::new(false),
            chains: Default::default(),
            calibrated_hz: AtomicU64::new(0),
            step: AtomicU32::new(0),
        }
    }
}

fn pack(value: Sample) -> u64 {
    (u64::from(value.re.to_bits()) << 32) | u64::from(value.im.to_bits())
}

fn unpack(bits: u64) -> Sample {
    Complex::new(
        f32::from_bits((bits >> 32) as u32),
        f32::from_bits(bits as u32),
    )
}

fn store(slots: &[AtomicU64], set: &WeightSet) {
    for (slot, value) in slots.iter().zip(set.as_slice()) {
        slot.store(pack(*value), Ordering::Relaxed);
    }
}

fn load(slots: &[AtomicU64], elements: usize) -> WeightSet {
    let mut set = WeightSet::zeros(elements);
    for (value, slot) in set.as_mut_slice().iter_mut().zip(slots) {
        *value = unpack(slot.load(Ordering::Relaxed));
    }
    set
}

impl BeamShared {
    fn keep(&self, measured: &Measured) {
        for (slot, chain) in self.chains.iter().zip(&measured.chains) {
            slot.store(pack(*chain), Ordering::Relaxed);
        }
        self.calibrated_hz
            .store(measured.freq_hz.to_bits(), Ordering::Relaxed);
        self.calibrated.store(true, Ordering::Release);
    }

    /// What a calibration left here, for the beam that takes this state over.
    fn kept(&self) -> Option<Measured> {
        self.calibrated.load(Ordering::Acquire).then(|| {
            let mut chains = [ONE; MAX_ORDER];
            for (chain, slot) in chains.iter_mut().zip(&self.chains) {
                *chain = unpack(slot.load(Ordering::Relaxed));
            }
            Measured {
                chains,
                freq_hz: f64::from_bits(self.calibrated_hz.load(Ordering::Relaxed)),
            }
        })
    }

    fn publish(&self, weights: &WeightSet, drive: &WeightSet, azimuth_deg: f64, fault: Fault) {
        store(&self.weights, weights);
        store(&self.drive, drive);
        self.steer.store(azimuth_deg.to_bits(), Ordering::Relaxed);
        self.fault.store(fault as u8, Ordering::Relaxed);
    }
}

/// What changed about a beam since the state was last published.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BeamSeen {
    steer_deg: i32,
    step: u32,
    calibrated: bool,
    faults: (u8, u8),
}

/// The control plane's side of a beam: enough to draw what the worker radiates.
#[derive(Clone)]
pub(crate) struct BeamView {
    node: String,
    lanes: Vec<u32>,
    manifold: Manifold,
    nulls_deg: Vec<f32>,
    shared: Arc<BeamShared>,
}

fn db(power: f32) -> f32 {
    if power > 0.0 {
        (10.0 * power.log10()).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

impl BeamView {
    pub(crate) fn follow(&mut self, aim: &BeamAim) {
        self.manifold = aim.manifold.clone();
        self.nulls_deg = aim.nulls_deg();
    }

    /// What this beam leaves a later one of `node` on the same `lanes` and antennas: the
    /// chains it measured hold for as long as the layout and the frequency do. A calibration cut short by the
    /// disarm is not carried on.
    pub(crate) fn hand_down(&self, node: &str, lanes: &[u32], aim: &BeamAim) -> Arc<BeamShared> {
        if self.node != node || self.lanes != lanes || self.manifold != aim.manifold {
            return Arc::default();
        }
        self.shared.step.store(0, Ordering::Relaxed);
        self.shared
            .cal_fault
            .store(Fault::None as u8, Ordering::Relaxed);
        self.shared.clone()
    }

    pub(crate) fn seen(&self) -> BeamSeen {
        let steer = f64::from_bits(self.shared.steer.load(Ordering::Relaxed));
        BeamSeen {
            steer_deg: if steer.is_finite() {
                steer.round() as i32
            } else {
                -1
            },
            step: self.shared.step.load(Ordering::Relaxed),
            calibrated: self.shared.calibrated.load(Ordering::Relaxed),
            faults: (
                self.shared.fault.load(Ordering::Relaxed),
                self.shared.cal_fault.load(Ordering::Relaxed),
            ),
        }
    }

    pub(crate) fn status(&self, freq_hz: f64) -> TransmitArrayStatus {
        let elements = self.lanes.len();
        let drive = load(&self.shared.drive, elements);
        let step = self.shared.step.load(Ordering::Relaxed);
        let fault = Fault::of(self.shared.fault.load(Ordering::Relaxed));
        let cal_fault = Fault::of(self.shared.cal_fault.load(Ordering::Relaxed));
        let steer = f64::from_bits(self.shared.steer.load(Ordering::Relaxed));
        TransmitArrayStatus {
            node: self.node.clone(),
            lanes: self.lanes.clone(),
            beam: PatternView {
                pattern: self.pattern(freq_hz),
                steer_deg: steer.is_finite().then_some(steer as f32),
                nulls_deg: self.nulls_deg.clone(),
                weights: drive
                    .as_slice()
                    .iter()
                    .map(|fed| LaneWeight {
                        amplitude_db: db(fed.norm_sqr()),
                        phase_deg: if fed.norm_sqr() > 0.0 {
                            fed.arg().to_degrees()
                        } else {
                            0.0
                        },
                    })
                    .collect(),
            },
            calibrated: self.shared.calibrated.load(Ordering::Relaxed),
            calibrating: (step > 0).then(|| CalProgress {
                step,
                steps: rev_steps(elements) as u32,
            }),
            error: fault.text().or(cal_fault.text()).map(str::to_owned),
        }
    }

    fn pattern(&self, freq_hz: f64) -> Vec<u8> {
        let elements = self.lanes.len().min(self.manifold.len());
        let weights = load(&self.shared.weights, elements);
        let mut towards = [ZERO; MAX_ORDER];
        let mut gains = vec![0.0f32; TRANSMIT_PATTERN_POINTS];
        if freq_hz.is_finite() && freq_hz > 0.0 {
            for (point, gain) in gains.iter_mut().enumerate() {
                let azimuth = 360.0 * point as f64 / TRANSMIT_PATTERN_POINTS as f64;
                self.manifold.steer(
                    freq_hz,
                    Direction::horizon(azimuth),
                    &mut towards[..elements],
                );
                *gain = weights.response(&towards[..elements]).norm_sqr();
            }
        }
        let peak = gains.iter().copied().fold(0.0f32, f32::max);
        gains
            .into_iter()
            .map(|gain| PatternView::level(if peak > 0.0 { gain / peak } else { 0.0 }))
            .collect()
    }
}

/// The rates a transmitter runs at: its source's and its radio's.
#[derive(Clone, Copy)]
pub(crate) struct Rates {
    pub(crate) source: f64,
    pub(crate) radio: f64,
}

/// The lane side of a calibration: the DSP thread pushes here and never waits.
pub(crate) struct ProbeTap {
    samples: Producer<Sample>,
}

impl ProbeTap {
    /// Hands over what fits. The calibration measures power, which a gap does not move, so
    /// what does not fit is left out. False once the calibration is over.
    #[must_use]
    pub(crate) fn push(&mut self, samples: &[Sample]) -> bool {
        if self.samples.is_abandoned() {
            return false;
        }
        let _left = self.samples.push_partial_slice(samples);
        true
    }
}

/// What a calibrating transmitter hears of itself, and where that lane sits.
pub(crate) struct ProbeFeed {
    ring: Consumer<Sample>,
    band: Band,
}

pub(crate) fn probe(band: Band) -> (ProbeTap, ProbeFeed) {
    let capacity = ((band.sample_rate * PROBE_RING_S) as usize).max(PROBE_BLOCK);
    let (samples, ring) = RingBuffer::new(capacity);
    (ProbeTap { samples }, ProbeFeed { ring, band })
}

struct Calibration {
    probe: Consumer<Sample>,
    meter: BandPower,
    tone_hz: f64,
    need: u64,
    rise_need: u64,
    step: usize,
    since: Instant,
    heard: Instant,
    /// How long the probe took to follow the array, once the first antenna showed it.
    delay: Option<Duration>,
    powers: [f32; MAX_STEPS],
    tries: u8,
    /// How often the radio had run dry when this measurement began.
    dry: u64,
}

enum Surveyed {
    Running,
    Next,
    Done,
    Failed(Fault),
}

impl Calibration {
    /// Starts the measurement over, the radio having run dry `dry` times by now.
    fn again(&mut self, dry: u64) {
        let now = Instant::now();
        self.tries += 1;
        self.dry = dry;
        self.step = 0;
        self.since = now;
        self.heard = now;
        self.delay = None;
        self.powers = [0.0; MAX_STEPS];
        self.meter.reset();
    }

    /// How long a stretch runs before the probe is believed. The silent stretch has nothing to
    /// show the delay, so it waits a fixed time; the first antenna then shows it, and every
    /// later stretch waits that out with room to spare.
    fn settle(&self) -> Duration {
        match self.delay {
            None => SETTLE,
            Some(_) if self.step == ALONE => MARGIN,
            Some(delay) => delay + delay / 2 + MARGIN,
        }
    }

    /// True while the first antenna has been switched on and the probe has yet to show it.
    fn rising(&self) -> bool {
        self.step == ALONE && self.delay.is_none()
    }

    /// Watches for the first antenna in short readings, and starts the stretch's clock again
    /// from the moment it shows.
    fn watch(&mut self, block: &[Sample], now: Instant) {
        self.meter.push(block);
        if self.meter.measured() < self.rise_need {
            return;
        }
        let floor = self.powers[0].max(0.0);
        if self.meter.power().is_some_and(|power| power > RISE * floor) {
            self.delay = Some(now.duration_since(self.since));
            self.since = now;
        }
        self.meter.reset();
    }

    fn survey(&mut self, steps: usize) -> Surveyed {
        let now = Instant::now();
        let mut block = [ZERO; PROBE_BLOCK];
        loop {
            let got = read(&mut self.probe, &mut block);
            if got == 0 {
                break;
            }
            self.heard = now;
            if self.rising() {
                self.watch(&block[..got], now);
            } else if now.duration_since(self.since) >= self.settle() {
                self.meter.push(&block[..got]);
            }
        }
        if self.probe.is_abandoned() || now.duration_since(self.heard) > DEAF {
            return Surveyed::Failed(Fault::ProbeLost);
        }
        if self.rising() {
            return if now.duration_since(self.since) > DEAF {
                Surveyed::Failed(Fault::ProbeQuiet)
            } else {
                Surveyed::Running
            };
        }
        if self.meter.measured() < self.need {
            return Surveyed::Running;
        }
        self.powers[self.step] = self.meter.power().unwrap_or(0.0);
        self.meter.reset();
        self.step += 1;
        self.since = now;
        if self.step < steps {
            Surveyed::Next
        } else {
            Surveyed::Done
        }
    }
}

/// The worker's side of a transmit array: where it points, and what each antenna is fed for it.
pub(crate) struct Beam {
    aim: BeamAim,
    steer: Option<Arc<SteerMailbox>>,
    steer_seen: u64,
    /// The last wired bearing: from the finder's own forward, and true when it knew north.
    heard: Option<(f64, Option<f64>)>,
    measured: Option<Measured>,
    placed: Option<(f64, f64)>,
    cal: Option<Calibration>,
    shared: Arc<BeamShared>,
}

impl Beam {
    pub(crate) fn new(
        aim: BeamAim,
        steer: Option<Arc<SteerMailbox>>,
        shared: Arc<BeamShared>,
    ) -> Self {
        Self {
            aim,
            steer,
            steer_seen: 0,
            heard: None,
            measured: shared.kept(),
            placed: None,
            cal: None,
            shared,
        }
    }

    pub(crate) fn view(&self, node: &str, lanes: &[u32]) -> BeamView {
        BeamView {
            node: node.to_owned(),
            lanes: lanes.to_vec(),
            manifold: self.aim.manifold.clone(),
            nulls_deg: self.aim.nulls_deg(),
            shared: self.shared.clone(),
        }
    }

    pub(crate) const fn elements(&self) -> usize {
        self.aim.elements()
    }

    pub(crate) const fn calibrating(&self) -> bool {
        self.cal.is_some()
    }

    /// Takes new settings. Chains measured on another layout say nothing about this one.
    pub(crate) fn set(&mut self, aim: BeamAim) {
        if aim.elements() != self.aim.elements() {
            return;
        }
        if aim.manifold != self.aim.manifold {
            self.forget();
        }
        self.aim = aim;
        self.placed = None;
    }

    fn forget(&mut self) {
        self.measured = None;
        self.shared.calibrated.store(false, Ordering::Relaxed);
    }

    fn listen(&mut self) {
        let Some(steer) = self
            .steer
            .as_ref()
            .and_then(|mailbox| mailbox.read(&mut self.steer_seen))
        else {
            return;
        };
        if steer.relative_deg.is_finite() {
            self.heard = Some((
                steer.relative_deg,
                steer.true_deg.filter(|bearing| bearing.is_finite()),
            ));
        }
    }

    fn azimuth(&self) -> f64 {
        self.heard
            .map_or(self.aim.azimuth_deg, |(relative, true_deg)| {
                true_deg.map_or(relative, |bearing| bearing - self.aim.forward_deg)
            })
            .rem_euclid(360.0)
    }

    /// Keeps `ramp` gliding to the drive for where the beam points now. A beam that cannot be
    /// formed sends nothing, so a null that cannot be kept is never radiated into.
    /// Aims the first stream. True when the aim moved, so every other stream is to be laid
    /// beside it again.
    pub(crate) fn point(&mut self, freq_hz: f64, radio_rate: f64, ramp: &mut WeightRamp) -> bool {
        if self.cal.is_some() {
            return false;
        }
        self.listen();
        let azimuth = self.azimuth();
        let strayed = self
            .measured
            .is_some_and(|measured| apart(measured.freq_hz, freq_hz));
        if strayed {
            self.forget();
        } else if let Some((at, on)) = self.placed
            && !apart(on, freq_hz)
            && (at - azimuth).abs() < AIM_STEP_DEG
        {
            return false;
        }
        self.placed = Some((azimuth, freq_hz));
        let elements = self.elements();
        let (weights, drive, fault) = match self.solve(freq_hz, azimuth) {
            Ok((weights, drive)) => (weights, drive, Fault::None),
            Err(fault) => (
                WeightSet::zeros(elements),
                WeightSet::zeros(elements),
                fault,
            ),
        };
        ramp.set_target(&drive, glide(radio_rate));
        self.shared.publish(&weights, &drive, azimuth, fault);
        true
    }

    /// Lays stream `layer` of a source beside the beam: across it and every stream before
    /// it, so a receiver can tell them apart. A beam that cannot be formed leaves it silent.
    pub(crate) fn lay(&self, freq_hz: f64, radio_rate: f64, layer: usize, ramp: &mut WeightRamp) {
        let elements = self.elements();
        let drive = self
            .solve(freq_hz, self.azimuth())
            .and_then(|(weights, _)| {
                let mut across = WeightSet::zeros(elements);
                layer_weights(&weights, layer, &mut across).map_err(Fault::solving)?;
                let mut drive = WeightSet::zeros(elements);
                element_drive(&across, &self.offsets()[..elements], &mut drive)
                    .map_err(Fault::solving)?;
                Ok(drive)
            })
            .unwrap_or_else(|_| WeightSet::zeros(elements));
        ramp.set_target(&drive, glide(radio_rate));
    }

    fn solve(&self, freq_hz: f64, azimuth: f64) -> Result<(WeightSet, WeightSet), Fault> {
        let elements = self.elements();
        let mut nulls = [Direction::default(); MAX_TRANSMIT_NULLS];
        for (slot, null) in nulls.iter_mut().zip(&self.aim.nulls) {
            *slot = Direction::horizon(*null);
        }
        let mut weights = WeightSet::zeros(elements);
        transmit_weights(
            &self.aim.manifold,
            freq_hz,
            Direction::horizon(azimuth),
            &nulls[..self.aim.null_count],
            &mut weights,
        )
        .map_err(Fault::solving)?;
        let mut drive = WeightSet::zeros(elements);
        element_drive(&weights, &self.offsets()[..elements], &mut drive).map_err(Fault::solving)?;
        Ok((weights, drive))
    }

    /// What each antenna's chain does to its drive: the trim, and what a calibration measured.
    fn offsets(&self) -> [Complex<f32>; MAX_ORDER] {
        let mut chains = self.aim.trim;
        if let Some(measured) = &self.measured {
            for (chain, residue) in chains.iter_mut().zip(&measured.chains) {
                *chain *= residue;
            }
        }
        chains
    }

    /// Starts measuring the antenna chains on `probe`. The pilot is a tone beside the carrier,
    /// on the side that keeps it off the probe lane's centre, where a receiver hears least.
    pub(crate) fn calibrate(
        &mut self,
        probe: ProbeFeed,
        freq_hz: f64,
        rates: Rates,
        dry: u64,
        ramp: &mut WeightRamp,
    ) {
        let ProbeFeed { ring, band } = probe;
        let width = PROBE_WIDTH_HZ.min(band.sample_rate / 4.0);
        let carrier = freq_hz - band.center_hz;
        let beside = rates.source / PILOT_TONE_SHARE;
        let tones = if carrier >= 0.0 {
            [beside, -beside]
        } else {
            [-beside, beside]
        };
        let Some((tone_hz, meter)) = tones.into_iter().find_map(|tone| {
            Some((
                tone,
                BandPower::new(band.sample_rate, carrier + tone, width)?,
            ))
        }) else {
            self.shared
                .cal_fault
                .store(Fault::ProbeBand as u8, Ordering::Relaxed);
            return;
        };
        let now = Instant::now();
        self.cal = Some(Calibration {
            probe: ring,
            meter,
            tone_hz,
            need: (MEASURE_S * band.sample_rate) as u64,
            rise_need: (RISE_WINDOW_S * band.sample_rate) as u64,
            step: 0,
            since: now,
            heard: now,
            delay: None,
            powers: [0.0; MAX_STEPS],
            tries: 1,
            dry,
        });
        self.shared.cal_fault.store(0, Ordering::Relaxed);
        self.pilot(rates.radio, ramp);
    }

    /// Where the calibration pilot sits beside the carrier.
    pub(crate) fn tone_hz(&self) -> Option<f64> {
        self.cal.as_ref().map(|cal| cal.tone_hz)
    }

    /// Feeds the antennas what the calibration stretch under way sends. The trim is taken out
    /// first, so what is measured is what the trim leaves.
    fn pilot(&self, radio_rate: f64, ramp: &mut WeightRamp) {
        let Some(cal) = &self.cal else {
            return;
        };
        let elements = self.elements();
        let mut drive = rev_step(cal.step, elements).map_or_else(
            || WeightSet::zeros(elements),
            |step| rev_drive(step, elements),
        );
        let trim = &self.aim.trim[..elements];
        let weakest = trim
            .iter()
            .map(|chain| chain.norm())
            .fold(f32::INFINITY, f32::min);
        for (fed, chain) in drive.as_mut_slice().iter_mut().zip(trim) {
            *fed = *fed * weakest / chain;
        }
        ramp.set_target(&drive, glide(radio_rate));
        self.shared
            .step
            .store(cal.step as u32 + 1, Ordering::Relaxed);
    }

    /// Takes in what the probe heard. True while the pilot is still needed on the air.
    pub(crate) fn survey(&mut self, radio_rate: f64, ramp: &mut WeightRamp) -> bool {
        let steps = rev_steps(self.elements());
        let Some(cal) = &mut self.cal else {
            return false;
        };
        if cal.step >= steps {
            return false;
        }
        match cal.survey(steps) {
            Surveyed::Running => true,
            Surveyed::Next => {
                self.pilot(radio_rate, ramp);
                true
            }
            Surveyed::Done => false,
            Surveyed::Failed(fault) => self.end(fault),
        }
    }

    /// Settles a calibration whose stretches are all in, once the pilot is off the air and the
    /// radio has run dry `dry` times. A hole in the pilot spoils a reading without always
    /// showing in it, so a calibration the radio ran dry in is measured again, and so is one
    /// whose readings moved.
    pub(crate) fn conclude(
        &mut self,
        freq_hz: f64,
        radio_rate: f64,
        dry: u64,
        ramp: &mut WeightRamp,
    ) {
        let steps = rev_steps(self.elements());
        let Some(cal) = &mut self.cal else {
            return;
        };
        if cal.step < steps {
            return;
        }
        let (starved, tries) = (dry != cal.dry, cal.tries);
        let fault = match self.chains(freq_hz) {
            _ if starved => Fault::Starved,
            Ok(chains) => {
                let measured = Measured { chains, freq_hz };
                self.measured = Some(measured);
                self.shared.keep(&measured);
                Fault::None
            }
            Err(fault) => fault,
        };
        if let (Fault::Starved | Fault::Unsteady, Some(cal)) = (fault, &mut self.cal)
            && tries < TRIES
        {
            cal.again(dry);
            self.pilot(radio_rate, ramp);
            return;
        }
        self.end(fault);
    }

    fn chains(&self, freq_hz: f64) -> Result<[Sample; MAX_ORDER], Fault> {
        let elements = self.elements();
        let cal = self.cal.as_ref().ok_or(Fault::Interrupted)?;
        let mut chains = [ONE; MAX_ORDER];
        rev_chains(&cal.powers[..rev_steps(elements)], &mut chains[..elements]).map_err(
            |error| match error {
                RevError::Unsteady => Fault::Unsteady,
                RevError::Quiet | RevError::Steps(_) => Fault::ProbeQuiet,
            },
        )?;
        rev_far_field(
            &self.aim.manifold,
            freq_hz,
            Direction::horizon(self.aim.probe_deg),
            &mut chains[..elements],
        );
        if chains[..elements]
            .iter()
            .all(|chain| chain.is_finite() && CHAIN_SPAN.contains(&chain.norm()))
        {
            Ok(chains)
        } else {
            Err(Fault::ProbeQuiet)
        }
    }

    /// Ends a calibration the transmitter moved under.
    pub(crate) fn interrupt(&mut self) {
        if self.cal.is_some() {
            self.end(Fault::Interrupted);
        }
    }

    /// Turns down a calibration that cannot start.
    pub(crate) fn refuse(&self) {
        self.shared
            .cal_fault
            .store(Fault::Interrupted as u8, Ordering::Relaxed);
    }

    fn end(&mut self, fault: Fault) -> bool {
        self.cal = None;
        self.placed = None;
        self.shared.cal_fault.store(fault as u8, Ordering::Relaxed);
        self.shared.step.store(0, Ordering::Relaxed);
        false
    }
}

fn glide(radio_rate: f64) -> u32 {
    (GLIDE_S * radio_rate) as u32
}

#[cfg(test)]
mod tests;
