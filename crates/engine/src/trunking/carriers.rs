use std::{
    sync::{Arc, Weak, mpsc},
    time::Duration,
};

use sdrmm_device::{Latency, Stop, Supervised};
use tokio::sync::broadcast::error::TryRecvError;

use super::{Heard, TrunkInput};
use crate::{BackgroundSpectrum, Engine, runtime::SpectrumSnapshot};

/// How far above the noise floor a bin must stand to count as carrying a signal.
const OCCUPIED_MARGIN_DB: f32 = 10.0;

/// The narrowest run of loud bins that can still be a channel rather than a spur.
const MIN_CARRIER_HZ: f64 = 2_000.0;

/// The widest run of loud bins that can still be one channel. Power spread wider than this is no
/// channel a trunked system could grant, and the middle of it is no frequency: it wanders by a
/// step or two from one spectrum to the next, which would spend every probe the search has on a
/// different piece of the same wideband signal.
const MAX_CARRIER_HZ: f64 = 50_000.0;

/// Bins a spectrum too coarse to resolve a channel may still spend on one, so a wide bin never
/// makes every carrier in the band look wider than a channel.
const COARSE_BINS: f64 = 3.0;

/// How far a carrier has to stand above the band either side of it. A transmitter rises out of
/// what surrounds it. The ripple along a wideband signal does not: it crosses the threshold here
/// and there, lands somewhere else on the next spectrum, and would spend the whole search on
/// something no decoder can hold.
const PROMINENCE_DB: f32 = 10.0;

/// Bins either side of a run that a carrier is held against.
const SHOULDER_BINS: usize = 4;

/// How long a watch sleeps when no spectrum is waiting.
const POLL: Duration = Duration::from_millis(20);

pub(crate) struct Watch {
    pub device_set: u32,
    pub stream: u32,
    thread: Supervised,
}

impl Watch {
    /// False once the watch ended, a panic included, so the follower starts it over.
    pub(crate) fn live(&self) -> bool {
        self.thread.alive()
    }

    pub(crate) fn start(
        engine: &Arc<Engine>,
        tx: mpsc::SyncSender<TrunkInput>,
        device_set: u32,
        stream: u32,
    ) -> Option<Self> {
        let rx = engine
            .subscribe_spectrum_background(device_set, stream)
            .ok()?;
        let weak = Arc::downgrade(engine);
        let spawned = Supervised::spawn(
            format!("sdrmm-trunk-carriers-{device_set}"),
            Latency::Ordinary,
            |_| {},
            move |stop| run(&weak, &stop, rx, &tx, device_set),
        );
        match spawned {
            Ok(thread) => Some(Self {
                device_set,
                stream,
                thread,
            }),
            Err(error) => {
                tracing::warn!(device_set, %error, "could not watch the band for carriers");
                None
            }
        }
    }
}

/// Reports the carriers each spectrum shows. A report the full follower queue refuses is left
/// for the next spectrum to repeat, so the watch never blocks the follower that joins it.
fn run(
    engine: &Weak<Engine>,
    stop: &Stop,
    mut rx: BackgroundSpectrum,
    tx: &mpsc::SyncSender<TrunkInput>,
    device_set: u32,
) {
    while !stop.requested() && engine.strong_count() > 0 {
        let snapshot = match rx.try_recv() {
            Ok(snapshot) => snapshot,
            Err(TryRecvError::Lagged(_)) => continue,
            Err(TryRecvError::Empty) => {
                let _slept = stop.sleep(POLL);
                continue;
            }
            Err(TryRecvError::Closed) => return,
        };
        let busy = occupied(&snapshot);
        if busy.is_empty() {
            continue;
        }
        let sent = tx.try_send(TrunkInput::Carriers {
            device_set,
            heard: busy,
        });
        if let Err(mpsc::TrySendError::Disconnected(_)) = sent {
            return;
        }
    }
}

/// A transmitter is one carrier, not the two hundred bins its skirts light up, so a run of loud
/// bins is reported once at the middle of the power it carries. Anything too narrow to hold a
/// voice channel is a spur and never named.
fn occupied(snapshot: &SpectrumSnapshot) -> Vec<Heard> {
    let bins = snapshot.db.len();
    if bins == 0 || !snapshot.span_hz.is_finite() || snapshot.span_hz <= 0.0 {
        return Vec::new();
    }
    let Some(floor) = noise_floor(&snapshot.db) else {
        return Vec::new();
    };
    let threshold = floor + OCCUPIED_MARGIN_DB;
    let guard = snapshot.lo_guard();
    let bin_hz = f64::from(snapshot.span_hz) / bins as f64;
    let first_hz = snapshot.center_hz - f64::from(snapshot.span_hz) / 2.0;
    let narrowest = (MIN_CARRIER_HZ / bin_hz).ceil() as usize;
    let widest = (MAX_CARRIER_HZ.max(COARSE_BINS * bin_hz) / bin_hz).floor() as usize;
    let mut busy: Vec<Heard> = Vec::new();
    let mut run: Vec<(usize, f64)> = Vec::new();
    for index in 0..=bins {
        let loud = index < bins
            && snapshot.db[index].is_finite()
            && snapshot.db[index] >= threshold
            && !guard.as_ref().is_some_and(|guard| guard.contains(&index));
        if loud {
            run.push((index, f64::from(snapshot.db[index] - floor)));
            continue;
        }
        if (narrowest.max(1)..=widest.max(1)).contains(&run.len())
            && stands_out(&snapshot.db, run[0].0, run[run.len() - 1].0)
            && let Some(heard) = carrier(&run, first_hz, bin_hz)
        {
            busy.push(heard);
        }
        run.clear();
    }
    busy.sort_unstable_by_key(|heard| heard.freq_hz);
    busy.dedup_by_key(|heard| heard.freq_hz);
    busy
}

