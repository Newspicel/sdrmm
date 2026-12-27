#![allow(clippy::expect_used)]

use std::sync::{Mutex, mpsc};

use sdrmm_array::Steer;
use sdrmm_device::{DeviceError, TxStream};
use sdrmm_dsp::array::manifold::wavelength_m;
use sdrmm_wire::{ArrayGeometry, TransmitSettings};

use super::*;
use crate::transmit::worker::{AirTap, TxCommand, TxShared, Worker, encoded};

const RATE: f64 = 48_000.0;
const RADIO: Band = Band {
    center_hz: 145_000_000.0,
    sample_rate: 240_000.0,
};
const SENT_HZ: f64 = RADIO.center_hz + 30_000.0;
const LANES: [u32; 2] = [0, 1];
/// The calibration stretch trouble falls in, counted from one: the second antenna's first turn.
const TROUBLED: u32 = 3;

/// Two antennas half a wave apart on an east-west line, facing north.
fn half_wave() -> TransmitArrayParams {
    TransmitArrayParams {
        geometry: ArrayGeometry::Ula {
            spacing_m: wavelength_m(SENT_HZ) / 2.0,
            axis_deg: 90.0,
        },
        ..TransmitArrayParams::default()
    }
}

fn formed(params: &TransmitArrayParams, steer: Option<Arc<SteerMailbox>>) -> (Beam, BeamView) {
    let aim = BeamAim::of(params, LANES.len()).expect("an aim");
    let beam = Beam::new(aim, steer, Arc::new(BeamShared::default()));
    let view = beam.view("beam", &LANES);
    (beam, view)
}

fn pointed(beam: &mut Beam) -> WeightRamp {
    let mut ramp = WeightRamp::new(LANES.len());
    beam.point(SENT_HZ, RADIO.sample_rate, &mut ramp);
    ramp
}

fn level_at(db: f32) -> u8 {
    PatternView::level(10f32.powf(db / 10.0))
}

fn point_of(azimuth_deg: f64) -> usize {
    (azimuth_deg / 360.0 * TRANSMIT_PATTERN_POINTS as f64).round() as usize
}

#[test]
fn a_beam_points_where_it_is_set_until_a_bearing_is_wired() {
    let mailbox = Arc::new(SteerMailbox::default());
    let params = TransmitArrayParams {
        azimuth_deg: 30.0,
        forward_deg: 10.0,
        ..half_wave()
    };
    let (mut beam, view) = formed(&params, Some(mailbox.clone()));
    let mut ramp = pointed(&mut beam);
    let set = view.status(SENT_HZ);
    assert_eq!(set.beam.steer_deg, Some(30.0));
    assert_eq!(set.error, None);
    assert_eq!(set.lanes, LANES);
    assert_eq!(set.beam.pattern[point_of(30.0)], 255, "{:?}", set.beam);
    assert!(set.beam.pattern[point_of(210.0)] < level_at(-20.0));

    mailbox.post(&Steer {
        relative_deg: 200.0,
        true_deg: Some(100.0),
        ..Steer::default()
    });
    beam.point(SENT_HZ, RADIO.sample_rate, &mut ramp);
    let followed = view.status(SENT_HZ);
    assert_eq!(
        followed.beam.steer_deg,
        Some(90.0),
        "true bearing less forward"
    );
    assert_eq!(followed.beam.pattern[point_of(90.0)], 255);
    assert!(followed.beam.pattern[point_of(0.0)] < level_at(-20.0));
    let [first, second] = followed.beam.weights[..] else {
        panic!("two elements: {followed:?}");
    };
    let apart = (second.phase_deg - first.phase_deg).rem_euclid(360.0);
    assert!(
        (apart - 180.0).abs() < 0.5,
        "endfire is half a turn: {apart}"
    );

    mailbox.post(&Steer {
        relative_deg: 45.0,
        true_deg: None,
        ..Steer::default()
    });
    beam.point(SENT_HZ, RADIO.sample_rate, &mut ramp);
    assert_eq!(view.status(SENT_HZ).beam.steer_deg, Some(45.0));
}

