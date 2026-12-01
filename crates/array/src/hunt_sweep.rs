use std::f64::consts::SQRT_2;

use sdrmm_dsp::{
    array::sweep::{
        HeadingSample, LevelSample, SweepBearing, SweepConfig, SweepEstimator, SweepPhase,
        SweepReject,
    },
    math::special::{erf, norm_deg},
};
use sdrmm_wire::{
    BearingSource, DfBearing, HuntSweep, HuntSweepParams, PositionFix, SweepState,
    hunt::HUNT_SWEEP_BINS, patch::MAX_NODE_ID_LEN,
};

use crate::df::MAX_STATION_ID_LEN;
use crate::pose_clock::PoseClock;
use sdrmm_decoder::ChannelError;

const DEFAULT_HEADING_SIGMA_DEG: f32 = 10.0;
const MAX_HEADING_AGE_S: f64 = 2.0;
const MOVING_MPS: f64 = 1.0;
const CONFIDENCE_WINDOW_DEG: f64 = 5.0;
const LIKELIHOOD_FLOOR: f32 = 0.02;
const NANOS_PER_S: f64 = 1e9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MarkRefusal {
    #[error("No heading")]
    NoHeading,
    #[error("No position")]
    NoPosition,
}

pub struct SweepDf {
    node: String,
    station_id: String,
    params: HuntSweepParams,
    estimator: SweepEstimator,
    clock: PoseClock,
    on: bool,
    last_fix: Option<PositionFix>,
    last_heading: Option<HeadingSample>,
    bearing: SweepBearing,
    status: HuntSweep,
}

struct Estimate {
    bearing_deg: f64,
    sigma_deg: f64,
    confidence: f64,
    source: BearingSource,
    likelihood: Vec<u8>,
}

impl SweepDf {
    pub fn new(
        node: String,
        station_id: String,
        params: &HuntSweepParams,
    ) -> Result<Self, ChannelError> {
        checked(params)?;
        named(&node, MAX_NODE_ID_LEN, "Bad hunt node")?;
        named(&station_id, MAX_STATION_ID_LEN, "Bad station id")?;
        Ok(Self {
            node,
            station_id,
            params: *params,
            estimator: SweepEstimator::new(config(params)),
            clock: PoseClock::new(),
            on: false,
            last_fix: None,
            last_heading: None,
            bearing: SweepBearing::default(),
            status: HuntSweep {
                bins: vec![0; HUNT_SWEEP_BINS],
                ..HuntSweep::default()
            },
        })
    }

    pub fn apply(&mut self, params: &HuntSweepParams) -> Result<(), ChannelError> {
        checked(params)?;
        let turn = params.mount_offset_deg - self.params.mount_offset_deg;
        if let Some(heading) = &mut self.last_heading {
            heading.heading_deg = norm_deg(heading.heading_deg + turn);
        }
        self.params = *params;
        self.estimator.configure(config(params));
        Ok(())
    }

