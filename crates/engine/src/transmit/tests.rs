#![allow(clippy::expect_used)]

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use sdrmm_channels::{NfmParams, WfmParams};
use sdrmm_device::{
    DeviceDriver, DeviceError, DeviceRegistry, Direction, RxSink, SdrDevice, SweepBand, SweepPlan,
    SweepSink, TxStream,
};
use sdrmm_device_virtual::{NFM_CARRIER_OFFSET_HZ, SWEEP_MARKER_HZ, VirtualDriver};
use sdrmm_wire::{
    Capabilities, ChannelParams, ChannelSettings, DeviceBackend, DeviceInfo, DeviceSetStatus,
    DeviceSettings, DopplerSteer, RadioUse, ScanRange, ScanSettings, Squelch, TransmitSettings,
    TransmitStatus, Tuning, UplinkSteer,
};

use super::{TransmitBeam, TransmitRequest, TransmitSource};
use crate::{Engine, EngineError};

const HEARD_HZ: f64 = 100_000_000.0;
const SENT_HZ: f64 = 446_000_000.0;
/// Where the array test sends. The virtual radios share one ether, and a calibration must not
/// hear another test's transmitter.
const BEAMED_HZ: f64 = 433_500_000.0;
/// Where the test of a kept calibration sends, clear of the other array test.
const KEPT_HZ: f64 = 438_500_000.0;
const WAIT: Duration = Duration::from_secs(15);
/// Longer than a transmitter takes to find its feed ended.
const NOTICED: Duration = Duration::from_millis(400);

fn engine() -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(10, Box::new(VirtualDriver::new()));
    Engine::with_registry(registry, None)
}

fn radio(engine: &Engine, device: &str, center_hz: f64) -> u32 {
    let ds = engine.create_device_set(device).expect("radio");
    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(center_hz),
                tuning: Some(Tuning::Manual),
                ..DeviceSettings::default()
            },
        )
        .expect("tuned");
    ds
}

fn listening(params: ChannelParams) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: HEARD_HZ + NFM_CARRIER_OFFSET_HZ,
        squelch: Squelch::Off,
        params,
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

fn nfm() -> ChannelParams {
    ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings")
}

fn arm(engine: &Engine, ds: u32, source: TransmitSource) {
    let request = TransmitRequest {
        lanes: vec![0],
        array: None,
        node: "tx".to_owned(),
        source,
        settings: TransmitSettings {
            frequency_hz: Some(SENT_HZ),
            ..TransmitSettings::default()
        },
    };
    engine.arm_transmitter(ds, &request).expect("armed");
}

fn transmitter(engine: &Engine, ds: u32) -> TransmitStatus {
    engine
        .snapshot()
        .device_sets
        .into_iter()
        .find(|set| set.id == ds)
        .and_then(|set| set.transmit)
        .expect("an armed transmitter")
}

