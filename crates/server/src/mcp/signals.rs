use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use sdrmm_dsp::SpanFloor;
use sdrmm_engine::{Engine, SpectrumSnapshot};
use sdrmm_wire::{BandPlan, Bookmark, DeviceSettings, Tuning};
use serde::Serialize;
use tokio::{sync::broadcast, time::Instant};

use super::{
    Refused,
    args::{FindSignalsArgs, SpectrumArgs},
    canvas,
};
use crate::{
    AppState,
    rest::{self, AppError},
    workspace,
};

const THRESHOLD_DB: f32 = 10.0;
const EDGE_DB: f32 = 26.0;
const JOIN_HZ: f64 = 3_000.0;
const MAX_SIGNALS: usize = 60;
const MAX_FOUND: usize = 200;
const MAX_STEPS: usize = 120;
const USABLE: f64 = 0.8;
const FRAME_WITHIN: Duration = Duration::from_secs(3);
const NEAR_HZ: f64 = 6_000.0;

#[derive(Clone, Debug)]
pub(super) struct Sweep {
    pub center_hz: f64,
    pub span_hz: f64,
    pub db: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Signal {
    pub freq_hz: f64,
    pub bandwidth_hz: f64,
    pub level_db: f64,
    pub over_floor_db: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub band: Option<String>,
    /// A decoder the band plan suggests here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct Reading {
    pub from_hz: f64,
    pub to_hz: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floor_db: Option<f64>,
    /// Share of the range with something on it.
    pub occupied: f64,
    pub signal_count: usize,
    pub signals: Vec<Signal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bins_db: Option<Vec<f64>>,
}

#[derive(Debug, Serialize)]
pub(super) struct Found {
    pub from_hz: f64,
    pub to_hz: f64,
    pub steps: usize,
    /// Where the radio was put back to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub center_hz: Option<f64>,
    pub signal_count: usize,
    pub signals: Vec<Signal>,
}

impl Sweep {
    fn bin_hz(&self) -> f64 {
        self.span_hz / self.db.len().max(1) as f64
    }

    fn freq(&self, bin: usize) -> f64 {
        self.center_hz - self.span_hz / 2.0 + (bin as f64 + 0.5) * self.bin_hz()
    }

    pub(super) fn low_hz(&self) -> f64 {
        self.center_hz - self.span_hz / 2.0
    }

    pub(super) fn high_hz(&self) -> f64 {
        self.center_hz + self.span_hz / 2.0
    }

    pub(super) fn floor(&self) -> Option<f32> {
        SpanFloor::default().read(&self.db)
    }