    pub fn set_on(&mut self, on: bool) {
        self.on = on;
        if !on {
            self.status.state = SweepState::Off;
            return;
        }
        self.estimator.reset();
        if let Some(heading) = self.last_heading {
            self.estimator.push_heading(heading);
        }
        self.status.bins.fill(0);
        self.status.peak_deg = None;
        self.status.sigma_deg = None;
        self.status.fit = None;
        self.status.contrast_db = None;
        self.status.covered_deg = 0.0;
        self.status.rate_dps = 0.0;
        self.status.state = if self.last_heading.is_some() {
            SweepState::Idle
        } else {
            SweepState::NoHeading
        };
    }

    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.on
    }

    pub fn pose(&mut self, fix: &PositionFix, received_s: f64) -> Result<(), ChannelError> {
        fix.validate()
            .map_err(|problem| ChannelError::InvalidPayload(problem.to_owned()))?;
        let fix_ns = fix_time_ns(&fix.time)?;
        let received_ns = (received_s * NANOS_PER_S) as i64;
        let taken_ns = self.clock.taken_ns(fix_ns, received_ns, fix.time_synced);
        let t_s = taken_ns as f64 / NANOS_PER_S;
        self.last_heading = fix.attitude.heading_deg.map(|heading| HeadingSample {
            t_s,
            heading_deg: norm_deg(heading + self.params.mount_offset_deg),
            sigma_deg: fix
                .attitude
                .heading_accuracy_deg
                .map_or(DEFAULT_HEADING_SIGMA_DEG, |deg| deg as f32),
        });
        self.last_fix = Some(fix.clone());
        self.status.heading_deg = self.last_heading.map(|heading| heading.heading_deg as f32);
        match self.last_heading {
            Some(heading) => self.estimator.push_heading(heading),
            None if self.on => self.status.state = SweepState::NoHeading,
            None => {}
        }
        Ok(())
    }

    pub fn level(&mut self, level_db: f32, at_s: f64, freq_hz: f64) -> Option<DfBearing> {
        if !self.on {
            return None;
        }
        let sample = LevelSample {
            t_s: at_s,
            level_db,
        };
        let outcome = self.estimator.push_level(sample, &mut self.bearing);
        self.refresh(at_s);
        match outcome {
            Some(Ok(())) => self.accept(freq_hz),
            Some(Err(reject)) => {
                self.status.state = rejected(reject);
                None
            }
            None => {
                self.status.state = self.waiting_state(at_s);
                None
            }
        }
    }

    pub fn mark(&self, at_s: f64, freq_hz: f64) -> Result<DfBearing, MarkRefusal> {
        let fix = self.last_fix.as_ref().ok_or(MarkRefusal::NoPosition)?;
        let heading = self.current_heading(at_s).ok_or(MarkRefusal::NoHeading)?;
        let sigma_deg = (self.params.beamwidth_deg / 4.0).max(f64::from(heading.sigma_deg));
        let estimate = Estimate {
            bearing_deg: heading.heading_deg,
            sigma_deg,
            confidence: erf(CONFIDENCE_WINDOW_DEG / (sigma_deg * SQRT_2)),
            source: BearingSource::Mark,
            likelihood: Vec::new(),
        };
        Ok(self.event(fix, Some(heading), freq_hz, estimate))
    }

    #[must_use]
    pub const fn status(&self) -> &HuntSweep {
        &self.status
    }

    fn accept(&mut self, freq_hz: f64) -> Option<DfBearing> {
        self.status.state = SweepState::Done;
        self.status.peak_deg = Some(self.bearing.bearing_deg as f32);
        self.status.sigma_deg = Some(self.bearing.sigma_deg);
        self.status.fit = Some(self.bearing.fit);
        self.status.contrast_db = Some(self.bearing.contrast_db);
        let fix = self.last_fix.as_ref()?;
        let estimate = Estimate {
            bearing_deg: self.bearing.bearing_deg,
            sigma_deg: f64::from(self.bearing.sigma_deg),
            confidence: f64::from(self.bearing.confidence),
            source: BearingSource::Sweep,
            likelihood: quantized(&self.bearing.likelihood),
        };
        Some(self.event(fix, self.last_heading, freq_hz, estimate))
    }

    fn event(
        &self,
        fix: &PositionFix,
        heading: Option<HeadingSample>,
        freq_hz: f64,
        estimate: Estimate,
    ) -> DfBearing {
        DfBearing {
            bearing_deg: estimate.bearing_deg as f32,
            confidence: estimate.confidence as f32,
            lat: Some(fix.latitude),
            lon: Some(fix.longitude),
            station_id: Some(self.station_id.clone()),
            node: self.node.clone(),
            sigma_deg: estimate.sigma_deg as f32,
            accuracy_m: fix.accuracy_m.map(|metres| metres as f32),
            heading_deg: heading.map(|heading| heading.heading_deg as f32),
            heading_sigma_deg: heading.map(|heading| heading.sigma_deg),
            relative_deg: None,
            mirror_deg: None,
            freq_hz: Some(freq_hz),
            source: estimate.source,
            moving: fix.speed_mps.is_some_and(|speed| speed > MOVING_MPS),
            others: Vec::new(),
            likelihood: estimate.likelihood,
            snr_db: None,
        }
    }

    fn current_heading(&self, at_s: f64) -> Option<HeadingSample> {
        self.last_heading
            .filter(|heading| at_s - heading.t_s <= MAX_HEADING_AGE_S)
    }

    fn waiting_state(&self, at_s: f64) -> SweepState {
        if self.current_heading(at_s).is_none() {
            return SweepState::NoHeading;
        }
        match self.estimator.phase() {
            SweepPhase::Sweeping { .. } => SweepState::Sweeping,
            SweepPhase::Idle if is_outcome(self.status.state) => self.status.state,
            SweepPhase::Idle => SweepState::Idle,
        }
    }

    fn refresh(&mut self, at_s: f64) {
        let bins = self.estimator.bins();
        let (low, high) = bins
            .iter()
            .filter(|value| value.is_finite())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), &value| {
                (low.min(value), high.max(value))
            });
        let range = high - low;
        for (scaled, &value) in self.status.bins.iter_mut().zip(bins) {
            *scaled = match (value.is_finite(), range > 0.0) {
                (false, _) => 0,
                (true, false) => u8::MAX,
                (true, true) => (255.0 * (value - low) / range).round() as u8,
            };
        }
        self.status.covered_deg = self.estimator.covered_deg();
        self.status.rate_dps = match self.estimator.phase() {
            SweepPhase::Sweeping { rate_dps, .. } => rate_dps,
            SweepPhase::Idle => 0.0,
        };
        self.status.lag_ms = (self.estimator.lag_s() * 1_000.0) as f32;
        self.status.heading_deg = self
            .current_heading(at_s)
            .map(|heading| heading.heading_deg as f32);
    }
}

