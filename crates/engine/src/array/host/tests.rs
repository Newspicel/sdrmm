use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_array::{
    ArrayBlock, ArrayCtx, ArrayProcessor, CalView, CorrectionView, Descriptor, Execution,
    LaneFormat, Native, Params, Pose, ProcessorAction, ProcessorFaults, ProcessorNeeds,
    ProcessorOutput, Reading, ResetCause, Steer, TuningNeed, df::DfParams, no_gpu, no_lane_format,
};
use sdrmm_wire::{
    ArrayGeometry, ArrayOrientation, ArrayTuningMode, Coherence, DecodedRecord, DfBearing, DfPeak,
    DfReading, NO_CHANNEL, ProcessorGate, ProcessorPort, ProcessorType, processor::df::DF_POINTS,
    processor::df::MAX_DF_PEAKS,
};
use tokio::sync::broadcast;

use super::*;
use crate::array::{LiveFrame, correct::CorrectionSet};

pub(crate) const LANES: usize = 2;
pub(crate) const RATE: f64 = 48_000.0;

fn talker_kind() -> ProcessorType {
    let mut kind: ProcessorType = serde_json::from_value(serde_json::json!({
        "type_id": "df",
        "name": "Talker",
        "min_lanes": 1,
        "max_lanes": 16,
    }))
    .expect("a bare type");
    kind.ports = vec![ProcessorPort::Steer { note: None }];
    kind
}

fn talker_native() -> Native {
    Native {
        kind: talker_kind(),
        parse: |params| Err(format!("{} is built by the test", params.type_id)),
        reading: || Some(Reading::new("df", DfReading::reserved())),
        needs: |_| ProcessorNeeds::default(),
        band: |_| None,
        corrects_share: sdrmm_array::band::FLAT_SHARE,
        tuning: |_| TuningNeed::Any,
        lane_format: no_lane_format,
        execution: |_, _| Execution::Inline,
        in_place: |_, _| true,
        gpu: no_gpu,
        event_bytes: 0,
        enricher: None,
        mission: None,
        create: None,
        dedicated: None,
    }
}

pub(crate) fn talker_descriptor() -> Descriptor {
    Arc::new(talker_native())
}

pub(crate) fn banded() -> Descriptor {
    Arc::new(Native {
        needs: |_| ProcessorNeeds::TIME,
        band: |_| Some((0.0, 1_000.0)),
        ..talker_native()
    })
}

/// A banded talker that corrects a tenth of the array rate by itself.
pub(crate) fn trimmed() -> Descriptor {
    Arc::new(Native {
        needs: |_| ProcessorNeeds::TIME,
        band: |_| Some((0.0, 1_000.0)),
        corrects_share: sdrmm_array::band::TRIMMED_SHARE,
        ..talker_native()
    })
}

pub(crate) fn wide() -> Descriptor {
    Arc::new(Native {
        needs: |_| ProcessorNeeds::TIME,
        ..talker_native()
    })
}

pub(crate) fn laned() -> Descriptor {
    let mut kind = talker_kind();
    kind.ports.push(ProcessorPort::Lane {
        name: "out".to_owned(),
        note: None,
    });
    Arc::new(Native {
        kind,
        lane_format: |_, ctx, _| LaneFormat {
            center_hz: ctx.center_hz,
            sample_rate: ctx.sample_rate,
            capacity: HOST_BLOCK,
        },
        ..talker_native()
    })
}

/// A laned talker whose lane holds far more than one block.
pub(crate) fn deep_laned() -> Descriptor {
    let mut kind = talker_kind();
    kind.ports.push(ProcessorPort::Lane {
        name: "out".to_owned(),
        note: None,
    });
    Arc::new(Native {
        kind,
        lane_format: |_, ctx, _| LaneFormat {
            center_hz: ctx.center_hz,
            sample_rate: ctx.sample_rate,
            capacity: 1 << 16,
        },
        ..talker_native()
    })
}