#[test]
fn a_calibration_holds_along_a_pass_and_ends_with_a_retune() {
    let shared = Arc::new(BeamShared::default());
    let mut chains = [ONE; MAX_ORDER];
    chains[1] = Complex::from_polar(0.8, 0.7);
    shared.keep(&Measured {
        chains,
        freq_hz: SENT_HZ,
    });
    let aim = BeamAim::of(&half_wave(), LANES.len()).expect("an aim");
    let mut beam = Beam::new(aim, None, shared.clone());
    let mut ramp = pointed(&mut beam);
    let calibrated = load(&shared.drive, LANES.len());
    let half = SENT_HZ * FREQUENCY_STEP / 2.0;
    for step in 1..=100 {
        let glided = SENT_HZ + half * f64::from(step) / 100.0;
        assert!(!beam.point(glided, RADIO.sample_rate, &mut ramp));
    }
    assert!(beam.view("beam", &LANES).status(SENT_HZ).calibrated);

    for step in 1..=10 {
        let crept = SENT_HZ + half * (1.0 + f64::from(step) / 5.0);
        beam.point(crept, RADIO.sample_rate, &mut ramp);
    }
    assert!(!beam.view("beam", &LANES).status(SENT_HZ).calibrated);
    let bare = load(&shared.drive, LANES.len());
    assert_ne!(
        bare.as_slice(),
        calibrated.as_slice(),
        "the old chains are out of the drive"
    );
}

#[test]
fn a_null_the_array_cannot_keep_mutes_it() {
    let params = TransmitArrayParams {
        azimuth_deg: 20.0,
        nulls_deg: vec![20.0],
        ..half_wave()
    };
    let (mut beam, view) = formed(&params, None);
    let ramp = pointed(&mut beam);
    let muted = view.status(SENT_HZ);
    assert_eq!(muted.error.as_deref(), Some("A null sits in the beam"));
    assert_eq!(muted.beam.nulls_deg, [20.0]);
    assert!(
        muted
            .beam
            .weights
            .iter()
            .all(|fed| fed.amplitude_db == FLOOR_DB)
    );
    assert_eq!(muted.beam.pattern, vec![0; TRANSMIT_PATTERN_POINTS]);
    assert!(ramp.current().as_slice().iter().all(|fed| *fed == ZERO));

    let mut kept = TransmitArrayParams {
        nulls_deg: vec![90.0],
        ..params
    };
    let (mut beam, view) = formed(&kept, None);
    pointed(&mut beam);
    let nulled = view.status(SENT_HZ);
    assert_eq!(nulled.error, None);
    assert_eq!(nulled.beam.pattern[point_of(90.0)], 0);

    kept.nulls_deg = vec![90.0, 60.0];
    beam.set(BeamAim::of(&kept, LANES.len()).expect("an aim"));
    pointed(&mut beam);
    assert_eq!(
        view.status(SENT_HZ).error.as_deref(),
        Some("Too many nulls for this array")
    );
}

#[test]
fn a_probe_lane_off_the_transmit_frequency_starts_no_calibration() {
    let (mut beam, view) = formed(&half_wave(), None);
    let mut ramp = pointed(&mut beam);
    let (_tap, feed) = probe(Band {
        center_hz: SENT_HZ + 1_000_000.0,
        sample_rate: RADIO.sample_rate,
    });
    let rates = Rates {
        source: RATE,
        radio: RADIO.sample_rate,
    };
    beam.calibrate(feed, SENT_HZ, rates, 0, &mut ramp);
    assert!(!beam.calibrating());
    let status = view.status(SENT_HZ);
    assert_eq!(status.calibrating, None);
    assert_eq!(
        status.error.as_deref(),
        Some("The probe lane does not cover the transmit frequency")
    );
}

#[test]
fn an_array_must_fit_its_lanes() {
    assert!(BeamAim::of(&half_wave(), 1).is_err());
    let loud = TransmitArrayParams {
        trim_gain_db: vec![0.0, 90.0],
        ..half_wave()
    };
    assert!(BeamAim::of(&loud, 2).is_err());
}

#[derive(Default)]
struct Aired {
    lanes: Vec<Vec<Sample>>,
    ends: usize,
}

/// A radio whose antennas a probe hears, each over its own path.
struct Heard {
    aired: Arc<Mutex<Aired>>,
    paths: Vec<Sample>,
    probe: Option<ProbeTap>,
    spell: Option<Spell>,
}

const FADE: f32 = 0.85;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trouble {
    /// The radio has no samples for the air.
    Dry,
    /// The probe hears fainter, the radio none the wiser.
    Faded,
}

impl Trouble {
    const fn gain(self) -> f32 {
        match self {
            Self::Dry => 0.0,
            Self::Faded => FADE,
        }
    }
}

/// Trouble that lasts one calibration stretch and does not come back.
struct Spell {
    trouble: Trouble,
    beam: Arc<BeamShared>,
    begun: bool,
    over: bool,
}

impl Spell {
    const fn new(trouble: Trouble, beam: Arc<BeamShared>) -> Self {
        Self {
            trouble,
            beam,
            begun: false,
            over: false,
        }
    }