fn checked(params: &HuntSweepParams) -> Result<(), ChannelError> {
    params.problem().map_or(Ok(()), |problem| {
        Err(ChannelError::InvalidSettings(problem.to_owned()))
    })
}

fn named(id: &str, longest: usize, problem: &str) -> Result<(), ChannelError> {
    if id.is_empty() || id.len() > longest {
        return Err(ChannelError::InvalidSettings(problem.to_owned()));
    }
    Ok(())
}

fn config(params: &HuntSweepParams) -> SweepConfig {
    SweepConfig {
        beamwidth_deg: params.beamwidth_deg,
        front_back_db: params.front_back_db,
        min_span_deg: params.min_span_deg,
        min_contrast_db: params.min_contrast_db,
        ..SweepConfig::default()
    }
}

fn fix_time_ns(time: &str) -> Result<i64, ChannelError> {
    let unusable = || ChannelError::InvalidPayload(format!("fix time {time:?} is unusable"));
    let stamp: jiff::Timestamp = time.parse().map_err(|_| unusable())?;
    i64::try_from(stamp.as_nanosecond()).map_err(|_| unusable())
}

const fn rejected(reject: SweepReject) -> SweepState {
    match reject {
        SweepReject::ShortSpan => SweepState::ShortSpan,
        SweepReject::LowContrast => SweepState::LowContrast,
        SweepReject::PoorFit => SweepState::PoorFit,
        SweepReject::HeadingPoor => SweepState::HeadingPoor,
        SweepReject::TooFast => SweepState::TooFast,
    }
}

const fn is_outcome(state: SweepState) -> bool {
    matches!(
        state,
        SweepState::Done
            | SweepState::ShortSpan
            | SweepState::LowContrast
            | SweepState::PoorFit
            | SweepState::HeadingPoor
            | SweepState::TooFast
    )
}

fn quantized(likelihood: &[f32]) -> Vec<u8> {
    let floor = LIKELIHOOD_FLOOR.ln();
    likelihood
        .iter()
        .map(|&value| (255.0 * (value - floor) / -floor).round().clamp(0.0, 255.0) as u8)
        .collect()
}

#[cfg(test)]
mod tests {
    use sdrmm_dsp::math::special::wrap_deg;
    use sdrmm_modem_test_support::ber::rng::Rng;
    use sdrmm_wire::{
        Attitude,
        clock::{ClockFilter, ClockReply},
    };

    use super::*;
    use crate::pose_clock::jitter::{DELIVERY_S, arrivals, late};

    const TICK_S: f64 = 0.05;
    const EPOCH_NS: i128 = 1_790_000_000_000_000_000;
    const EPOCH_S: f64 = 1_790_000_000.0;
    const SOURCE_DEG: f64 = 123.0;
    const FREQ_HZ: f64 = 433.92e6;
    const SEEDS: u64 = 200;
    const SECOND_US: i64 = 1_000_000;
    const HOUR_US: i64 = 3_600 * SECOND_US;
    const CLOCKS_AHEAD_US: [i64; 4] = [5 * SECOND_US, -5 * SECOND_US, HOUR_US, -HOUR_US];
    const EXCHANGES: usize = 16;

    /// A phone whose clock runs ahead of the server's, and what it adds to its stamps once it
    /// has asked the server's time.
    #[derive(Clone, Copy, Default)]
    struct Phone {
        ahead_us: i64,
        to_server_us: Option<i64>,
        /// When its clock is set, and how far on.
        set: Option<(f64, i64)>,
    }