/// Whether the run from `first` to `last` rises out of the band around it.
fn stands_out(db: &[f32], first: usize, last: usize) -> bool {
    let peak = db[first..=last]
        .iter()
        .copied()
        .filter(|level| level.is_finite())
        .reduce(f32::max);
    let before = first.saturating_sub(SHOULDER_BINS + 1)..first.saturating_sub(1);
    let after = (last + 2)..(last + 2 + SHOULDER_BINS);
    let shoulder = [before, after]
        .into_iter()
        .filter_map(|bins| quietest(db, bins))
        .reduce(f32::min);
    match (peak, shoulder) {
        (Some(peak), Some(shoulder)) => peak - shoulder >= PROMINENCE_DB,
        _ => true,
    }
}

fn quietest(db: &[f32], bins: std::ops::Range<usize>) -> Option<f32> {
    let end = bins.end.min(db.len());
    db.get(bins.start..end)?
        .iter()
        .copied()
        .filter(|level| level.is_finite())
        .reduce(f32::min)
}

fn carrier(run: &[(usize, f64)], first_hz: f64, bin_hz: f64) -> Option<Heard> {
    let weight: f64 = run.iter().map(|(_, level)| level).sum();
    if weight <= 0.0 {
        return None;
    }
    let middle: f64 = run
        .iter()
        .map(|(index, level)| (*index as f64 + 0.5) * level)
        .sum::<f64>()
        / weight;
    let hz = first_hz + middle * bin_hz;
    let peak = run.iter().map(|(_, level)| *level).fold(0.0, f64::max);
    (hz > 0.0).then_some(Heard {
        freq_hz: hz as u64,
        level_db: peak as f32,
    })
}

fn noise_floor(db: &[f32]) -> Option<f32> {
    let mut finite: Vec<f32> = db
        .iter()
        .copied()
        .filter(|level| level.is_finite())
        .collect();
    let last = finite.len().checked_sub(1)?;
    let at = last / 4;
    let (_, nth, _) = finite.select_nth_unstable_by(at, f32::total_cmp);
    Some(*nth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(db: Vec<f32>) -> SpectrumSnapshot {
        SpectrumSnapshot {
            seq: 0,
            timestamp: 0,
            center_hz: 451_000_000.0,
            span_hz: 1_024_000.0,
            db: db.into(),
        }
    }

    #[test]
    fn a_quiet_band_reports_no_carriers() {
        assert!(occupied(&snapshot(vec![-100.0; 1024])).is_empty());
    }

    #[test]
    fn a_carrier_is_reported_once_at_the_middle_of_the_power_it_carries() {
        let mut db = vec![-100.0f32; 1024];
        for level in &mut db[762..775] {
            *level = -40.0;
        }

        let busy = occupied(&snapshot(db));

        assert_eq!(busy.len(), 1, "one transmitter was reported as several");
        let expected = 451_000_000 - 512_000 + 768 * 1000 + 500;
        assert_eq!(busy[0].freq_hz, expected);
        assert!((busy[0].level_db - 60.0).abs() < 0.01);
    }

    #[test]
    fn a_spur_too_narrow_to_be_a_channel_is_never_called_a_carrier() {
        let mut db = vec![-100.0f32; 1024];
        db[768] = -20.0;

        assert!(occupied(&snapshot(db)).is_empty());
    }

    #[test]
    fn the_local_oscillator_artifact_is_never_called_a_carrier() {
        let mut db = vec![-100.0f32; 1024];
        db[512] = -20.0;

        assert!(
            occupied(&snapshot(db)).is_empty(),
            "the receiver's own DC term was reported as traffic"
        );
    }

    #[test]
    fn a_signal_wider_than_a_channel_is_never_called_a_carrier() {
        let mut db = vec![-100.0f32; 1024];
        for level in &mut db[300..700] {
            *level = -40.0;
        }

        assert!(
            occupied(&snapshot(db)).is_empty(),
            "a signal far wider than a channel was reported as one"
        );
    }

    #[test]
    fn the_ripple_along_a_wideband_signal_is_not_a_run_of_carriers() {
        let mut db = vec![-100.0f32; 1024];
        for (index, level) in db[300..700].iter_mut().enumerate() {
            *level = if index % 4 < 2 { -89.0 } else { -91.0 };
        }

        let busy = occupied(&snapshot(db));

        let inside = |heard: &Heard| {
            let bin = (heard.freq_hz as f64 - (451_000_000.0 - 512_000.0)) / 1_000.0;
            (320.0..680.0).contains(&bin)
        };
        assert!(
            !busy.iter().any(inside),
            "the ripple inside a wideband signal was reported as carriers: {busy:?}"
        );
    }

    #[test]
    fn a_band_with_no_quiet_bins_reports_nothing() {
        assert!(occupied(&snapshot(vec![-40.0; 1024])).is_empty());
    }
}