    fn gain(&mut self) -> f32 {
        let struck = !self.over && self.beam.step.load(Ordering::Relaxed) == TROUBLED;
        self.over |= self.begun && !struck;
        self.begun |= struck;
        if struck { self.trouble.gain() } else { 1.0 }
    }
}

impl TxStream for Heard {
    fn write_channels(
        &mut self,
        channels: &[&[Sample]],
        _timeout: Duration,
        end_burst: bool,
    ) -> Result<usize, DeviceError> {
        let len = channels[0].len();
        let gain = self.spell.as_mut().map_or(1.0, Spell::gain);
        let mixed: Vec<Sample> = (0..len)
            .map(|at| {
                let heard: Sample = channels
                    .iter()
                    .zip(&self.paths)
                    .map(|(lane, path)| lane[at] * path)
                    .sum();
                heard * gain
            })
            .collect();
        if self.probe.as_mut().is_some_and(|tap| !tap.push(&mixed)) {
            self.probe = None;
        }
        let mut aired = self.aired.lock().expect("aired");
        aired.lanes.resize(channels.len(), Vec::new());
        for (kept, lane) in aired.lanes.iter_mut().zip(channels) {
            kept.extend_from_slice(lane);
        }
        aired.ends += usize::from(end_burst);
        Ok(len)
    }

    fn stop(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }

    fn underflows(&self) -> u64 {
        let dry = |spell: &Spell| spell.begun && spell.trouble == Trouble::Dry;
        u64::from(self.spell.as_ref().is_some_and(dry))
    }
}

struct Rig {
    aired: Arc<Mutex<Aired>>,
    view: Option<BeamView>,
    shared: Arc<TxShared>,
    commands: mpsc::Sender<TxCommand>,
    stop: sdrmm_device::Stop,
    thread: Option<std::thread::JoinHandle<()>>,
    air: AirTap,
}

impl Rig {
    fn new(
        params: Option<&TransmitArrayParams>,
        paths: &[Sample],
        probe: Option<ProbeTap>,
    ) -> Self {
        Self::of_streams(1, params, paths, probe)
    }

    fn of_streams(
        streams: usize,
        params: Option<&TransmitArrayParams>,
        paths: &[Sample],
        probe: Option<ProbeTap>,
    ) -> Self {
        Self::troubled(streams, params, paths, probe, None)
    }

    /// A rig whose first calibration meets `trouble`.
    fn troubled(
        streams: usize,
        params: Option<&TransmitArrayParams>,
        paths: &[Sample],
        probe: Option<ProbeTap>,
        trouble: Option<Trouble>,
    ) -> Self {
        let shared = Arc::new(TxShared::default());
        let (air, source) = encoded(RATE, streams, &shared);
        let aired = Arc::new(Mutex::new(Aired::default()));
        let (beam, view) = params.map(|params| formed(params, None)).unzip();
        let spell = trouble
            .zip(view.as_ref())
            .map(|(trouble, view): (_, &BeamView)| Spell::new(trouble, view.shared.clone()));
        let radio = Heard {
            aired: aired.clone(),
            paths: paths.to_vec(),
            probe,
            spell,
        };
        let settings = TransmitSettings {
            frequency_hz: Some(SENT_HZ),
            level_db: 0.0,
            ..TransmitSettings::default()
        };
        let worker = Worker::new(Box::new(radio), source, RADIO, settings, shared.clone())
            .fanned(LANES.len(), beam);
        let (commands, received) = mpsc::channel();
        let stop = sdrmm_device::Stop::default();
        let halt = stop.clone();
        let thread = std::thread::spawn(move || worker.run(&received, &halt));
        Self {
            aired,
            view,
            shared,
            commands,
            stop,
            thread: Some(thread),
            air,
        }
    }

    /// Keys a full-scale burst and waits for the radio to have all of it.
    fn burst(&mut self) {
        self.burst_of(&[ONE]);
    }