    impl Phone {
        fn stamp_s(self, t_s: f64) -> f64 {
            let set_us = self
                .set
                .filter(|(at_s, _)| t_s >= *at_s)
                .map_or(0, |(_, on_us)| on_us);
            t_s + (self.ahead_us + set_us + self.to_server_us.unwrap_or(0)) as f64 * 1e-6
        }
    }

    struct Walk {
        legs: Vec<(f64, f64)>,
        start_deg: f64,
    }

    impl Walk {
        fn new(start_deg: f64) -> Self {
            Self {
                legs: Vec::new(),
                start_deg,
            }
        }

        fn hold(mut self, seconds: f64) -> Self {
            self.legs.push((seconds, 0.0));
            self
        }

        fn turn(mut self, degrees: f64, rate_dps: f64) -> Self {
            self.legs
                .push((degrees.abs() / rate_dps, degrees.signum() * rate_dps));
            self
        }

        fn ticks(&self) -> usize {
            (self.legs.iter().map(|leg| leg.0).sum::<f64>() / TICK_S).ceil() as usize + 1
        }

        fn heading(&self, t: f64) -> f64 {
            let mut heading = self.start_deg;
            let mut left = t.max(0.0);
            for &(seconds, rate) in &self.legs {
                let used = left.min(seconds);
                heading += rate * used;
                left -= used;
            }
            heading
        }
    }

    fn swing() -> Walk {
        Walk::new(10.0).hold(1.0).turn(270.0, 90.0).hold(1.5)
    }

    fn pattern(offset_deg: f64) -> f64 {
        let half = 30f64.to_radians().cos();
        let power = 0.5f64.ln() / f64::midpoint(1.0, half).ln();
        let cosine = offset_deg.to_radians().cos();
        (10.0 * power * f64::midpoint(1.0, cosine).log10()).max(-15.0)
    }

    /// Every question and every answer of a clock exchange late, each by its own delay.
    fn uneven(seed: u64) -> Vec<(f64, f64)> {
        let mut rng = Rng::new(seed);
        (0..EXCHANGES)
            .map(|_| {
                let out_s = DELIVERY_S + 0.25 * rng.uniform();
                (out_s, DELIVERY_S + 0.25 * rng.uniform())
            })
            .collect()
    }

    /// The same, with each answer as late as its question.
    fn even(seed: u64) -> Vec<(f64, f64)> {
        uneven(seed)
            .into_iter()
            .map(|(out_s, _)| (out_s, out_s))
            .collect()
    }

    /// The phone after it asked the server's time before the walk, once per exchange.
    fn synced(ahead_us: i64, exchanges: &[(f64, f64)]) -> Phone {
        let server_us = |t_s: f64| ((EPOCH_S + t_s) * 1e6).round() as i64;
        let mut filter = ClockFilter::new();
        for (ask, &(out_s, back_s)) in exchanges.iter().enumerate() {
            let asked_s = ask as f64 * 0.25 - 5.0;
            let reply = ClockReply {
                sent_us: server_us(asked_s) + ahead_us,
                received_us: server_us(asked_s + out_s),
                replied_us: server_us(asked_s + out_s),
            };
            let returned_us = server_us(asked_s + out_s + back_s) + ahead_us;
            filter.push(reply.sample(returned_us).expect("one exchange"));
        }
        Phone {
            ahead_us,
            to_server_us: filter.offset_us(),
            set: None,
        }
    }

    fn pose_of(phone: Phone, t_s: f64, heading_deg: f64) -> PositionFix {
        PositionFix {
            time_synced: phone.to_server_us.is_some(),
            ..fix(phone.stamp_s(t_s), Some(norm_deg(heading_deg)))
        }
    }

    fn fix(t_s: f64, heading_deg: Option<f64>) -> PositionFix {
        let stamp = jiff::Timestamp::from_nanosecond(EPOCH_NS + (t_s * 1e9).round() as i128)
            .expect("timestamp");
        PositionFix {
            latitude: 48.137,
            longitude: 11.575,
            altitude_m: None,
            accuracy_m: Some(4.0),
            speed_mps: Some(0.3),
            track_deg: None,
            time: stamp.to_string(),
            time_synced: false,
            attitude: Attitude {
                heading_deg,
                heading_accuracy_deg: heading_deg.map(|_| 2.0),
                ..Attitude::default()
            },
        }
    }