    fn cut(&self, from_hz: f64, to_hz: f64) -> Option<Self> {
        let first = (0..self.db.len()).find(|&bin| self.freq(bin) >= from_hz)?;
        let last = (first..self.db.len())
            .rev()
            .find(|&bin| self.freq(bin) <= to_hz)?;
        let (low, high) = (self.freq(first), self.freq(last));
        Some(Self {
            center_hz: f64::midpoint(low, high),
            span_hz: high - low + self.bin_hz(),
            db: self.db[first..=last].to_vec(),
        })
    }
}

/// Stretches standing `margin_db` over the floor, each measured down to 26 dB under its peak.
pub(super) fn detect(sweep: &Sweep, floor_db: f32, margin_db: f32) -> Vec<Signal> {
    let threshold = floor_db + margin_db;
    let join = ((JOIN_HZ / sweep.bin_hz()) as usize).max(1);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (bin, _) in sweep
        .db
        .iter()
        .enumerate()
        .filter(|(_, db)| **db >= threshold)
    {
        match runs.last_mut() {
            Some((_, last)) if bin - *last <= join => *last = bin,
            _ => runs.push((bin, bin)),
        }
    }
    runs.into_iter()
        .map(|(first, last)| measure(sweep, floor_db, threshold, (first, last)))
        .collect()
}

fn measure(sweep: &Sweep, floor_db: f32, threshold: f32, (first, last): (usize, usize)) -> Signal {
    let run = &sweep.db[first..=last];
    let peak = run.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let edge = threshold.max(peak - EDGE_DB);
    let low = first + run.iter().position(|db| *db >= edge).unwrap_or(0);
    let high = first
        + run
            .iter()
            .rposition(|db| *db >= edge)
            .unwrap_or(run.len() - 1);
    let (mut weight, mut sum) = (0.0, 0.0);
    for bin in low..=high {
        let power = 10f64.powf(f64::from(sweep.db[bin] - peak) / 10.0);
        weight += power;
        sum += power * sweep.freq(bin);
    }
    Signal {
        freq_hz: (sum / weight).round(),
        bandwidth_hz: ((high - low + 1) as f64 * sweep.bin_hz()).round(),
        level_db: tenths(peak),
        over_floor_db: tenths(peak - floor_db),
        band: None,
        decoder: None,
        bookmark: None,
    }
}

fn tenths(db: f32) -> f64 {
    (f64::from(db) * 10.0).round() / 10.0
}

/// Averages power over `dwell`, from frames taken at `center_hz` when one is asked for.
async fn average(
    frames: &mut broadcast::Receiver<SpectrumSnapshot>,
    center_hz: Option<f64>,
    dwell: Duration,
) -> Result<Sweep, Refused> {
    let mut power: Vec<f64> = Vec::new();
    let mut held: Option<(f64, f64)> = None;
    let mut count = 0.0;
    let mut until = Instant::now() + FRAME_WITHIN;
    let mut settling = center_hz.is_some();
    loop {
        let frame = match tokio::time::timeout_at(until, frames.recv()).await {
            Err(_) if count > 0.0 => break,
            Err(_) => {
                return Err(Refused::new(
                    "the radio sent no spectrum there; inspect the node for a fault",
                ));
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Refused::new("the radio closed while it was read"));
            }
            Ok(Ok(frame)) => frame,
        };
        if center_hz.is_some_and(|wanted| (frame.center_hz - wanted).abs() > 1_000.0) {
            continue;
        }
        if std::mem::take(&mut settling) {
            continue;
        }
        let shape = (frame.center_hz, f64::from(frame.span_hz));
        if held != Some(shape) || power.len() != frame.db.len() {
            held = Some(shape);
            power = vec![0.0; frame.db.len()];
            count = 0.0;
            until = Instant::now() + dwell;
        }
        for (sum, db) in power.iter_mut().zip(frame.db.iter()) {
            *sum += 10f64.powf(f64::from(*db) / 10.0);
        }
        count += 1.0;
        if Instant::now() >= until {
            break;
        }
    }
    let (center_hz, span_hz) = held.unwrap_or_default();
    Ok(Sweep {
        center_hz,
        span_hz,
        db: power
            .into_iter()
            .map(|sum| (10.0 * (sum / count).log10()) as f32)
            .collect(),
    })
}

struct Lane {
    device_set: u32,
    stream: u32,
    slice: Option<(f64, f64)>,
}

fn lane(state: &AppState, node: &str, stream: Option<u32>) -> Result<Lane, AppError> {
    let graph = canvas::active(state)?.snapshot.graph;
    if graph.node(node).is_none() {
        return Err(canvas::unknown(&graph, node));
    }
    let live = state.engine.snapshot();
    let Some(addr) = workspace::resolve(&graph, &live).channel(node) else {
        return Ok(Lane {
            device_set: rest::radio_of(state, node)?,
            stream: stream.unwrap_or(0),
            slice: None,
        });
    };
    let channel = live
        .device_sets
        .iter()
        .find(|set| set.id == addr.device_set)
        .and_then(|set| set.channels.iter().find(|held| held.id == addr.channel))
        .ok_or_else(|| AppError::bad_request(format!("{node} is not running")))?;
    let width = state
        .engine
        .channel_types()
        .into_iter()
        .find(|decoder| decoder.type_id == channel.settings.params.type_id())
        .map_or(JOIN_HZ, |decoder| decoder.bandwidth_hz.max(JOIN_HZ));
    let at = channel.settings.frequency_hz;
    Ok(Lane {
        device_set: addr.device_set,
        stream: channel.stream,
        slice: Some((at - 2.0 * width, at + 2.0 * width)),
    })
}