/// The settings every talker runs on.
pub(crate) fn talk_params() -> Params {
    Params::new(DfParams::default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Heard {
    pub(crate) first_index: u64,
    pub(crate) unix_ns: u64,
    pub(crate) len: usize,
    pub(crate) corrected: bool,
    pub(crate) gap_before: bool,
    pub(crate) steered: Option<Steer>,
    pub(crate) heading: Option<f64>,
    pub(crate) first: [Complex<f32>; 4],
    pub(crate) center_hz: f64,
    /// The centre it was last retuned to, if it ever was.
    pub(crate) tuned_hz: Option<f64>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Talk {
    pub(crate) report: bool,
    pub(crate) peaks: usize,
    pub(crate) event: bool,
    pub(crate) steer: Option<f64>,
    pub(crate) refuse_retune: bool,
    pub(crate) lanes: bool,
    pub(crate) surface: bool,
}

pub(crate) struct Talker {
    talk: Talk,
    faults: ProcessorFaults,
    heard: Producer<Heard>,
    steered: Option<Steer>,
    pause: Option<Arc<Mutex<()>>>,
    tuned_hz: Option<f64>,
}

impl Talker {
    pub(crate) fn new(talk: Talk) -> (Box<Self>, Consumer<Heard>) {
        let (heard, log) = RingBuffer::new(4_096);
        (
            Box::new(Self {
                talk,
                faults: ProcessorFaults::default(),
                heard,
                steered: None,
                pause: None,
                tuned_hz: None,
            }),
            log,
        )
    }

    pub(crate) fn paused(talk: Talk, pause: Arc<Mutex<()>>) -> (Box<Self>, Consumer<Heard>) {
        let (mut talker, log) = Self::new(talk);
        talker.pause = Some(pause);
        (talker, log)
    }

    fn fill(&mut self, block: &ArrayBlock<'_>, out: &mut ProcessorOutput<'_>) {
        if self.talk.report
            && let Some(reading) = out.report_as::<DfReading>()
        {
            reading.peaks.clear();
            for peak in 0..self.talk.peaks {
                self.faults.push_capped(
                    &mut reading.peaks,
                    DfPeak {
                        relative_deg: peak as f32,
                        ..DfPeak::default()
                    },
                );
            }
            reading.pseudospectrum.clear();
            reading
                .pseudospectrum
                .extend((0..DF_POINTS).map(|at| at as u8));
            reading.likelihood.clear();
            reading.likelihood.extend((0..DF_POINTS).map(|at| at as u8));
            reading.eigenvalues_db.clear();
            reading.eigenvalues_db.extend((0..16).map(|at| at as f32));
            sdrmm_array::stamp_at(&mut reading.at, block.unix_ns);
            out.publish_report();
        }
        if self.talk.surface && out.surface().is_some() {
            out.publish_surface();
        }
        if self.talk.event
            && let Some(bearing) = out.bearing()
        {
            bearing.bearing_deg = 42.0;
            bearing.freq_hz = Some(433.92e6);
            bearing.node.clear();
            bearing.node.push_str("talker");
            out.publish_bearing();
        }
        if self.talk.lanes
            && let (Some(mut lane), Some(samples)) = (out.lane(0), block.lanes.first())
        {
            lane.extend(samples);
        }
        if let Some(relative_deg) = self.talk.steer {
            out.steer(Steer {
                relative_deg,
                true_deg: Some(relative_deg + 90.0),
                sigma_deg: 2.0,
                ..Steer::default()
            });
        }
    }
}

impl ArrayProcessor for Talker {
    fn new(_ctx: &ArrayCtx<'_>, _params: &Params) -> Result<Self, ChannelError> {
        Err(ChannelError::Refused("built by the test"))
    }

    fn apply(&mut self, _params: &Params) -> Result<(), ChannelError> {
        Ok(())
    }

    fn retune(&mut self, ctx: &ArrayCtx<'_>) -> Result<(), ChannelError> {
        self.tuned_hz = Some(ctx.center_hz);
        if self.talk.refuse_retune {
            Err(ChannelError::Refused("Array changed"))
        } else {
            Ok(())
        }
    }

    fn reset(&mut self, _cause: ResetCause) {
        self.faults.resets += 1;
    }

    fn steer(&mut self, steer: &Steer) {
        self.steered = Some(*steer);
    }

    fn action(&mut self, _action: ProcessorAction) -> Result<(), ChannelError> {
        Ok(())
    }

    fn process(&mut self, block: &ArrayBlock<'_>, out: &mut ProcessorOutput<'_>) {
        if let Some(pause) = &self.pause {
            drop(pause.lock().unwrap_or_else(PoisonError::into_inner));
        }
        let mut first = [Complex::default(); 4];
        for (slot, lane) in first.iter_mut().zip(block.lanes) {
            *slot = lane.first().copied().unwrap_or_default();
        }
        let _ = self.heard.push(Heard {
            first_index: block.first_index,
            unix_ns: block.unix_ns,
            len: block.len(),
            corrected: block.corrected,
            gap_before: block.gap_before,
            steered: self.steered,
            heading: block.pose.heading_deg,
            first,
            center_hz: block.centers_hz[0],
            tuned_hz: self.tuned_hz,
        });
        self.fill(block, out);
    }

    fn faults(&self) -> ProcessorFaults {
        self.faults
    }
}

pub(crate) fn frame(lanes: usize) -> LiveFrame {
    LiveFrame {
        sample_rate: RATE,
        center_hz: 100e6,
        lane_centers_hz: vec![100e6; lanes],
        shift_hz: 0.0,
        orientation: ArrayOrientation::Fixed { azimuth_deg: 0.0 },
        tier: Coherence::TimeSync,
        keeps_phase: false,
        needs_time: false,
        tuning: ArrayTuningMode::Together,
        dc_block: false,
        in_flight: 0,
        devices: [0; 16],
    }
}

pub(crate) struct Taps {
    pub(crate) sinks: HostSinks,
    pub(crate) events: broadcast::Receiver<ArrayEvent>,
    pub(crate) decoded: broadcast::Receiver<DecodedRecord>,
}

pub(crate) fn taps(anchor: u32) -> Taps {
    let (events_tx, events) = broadcast::channel(256);
    let (decoded_tx, decoded) = broadcast::channel(256);
    Taps {
        sinks: HostSinks {
            events: events_tx,
            decoded: decoded_tx,
            decoded_lost: Arc::new(AtomicU64::new(0)),
            anchor,
        },
        events,
        decoded,
    }
}

pub(crate) fn plan(node: &str, params: Params, sinks: &HostSinks, lanes: usize) -> HostPlan {
    let geometry = ArrayGeometry::default();
    HostPlan {
        node: node.to_owned(),
        params,
        shape: ArrayShape {
            positions: geometry.positions(lanes).unwrap_or_default(),
            geometry,
            manifold: None,
            tuning: ArrayTuningMode::Together,
        },
        sinks: Vec::new(),
        outputs: sinks.clone(),
        steer_in: SteerInput::None,
        steer_out: Arc::new(SteerMailbox::default()),
        stats: Arc::new(ProcessorStats::default()),
    }
}

pub(crate) fn talker_host(
    node: &str,
    talk: Talk,
    sinks: &HostSinks,
) -> (Box<ProcessorHost>, Consumer<Heard>) {
    let (talker, log) = Talker::new(talk);
    let host = ProcessorHost::with_processor(
        plan(node, talk_params(), sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
    )
    .expect("host");
    (host, log)
}

pub(crate) fn open() -> GateInputs {
    GateInputs {
        sample_rate: RATE,
        window: None,
        tier: Coherence::TimeSync,
        tuning: ArrayTuningMode::Together,
        synced: true,
        phase_ready: true,
        gain_ready: true,
    }
}

fn run(hosts: &mut HostList, first_index: u64, samples: &[Complex<f32>]) {
    let lanes = [samples, samples];
    let block = ArrayBlock {
        lanes: &lanes,
        corrected: false,
        correction: CorrectionView::identity(),
        first_index,
        unix_ns: 1_700_000_000_000_000_000,
        generation: 0,
        gap_before: false,
        centers_hz: &[100e6, 100e6],
        cal: CalView::default(),
        pose: Pose::default(),
    };
    hosts.process(&block, &open(), &CorrectionSet::identity(LANES));
}

fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_steer_survives_the_mailbox() {
    let mailbox = SteerMailbox::default();
    let mut seen = 0;
    assert_eq!(mailbox.read(&mut seen), None);
    let steer = Steer {
        same_array: true,
        relative_deg: 12.5,
        true_deg: Some(102.5),
        elevation_deg: 3.0,
        sigma_deg: 1.5,
        others_relative_deg: [1.0, 2.0, 3.0],
        others_true_deg: [Some(4.0), None, Some(6.0)],
        others: 2,
        wall_ms: 99,
    };
    mailbox.post(&steer);
    let read = mailbox.read(&mut seen).expect("posted");
    assert_eq!(
        read,
        Steer {
            same_array: false,
            ..steer
        }
    );
    assert_eq!(mailbox.read(&mut seen), None);
}

#[test]
fn processor_events_carry_their_origin_node() {
    let mut taps = taps(7);
    let (host, _log) = talker_host(
        "df-1",
        Talk {
            event: true,
            ..Talk::default()
        },
        &taps.sinks,
    );
    let mut hosts = HostList::new();
    assert!(hosts.add(host).is_ok());
    run(&mut hosts, 0, &[Complex::new(0.1, 0.0); 256]);
    let record = wait_for(|| taps.decoded.try_recv().ok());
    assert_eq!(
        record.origin,
        Some(sdrmm_wire::EventOrigin {
            node: "df-1".to_owned(),
            transmission: 0
        })
    );
    assert_eq!(record.device_set, 7);
    assert_eq!(record.channel, NO_CHANNEL);
    assert_eq!(record.freq_hz, 433.92e6);
    assert!(
        record
            .event
            .read::<DfBearing>()
            .is_some_and(|bearing| bearing.bearing_deg == 42.0)
    );
}

#[test]
fn a_full_report_pool_counts_dropped_reports() {
    let taps = taps(0);
    let (host, _log) = talker_host(
        "df-full",
        Talk {
            report: true,
            ..Talk::default()
        },
        &taps.sinks,
    );
    let stats = host.stats().clone();
    let mut hosts = HostList::new();
    assert!(hosts.add(host).is_ok());
    {
        let _paused = PUBLISH_GATE.write().unwrap_or_else(PoisonError::into_inner);
        for block in 0..20 {
            run(&mut hosts, block * 256, &[Complex::new(0.1, 0.0); 256]);
        }
        assert_eq!(stats.dropped_reports.load(Ordering::Relaxed), 4);
    }
    let status = stats.status("df-full", "df", None);
    assert_eq!(status.dropped_reports, 4);
}

#[test]
fn a_surface_a_processor_cannot_have_is_not_counted_as_a_lost_report() {
    let taps = taps(0);
    let (host, _log) = talker_host(
        "df-surface",
        Talk {
            surface: true,
            ..Talk::default()
        },
        &taps.sinks,
    );
    let stats = host.stats().clone();
    let mut hosts = HostList::new();
    assert!(hosts.add(host).is_ok());
    for block in 0..3 {
        run(&mut hosts, block * 256, &[Complex::new(0.1, 0.0); 256]);
    }
    assert_eq!(stats.dropped_surfaces.load(Ordering::Relaxed), 3);
    assert_eq!(stats.dropped_reports.load(Ordering::Relaxed), 0);
    let status = stats.status("df-surface", "df", None);
    assert_eq!(status.dropped_surfaces, 3);
    assert_eq!(status.dropped_reports, 0);
}

#[test]
fn a_reading_past_the_wire_limit_is_truncated_and_counted() {
    let mut taps = taps(0);
    let extra = 3;
    let (host, _log) = talker_host(
        "df-long",
        Talk {
            report: true,
            peaks: usize::from(MAX_DF_PEAKS) + extra,
            ..Talk::default()
        },
        &taps.sinks,
    );
    let stats = host.stats().clone();
    let mut hosts = HostList::new();
    assert!(hosts.add(host).is_ok());
    run(&mut hosts, 0, &[Complex::new(0.1, 0.0); 256]);
    let event = wait_for(|| taps.events.try_recv().ok());
    let ArrayEvent::Report { processor, reading } = event else {
        panic!("a report");
    };
    assert_eq!(processor, "df-long");
    let Some(reading) = reading.get::<DfReading>() else {
        panic!("a df reading");
    };
    assert_eq!(reading.peaks.len(), usize::from(MAX_DF_PEAKS));
    assert_eq!(stats.truncated.load(Ordering::Relaxed), extra as u64);
    assert_eq!(stats.status("df-long", "df", None).truncated, extra as u64);
}

#[test]
fn a_steer_reaches_the_beamformer_before_the_next_block() {
    let taps = taps(0);
    let (mut beam, mut beam_log) = talker_host("beam", Talk::default(), &taps.sinks);
    beam.steer_in = SteerInput::Local("df".to_owned());
    let (df, _df_log) = talker_host(
        "df",
        Talk {
            steer: Some(30.0),
            ..Talk::default()
        },
        &taps.sinks,
    );
    let mut hosts = HostList::new();
    assert!(hosts.add(beam).is_ok());
    assert!(hosts.add(df).is_ok());
    let samples = [Complex::new(0.1, 0.0); 128];
    run(&mut hosts, 0, &samples);
    run(&mut hosts, 128, &samples);
    let first = beam_log.pop().expect("first block");
    let second = beam_log.pop().expect("second block");
    assert_eq!(first.steered, None);
    let steer = second.steered.expect("steered before the second block");
    assert!(steer.same_array);
    assert_eq!(steer.relative_deg, 30.0);
}

#[test]
fn a_steer_from_a_batched_direction_finder_reaches_the_beamformer() {
    let taps = taps(0);
    let (mut beam, mut beam_log) = talker_host("beam", Talk::default(), &taps.sinks);
    beam.steer_in = SteerInput::Local("df".to_owned());
    let (talker, _df_log) = Talker::new(Talk {
        steer: Some(40.0),
        ..Talk::default()
    });
    let df = ProcessorHost::batched(
        plan("df", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
        64,
    )
    .expect("host");
    let mut hosts = HostList::new();
    assert!(hosts.add(df).is_ok());
    assert!(hosts.add(beam).is_ok());
    let samples = [Complex::new(0.1, 0.0); 64];
    let mut first_index = 0;
    let steer = wait_for(|| {
        run(&mut hosts, first_index, &samples);
        first_index += 64;
        std::iter::from_fn(|| beam_log.pop().ok()).find_map(|heard| heard.steered)
    });
    assert!(steer.same_array);
    assert_eq!(steer.relative_deg, 40.0);
}

#[test]
fn a_steer_from_another_array_arrives_through_the_mailbox() {
    let taps = taps(0);
    let mailbox = Arc::new(SteerMailbox::default());
    let (mut beam, mut log) = talker_host("beam", Talk::default(), &taps.sinks);
    beam.steer_in = SteerInput::Remote(mailbox.clone());
    let mut hosts = HostList::new();
    assert!(hosts.add(beam).is_ok());
    mailbox.post(&Steer {
        relative_deg: 50.0,
        true_deg: None,
        ..Steer::default()
    });
    run(&mut hosts, 0, &[Complex::new(0.1, 0.0); 64]);
    assert_eq!(log.pop().expect("a block").steered, None);
    mailbox.post(&Steer {
        same_array: true,
        relative_deg: 10.0,
        true_deg: Some(100.0),
        ..Steer::default()
    });
    run(&mut hosts, 0, &[Complex::new(0.1, 0.0); 64]);
    let heard = log.pop().expect("a block");
    let steer = heard.steered.expect("steered");
    assert!(!steer.same_array);
    assert_eq!(steer.true_deg, Some(100.0));
}

#[test]
fn gates_follow_the_contract_order() {
    let taps = taps(0);
    let (talker, _log) = Talker::new(Talk::default());
    let host = ProcessorHost::with_processor(
        plan("wide", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        wide(),
        talker,
    )
    .expect("host");
    let inputs = GateInputs {
        synced: false,
        ..open()
    };
    assert_eq!(host.gate_for(&inputs), Some(ProcessorGate::Sync));
    assert_eq!(
        host.gate_for(&GateInputs {
            window: Some(ProcessorGate::Calibrating),
            ..inputs
        }),
        Some(ProcessorGate::Calibrating)
    );
    assert_eq!(
        host.gate_for(&GateInputs {
            tier: Coherence::None,
            ..inputs
        }),
        Some(ProcessorGate::Tier)
    );
    assert_eq!(host.gate_for(&open()), None);
    assert!(host.needs_corrector());
}

#[test]
fn a_batched_host_hands_full_batches_to_its_worker() {
    let taps = taps(0);
    let (talker, mut log) = Talker::new(Talk::default());
    let mut host = ProcessorHost::batched(
        plan("batch", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
        1_000,
    )
    .expect("host");
    let samples = [Complex::new(0.2, 0.0); 700];
    let identity = CorrectionSet::identity(LANES);
    for block in 0..4u64 {
        let lanes = [&samples[..], &samples[..]];
        let block = ArrayBlock {
            lanes: &lanes,
            corrected: false,
            correction: CorrectionView::identity(),
            first_index: block * 700,
            unix_ns: 0,
            generation: 0,
            gap_before: false,
            centers_hz: &[100e6, 100e6],
            cal: CalView::default(),
            pose: Pose::default(),
        };
        host.process(&block, &open(), &identity);
    }
    let first = wait_for(|| log.pop().ok());
    let second = wait_for(|| log.pop().ok());
    assert_eq!((first.first_index, first.len), (0, 1_000));
    assert_eq!((second.first_index, second.len), (1_000, 1_000));
}

#[test]
fn a_batch_that_starts_inside_a_block_carries_its_own_time() {
    const START_NS: u64 = 1_700_000_000_000_000_000;
    const BLOCK_NS: u64 = 14_583_333;
    let taps = taps(0);
    let (talker, mut log) = Talker::new(Talk::default());
    let mut host = ProcessorHost::batched(
        plan("stamped", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
        1_000,
    )
    .expect("host");
    let samples = [Complex::new(0.2, 0.0); 700];
    let identity = CorrectionSet::identity(LANES);
    for block in 0..4u64 {
        let lanes = [&samples[..], &samples[..]];
        let block = ArrayBlock {
            lanes: &lanes,
            corrected: false,
            correction: CorrectionView::identity(),
            first_index: block * 700,
            unix_ns: START_NS + block * BLOCK_NS,
            generation: 0,
            gap_before: false,
            centers_hz: &[100e6, 100e6],
            cal: CalView::default(),
            pose: Pose::default(),
        };
        host.process(&block, &open(), &identity);
    }
    let first = wait_for(|| log.pop().ok());
    let second = wait_for(|| log.pop().ok());
    assert_eq!(first.unix_ns, START_NS);
    assert_eq!(second.first_index, 1_000);
    assert_eq!(second.unix_ns, START_NS + BLOCK_NS + 6_250_000);
}

#[test]
fn a_batched_host_hands_swapped_and_refused_sinks_back() {
    let taps = taps(0);
    let (sink, _ring) = VirtualLaneSink::detached(1 << 16);
    let (talker, _log) = Talker::new(Talk {
        lanes: true,
        ..Talk::default()
    });
    let mut host = ProcessorHost::batched(
        laned_plan("laned-swap", &taps.sinks, sink),
        &frame(LANES),
        laned(),
        talker,
        100,
    )
    .expect("host");
    let (fresh, _fresh_ring) = VirtualLaneSink::detached(1 << 16);
    assert!(host.set_sink(0, fresh).is_none());
    let _previous = wait_for(|| host.returned_sink());
    let (stray, _stray_ring) = VirtualLaneSink::detached(1 << 16);
    assert!(host.set_sink(usize::MAX, stray).is_none());
    let _unused = wait_for(|| host.returned_sink());
    assert_eq!(host.stats().refused.load(Ordering::Relaxed), 1);
}

#[test]
fn a_busy_worker_drops_the_batch_and_counts_it() {
    let taps = taps(0);
    let pause = Arc::new(Mutex::new(()));
    let (talker, _log) = Talker::paused(Talk::default(), pause.clone());
    let held = pause.lock().unwrap_or_else(PoisonError::into_inner);
    let mut host = ProcessorHost::batched(
        plan("busy", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
        100,
    )
    .expect("host");
    let samples = [Complex::new(0.2, 0.0); 100];
    let identity = CorrectionSet::identity(LANES);
    for block in 0..10u64 {
        let lanes = [&samples[..], &samples[..]];
        let block = ArrayBlock {
            lanes: &lanes,
            corrected: false,
            correction: CorrectionView::identity(),
            first_index: block * 100,
            unix_ns: 0,
            generation: 0,
            gap_before: false,
            centers_hz: &[100e6, 100e6],
            cal: CalView::default(),
            pose: Pose::default(),
        };
        host.process(&block, &open(), &identity);
    }
    let dropped = host.stats().dropped_samples.load(Ordering::Relaxed);
    drop(held);
    assert!(dropped >= 500, "dropped {dropped}");
}

#[test]
fn a_passive_radar_host_refuses_a_plan_its_capture_cannot_hold() {
    let taps = taps(0);
    let built = ProcessorHost::build(
        plan(
            "radar",
            Params::new(sdrmm_array::passive_radar::PassiveRadarParams::default()),
            &taps.sinks,
            LANES,
        ),
        &frame(LANES),
    );
    match built {
        Err(EngineError::Channel(ChannelError::Refused(message))) => {
            assert_eq!(message, "Band outside the capture");
        }
        Err(other) => panic!("unexpected refusal {other}"),
        Ok(_) => panic!("FM radar started on a 48 kHz capture"),
    }
}

fn laned_plan(node: &str, sinks: &HostSinks, sink: VirtualLaneSink) -> HostPlan {
    let mut plan = plan(node, talk_params(), sinks, LANES);
    plan.sinks = vec![Some(sink)];
    plan
}

fn block_at(first_index: u64, samples: &[Complex<f32>], run: impl FnOnce(&ArrayBlock<'_>)) {
    let lanes = [samples, samples];
    run(&ArrayBlock {
        lanes: &lanes,
        corrected: false,
        correction: CorrectionView::identity(),
        first_index,
        unix_ns: 0,
        generation: 0,
        gap_before: false,
        centers_hz: &[100e6, 100e6],
        cal: CalView::default(),
        pose: Pose::default(),
    });
}

fn pushed_at(ring: &mut crate::capture_ring::CaptureConsumer) -> Vec<u64> {
    let mut starts = Vec::new();
    while ring.consume(usize::MAX, |_, index| starts.push(index)) > 0 {}
    starts
}

#[test]
fn a_lane_output_steps_over_a_jump_in_the_array_index() {
    let taps = taps(0);
    let (sink, mut ring) = VirtualLaneSink::detached(1 << 16);
    let (talker, _log) = Talker::new(Talk {
        lanes: true,
        ..Talk::default()
    });
    let mut host = ProcessorHost::with_processor(
        laned_plan("laned", &taps.sinks, sink),
        &frame(LANES),
        laned(),
        talker,
    )
    .expect("host");
    let samples = [Complex::new(0.3, 0.0); 100];
    let identity = CorrectionSet::identity(LANES);
    for first_index in [0, 100, 600] {
        block_at(first_index, &samples, |block| {
            host.process(block, &open(), &identity);
        });
    }
    assert_eq!(pushed_at(&mut ring), [0, 100, 600]);
}

#[test]
fn a_batch_the_worker_had_no_room_for_is_skipped_on_its_lane() {
    let taps = taps(0);
    let (sink, mut ring) = VirtualLaneSink::detached(1 << 16);
    let pause = Arc::new(Mutex::new(()));
    let (talker, _log) = Talker::paused(
        Talk {
            lanes: true,
            ..Talk::default()
        },
        pause.clone(),
    );
    let held = pause.lock().unwrap_or_else(PoisonError::into_inner);
    let mut host = ProcessorHost::batched(
        laned_plan("laned-busy", &taps.sinks, sink),
        &frame(LANES),
        laned(),
        talker,
        100,
    )
    .expect("host");
    let samples = [Complex::new(0.2, 0.0); 100];
    let identity = CorrectionSet::identity(LANES);
    for block in 0..10u64 {
        block_at(block * 100, &samples, |block| {
            host.process(block, &open(), &identity);
        });
    }
    assert!(host.stats().dropped_samples.load(Ordering::Relaxed) >= 500);
    drop(held);
    let mut starts = Vec::new();
    wait_for(|| {
        starts.extend(pushed_at(&mut ring));
        (starts.len() >= 3).then_some(())
    });
    block_at(1_000, &samples, |block| {
        host.process(block, &open(), &identity);
    });
    let last = wait_for(|| pushed_at(&mut ring).last().copied());
    assert_eq!(last, 1_000, "{starts:?}");
}

fn shifted(by_hz: f64) -> LiveFrame {
    let mut shifts = [0.0; sdrmm_array::MAX_LANES];
    shifts[..LANES].fill(by_hz);
    frame(LANES).shifted(&shifts)
}

fn block_heard(frame: &LiveFrame, first_index: u64, run: impl FnOnce(&ArrayBlock<'_>)) {
    let samples = [Complex::new(0.2, 0.0); 100];
    block_at(first_index, &samples, |block| {
        run(&ArrayBlock {
            centers_hz: &frame.lane_centers_hz,
            lanes: block.lanes,
            correction: CorrectionView::identity(),
            ..*block
        });
    });
}

fn shifts_at(ring: &mut crate::capture_ring::CaptureConsumer) -> Vec<(u64, f64)> {
    let mut spans = Vec::new();
    while let Some(shift_hz) = ring.front() {
        ring.consume(usize::MAX, |_, index| spans.push((index, shift_hz)));
    }
    spans
}

#[test]
fn a_shifted_frame_moves_every_centre_and_keeps_the_rest() {
    let moved = shifted(2e6);
    assert_eq!((moved.center_hz, moved.shift_hz), (102e6, 2e6));
    assert_eq!(moved.lane_centers_hz, [102e6; LANES]);
    assert_eq!(shifted(0.0), frame(LANES));
    assert_eq!(crate::array::array_shift(&[1e6, 3e6]), 2e6);
    assert_eq!(crate::array::array_shift(&[0.3; 3]), 0.3);
}

#[test]
fn a_batch_worker_retunes_between_the_jobs_the_retune_fell_between() {
    let taps = taps(0);
    let (sink, mut ring) = VirtualLaneSink::detached(1 << 16);
    let pause = Arc::new(Mutex::new(()));
    let talk = Talk {
        lanes: true,
        ..Talk::default()
    };
    let (talker, mut log) = Talker::paused(talk, pause.clone());
    let held = pause.lock().unwrap_or_else(PoisonError::into_inner);
    let mut host = ProcessorHost::batched(
        laned_plan("retuned", &taps.sinks, sink),
        &frame(LANES),
        laned(),
        talker,
        250,
    )
    .expect("host");
    let identity = CorrectionSet::identity(LANES);
    let moved = shifted(2e6);
    for first_index in [0, 100] {
        block_heard(&frame(LANES), first_index, |block| {
            host.process(block, &open(), &identity);
        });
    }
    host.retune(&moved);
    for first_index in [200, 300, 400] {
        block_heard(&moved, first_index, |block| {
            host.process(block, &open(), &identity);
        });
    }
    drop(held);
    let first = wait_for(|| log.pop().ok());
    let second = wait_for(|| log.pop().ok());
    assert_eq!((first.first_index, first.len), (0, 200));
    assert_eq!((first.center_hz, first.tuned_hz), (100e6, None));
    assert_eq!((second.first_index, second.len), (200, 250));
    assert_eq!((second.center_hz, second.tuned_hz), (102e6, Some(102e6)));
    let mut spans = Vec::new();
    wait_for(|| {
        spans.extend(shifts_at(&mut ring));
        (spans.len() == 2).then_some(())
    });
    assert_eq!(spans, [(0, 0.0), (200, 2e6)]);
}

#[test]
fn a_dropped_job_hands_its_retune_to_the_next() {
    let taps = taps(0);
    let pause = Arc::new(Mutex::new(()));
    let (talker, mut log) = Talker::paused(Talk::default(), pause.clone());
    let held = pause.lock().unwrap_or_else(PoisonError::into_inner);
    let mut host = ProcessorHost::batched(
        plan("late", talk_params(), &taps.sinks, LANES),
        &frame(LANES),
        talker_descriptor(),
        talker,
        100,
    )
    .expect("host");
    let identity = CorrectionSet::identity(LANES);
    for block in 0..10 {
        block_heard(&frame(LANES), block * 100, |block| {
            host.process(block, &open(), &identity);
        });
    }
    let moved = shifted(2e6);
    host.retune(&moved);
    for block in 10..14 {
        block_heard(&moved, block * 100, |block| {
            host.process(block, &open(), &identity);
        });
    }
    drop(held);
    let mut first_index = 1_400;
    let heard = wait_for(|| {
        block_heard(&moved, first_index, |block| {
            host.process(block, &open(), &identity);
        });
        first_index += 100;
        std::iter::from_fn(|| log.pop().ok()).find(|heard| heard.center_hz == 102e6)
    });
    assert_eq!(heard.tuned_hz, Some(102e6));
}

#[test]
fn a_host_built_before_a_retune_takes_it_when_it_is_installed() {
    let taps = taps(0);
    let (sink, mut ring) = VirtualLaneSink::detached(1 << 16);
    let talk = Talk {
        lanes: true,
        ..Talk::default()
    };
    let (talker, mut log) = Talker::new(talk);
    let mut host = ProcessorHost::with_processor(
        laned_plan("stale", &taps.sinks, sink),
        &frame(LANES),
        laned(),
        talker,
    )
    .expect("host");
    let (fresh, mut fresh_ring) = VirtualLaneSink::detached(1 << 16);
    let moved = shifted(2e6);
    host.follow(&frame(LANES));
    host.follow(&moved);
    let identity = CorrectionSet::identity(LANES);
    block_heard(&moved, 0, |block| {
        host.process(block, &open(), &identity);
    });
    assert_eq!(log.pop().expect("a block").tuned_hz, Some(102e6));
    assert_eq!(shifts_at(&mut ring), [(0, 2e6)]);
    host.set_sink(0, fresh).expect("the old sink");
    block_heard(&moved, 100, |block| {
        host.process(block, &open(), &identity);
    });
    assert_eq!(shifts_at(&mut fresh_ring)[0].1, 2e6);
}