    fn sweeping(params: &HuntSweepParams) -> SweepDf {
        let mut df = SweepDf::new("hunt-1".to_owned(), "phone-a".to_owned(), params).unwrap();
        df.set_on(true);
        df
    }

    fn run(df: &mut SweepDf, walk: &Walk, level_lag_s: f64, delays: &[f64]) -> Vec<DfBearing> {
        run_with_phone(df, walk, level_lag_s, delays, Phone::default())
    }

    fn run_with_phone(
        df: &mut SweepDf,
        walk: &Walk,
        level_lag_s: f64,
        delays: &[f64],
        phone: Phone,
    ) -> Vec<DfBearing> {
        let received = arrivals(delays, TICK_S);
        let mut rng = Rng::new(11);
        let mut delivered = 0;
        let mut bearings = Vec::new();
        for tick in 0..delays.len() {
            let heard = tick as f64 * TICK_S + TICK_S / 2.0;
            while delivered < delays.len() && received[delivered] <= heard {
                let t = delivered as f64 * TICK_S;
                let pose = pose_of(phone, t, walk.heading(t));
                df.pose(&pose, EPOCH_S + received[delivered]).unwrap();
                delivered += 1;
            }
            let level = -60.0
                + pattern(walk.heading(heard - level_lag_s) - SOURCE_DEG)
                + 0.5 * rng.normal();
            bearings.extend(df.level(level as f32, EPOCH_S + heard, FREQ_HZ));
        }
        bearings
    }

    #[test]
    fn hunt_sweep_turns_levels_and_poses_into_a_bearing() {
        let walk = swing();
        let mut df = sweeping(&HuntSweepParams::default());
        let bearings = run(&mut df, &walk, 0.1, &vec![0.0; walk.ticks()]);
        assert_eq!(bearings.len(), 1, "{bearings:?}");
        let bearing = &bearings[0];
        assert!(
            wrap_deg(f64::from(bearing.bearing_deg) - SOURCE_DEG).abs() < 3.0,
            "{bearing:?}"
        );
        assert_eq!(bearing.source, BearingSource::Sweep);
        assert_eq!(bearing.lat, Some(48.137));
        assert_eq!(bearing.lon, Some(11.575));
        assert_eq!(bearing.node, "hunt-1");
        assert_eq!(bearing.station_id.as_deref(), Some("phone-a"));
        assert_eq!(bearing.freq_hz, Some(FREQ_HZ));
        assert!(!bearing.moving);
        assert_eq!(bearing.likelihood.len(), 360);
        let best = bearing
            .likelihood
            .iter()
            .enumerate()
            .max_by_key(|(_, value)| **value)
            .map(|(degree, _)| degree as f64)
            .unwrap();
        assert!(wrap_deg(best - SOURCE_DEG).abs() < 3.0, "peak at {best}");
        assert!(bearing.confidence > 0.0 && bearing.confidence < 1.0);
        let status = df.status();
        assert_eq!(status.state, SweepState::Done);
        assert_eq!(status.peak_deg, Some(bearing.bearing_deg));
        assert_eq!(status.bins.len(), HUNT_SWEEP_BINS);
        assert_eq!(status.bins.iter().max(), Some(&u8::MAX));
        assert!(status.covered_deg >= 270.0, "{status:?}");
        assert!((status.lag_ms - 100.0).abs() < 1.0);
    }

    #[test]
    fn jittered_pose_delivery_adds_no_heading_noise() {
        let walk = swing();
        let mut clean_df = sweeping(&HuntSweepParams::default());
        let clean = run(&mut clean_df, &walk, 0.1, &vec![DELIVERY_S; walk.ticks()]);
        assert_eq!(clean.len(), 1, "{clean:?}");
        let clean = f64::from(clean[0].bearing_deg);
        assert!(wrap_deg(clean - SOURCE_DEG).abs() < 3.0, "clean {clean}");
        for seed in 0..SEEDS {
            let mut noisy_df = sweeping(&HuntSweepParams::default());
            let noisy = run(&mut noisy_df, &walk, 0.1, &late(seed, walk.ticks()));
            assert_eq!(noisy.len(), 1, "seed {seed}: {noisy:?}");
            let noisy = f64::from(noisy[0].bearing_deg);
            assert!(
                wrap_deg(noisy - clean).abs() < 0.01,
                "seed {seed}: {noisy} vs {clean}"
            );
        }
    }

