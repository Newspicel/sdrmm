use sdrmm_wire::{BandSweep, SpectrumMonitorNode, Tuning};

use super::*;
use crate::monitor::MonitorHandle;

const DWELL_MS: u32 = 200;
/// The clean passband of the signal radio: its rate less the roll-off.
const CLEAN_HZ: f64 = SIGNAL_RATE_HZ * 0.8;

type Seen = Arc<Mutex<Vec<BandSweep>>>;

fn band(start_hz: f64, stop_hz: f64) -> SpectrumMonitorNode {
    SpectrumMonitorNode {
        start_hz: Some(start_hz),
        stop_hz: Some(stop_hz),
        dwell_ms: DWELL_MS,
        ..SpectrumMonitorNode::default()
    }
}

fn monitor(engine: &Arc<Engine>, ds: u32, settings: SpectrumMonitorNode) -> (MonitorHandle, Seen) {
    let seen = Seen::default();
    let sink = seen.clone();
    let handle = engine
        .monitor(ds, 0, settings, move |output| {
            if let Some(sweep) = output.event.read::<BandSweep>() {
                lock(&sink).push(sweep);
            }
        })
        .expect("a monitor on the lane");
    (handle, seen)
}

async fn until(what: &str, seen: &Seen, done: impl Fn(&[BandSweep]) -> bool) -> Vec<BandSweep> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let sweeps = lock(seen).clone();
        if done(&sweeps) {
            return sweeps;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: {} sweeps in {} rounds, {} firmware, {} standing",
            sweeps.len(),
            rounds(&sweeps),
            sweeps.iter().filter(|sweep| sweep.firmware).count(),
            sweeps.iter().filter(|sweep| sweep.standing).count()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn rounds(sweeps: &[BandSweep]) -> usize {
    let mut rounds: Vec<u64> = sweeps.iter().map(|sweep| sweep.round).collect();
    rounds.dedup();
    rounds.len()
}

fn center_hz(engine: &Engine) -> f64 {
    engine.snapshot().device_sets[0]
        .settings
        .center_hz
        .expect("a tuning")
}

fn signal_engine() -> (Arc<Engine>, u32) {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(SignalDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:signal").unwrap();
    (engine, ds)
}

#[tokio::test]
async fn a_band_wider_than_the_radio_is_stepped_across_and_shows_its_carrier() {
    let (engine, ds) = signal_engine();
    let (start_hz, stop_hz) = (SIGNAL_HZ - 400_000.0, SIGNAL_HZ + 400_000.0);
    let (handle, seen) = monitor(&engine, ds, band(start_hz, stop_hz));

    let sweeps = until("the carrier's window never came twice", &seen, |sweeps| {
        rounds(sweeps) >= 3 && sweeps.iter().any(|sweep| sweep.holds(SIGNAL_HZ))
    })
    .await;
    assert!(handle.is_active());
    for sweep in &sweeps {
        assert!(!sweep.standing && !sweep.firmware, "{sweep:?}");
        assert_eq!((sweep.start_hz, sweep.stop_hz), (start_hz, stop_hz));
        assert_eq!(sweep.step_hz, 1_000.0);
        assert_eq!(sweep.first_hz % sweep.step_hz, 0.0, "bins sit on the grid");
        assert!(
            sweep.first_hz >= start_hz - sweep.step_hz
                && sweep.last_hz() <= stop_hz + sweep.step_hz
        );
    }
    let carrier = sweeps
        .iter()
        .find(|sweep| sweep.holds(SIGNAL_HZ))
        .expect("the carrier's window");
    let at = ((SIGNAL_HZ - carrier.first_hz) / carrier.step_hz) as usize;
    let peak = carrier.peak_db().expect("a peak");
    assert!(carrier.busy(peak), "the carrier stands over the floor");
    assert!(
        !carrier.busy(carrier.floor_db + 10.0),
        "noise does not: floor {}",
        carrier.floor_db
    );
    assert!(
        (carrier.db[at] - peak).abs() < 3.0,
        "the carrier is the peak of its window: {} of {peak}",
        carrier.db[at]
    );
    assert!(
        carrier.last_hz() - carrier.first_hz <= CLEAN_HZ,
        "one window is no wider than the radio hears cleanly"
    );

    drop(handle);
    assert!(
        engine.lock().device_sets[&ds].sweeps.is_empty(),
        "a stopped monitor gives the radio back"
    );
}

#[tokio::test]
async fn a_radio_tuned_by_hand_is_swept_only_where_it_stands() {
    let (engine, ds) = signal_engine();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                tuning: Some(Tuning::Manual),
                ..DeviceSettings::default()
            },
        )
        .expect("manual tuning");
    let parked = center_hz(&engine);
    let (_handle, seen) = monitor(
        &engine,
        ds,
        band(parked - 2_000_000.0, parked + 2_000_000.0),
    );

    let sweeps = until("no standing round", &seen, |sweeps| rounds(sweeps) >= 3).await;
    assert_eq!(center_hz(&engine), parked, "the radio was moved");
    for sweep in &sweeps {
        assert!(sweep.standing, "{sweep:?}");
        assert!(
            sweep.first_hz >= parked - CLEAN_HZ / 2.0 - sweep.step_hz
                && sweep.last_hz() <= parked + CLEAN_HZ / 2.0 + sweep.step_hz,
            "past the window: {} to {}",
            sweep.first_hz,
            sweep.last_hz()
        );
    }
}