pub(super) async fn spectrum(
    state: &AppState,
    args: &SpectrumArgs,
) -> Result<(Reading, Sweep), Refused> {
    let (held, node, stream) = (state.clone(), args.node.clone(), args.stream);
    let lane = tokio::task::spawn_blocking(move || lane(&held, &node, stream))
        .await
        .map_err(AppError::from)??;
    let mut frames = state
        .engine
        .subscribe_spectrum(lane.device_set, lane.stream)
        .map_err(AppError::from)?;
    let dwell = Duration::from_millis(args.average_ms.unwrap_or(500).clamp(50, 10_000));
    let whole = average(&mut frames, None, dwell).await?;
    let floor = whole.floor();
    let (low, high) = lane.slice.unwrap_or((whole.low_hz(), whole.high_hz()));
    let (from, to) = (args.from_hz.unwrap_or(low), args.to_hz.unwrap_or(high));
    let sweep = whole.cut(from, to).ok_or_else(|| {
        Refused::new(format!(
            "the radio hears {:.0} to {:.0} Hz, none of {from:.0} to {to:.0}; tune it or use \
             find_signals",
            whole.low_hz(),
            whole.high_hz()
        ))
    })?;
    let mut signals = floor.map_or_else(Vec::new, |floor| {
        detect(&sweep, floor, args.threshold_db.unwrap_or(THRESHOLD_DB))
    });
    let covered: f64 = signals.iter().map(|signal| signal.bandwidth_hz).sum();
    let signal_count = signals.len();
    strongest(&mut signals, MAX_SIGNALS);
    let bins_db = args.bins.map(|bins| {
        let mut out = vec![0.0; bins.clamp(1, 1024)];
        let signal = floor.map_or(f32::NEG_INFINITY, |floor| floor + THRESHOLD_DB);
        sdrmm_dsp::decimate_signal(&sweep.db, signal, &mut out);
        out.into_iter().map(tenths).collect()
    });
    let reading = Reading {
        from_hz: sweep.low_hz().round(),
        to_hz: sweep.high_hz().round(),
        floor_db: floor.map(tenths),
        occupied: ((covered / sweep.span_hz).min(1.0) * 1000.0).round() / 1000.0,
        signal_count,
        signals,
        bins_db,
    };
    Ok((reading, sweep))
}

fn strongest(signals: &mut Vec<Signal>, most: usize) {
    if signals.len() > most {
        signals.sort_by(|a, b| b.over_floor_db.total_cmp(&a.over_floor_db));
        signals.truncate(most);
    }
    signals.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
}

/// Where the radio has to stand to hear `from` to `to`, `width` at a time.
pub(super) fn steps(from: f64, to: f64, width: f64) -> Vec<f64> {
    let count = ((to - from) / width).ceil().max(1.0);
    let stride = (to - from) / count;
    (0..count as usize)
        .map(|step| from + (step as f64 + 0.5) * stride)
        .collect()
}

pub(super) async fn find(state: &AppState, args: FindSignalsArgs) -> Result<Found, Refused> {
    let plan = named_plan(args.region.as_deref())?;
    let (from, to) = (args.from_hz, args.to_hz);
    if !(from.is_finite() && to.is_finite() && 0.0 < from && from < to) {
        return Err(Refused::new("from_hz has to be over 0 and under to_hz"));
    }
    let (held, node) = (state.clone(), args.node.clone());
    let (device_set, settings) = tokio::task::spawn_blocking(move || sweepable(&held, &node))
        .await
        .map_err(AppError::from)??;
    let rate = settings
        .sample_rate
        .ok_or_else(|| Refused::new("the radio names no sample rate"))?;
    let centers = steps(from, to, rate * USABLE);
    if centers.len() > MAX_STEPS {
        return Err(Refused::new(format!(
            "{} steps at {rate:.0} samples/s, at most {MAX_STEPS}; narrow the range or raise the \
             sample rate with tune",
            centers.len()
        )));
    }
    let count = centers.len();
    let dwell = Duration::from_millis(args.dwell_ms.unwrap_or(200).clamp(50, 5_000));
    let margin = args.threshold_db.unwrap_or(THRESHOLD_DB);
    let back = DeviceSettings {
        center_hz: settings.center_hz,
        tuning: Some(settings.tuning.unwrap_or_default()),
        ..DeviceSettings::default()
    };
    let center_hz = back.center_hz;
    let half = rate * USABLE / 2.0;
    let away = Away {
        engine: state.engine.clone(),
        device_set,
        back,
        over: Arc::default(),
    };
    let found = sweep(state, &away, &centers, (half, dwell, margin)).await;
    away.home().await?;
    let mut signals = joined(found?);
    signals.retain(|signal| (from..=to).contains(&signal.freq_hz));
    let signal_count = signals.len();
    strongest(&mut signals, MAX_FOUND);
    let bookmarks = state.store.list_bookmarks().map_err(AppError::from)?;
    for signal in &mut signals {
        name(signal, plan, &bookmarks);
    }
    Ok(Found {
        from_hz: from,
        to_hz: to,
        steps: count,
        center_hz,
        signal_count,
        signals,
    })
}