    #[test]
    fn a_phone_clock_that_is_off_is_placed_by_its_soonest_delivery() {
        let walk = swing();
        let mut df = sweeping(&HuntSweepParams::default());
        let behind = Phone {
            ahead_us: -5 * SECOND_US,
            to_server_us: None,
            set: None,
        };
        let bearings = run_with_phone(
            &mut df,
            &walk,
            0.1 + DELIVERY_S,
            &vec![DELIVERY_S; walk.ticks()],
            behind,
        );
        assert_eq!(bearings.len(), 1, "{bearings:?}");
        let bearing = f64::from(bearings[0].bearing_deg);
        assert!(wrap_deg(bearing - SOURCE_DEG).abs() < 3.0, "{bearing}");
    }

    fn swept(walk: &Walk, delays: &[f64], phone: Phone) -> f64 {
        let mut df = sweeping(&HuntSweepParams::default());
        let bearings = run_with_phone(&mut df, walk, 0.1, delays, phone);
        assert_eq!(bearings.len(), 1, "{bearings:?}");
        f64::from(bearings[0].bearing_deg)
    }

    #[test]
    fn a_synced_phone_clock_gives_the_same_bearing_at_any_offset() {
        let walk = swing();
        let clean = swept(&walk, &vec![DELIVERY_S; walk.ticks()], Phone::default());
        for seed in 0..SEEDS {
            let delays = late(seed, walk.ticks());
            let agreeing = swept(&walk, &delays, synced(0, &uneven(seed)));
            for ahead_us in CLOCKS_AHEAD_US {
                let exact = swept(&walk, &delays, synced(ahead_us, &even(seed)));
                assert!(
                    wrap_deg(exact - clean).abs() < 0.01,
                    "seed {seed}, {ahead_us} us ahead, even exchange: {exact} vs {clean}"
                );
                let off = swept(&walk, &delays, synced(ahead_us, &uneven(seed)));
                assert!(
                    wrap_deg(off - agreeing).abs() < 0.01,
                    "seed {seed}, {ahead_us} us ahead: {off} vs {agreeing}"
                );
            }
        }
    }

    /// Every pose over half a second late.
    fn slow(seed: u64, ticks: usize) -> Vec<f64> {
        late(seed, ticks)
            .into_iter()
            .map(|delay| delay + 0.55)
            .collect()
    }

    #[test]
    fn a_synced_phone_is_trusted_however_slow_its_link() {
        let walk = Walk::new(10.0).hold(1.0).turn(270.0, 90.0).hold(3.0);
        let clean = swept(&walk, &vec![DELIVERY_S; walk.ticks()], Phone::default());
        let unsynced = swept(&walk, &slow(0, walk.ticks()), Phone::default());
        assert!(
            wrap_deg(unsynced - clean).abs() > 30.0,
            "the same link without the sync: {unsynced} vs {clean}"
        );
        for seed in 0..SEEDS {
            let delays = slow(seed, walk.ticks());
            for ahead_us in [0, HOUR_US, -HOUR_US] {
                let synced = swept(&walk, &delays, synced(ahead_us, &even(seed)));
                assert!(
                    wrap_deg(synced - clean).abs() < 0.01,
                    "seed {seed}, {ahead_us} us ahead: {synced} vs {clean}"
                );
            }
        }
    }

    fn back_and_forth(swings: usize) -> Walk {
        (0..swings).fold(Walk::new(10.0).hold(1.0), |walk, _| {
            walk.turn(270.0, 90.0)
                .hold(1.5)
                .turn(-270.0, 90.0)
                .hold(1.5)
        })
    }

    fn errors(bearings: &[DfBearing]) -> Vec<f64> {
        bearings
            .iter()
            .map(|bearing| wrap_deg(f64::from(bearing.bearing_deg) - SOURCE_DEG))
            .collect()
    }

    #[test]
    fn an_unsynced_clock_that_runs_ahead_settles_under_jitter() {
        let walk = back_and_forth(5);
        let ahead = Phone {
            ahead_us: 3 * SECOND_US / 10,
            to_server_us: None,
            set: None,
        };
        for seed in 3..9 {
            let mut df = sweeping(&HuntSweepParams::default());
            let bearings = run_with_phone(&mut df, &walk, 0.1, &late(seed, walk.ticks()), ahead);
            let errors = errors(&bearings);
            assert_eq!(errors.len(), 10, "seed {seed}: {errors:?}");
            assert!(
                errors[4..].iter().all(|error| error.abs() < 4.0),
                "seed {seed}: {errors:?}"
            );
        }
    }