#[tokio::test]
async fn a_monitor_without_a_band_reports_the_window_it_has() {
    let (engine, ds) = signal_engine();
    let parked = center_hz(&engine);
    let settings = SpectrumMonitorNode {
        dwell_ms: DWELL_MS,
        ..SpectrumMonitorNode::default()
    };
    let (_handle, seen) = monitor(&engine, ds, settings);

    let sweeps = until("no round", &seen, |sweeps| rounds(sweeps) >= 2).await;
    assert_eq!(center_hz(&engine), parked);
    let first = &sweeps[0];
    assert!(first.standing);
    assert_eq!(
        (first.start_hz, first.stop_hz),
        (parked - CLEAN_HZ / 2.0, parked + CLEAN_HZ / 2.0)
    );
    assert!(
        sweeps
            .iter()
            .any(|sweep| sweep.holds(parked + CLEAN_HZ / 4.0))
    );
}

#[tokio::test]
async fn a_radio_that_sweeps_in_firmware_measures_the_band_then_dwells_on_the_marker() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    assert!(engine.sweeps_in_firmware(ds), "nothing to test without it");
    let marker = sdrmm_device_virtual::SWEEP_MARKER_HZ;
    let (handle, seen) = monitor(
        &engine,
        ds,
        band(marker - 8_000_000.0, marker + 8_000_000.0),
    );

    let sweeps = until(
        "no dwell on the marker after a firmware pass",
        &seen,
        |sweeps| {
            let measured = sweeps.iter().position(|sweep| sweep.firmware);
            let dwelt = sweeps
                .iter()
                .rposition(|sweep| !sweep.firmware && !sweep.standing && sweep.holds(marker));
            matches!((measured, dwelt), (Some(measured), Some(dwelt)) if measured < dwelt)
        },
    )
    .await;
    assert!(handle.is_active(), "the monitor outlived the firmware pass");
    let measured: Vec<&BandSweep> = sweeps.iter().filter(|sweep| sweep.firmware).collect();
    let first = measured[0].round;
    let bins: usize = measured
        .iter()
        .filter(|sweep| sweep.round == first)
        .map(|sweep| sweep.db.len())
        .sum();
    assert_eq!(bins, 16_000, "one pass is one round over the whole band");
    assert!(sweeps[0].firmware, "the firmware measures first");
    assert!(
        sweeps
            .iter()
            .any(|sweep| sweep.firmware && sweep.holds(marker)),
        "the firmware pass covered the marker"
    );
    assert!(
        sweeps
            .iter()
            .any(|sweep| !sweep.firmware && sweep.holds(marker)),
        "the marker's window was held"
    );
    assert_eq!(
        engine.snapshot().device_sets[0].status,
        DeviceSetStatus::Running,
        "the radio receives again"
    );
}

#[tokio::test]
async fn an_empty_band_leaves_the_radio_sweeping_in_its_firmware() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let low = sdrmm_device_virtual::SWEEP_MARKER_HZ + 20_000_000.0;
    let (handle, seen) = monitor(&engine, ds, band(low, low + 8_000_000.0));

    let sweeps = until("no firmware round", &seen, |sweeps| rounds(sweeps) >= 3).await;
    assert!(
        sweeps.iter().all(|sweep| sweep.firmware),
        "the radio stepped"
    );
    assert!(handle.is_active());
    assert!(engine.lock().device_sets[&ds].runtime.sweeping());

    drop(handle);
    assert!(
        !engine.lock().device_sets[&ds].runtime.sweeping(),
        "a stopped monitor puts the receive stream back"
    );
}

#[tokio::test]
async fn a_firmware_sweep_switched_off_steps_the_radio_instead() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let marker = sdrmm_device_virtual::SWEEP_MARKER_HZ;
    let settings = SpectrumMonitorNode {
        hardware_sweep: false,
        ..band(marker - 8_000_000.0, marker + 8_000_000.0)
    };
    let (_handle, seen) = monitor(&engine, ds, settings);

    let sweeps = until("no stepped round", &seen, |sweeps| rounds(sweeps) >= 2).await;
    assert!(
        sweeps
            .iter()
            .all(|sweep| !sweep.firmware && !sweep.standing)
    );
}