fn named_plan(region: Option<&str>) -> Result<&'static BandPlan, Refused> {
    let regions = crate::bandplan::regions();
    let region = region.unwrap_or(&regions.default_region);
    crate::bandplan::plan(region).ok_or_else(|| {
        let known: Vec<&str> = regions
            .regions
            .iter()
            .map(|known| known.id.as_str())
            .collect();
        Refused::new(format!(
            "no region {region:?}; there are {}",
            known.join(", ")
        ))
    })
}

fn sweepable(state: &AppState, node: &str) -> Result<(u32, DeviceSettings), AppError> {
    let device_set = rest::radio_of(state, node)?;
    state
        .resolved
        .current()
        .patch
        .may_tune(node, None)
        .map_err(AppError::bad_request)?;
    let live = state.engine.snapshot();
    let set = live
        .device_sets
        .iter()
        .find(|set| set.id == device_set)
        .ok_or_else(|| AppError::bad_request(format!("{node} closed its radio")))?;
    if set.recording.is_some() {
        return Err(AppError::bad_request(format!(
            "{node} is recording; a sweep would move it away"
        )));
    }
    Ok((device_set, set.settings.clone()))
}

/// A radio moved off its frequency. It goes back even when the caller hangs up midway.
struct Away {
    engine: Arc<Engine>,
    device_set: u32,
    back: DeviceSettings,
    /// Set once the radio is back. Held while it moves, so no late step moves it again.
    over: Arc<Mutex<bool>>,
}

impl Away {
    async fn to(&self, center_hz: f64) -> Result<(), Refused> {
        let settings = DeviceSettings {
            center_hz: Some(center_hz),
            tuning: Some(Tuning::Manual),
            ..DeviceSettings::default()
        };
        self.step(settings, false).await
    }

    async fn home(&self) -> Result<(), Refused> {
        self.step(self.back.clone(), true)
            .await
            .map_err(|err| Refused::new(format!("the radio did not go back: {}", err.text())))
    }

    async fn step(&self, settings: DeviceSettings, last: bool) -> Result<(), Refused> {
        let (engine, device_set) = (self.engine.clone(), self.device_set);
        let over = self.over.clone();
        tokio::task::spawn_blocking(move || {
            let mut over = over.lock().unwrap_or_else(PoisonError::into_inner);
            if *over {
                return Ok(());
            }
            *over = last;
            engine.patch_device(device_set, settings)
        })
        .await
        .map_err(AppError::from)?
        .map_err(AppError::from)?;
        Ok(())
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        let mut over = self.over.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::replace(&mut *over, true) {
            return;
        }
        if let Err(err) = self.engine.patch_device(self.device_set, self.back.clone()) {
            tracing::warn!(%err, "a radio did not go back after a sweep");
        }
    }
}

async fn sweep(
    state: &AppState,
    away: &Away,
    centers: &[f64],
    (half, dwell, margin): (f64, Duration, f32),
) -> Result<Vec<Signal>, Refused> {
    let mut frames = state
        .engine
        .subscribe_spectrum(away.device_set, 0)
        .map_err(AppError::from)?;
    let mut found = Vec::new();
    for &center in centers {
        away.to(center).await?;
        let heard = average(&mut frames, Some(center), dwell).await?;
        let Some(floor) = heard.floor() else {
            continue;
        };
        if let Some(clean) = heard.cut(center - half, center + half) {
            found.extend(detect(&clean, floor, margin));
        }
    }
    Ok(found)
}

/// One signal heard at the edge of two steps is one signal.
pub(super) fn joined(mut signals: Vec<Signal>) -> Vec<Signal> {
    signals.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
    let mut out: Vec<Signal> = Vec::with_capacity(signals.len());
    for signal in signals {
        match out.last_mut() {
            Some(last)
                if signal.freq_hz - last.freq_hz
                    < (last.bandwidth_hz.max(signal.bandwidth_hz) / 2.0).max(JOIN_HZ / 2.0) =>
            {
                if signal.over_floor_db > last.over_floor_db {
                    *last = signal;
                }
            }
            _ => out.push(signal),
        }
    }
    out
}