    #[test]
    fn a_clock_set_between_sweeps_costs_none_of_them() {
        let walk = back_and_forth(4);
        for set_us in [-SECOND_US, SECOND_US, -HOUR_US, HOUR_US] {
            let phone = Phone {
                set: Some((8.6, set_us)),
                ..Phone::default()
            };
            let mut df = sweeping(&HuntSweepParams::default());
            let bearings = run_with_phone(&mut df, &walk, 0.1, &late(3, walk.ticks()), phone);
            let errors = errors(&bearings);
            assert_eq!(errors.len(), 8, "set {set_us} us on: {errors:?}");
            assert!(
                errors.iter().all(|error| error.abs() < 10.0),
                "set {set_us} us on: {errors:?}"
            );
            assert!(
                errors[6..].iter().all(|error| error.abs() < 4.0),
                "set {set_us} us on: {errors:?}"
            );
        }
    }

    #[test]
    fn a_clock_that_is_off_over_a_slow_link_is_learned_as_a_lead() {
        let walk = back_and_forth(4);
        let off = Phone {
            ahead_us: -5 * SECOND_US,
            to_server_us: None,
            set: None,
        };
        let mut df = sweeping(&HuntSweepParams::default());
        let bearings = run_with_phone(&mut df, &walk, 0.1, &vec![0.25; walk.ticks()], off);
        let errors = errors(&bearings);
        assert_eq!(errors.len(), 8, "{errors:?}");
        assert!((errors[0] + 22.5).abs() < 3.0, "{errors:?}");
        assert!(
            errors[6..].iter().all(|error| error.abs() < 3.0),
            "{errors:?}"
        );
        assert!(
            (df.status().lag_ms + 150.0).abs() < 15.0,
            "{:?}",
            df.status()
        );
    }

    #[test]
    fn a_clock_that_cannot_sync_and_runs_behind_is_learned_as_lag() {
        let walk = back_and_forth(4);
        let behind = Phone {
            ahead_us: -3 * SECOND_US / 10,
            to_server_us: None,
            set: None,
        };
        let mut df = sweeping(&HuntSweepParams::default());
        let bearings = run_with_phone(&mut df, &walk, 0.1, &late(3, walk.ticks()), behind);
        let errors = errors(&bearings);
        assert_eq!(errors.len(), 8, "{errors:?}");
        assert!((errors[0] - 27.0).abs() < 3.0, "{errors:?}");
        assert!(
            errors[6..].iter().all(|error| error.abs() < 3.0),
            "{errors:?}"
        );
        assert!(
            (df.status().lag_ms - 400.0).abs() < 15.0,
            "{:?}",
            df.status()
        );
    }

    #[test]
    fn hunt_sweep_without_heading_says_no_heading() {
        let mut df = sweeping(&HuntSweepParams::default());
        assert_eq!(df.status().state, SweepState::NoHeading);
        for tick in 0..40 {
            let t = f64::from(tick) * TICK_S;
            df.pose(&fix(t, None), EPOCH_S + t).unwrap();
            assert_eq!(df.level(-50.0, EPOCH_S + t, FREQ_HZ), None);
        }
        assert_eq!(df.status().state, SweepState::NoHeading);
        assert_eq!(df.status().heading_deg, None);
        assert_eq!(df.mark(EPOCH_S + 2.0, FREQ_HZ), Err(MarkRefusal::NoHeading));
    }