/// Waits for the transmitter to put another stretch on the air, failing on any fault on the way.
async fn keeps_sending(engine: &Engine, ds: u32, what: &str) -> TransmitStatus {
    let before = transmitter(engine, ds).samples;
    let deadline = Instant::now() + WAIT;
    loop {
        let now = transmitter(engine, ds);
        assert_eq!(now.error, None, "{what}: {now:?}");
        if now.samples > before + 500_000 {
            return now;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: it stopped sending at {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn feed_rate(engine: &Engine, ds: u32) -> f64 {
    engine.lock().device_sets[&ds]
        .transmit
        .as_ref()
        .and_then(|transmit| transmit.feed.as_ref())
        .map(|fed| fed.band.sample_rate)
        .expect("a fed transmitter")
}

#[tokio::test]
async fn a_lane_fed_transmitter_keeps_sending_across_a_runtime_restart() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    keeps_sending(&engine, ds, "before the restart").await;
    engine.restart_lanes(source).expect("restarted");
    keeps_sending(&engine, ds, "after the restart").await;
    engine.restart_lanes(source).expect("restarted again");
    keeps_sending(&engine, ds, "after a second restart").await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_channel_fed_transmitter_keeps_sending_across_a_runtime_restart() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    keeps_sending(&engine, ds, "before the restart").await;
    engine.restart_lanes(source).expect("restarted");
    keeps_sending(&engine, ds, "after the restart").await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_transmitter_armed_under_a_satellite_starts_on_its_uplink_and_goes_back_when_let_go() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    let steer = UplinkSteer {
        freq_hz: SENT_HZ,
        doppler: DopplerSteer {
            shift_hz: 3_000.0,
            rate_hz_s: 0.0,
        },
    };
    engine
        .steer_transmitter("tx", Some(steer))
        .expect("held for the arming");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    assert_eq!(transmitter(&engine, ds).frequency_hz, SENT_HZ + 3_000.0);
    let sending = keeps_sending(&engine, ds, "on the uplink").await;
    assert_eq!(sending.frequency_hz, SENT_HZ + 3_000.0);
    engine.steer_transmitter("tx", None).expect("let go");
    let deadline = Instant::now() + WAIT;
    while transmitter(&engine, ds).frequency_hz != SENT_HZ {
        assert!(Instant::now() < deadline, "it never went back");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    keeps_sending(&engine, ds, "on its own frequency").await;
    let nonsense = UplinkSteer {
        freq_hz: f64::NAN,
        ..steer
    };
    assert!(engine.steer_transmitter("tx", Some(nonsense)).is_err());
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

fn array(engine: &Engine, ds: u32) -> sdrmm_wire::TransmitArrayStatus {
    transmitter(engine, ds).array.expect("an array")
}

async fn until_array(
    engine: &Engine,
    ds: u32,
    what: &str,
    done: impl Fn(&sdrmm_wire::TransmitArrayStatus) -> bool,
) -> sdrmm_wire::TransmitArrayStatus {
    let deadline = Instant::now() + WAIT;
    loop {
        let now = array(engine, ds);
        if done(&now) {
            return now;
        }
        assert!(Instant::now() < deadline, "never {what}: {now:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_array_drives_both_lanes_of_a_radio_turns_and_calibrates_on_a_probe() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", BEAMED_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    let request = TransmitRequest {
        node: "tx".to_owned(),
        source: TransmitSource::Channel {
            device_set: source,
            channel,
        },
        settings: TransmitSettings {
            frequency_hz: Some(BEAMED_HZ),
            ..TransmitSettings::default()
        },
        lanes: vec![1, 0],
        array: Some(TransmitBeam {
            node: "beam".to_owned(),
            params: sdrmm_wire::TransmitArrayParams::default(),
            steer_from: None,
            probe: Some((ds, 1)),
        }),
    };
    engine.arm_transmitter(ds, &request).expect("armed");
    keeps_sending(&engine, ds, "through the array").await;
    let pointed = until_array(&engine, ds, "pointed", |array| {
        array.beam.steer_deg.is_some()
    })
    .await;
    assert_eq!(pointed.node, "beam");
    assert_eq!(pointed.beam.steer_deg, Some(0.0));
    assert_eq!(pointed.error, None);
    assert_eq!(
        pointed.lanes,
        [1, 0],
        "antenna order is the order asked for"
    );
    assert_eq!(pointed.beam.weights.len(), 2);
    assert!(!pointed.calibrated);

    let turned = sdrmm_wire::TransmitArrayParams {
        azimuth_deg: 90.0,
        ..sdrmm_wire::TransmitArrayParams::default()
    };
    let bursts = transmitter(&engine, ds).bursts;
    engine
        .patch_transmit_array(ds, "tx", turned)
        .expect("turned");
    until_array(&engine, ds, "turned", |array| {
        array.beam.steer_deg == Some(90.0)
    })
    .await;
    assert_eq!(
        transmitter(&engine, ds).bursts,
        bursts,
        "it stayed on the air"
    );

    engine.calibrate_transmit_array(ds, "tx").expect("asked");
    until_array(&engine, ds, "started calibrating", |beam| {
        beam.calibrating.is_some()
    })
    .await;
    let done = until_array(&engine, ds, "calibrated", |beam| beam.calibrating.is_none()).await;
    assert_eq!(done.error, None);
    assert!(done.calibrated);
    keeps_sending(&engine, ds, "after calibrating").await;

    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_calibration_outlives_a_disarm_until_the_antennas_are_laid_out_anew() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", KEPT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    let request = |params: sdrmm_wire::TransmitArrayParams| TransmitRequest {
        node: "tx".to_owned(),
        source: TransmitSource::Channel {
            device_set: source,
            channel,
        },
        settings: TransmitSettings {
            frequency_hz: Some(KEPT_HZ),
            ..TransmitSettings::default()
        },
        lanes: vec![0, 1],
        array: Some(TransmitBeam {
            node: "beam".to_owned(),
            params,
            steer_from: None,
            probe: Some((ds, 1)),
        }),
    };
    let laid_out = sdrmm_wire::TransmitArrayParams::default();
    engine
        .arm_transmitter(ds, &request(laid_out.clone()))
        .expect("armed");
    keeps_sending(&engine, ds, "through the array").await;
    engine.calibrate_transmit_array(ds, "tx").expect("asked");
    until_array(&engine, ds, "started calibrating", |beam| {
        beam.calibrating.is_some()
    })
    .await;
    let measured = until_array(&engine, ds, "calibrated", |beam| beam.calibrating.is_none()).await;
    assert!(measured.calibrated, "{measured:?}");

    engine.disarm_transmitter(ds, "tx").expect("disarmed");
    engine
        .arm_transmitter(ds, &request(laid_out.clone()))
        .expect("armed again");
    let kept = until_array(&engine, ds, "pointed", |array| {
        array.beam.steer_deg.is_some()
    })
    .await;
    assert!(kept.calibrated, "{kept:?}");
    assert_eq!(kept.beam.weights, measured.beam.weights);

    engine.disarm_transmitter(ds, "tx").expect("disarmed");
    let moved = sdrmm_wire::TransmitArrayParams {
        geometry: sdrmm_wire::ArrayGeometry::Ula {
            spacing_m: 1.0,
            axis_deg: 90.0,
        },
        ..laid_out
    };
    engine
        .arm_transmitter(ds, &request(moved))
        .expect("armed on a new layout");
    let anew = until_array(&engine, ds, "pointed", |array| {
        array.beam.steer_deg.is_some()
    })
    .await;
    assert!(!anew.calibrated, "{anew:?}");

    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn lanes_a_radio_does_not_have_and_a_missing_probe_are_refused() {
    let engine = engine();
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ);
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let lane = TransmitSource::Lane {
        device_set: source,
        stream: 0,
    };
    let request = |lanes: Vec<u32>| TransmitRequest {
        node: "tx".to_owned(),
        source: lane.clone(),
        settings: TransmitSettings::default(),
        lanes,
        array: None,
    };
    for lanes in [vec![], vec![2], vec![0, 0]] {
        assert!(
            engine.arm_transmitter(ds, &request(lanes.clone())).is_err(),
            "{lanes:?}"
        );
    }
    engine
        .arm_transmitter(ds, &request(vec![0, 1]))
        .expect("both lanes, evenly");
    assert_eq!(transmitter(&engine, ds).array, None);
    assert!(engine.calibrate_transmit_array(ds, "tx").is_err());
    assert!(
        engine
            .patch_transmit_array(ds, "tx", sdrmm_wire::TransmitArrayParams::default())
            .is_err()
    );
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

/// Pulls the source radio, leaves it gone long enough for an ended feed to show, and plugs it
/// back in.
async fn replug(engine: &Engine, source: u32, ds: u32) {
    engine.mark_device_fault(source, DeviceError::Io("pulled".to_owned()));
    tokio::time::sleep(NOTICED).await;
    let waiting = transmitter(engine, ds);
    assert_eq!(waiting.error, None, "the outage ended the transmitter");
    engine.reconnect(source);
}

#[tokio::test]
async fn a_lane_fed_transmitter_waits_out_a_replug_of_its_source() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    let before = keeps_sending(&engine, ds, "before the replug").await;
    replug(&engine, source, ds).await;
    let after = keeps_sending(&engine, ds, "after the replug").await;
    assert!(
        after.underruns > before.underruns,
        "the outage counts as an underrun"
    );
    replug(&engine, source, ds).await;
    keeps_sending(&engine, ds, "after a second replug").await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_channel_fed_transmitter_waits_out_a_replug_of_its_source() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    keeps_sending(&engine, ds, "before the replug").await;
    replug(&engine, source, ds).await;
    keeps_sending(&engine, ds, "after the replug").await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

/// How often a first lane's DSP thread has panicked in this process.
fn lane_panics() -> u64 {
    crate::supervise::helper_faults()
        .iter()
        .find(|fault| fault.thread == "sdrmm-dsp-0")
        .map_or(0, |fault| fault.panics)
}

/// Panics the first lane's DSP thread of `source` and waits for it to die. The engine's lock
/// comes back held, so the engine has yet to hear of it.
fn lane_dies_unheard(engine: &Engine, source: u32) -> std::sync::MutexGuard<'_, crate::Inner> {
    let filed = lane_panics();
    let unheard = engine.lock();
    unheard.device_sets[&source].send_dsp(
        0,
        crate::runtime::DspCommand::Hold(Box::new(|| panic!("injected"))),
    );
    let deadline = Instant::now() + WAIT;
    while lane_panics() == filed {
        assert!(Instant::now() < deadline, "the lane never died");
        std::thread::sleep(Duration::from_millis(1));
    }
    unheard
}

/// What the transmitter of `ds` says once the lane that feeds it has been dead, unheard by the
/// engine, for long enough for an ended feed to show.
fn after_its_lane_died(engine: &Engine, source: u32, ds: u32) -> TransmitStatus {
    let unheard = lane_dies_unheard(engine, source);
    std::thread::sleep(NOTICED);
    unheard.device_sets[&ds]
        .transmit
        .as_ref()
        .expect("an armed transmitter")
        .status()
}

/// Closes `source` right after its lane died, with the engine yet to hear of the death.
fn close_after_its_lane_died(engine: &Arc<Engine>, source: u32) {
    let unheard = lane_dies_unheard(engine, source);
    let closing = engine.clone();
    let closed = std::thread::spawn(move || closing.remove_device_set(source));
    drop(unheard);
    closed.join().expect("joined").expect("source closed");
}

/// Panics the DSP thread of the source, keeps the engine from hearing of it long enough for an
/// ended feed to show, then lets the radio fault and reattaches it.
async fn panic_and_reattach(engine: &Engine, source: u32, ds: u32) {
    let waiting = after_its_lane_died(engine, source, ds);
    assert_eq!(
        waiting.error, None,
        "the lane's death ended the transmitter"
    );
    let deadline = Instant::now() + WAIT;
    while engine.radio_up(source) != Some(false) {
        assert!(
            Instant::now() < deadline,
            "the panic never faulted the radio"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    engine.reconnect(source);
}

#[tokio::test]
async fn a_lane_fed_transmitter_waits_out_a_panic_of_its_source() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    let before = keeps_sending(&engine, ds, "before the panic").await;
    panic_and_reattach(&engine, source, ds).await;
    let after = keeps_sending(&engine, ds, "after the panic").await;
    assert!(
        after.underruns > before.underruns,
        "the gap counts as an underrun"
    );
    panic_and_reattach(&engine, source, ds).await;
    keeps_sending(&engine, ds, "after a second panic").await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_channel_fed_transmitter_waits_out_a_panic_of_its_source() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    let before = keeps_sending(&engine, ds, "before the panic").await;
    panic_and_reattach(&engine, source, ds).await;
    let after = keeps_sending(&engine, ds, "after the panic").await;
    assert!(
        after.underruns > before.underruns,
        "the gap counts as an underrun"
    );
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_transmitter_ends_when_its_source_is_closed_right_after_a_panic() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    keeps_sending(&engine, ds, "before the panic").await;
    close_after_its_lane_died(&engine, source);
    says_its_source_stopped(&engine, ds).await;
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_transmitter_disarmed_while_its_source_is_gone_stays_off() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    keeps_sending(&engine, ds, "before the replug").await;
    engine.mark_device_fault(source, DeviceError::Io("pulled".to_owned()));
    engine.disarm_transmitter(ds, "tx").expect("disarmed");
    engine.reconnect(source);
    assert!(engine.transmitters().is_empty());
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

async fn says_its_source_stopped(engine: &Engine, ds: u32) {
    let deadline = Instant::now() + WAIT;
    while transmitter(engine, ds).error.as_deref() != Some("its source stopped") {
        assert!(
            Instant::now() < deadline,
            "the transmitter waits for a source that is gone for good"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_transmitter_ends_when_its_faulted_source_is_closed() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    keeps_sending(&engine, ds, "before the fault").await;
    engine.mark_device_fault(source, DeviceError::Io("pulled".to_owned()));
    engine.remove_device_set(source).expect("source closed");
    says_its_source_stopped(&engine, ds).await;
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_transmitter_ends_when_its_channel_is_removed_from_a_faulted_source() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    keeps_sending(&engine, ds, "before the fault").await;
    engine.mark_device_fault(source, DeviceError::Io("pulled".to_owned()));
    engine.remove_channel(source, channel).expect("removed");
    says_its_source_stopped(&engine, ds).await;
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_decoder_change_hands_a_channel_fed_transmitter_a_feed_at_the_new_rate() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the channel that is sent");
    let wfm = ChannelParams::new("wfm", &WfmParams::default()).expect("wfm settings");
    let (before, after) = (
        sdrmm_decoder::input_rate(&nfm()),
        sdrmm_decoder::input_rate(&wfm),
    );
    assert_ne!(before, after, "the change has to move the channel's rate");
    arm(
        &engine,
        ds,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    keeps_sending(&engine, ds, "before the decoder change").await;
    assert_eq!(feed_rate(&engine, ds), before);

    engine
        .patch_channel(source, channel, listening(wfm))
        .expect("decoder changed");
    let changed = keeps_sending(&engine, ds, "after the decoder change").await;
    assert_eq!(feed_rate(&engine, ds), after);
    let settled = keeps_sending(&engine, ds, "long after the decoder change").await;
    assert!(
        settled.underruns <= changed.underruns + 1,
        "the channel's samples still miss the feed: {} then {} underruns",
        changed.underruns,
        settled.underruns
    );
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn transmitters_fed_by_a_scanned_radio_keep_sending_while_it_scans() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    assert!(engine.sweeps_in_firmware(source));
    let from_lane = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let from_channel = radio(&engine, "virtual:transceiver", SENT_HZ - 200_000.0);
    let channel = engine
        .add_channel(source, 0, listening(nfm()))
        .expect("the scanning channel");
    arm(
        &engine,
        from_lane,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    arm(
        &engine,
        from_channel,
        TransmitSource::Channel {
            device_set: source,
            channel,
        },
    );
    let scan = ScanSettings {
        ranges: vec![ScanRange {
            start_hz: SWEEP_MARKER_HZ - 200_000.0,
            stop_hz: SWEEP_MARKER_HZ + 200_000.0,
            step_hz: 50_000.0,
        }],
        frequencies: vec![SWEEP_MARKER_HZ + 5_000_000.0],
        resume_ms: 60_000,
        measure_bw_hz: Some(25_000.0),
        ..ScanSettings::for_channel(channel)
    };
    engine.start_scan(source, scan).expect("scanning");
    for round in 0..3 {
        keeps_sending(&engine, from_lane, &format!("lane, round {round}")).await;
        keeps_sending(&engine, from_channel, &format!("channel, round {round}")).await;
    }
    let scanner = engine
        .snapshot()
        .device_sets
        .into_iter()
        .find(|set| set.id == source)
        .and_then(|set| set.scanners.first().cloned())
        .expect("scan listed");
    assert_eq!(scanner.error, None);
    assert!(
        !scanner.hardware_sweep,
        "a firmware sweep carries no IQ to send, so the scan retunes instead"
    );
    engine.stop_scan(source, channel).expect("stopped");
    for ds in [source, from_lane, from_channel] {
        engine.remove_device_set(ds).expect("closed");
    }
}

/// The virtual half-duplex radio with a firmware sweep, which a claimed transmitter keeps it
/// from starting.
struct SweepingHalfDuplexDriver(VirtualDriver);

fn half_duplex_sweeper() -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(10, Box::new(SweepingHalfDuplexDriver(VirtualDriver::new())));
    Engine::with_registry(registry, None)
}

fn sweep_plan() -> SweepPlan {
    SweepPlan::new(
        vec![SweepBand {
            start_hz: SENT_HZ - 5e6,
            stop_hz: SENT_HZ + 5e6,
        }],
        2_400_000.0,
    )
}

#[test]
fn a_half_duplex_radio_sweeping_in_firmware_refuses_a_transmitter() {
    let engine = half_duplex_sweeper();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let request = encoded_request(&engine);
    crate::scanner::sweep::enter(&engine, ds, &sweep_plan()).expect("sweeps");
    let refused = engine.arm_transmitter(ds, &request).expect_err("no room");
    assert!(refused.to_string().contains("sweep"), "{refused}");
    assert!(engine.transmitters().is_empty());
}

impl DeviceDriver for SweepingHalfDuplexDriver {
    fn id(&self) -> DeviceBackend {
        self.0.id()
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        self.0.probe()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        let inner = self.0.open(info)?;
        Ok(Box::new(SweepingHalfDuplex {
            capabilities: Capabilities {
                hardware_sweep: true,
                ..inner.capabilities().clone()
            },
            inner,
            claimed: false,
        }))
    }
}

struct SweepingHalfDuplex {
    inner: Box<dyn SdrDevice>,
    claimed: bool,
    capabilities: Capabilities,
}

impl SdrDevice for SweepingHalfDuplex {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        self.inner.settings()
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        self.inner.apply(settings)
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        self.inner.rx_start(sinks)
    }

    fn rx_stop(&mut self) {
        self.inner.rx_stop();
    }

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        self.claimed = true;
        self.inner.tx_start_channels(channels)
    }

    fn sweep_start(&mut self, _plan: &SweepPlan, _sink: SweepSink) -> Result<(), DeviceError> {
        if !self.claimed {
            return Ok(());
        }
        Err(DeviceError::DuplexConflict {
            active: Direction::Tx,
            requested: Direction::Rx,
        })
    }
}

#[tokio::test]
async fn a_firmware_sweep_leaves_an_armed_half_duplex_radio_alone() {
    let engine = half_duplex_sweeper();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    arm(
        &engine,
        ds,
        TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
    );
    keeps_sending(&engine, ds, "before the sweep").await;
    let refused = crate::scanner::sweep::enter(&engine, ds, &sweep_plan());
    assert!(
        matches!(&refused, Err(EngineError::Scan(why)) if why.contains("transmitter")),
        "{refused:?}"
    );
    keeps_sending(&engine, ds, "after the refused sweep").await;
    let status = engine
        .snapshot()
        .device_sets
        .into_iter()
        .find(|set| set.id == ds)
        .map(|set| set.status);
    assert_eq!(status, Some(DeviceSetStatus::Running));
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[test]
fn a_transmitter_will_not_take_its_feed_from_a_radio_sweeping_in_firmware() {
    let engine = engine();
    let source = radio(&engine, "virtual:band", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let plan = sdrmm_device::SweepPlan::new(
        vec![sdrmm_device::SweepBand {
            start_hz: SWEEP_MARKER_HZ - 1_000_000.0,
            stop_hz: SWEEP_MARKER_HZ + 1_000_000.0,
        }],
        2_048_000.0,
    );
    crate::scanner::sweep::enter(&engine, source, &plan).expect("sweeping");
    let request = TransmitRequest {
        lanes: vec![0],
        array: None,
        node: "tx".to_owned(),
        source: TransmitSource::Lane {
            device_set: source,
            stream: 0,
        },
        settings: TransmitSettings::default(),
    };
    match engine.arm_transmitter(ds, &request) {
        Err(crate::EngineError::Transmit(reason)) => {
            assert_eq!(reason, crate::reattach::SWEEPING);
        }
        other => panic!("armed from a sweep: {other:?}"),
    }
    crate::scanner::sweep::leave(&engine, source).expect("receiving again");
    engine
        .arm_transmitter(ds, &request)
        .expect("armed once it receives");
}

fn lane_source(device_set: u32) -> TransmitSource {
    TransmitSource::Lane {
        device_set,
        stream: 0,
    }
}

fn center(engine: &Engine, ds: u32) -> f64 {
    engine.lock().device_sets[&ds]
        .settings
        .center_hz
        .expect("a tuned radio")
}

fn follow(engine: &Engine, ds: u32) {
    let auto = DeviceSettings {
        tuning: Some(Tuning::Auto),
        ..DeviceSettings::default()
    };
    engine.patch_device(ds, auto).expect("auto");
}

#[tokio::test]
async fn an_auto_radio_moves_to_where_its_transmitter_sends() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ - 50e6);
    follow(&engine, ds);
    arm(&engine, ds, lane_source(source));
    assert_eq!(center(&engine, ds), SENT_HZ);
    keeps_sending(&engine, ds, "where it was armed").await;

    let moved = TransmitSettings {
        frequency_hz: Some(SENT_HZ + 9e6),
        ..TransmitSettings::default()
    };
    engine.patch_transmitter(ds, "tx", moved).expect("retuned");
    assert_eq!(center(&engine, ds), SENT_HZ + 9e6);

    let steer = UplinkSteer {
        freq_hz: SENT_HZ - 12e6,
        doppler: DopplerSteer {
            shift_hz: 0.0,
            rate_hz_s: 0.0,
        },
    };
    engine
        .steer_transmitter("tx", Some(steer))
        .expect("steered");
    assert_eq!(center(&engine, ds), SENT_HZ - 12e6);
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

#[tokio::test]
async fn a_radio_tuned_by_hand_stays_when_its_transmitter_arms() {
    let engine = engine();
    let source = radio(&engine, "virtual:transceiver", HEARD_HZ);
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ - 50e6);
    arm(&engine, ds, lane_source(source));
    assert_eq!(center(&engine, ds), SENT_HZ - 50e6);
    engine.remove_device_set(source).expect("source closed");
    engine.remove_device_set(ds).expect("closed");
}

/// Virtual radios of which the first opened holds its first transmit stream back until told.
struct GatedDriver {
    radios: VirtualDriver,
    opening: mpsc::Sender<()>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl DeviceDriver for GatedDriver {
    fn id(&self) -> DeviceBackend {
        self.radios.id()
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        self.radios.probe()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(GatedRadio {
            radio: self.radios.open(info)?,
            opening: self.opening.clone(),
            release: self.release.lock().expect("release").take(),
        }))
    }
}

struct GatedRadio {
    radio: Box<dyn SdrDevice>,
    opening: mpsc::Sender<()>,
    release: Option<mpsc::Receiver<()>>,
}

impl SdrDevice for GatedRadio {
    fn capabilities(&self) -> &Capabilities {
        self.radio.capabilities()
    }

    fn settings(&self) -> &DeviceSettings {
        self.radio.settings()
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        self.radio.apply(settings)
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        self.radio.rx_start(sinks)
    }

    fn rx_stop(&mut self) {
        self.radio.rx_stop();
    }

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        if let Some(release) = self.release.take() {
            let _ = self.opening.send(());
            let _ = release.recv_timeout(WAIT);
        }
        self.radio.tx_start_channels(channels)
    }
}

fn encoded_request(engine: &Engine) -> TransmitRequest {
    let spec = crate::encoders::EncoderSpec {
        params: sdrmm_decoder::encoder::EncoderParams::bare("nfm"),
        audio: Default::default(),
    };
    engine.run_encoder("enc", &spec).expect("encoder");
    TransmitRequest {
        lanes: vec![0],
        array: None,
        node: "tx".to_owned(),
        source: TransmitSource::Encoded {
            node: "enc".to_owned(),
            type_id: "nfm".to_owned(),
        },
        settings: TransmitSettings::default(),
    }
}

/// An engine whose first radio opens its transmitter only once released, saying when it began.
fn gated() -> (Arc<Engine>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (opening, opened) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let mut registry = DeviceRegistry::new();
    registry.register(
        10,
        Box::new(GatedDriver {
            radios: VirtualDriver::new(),
            opening,
            release: Mutex::new(Some(held)),
        }),
    );
    (Engine::with_registry(registry, None), opened, release)
}

/// Runs `meanwhile` while the transmitter of a radio is still arming, which must then not arm.
fn while_arming(meanwhile: impl FnOnce(&Engine, u32)) -> Arc<Engine> {
    let (engine, opened, release) = gated();
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ);
    let request = encoded_request(&engine);
    let arming = std::thread::spawn({
        let engine = engine.clone();
        move || engine.arm_transmitter(ds, &request)
    });
    opened.recv_timeout(WAIT).expect("the stream is opening");
    assert_eq!(engine.transmitter_radios("tx"), [ds]);
    meanwhile(&engine, ds);
    release.send(()).expect("still opening");
    let armed = arming.join().expect("arming ended");
    assert!(armed.is_err(), "{armed:?}");
    engine
}

/// Takes a radio off the air with `call_off` while its transmitter is still arming.
fn called_off_while_arming(call_off: impl FnOnce(&Engine, u32)) {
    let engine = while_arming(call_off);
    assert!(engine.transmitters().is_empty(), "it armed all the same");
    assert!(engine.transmitter_radios("tx").is_empty());
}

#[test]
fn a_disarm_reaches_a_transmitter_still_arming() {
    called_off_while_arming(|engine, ds| {
        engine.disarm_transmitter(ds, "tx").expect("called off");
        assert!(engine.disarm_transmitter(ds, "tx").is_err());
    });
}

#[test]
fn a_radio_set_to_receive_drops_a_transmitter_still_arming() {
    called_off_while_arming(|engine, ds| {
        for radio_use in [RadioUse::Receive, RadioUse::Both] {
            engine.set_radio_use(ds, radio_use).expect("set");
        }
    });
}

#[test]
fn a_half_duplex_restart_arms_its_transmitter_again() {
    let engine = engine();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let request = encoded_request(&engine);
    engine.arm_transmitter(ds, &request).expect("armed");
    engine.restart_lanes(ds).expect("restarted");
    let set = engine.snapshot().device_sets.remove(0);
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    assert_eq!(engine.transmitters(), [(ds, request)]);
}

#[test]
fn a_disarm_during_a_restart_keeps_the_transmitter_off() {
    let engine = engine();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let request = encoded_request(&engine);
    engine.arm_transmitter(ds, &request).expect("armed");
    engine
        .off_air(ds, || {
            assert_eq!(engine.transmitters(), [(ds, request.clone())]);
            engine.disarm_transmitter(ds, "tx")?;
            assert!(engine.transmitters().is_empty(), "still listed");
            Ok(())
        })
        .expect("changed");
    assert!(engine.transmitters().is_empty(), "it armed all the same");
    assert!(engine.transmitter_radios("tx").is_empty());
}

#[test]
fn what_is_asked_of_a_transmitter_during_a_restart_comes_back_with_it() {
    let engine = engine();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let held = encoded_request(&engine);
    engine.arm_transmitter(ds, &held).expect("armed");
    let moved = TransmitRequest {
        settings: TransmitSettings {
            frequency_hz: Some(SENT_HZ + 25_000.0),
            ..TransmitSettings::default()
        },
        ..held.clone()
    };
    let patched = TransmitSettings {
        frequency_hz: Some(SENT_HZ + 50_000.0),
        ..TransmitSettings::default()
    };
    engine
        .off_air(ds, || {
            assert!(engine.rearm_transmitter(ds, &held, &moved)?.is_none());
            assert_eq!(engine.transmitters(), [(ds, moved.clone())]);
            assert!(engine.rearm_transmitter(ds, &held, &held)?.is_none());
            assert_eq!(engine.transmitters(), [(ds, moved.clone())], "an old view");
            engine.patch_transmitter(ds, "tx", patched.clone())?;
            assert!(
                engine
                    .patch_transmit_array(ds, "tx", Default::default())
                    .is_err(),
                "it sends through no array"
            );
            Ok(())
        })
        .expect("changed");
    assert_eq!(
        engine.transmitters(),
        [(
            ds,
            TransmitRequest {
                settings: patched,
                ..held
            }
        )]
    );
    assert!(engine.snapshot().device_sets[0].transmit.is_some());
}

#[test]
fn a_transmitter_that_cannot_come_back_is_said() {
    let engine = engine();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    let held = encoded_request(&engine);
    engine.arm_transmitter(ds, &held).expect("armed");
    engine.retain_encoders(&std::collections::HashSet::new());
    let refused = engine.patch_device(
        ds,
        DeviceSettings {
            sample_rate: Some(1_024_000.0),
            ..DeviceSettings::default()
        },
    );
    assert!(
        matches!(refused, Err(EngineError::NotRearmed(_))),
        "{refused:?}"
    );
    let set = engine.snapshot().device_sets.remove(0);
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    assert_eq!(set.settings.sample_rate, Some(1_024_000.0));
    assert!(set.transmit.is_none());
}

#[test]
fn a_restart_waits_for_a_transmitter_still_arming() {
    let (engine, opened, release) = gated();
    let ds = radio(&engine, "virtual:halfduplex", SENT_HZ);
    engine
        .set_radio_use(ds, RadioUse::Send)
        .expect("only sends");
    let request = encoded_request(&engine);
    let arming = std::thread::spawn({
        let (engine, request) = (engine.clone(), request.clone());
        move || engine.arm_transmitter(ds, &request)
    });
    opened.recv_timeout(WAIT).expect("the stream is opening");
    let restart = std::thread::spawn({
        let engine = engine.clone();
        move || engine.set_radio_use(ds, RadioUse::Both)
    });
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).expect("still opening");
    arming.join().expect("arming ended").expect("armed");
    restart.join().expect("restart ended").expect("restarted");
    let set = engine.snapshot().device_sets.remove(0);
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    assert_eq!(engine.transmitters(), [(ds, request)]);
    assert!(set.transmit.is_some());
}

#[test]
fn a_transmitter_moved_while_arming_ends_on_the_new_radio_alone() {
    let mut moved_to = 0;
    let engine = while_arming(|engine, _| {
        moved_to = radio(engine, "virtual:halfduplex", SENT_HZ);
        let request = encoded_request(engine);
        engine.arm_transmitter(moved_to, &request).expect("armed");
        assert_eq!(engine.transmitter_radios("tx"), [moved_to]);
    });
    assert_eq!(engine.transmitter_radios("tx"), [moved_to]);
    engine.disarm_transmitter(moved_to, "tx").expect("disarmed");
    assert!(engine.transmitter_radios("tx").is_empty());
}

#[test]
fn silenced_transmitters_go_off_and_none_arms_again() {
    called_off_while_arming(|engine, ds| {
        engine.silence_transmitters();
        let request = encoded_request(engine);
        assert!(engine.arm_transmitter(ds, &request).is_err());
    });

    let engine = engine();
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ);
    let request = encoded_request(&engine);
    engine.arm_transmitter(ds, &request).expect("armed");
    engine.silence_transmitters();
    assert!(engine.transmitters().is_empty());
    assert!(engine.arm_transmitter(ds, &request).is_err());
}

#[test]
fn a_disarmed_transmitter_is_not_armed_again_from_an_old_view() {
    let engine = engine();
    let ds = radio(&engine, "virtual:transceiver", SENT_HZ);
    let held = encoded_request(&engine);
    let moved = TransmitRequest {
        lanes: vec![1],
        ..held.clone()
    };
    engine.arm_transmitter(ds, &held).expect("armed");
    let rearmed = engine
        .rearm_transmitter(ds, &held, &moved)
        .expect("rearmed");
    assert!(rearmed.is_some());
    engine.disarm_transmitter(ds, "tx").expect("disarmed");
    let stale = engine.rearm_transmitter(ds, &moved, &held).expect("told");
    assert!(stale.is_none());
    assert!(engine.transmitters().is_empty());
}