fn name(signal: &mut Signal, plan: &BandPlan, bookmarks: &[Bookmark]) {
    let at = signal.freq_hz;
    let narrowest = plan
        .allocations
        .iter()
        .filter(|band| (band.start_hz..=band.stop_hz).contains(&at))
        .min_by(|a, b| (a.stop_hz - a.start_hz).total_cmp(&(b.stop_hz - b.start_hz)));
    if let Some(band) = narrowest {
        signal.band = Some(band.name.clone());
        signal.decoder = band
            .suggested
            .as_ref()
            .map(|params| params.type_id().to_owned());
    }
    signal.bookmark = bookmarks
        .iter()
        .filter(|mark| (mark.freq_hz - at).abs() < NEAR_HZ)
        .min_by(|a, b| (a.freq_hz - at).abs().total_cmp(&(b.freq_hz - at).abs()))
        .map(|mark| mark.label.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_radio_goes_back_when_the_caller_hangs_up() {
        let (_, state) = crate::tests::test_router_with_state();
        let ops = serde_json::json!({ "ops": [{ "op": "add", "name": "radio", "kind": "device",
            "data": { "device": { "backend": "virtual", "key": "band" } } }] });
        let args = serde_json::from_value(ops).expect("ops");
        let node = canvas::edit(&state, args).expect("built").ids["radio"].clone();
        let center = || state.engine.snapshot().device_sets[0].settings.center_hz;
        let before = center();
        let ask = serde_json::json!({ "node": node, "from_hz": 200e6, "to_hz": 260e6,
            "dwell_ms": 1_000 });
        let sweep = find(&state, serde_json::from_value(ask).expect("args"));
        let cut = tokio::time::timeout(Duration::from_millis(700), sweep).await;
        assert!(cut.is_err(), "the sweep was still running");
        let deadline = Instant::now() + Duration::from_secs(3);
        while center() != before && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(center(), before);
    }

    fn sweep_with(peaks: &[(usize, usize, f32)]) -> Sweep {
        let mut db = vec![-100.0; 1000];
        for &(first, last, level) in peaks {
            db[first..=last].fill(level);
        }
        Sweep {
            center_hz: 100_000_000.0,
            span_hz: 1_000_000.0,
            db,
        }
    }

    #[test]
    fn a_signal_is_found_where_it_is_and_as_wide_as_it_is() {
        let found = detect(&sweep_with(&[(600, 611, -60.0)]), -100.0, 10.0);
        assert_eq!(found.len(), 1);
        assert!(
            (found[0].freq_hz - 100_106_000.0).abs() < 600.0,
            "{found:?}"
        );
        assert_eq!(found[0].bandwidth_hz, 12_000.0);
        assert_eq!(found[0].over_floor_db, 40.0);
    }

    #[test]
    fn two_signals_apart_stay_two_and_noise_is_none() {
        let found = detect(
            &sweep_with(&[(100, 110, -60.0), (200, 210, -80.0)]),
            -100.0,
            10.0,
        );
        assert_eq!(found.len(), 2);
        assert!(detect(&sweep_with(&[]), -100.0, 10.0).is_empty());
    }

    #[test]
    fn steps_cover_the_range_without_a_hole() {
        let centers = steps(400e6, 410e6, 1.6e6);
        assert_eq!(centers.len(), 7);
        assert!(centers[0] - 0.8e6 <= 400e6);
        assert!(centers[6] + 0.8e6 >= 410e6);
        assert!(centers.windows(2).all(|pair| pair[1] - pair[0] <= 1.6e6));
    }

    #[test]
    fn a_signal_two_steps_heard_is_named_once() {
        let twice = detect(&sweep_with(&[(600, 611, -60.0)]), -100.0, 10.0);
        let mut both = twice.clone();
        both.extend(twice);
        assert_eq!(joined(both).len(), 1);
    }

    #[test]
    fn a_cut_keeps_only_the_range() {
        let cut = sweep_with(&[])
            .cut(99_900_000.0, 100_100_000.0)
            .expect("inside");
        assert!(cut.low_hz() >= 99_898_000.0 && cut.high_hz() <= 100_102_000.0);
        assert!(sweep_with(&[]).cut(1.0, 2.0).is_none());
    }
}