    /// Keys a burst that holds every stream at its value in `frame`.
    fn burst_of(&mut self, frame: &[Sample]) {
        let before = self.aired.lock().expect("aired").ends;
        let ones = frame.repeat(4_800);
        assert!(self.air.push(&ones, ones.len(), 0));
        assert!(self.air.push(&[ZERO], 0, 0));
        self.until("ended the burst", |rig| {
            rig.aired.lock().expect("aired").ends > before
        });
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            let status = self.shared.status("tx", &TransmitSettings::default());
            assert!(Instant::now() < deadline, "never {what}: {status:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn array(&self) -> TransmitArrayStatus {
        self.view.as_ref().expect("a beam").status(SENT_HZ)
    }

    /// What both lanes carried in the middle of the last burst.
    fn mid(&self) -> [Sample; 2] {
        let aired = self.aired.lock().expect("aired");
        let loud = |lane: &Vec<Sample>| lane.iter().rposition(|sample| sample.norm() > 0.3);
        let at = aired
            .lanes
            .iter()
            .filter_map(loud)
            .max()
            .expect("a keyed stretch")
            - 2_000;
        [aired.lanes[0][at], aired.lanes[1][at]]
    }

    /// What the second lane carried against the first, mid burst.
    fn second_against_first(&self) -> Sample {
        let aired = self.aired.lock().expect("aired");
        let first = &aired.lanes[0];
        let at = first
            .iter()
            .rposition(|sample| sample.norm() > 0.5)
            .expect("a keyed stretch")
            - 2_000;
        aired.lanes[1][at] / first[at]
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.request();
        if let Some(thread) = self.thread.take() {
            thread.join().expect("worker");
        }
    }
}

#[test]
fn two_lanes_wired_to_one_transmitter_carry_the_same_signal() {
    let mut rig = Rig::new(None, &[ONE, ONE], None);
    rig.burst();
    let aired = rig.aired.lock().expect("aired");
    assert_eq!(aired.lanes.len(), 2);
    assert_eq!(aired.lanes[0], aired.lanes[1]);
    assert!(aired.lanes[0].iter().any(|sample| sample.norm() > 0.9));
}

#[test]
fn two_streams_without_a_beam_each_take_a_lane() {
    let half = Sample::new(0.0, 0.5);
    let mut rig = Rig::of_streams(2, None, &[ONE, ONE], None);
    rig.burst_of(&[ONE, half]);
    let [first, second] = rig.mid();
    assert!((second / first - half).norm() < 0.01, "{first} {second}");
}

#[test]
fn an_array_lays_a_second_stream_across_the_beam() {
    let endfire = TransmitArrayParams {
        azimuth_deg: 90.0,
        ..half_wave()
    };
    let mut rig = Rig::of_streams(2, Some(&endfire), &[ONE, ONE], None);
    rig.burst_of(&[ONE, ZERO]);
    let beam = rig.mid();
    rig.burst_of(&[ZERO, ONE]);
    let across = rig.mid();
    assert!(beam.iter().chain(&across).all(|lane| lane.norm() > 0.5));
    let leak = beam[0].conj() * across[0] + beam[1].conj() * across[1];
    assert!(leak.norm() < 0.03, "{beam:?} {across:?}");
    rig.burst_of(&[ONE, ONE]);
    let both = rig.mid();
    for lane in 0..2 {
        assert!((both[lane] - beam[lane] - across[lane]).norm() < 0.03);
    }
}

#[test]
fn more_streams_than_lanes_are_refused() {
    let shared = Arc::new(TxShared::default());
    let (_air, source) = encoded(RATE, 2, &shared);
    let radio = Heard {
        aired: Arc::default(),
        paths: vec![ONE],
        probe: None,
        spell: None,
    };
    let _worker = Worker::new(
        Box::new(radio),
        source,
        RADIO,
        TransmitSettings::default(),
        shared.clone(),
    );
    let status = shared.status("tx", &TransmitSettings::default());
    assert_eq!(
        status.error.as_deref(),
        Some("2 streams need as many transmit lanes")
    );
}

#[test]
fn an_array_feeds_each_lane_the_burst_under_its_own_weight() {
    let endfire = TransmitArrayParams {
        azimuth_deg: 90.0,
        ..half_wave()
    };
    let mut rig = Rig::new(Some(&endfire), &[ONE, ONE], None);
    rig.burst();
    let ratio = rig.second_against_first();
    assert!((ratio + ONE).norm() < 0.01, "half a turn apart: {ratio}");

    let broadside = BeamAim::of(&half_wave(), LANES.len()).expect("an aim");
    rig.commands
        .send(TxCommand::Aim(broadside))
        .expect("turned");
    rig.until("turned the beam", |rig| {
        rig.array().beam.steer_deg == Some(0.0)
    });
    rig.burst();
    let ratio = rig.second_against_first();
    assert!((ratio - ONE).norm() < 0.01, "in step: {ratio}");
}

#[test]
fn calibrating_measures_each_chain_and_takes_it_out_of_the_drive() {
    let params = TransmitArrayParams {
        probe_deg: 60.0,
        ..half_wave()
    };
    let chain = Complex::from_polar(0.8f32, 40f32.to_radians());
    let aim = BeamAim::of(&params, LANES.len()).expect("an aim");
    let mut towards = [ZERO; 2];
    aim.manifold
        .steer(SENT_HZ, Direction::horizon(60.0), &mut towards);
    let paths = [towards[0], chain * towards[1]];
    let (tap, feed) = probe(RADIO);
    let mut rig = Rig::new(Some(&params), &paths, Some(tap));
    rig.until("pointed", |rig| rig.array().beam.steer_deg.is_some());
    assert!(!rig.array().calibrated);

    rig.commands
        .send(TxCommand::Calibrate(feed))
        .expect("asked");
    rig.until("started calibrating", |rig| {
        rig.array().calibrating.is_some()
    });
    let progress = rig.array().calibrating.expect("progress");
    assert_eq!(progress.steps, 6);
    rig.until("calibrated", |rig| rig.array().calibrating.is_none());
    let done = rig.array();
    assert_eq!(done.error, None);
    assert!(done.calibrated);
    rig.until("back off the air", |rig| {
        rig.shared.status("tx", &TransmitSettings::default()).phase
            == sdrmm_wire::TransmitPhase::Idle
    });

    rig.until("fed the measured drive", |rig| {
        rig.array().beam.weights[1].amplitude_db > -0.01
    });
    let [first, second] = rig.array().beam.weights[..] else {
        panic!("two elements");
    };
    assert!(
        (first.amplitude_db - 20.0 * 0.8f32.log10()).abs() < 0.1,
        "{first:?}"
    );
    let turned = (second.phase_deg - first.phase_deg + 40.0 + 180.0).rem_euclid(360.0) - 180.0;
    assert!(turned.abs() < 1.0, "{first:?} {second:?}");

    rig.burst();
    let radiated = rig.second_against_first() * chain;
    assert!(
        (radiated - ONE).norm() < 0.02,
        "in step on the air: {radiated}"
    );
}

#[test]
fn a_calibration_whose_reading_moved_is_measured_again() {
    let params = half_wave();
    let chain = Complex::from_polar(0.8f32, 40f32.to_radians());
    let paths = [ONE, chain];
    let (tap, feed) = probe(RADIO);
    let rig = Rig::troubled(1, Some(&params), &paths, Some(tap), Some(Trouble::Faded));
    rig.until("pointed", |rig| rig.array().beam.steer_deg.is_some());
    rig.commands
        .send(TxCommand::Calibrate(feed))
        .expect("asked");
    rig.until("started calibrating", |rig| {
        rig.array().calibrating.is_some()
    });
    rig.until("calibrated", |rig| rig.array().calibrating.is_none());
    let done = rig.array();
    assert_eq!(done.error, None);
    assert!(done.calibrated);
    assert_eq!(
        rig.aired.lock().expect("aired").ends,
        2,
        "the pilot went out twice"
    );
}

#[test]
fn a_calibration_the_radio_ran_dry_in_is_measured_again() {
    let params = TransmitArrayParams {
        probe_deg: 60.0,
        ..half_wave()
    };
    let chain = Complex::from_polar(0.8f32, 40f32.to_radians());
    let aim = BeamAim::of(&params, LANES.len()).expect("an aim");
    let mut towards = [ZERO; 2];
    aim.manifold
        .steer(SENT_HZ, Direction::horizon(60.0), &mut towards);
    let paths = [towards[0], chain * towards[1]];
    let (tap, feed) = probe(RADIO);
    let rig = Rig::troubled(1, Some(&params), &paths, Some(tap), Some(Trouble::Dry));
    rig.until("pointed", |rig| rig.array().beam.steer_deg.is_some());

    rig.commands
        .send(TxCommand::Calibrate(feed))
        .expect("asked");
    rig.until("started calibrating", |rig| {
        rig.array().calibrating.is_some()
    });
    rig.until("calibrated", |rig| rig.array().calibrating.is_none());
    let done = rig.array();
    assert_eq!(done.error, None);
    assert!(done.calibrated);
    assert_eq!(
        rig.aired.lock().expect("aired").ends,
        2,
        "the pilot went out twice"
    );
    rig.until("fed the measured drive", |rig| {
        rig.array().beam.weights[1].amplitude_db > -0.01
    });
    let [first, second] = rig.array().beam.weights[..] else {
        panic!("two elements");
    };
    assert!(
        (first.amplitude_db - 20.0 * 0.8f32.log10()).abs() < 0.1,
        "{first:?}"
    );
    let turned = (second.phase_deg - first.phase_deg + 40.0 + 180.0).rem_euclid(360.0) - 180.0;
    assert!(turned.abs() < 1.0, "{first:?} {second:?}");
}