    #[test]
    fn hunt_mark_uses_the_current_heading_and_mount_offset() {
        let mut df = SweepDf::new(
            "hunt-1".to_owned(),
            "phone-a".to_owned(),
            &HuntSweepParams {
                mount_offset_deg: -90.0,
                ..HuntSweepParams::default()
            },
        )
        .unwrap();
        assert_eq!(df.mark(EPOCH_S, FREQ_HZ), Err(MarkRefusal::NoPosition));
        df.pose(&fix(0.0, Some(100.0)), EPOCH_S + 0.1).unwrap();
        let mark = df.mark(EPOCH_S + 0.2, FREQ_HZ).unwrap();
        assert!((mark.bearing_deg - 10.0).abs() < 1e-4, "{mark:?}");
        assert_eq!(mark.source, BearingSource::Mark);
        assert_eq!(mark.sigma_deg, 15.0);
        assert!((f64::from(mark.confidence) - erf(5.0 / (15.0 * SQRT_2))).abs() < 1e-6);
        assert_eq!(mark.heading_deg, Some(10.0));
        assert_eq!(mark.heading_sigma_deg, Some(2.0));
        assert_eq!(mark.lat, Some(48.137));
        assert_eq!(mark.accuracy_m, Some(4.0));
        assert!(mark.likelihood.is_empty());
        assert_eq!(df.status().state, SweepState::Off, "a mark needs no sweep");
        assert_eq!(
            df.mark(EPOCH_S + 5.0, FREQ_HZ),
            Err(MarkRefusal::NoHeading),
            "a stale heading is no heading"
        );

        df.apply(&HuntSweepParams::default()).unwrap();
        let mut shaky = fix(1.0, Some(100.0));
        shaky.attitude.heading_accuracy_deg = Some(25.0);
        df.pose(&shaky, EPOCH_S + 1.1).unwrap();
        let mark = df.mark(EPOCH_S + 1.2, FREQ_HZ).unwrap();
        assert!((mark.bearing_deg - 100.0).abs() < 1e-4, "{mark:?}");
        assert_eq!(mark.sigma_deg, 25.0, "a poor compass widens the mark");

        df.apply(&HuntSweepParams {
            mount_offset_deg: 90.0,
            ..HuntSweepParams::default()
        })
        .unwrap();
        let mark = df.mark(EPOCH_S + 1.3, FREQ_HZ).unwrap();
        assert!(
            (mark.bearing_deg - 190.0).abs() < 1e-4,
            "a new mount offset turns the held heading: {mark:?}"
        );
    }

    #[test]
    fn a_sweep_that_is_off_ignores_levels_and_on_starts_fresh() {
        let walk = swing();
        let mut df = sweeping(&HuntSweepParams::default());
        assert_eq!(run(&mut df, &walk, 0.1, &vec![0.0; walk.ticks()]).len(), 1);
        df.set_on(false);
        assert_eq!(df.status().state, SweepState::Off);
        assert_eq!(df.level(-40.0, EPOCH_S + 10.0, FREQ_HZ), None);
        df.set_on(true);
        let status = df.status();
        assert_eq!(status.state, SweepState::Idle);
        assert_eq!(status.peak_deg, None);
        assert!(status.bins.iter().all(|&bin| bin == 0));
    }

    #[test]
    fn a_short_swing_says_short_span() {
        let walk = Walk::new(10.0).hold(1.0).turn(90.0, 90.0).hold(1.5);
        let mut df = sweeping(&HuntSweepParams::default());
        assert!(run(&mut df, &walk, 0.1, &vec![0.0; walk.ticks()]).is_empty());
        assert_eq!(df.status().state, SweepState::ShortSpan);
    }

    #[test]
    fn bad_params_ids_and_fixes_are_refused() {
        let wide = HuntSweepParams {
            beamwidth_deg: 5.0,
            ..HuntSweepParams::default()
        };
        assert!(matches!(
            SweepDf::new("h".to_owned(), "h".to_owned(), &wide),
            Err(ChannelError::InvalidSettings(text)) if text == "Beamwidth out of range"
        ));
        for (node, station) in [("", "h"), ("h", ""), ("h", &"s".repeat(65))] {
            assert!(matches!(
                SweepDf::new(
                    node.to_owned(),
                    station.to_owned(),
                    &HuntSweepParams::default()
                ),
                Err(ChannelError::InvalidSettings(_))
            ));
        }
        let mut df = sweeping(&HuntSweepParams::default());
        assert!(df.apply(&wide).is_err());
        let mut pose = fix(0.0, Some(10.0));
        pose.time = "yesterday".to_owned();
        assert!(matches!(
            df.pose(&pose, EPOCH_S),
            Err(ChannelError::InvalidPayload(_))
        ));
        let mut lost = fix(0.0, Some(10.0));
        lost.latitude = f64::NAN;
        assert!(matches!(
            df.pose(&lost, EPOCH_S),
            Err(ChannelError::InvalidPayload(_))
        ));
        assert_eq!(df.status().state, SweepState::NoHeading);
        assert_eq!(df.mark(EPOCH_S, FREQ_HZ), Err(MarkRefusal::NoPosition));
    }
}
