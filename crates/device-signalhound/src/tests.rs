use std::{sync::mpsc, time::Duration};

use sdrmm_device::{LaneEvent, Sample, SinkItem};
use sdrmm_wire::{BandwidthSetting, Duplex, ReadoutValue};

use super::*;
use crate::{
    caps::REFERENCE,
    testing::{Call, FakeAdapter, FakeLibrary, VERSION, generator, library, source},
};

const WAIT: Duration = Duration::from_secs(5);

fn driver(libraries: &[&Arc<FakeLibrary>]) -> SignalHoundDriver {
    SignalHoundDriver::with_apis(
        libraries
            .iter()
            .map(|library| Arc::clone(library) as Arc<dyn Hound>)
            .collect(),
    )
}

fn open(library: &Arc<FakeLibrary>) -> Box<dyn SdrDevice> {
    let driver = driver(&[library]);
    let info = driver.probe().into_iter().next().expect("listed");
    driver.open(&info).expect("open")
}

fn gain(value_db: f64) -> DeviceSettings {
    DeviceSettings {
        gains: vec![GainValue {
            stage: GAIN.to_string(),
            value_db,
        }],
        ..DeviceSettings::default()
    }
}

fn reference(reference: Reference) -> DeviceSettings {
    DeviceSettings {
        extra: vec![ExtraValue {
            name: REFERENCE.to_string(),
            value: reference.name().into(),
        }],
        ..DeviceSettings::default()
    }
}

fn tone(amplitude: f32, pairs: usize) -> Vec<f32> {
    (0..pairs).flat_map(|_| [amplitude, -amplitude]).collect()
}

fn set_ups(adapter: &FakeAdapter) -> Vec<(Setup, bool)> {
    adapter
        .take_calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::SetUp(setup, port) => Some((setup, port)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_driver_claims_every_signal_hound_on_the_bus() {
    let spec = driver(&[]).spec();
    assert!(spec.usb.iter().any(|usb| usb.matches(0x2817, 0x0007)));
    assert_eq!(spec.reach, BackendReach::Local);
}

#[test]
fn every_family_lists_its_analysers_under_one_driver() {
    let (bb, sp, sm) = (
        library(Family::Bb),
        library(Family::Sp),
        library(Family::Sm),
    );
    let labels: Vec<String> = driver(&[&bb, &sp, &sm])
        .probe()
        .into_iter()
        .map(|info| info.label)
        .collect();
    assert_eq!(
        labels,
        [
            "Signal Hound BB60D 23275015",
            "Signal Hound SP145 21000042",
            "Signal Hound SM200B 20000007",
        ]
    );
}

#[test]
fn a_missing_library_only_takes_its_own_family_out() {
    let sp = library(Family::Sp);
    let found = driver(&[&sp]).probe();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].key, "sp-21000042");
    assert_eq!(found[0].driver, DRIVER_ID);
}

#[test]
fn opening_takes_the_analyser_and_dropping_gives_it_back() {
    let library = library(Family::Bb);
    let device = open(&library);
    assert!(library.adapter().is_open());
    assert_eq!(device.capabilities().sample_rates.last(), Some(&40e6));
    assert_eq!(device.settings().center_hz, Some(100e6));
    assert_eq!(device.settings().sample_rate, Some(1.25e6));
    assert_eq!(device.settings().gain(GAIN), Some(20.0));
    drop(device);
    assert!(!library.adapter().is_open());
}

#[test]
fn an_open_analyser_stays_in_the_list_and_refuses_a_second_open() {
    let library = library(Family::Bb);
    let driver = driver(&[&library]);
    let info = driver.probe().remove(0);
    let _device = driver.open(&info).expect("open");
    assert_eq!(driver.probe(), vec![info.clone()]);
    assert!(matches!(driver.open(&info), Err(DeviceError::InUse(_))));
}

#[test]
fn opening_a_key_that_is_gone_reports_not_found() {
    let library = library(Family::Bb);
    let info = DeviceInfo {
        driver: DRIVER_ID,
        key: "bb-999".to_string(),
        label: "gone".to_string(),
        serial: Some("999".to_string()),
        profile: None,
    };
    assert!(matches!(
        driver(&[&library]).open(&info),
        Err(DeviceError::NotFound(_))
    ));
}

#[test]
fn settings_wait_for_the_stream_and_start_it_together() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    library.adapter().take_calls();
    device
        .apply(&DeviceSettings {
            center_hz: Some(433.92e6),
            sample_rate: Some(10e6),
            ..gain(35.0)
        })
        .expect("apply");
    assert!(library.adapter().take_calls().is_empty());
    assert_eq!(device.settings().center_hz, Some(433.92e6));
    assert_eq!(device.settings().sample_rate, Some(10e6));
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    let wanted = Setup {
        center_hz: 433.92e6,
        halvings: 2,
        level_dbm: -35.0,
        reference: Reference::Internal,
    };
    assert_eq!(library.adapter().running_setup(), Some(wanted));
    device.rx_stop();
    assert!(!library.adapter().is_streaming());
    assert!(library.adapter().is_open());
}

#[test]
fn a_setting_sent_again_never_touches_the_analyser() {
    let library = library(Family::Sm);
    let mut device = open(&library);
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    let held = device.settings().clone();
    library.adapter().take_calls();
    device.apply(&held).expect("apply");
    assert!(library.adapter().take_calls().is_empty());
    device.rx_stop();
}

#[test]
fn every_change_while_streaming_restarts_the_stream_with_it() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    library.adapter().take_calls();
    device
        .apply(&DeviceSettings {
            center_hz: Some(1e9),
            ..DeviceSettings::default()
        })
        .expect("retune");
    device.apply(&gain(0.0)).expect("gain");
    device
        .apply(&DeviceSettings {
            sample_rate: Some(40e6),
            ..DeviceSettings::default()
        })
        .expect("rate");
    let seen: Vec<Setup> = set_ups(library.adapter())
        .into_iter()
        .map(|(setup, _)| setup)
        .collect();
    assert_eq!(
        seen.iter()
            .map(|setup| (setup.center_hz, setup.level_dbm, setup.halvings))
            .collect::<Vec<_>>(),
        [(1e9, -20.0, 5), (1e9, 0.0, 5), (1e9, 0.0, 0)]
    );
    assert!(library.adapter().is_streaming());
    assert_eq!(device.settings().sample_rate, Some(40e6));
    device.rx_stop();
}

#[test]
fn a_refused_change_fails_and_the_stream_comes_back_as_it_was() {
    let library = library(Family::Sp);
    let mut device = open(&library);
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    let before = library.adapter().running_setup();
    library.adapter().refuse("setting the centre frequency");
    let refused = device.apply(&DeviceSettings {
        center_hz: Some(2e9),
        ..DeviceSettings::default()
    });
    assert!(matches!(refused, Err(DeviceError::Io(_))));
    assert_eq!(device.settings().center_hz, Some(100e6));
    assert_eq!(library.adapter().running_setup(), before);
    device.rx_stop();
}

#[test]
fn the_frequency_reference_reaches_the_analyser() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    library.adapter().take_calls();
    device
        .apply(&reference(Reference::External))
        .expect("external");
    let seen = set_ups(library.adapter());
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.reference, Reference::External);
    assert!(seen[0].1);
    device.rx_stop();
}

#[test]
fn a_bb60a_offers_no_frequency_reference() {
    let library = Arc::new(FakeLibrary::new(
        FakeAdapter::with_model(Family::Bb, 5, "BB60A"),
        "bb_api".into(),
    ));
    let mut device = open(&library);
    assert!(device.capabilities().extra.is_empty());
    assert!(device.settings().extra.is_empty());
    assert!(matches!(
        device.apply(&reference(Reference::External)),
        Err(DeviceError::Unsupported(_))
    ));
}

#[test]
fn settings_the_analyser_lacks_are_refused() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    let refused = [
        DeviceSettings {
            center_hz: Some(7e9),
            ..DeviceSettings::default()
        },
        DeviceSettings {
            sample_rate: Some(2e6),
            ..DeviceSettings::default()
        },
        DeviceSettings {
            bandwidth: Some(BandwidthSetting::Manual { hz: 1e6 }),
            ..DeviceSettings::default()
        },
        DeviceSettings {
            ppm: Some(1.0),
            ..DeviceSettings::default()
        },
        DeviceSettings {
            antenna: Some("LNA".to_string()),
            ..DeviceSettings::default()
        },
    ];
    for settings in refused {
        assert!(
            matches!(device.apply(&settings), Err(DeviceError::Unsupported(_))),
            "{settings:?}"
        );
    }
    assert_eq!(device.capabilities().duplex, Duplex::RxOnly);
}

#[test]
fn a_gain_saved_past_the_range_is_held_to_its_end() {
    let library = library(Family::Sp);
    let mut device = open(&library);
    device
        .apply(&gain(40.0))
        .expect("a gain from an older patch");
    assert_eq!(device.settings().gain(GAIN), Some(20.0));
    device.apply(&gain(-21.0)).expect("a gain below the range");
    assert_eq!(device.settings().gain(GAIN), Some(-20.0));
}

#[test]
fn samples_reach_the_sink_with_the_reference_level_at_full_scale() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    device.apply(&gain(20.0)).expect("-20 dBm reference");
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::new(move |samples: &[Sample], _| {
            if let Some(first) = samples.first().filter(|first| first.re != 0.0) {
                tx.send(*first).expect("receiver lives");
            }
        })])
        .expect("start");
    let at_reference = 10f32.powf(-20.0 / 20.0);
    library.adapter().push(tone(at_reference, 64), 0, false);
    let first = rx.recv_timeout(WAIT).expect("a block");
    assert!((first.re - 1.0).abs() < 1e-5 && (first.im + 1.0).abs() < 1e-5);
    assert!(library.adapter().wait_until_drained(WAIT));
    device.rx_stop();
}

fn uncertain_spans(device: &mut dyn SdrDevice) -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::with_items(
            move |item| {
                if matches!(item, SinkItem::Event(LaneEvent::Uncertain { .. })) {
                    tx.send(()).expect("receiver lives");
                }
            },
            |_| {},
        )])
        .expect("start");
    rx
}

#[test]
fn a_loss_the_api_flags_marks_the_timeline_uncertain() {
    let library = library(Family::Sm);
    let mut device = open(&library);
    let uncertain = uncertain_spans(device.as_mut());
    library.adapter().push(tone(0.1, 64), 0, true);
    uncertain.recv_timeout(WAIT).expect("the loss is booked");
    device.rx_stop();
}

#[test]
fn a_restart_while_streaming_marks_the_timeline_uncertain() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    let uncertain = uncertain_spans(device.as_mut());
    device
        .apply(&DeviceSettings {
            center_hz: Some(200e6),
            ..DeviceSettings::default()
        })
        .expect("retune");
    uncertain.recv_timeout(WAIT).expect("the gap is booked");
    device.rx_stop();
}

#[test]
fn an_unplugged_bb60_fails_the_sink_as_disconnected() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::with_fatal_handler(
            |_, _| {},
            move |error| tx.send(error).expect("receiver lives"),
        )])
        .expect("start");
    library.adapter().unplug();
    assert!(matches!(
        rx.recv_timeout(WAIT).expect("reported"),
        DeviceError::Disconnected(_)
    ));
}

#[test]
fn health_names_each_library_and_version_it_found() {
    let (bb, sm) = (library(Family::Bb), library(Family::Sm));
    let check = driver(&[&bb, &sm]).health().expect("a check");
    assert_eq!(check.status, CheckStatus::Ok);
    assert!(
        check
            .detail
            .contains(&format!("BB60 API version {VERSION}"))
    );
    assert!(check.detail.contains("SM200 API version"));
    assert!(check.detail.contains("sm_api"));
    assert!(check.hint.is_none());
}

#[test]
fn no_library_at_all_warns_and_says_where_to_get_one() {
    let check = driver(&[]).health().expect("a check");
    assert_eq!(check.status, CheckStatus::Warn);
    assert!(
        check
            .hint
            .is_some_and(|hint| hint.contains("signalhound.com") && hint.contains(OVERRIDE_VAR))
    );
}

#[test]
fn a_generator_is_listed_beside_the_analysers_and_opens_to_send() {
    let bb = library(Family::Bb);
    let vsg = generator();
    let driver = SignalHoundDriver::with_libraries(
        vec![bb as Arc<dyn Hound>],
        Some(vsg as Arc<dyn Generator>),
    );
    let keys: Vec<String> = driver.probe().into_iter().map(|info| info.key).collect();
    assert_eq!(keys, vec!["bb-23275015", "vsg-23041283"]);
    let device = driver.open(&source().describe()).expect("open");
    assert_eq!(device.capabilities().duplex, Duplex::TxOnly);
    let check = driver.health().expect("a check");
    assert!(check.detail.contains("VSG API version 1.2.1"));
}

#[test]
fn a_gain_inside_a_level_step_scales_the_samples_and_keeps_the_stream() {
    let library = library(Family::Bb);
    let mut device = open(&library);
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    library.adapter().take_calls();
    device.apply(&gain(22.0)).expect("gain");
    assert!(set_ups(library.adapter()).is_empty());
    assert_eq!(device.settings().gain(GAIN), Some(22.0));
    device.apply(&gain(26.0)).expect("gain");
    let levels: Vec<f64> = set_ups(library.adapter())
        .into_iter()
        .map(|(setup, _)| setup.level_dbm)
        .collect();
    assert_eq!(levels, [-25.0]);
    device.rx_stop();
}

fn overloaded(device: &dyn SdrDevice) -> bool {
    let readouts = device.readouts().expect("readouts");
    assert_eq!(readouts.len(), 1);
    matches!(
        readouts[0].value,
        ReadoutValue::Flag {
            on: true,
            warn_when: Some(true),
            ..
        }
    )
}

fn wait_for(mut reached: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + WAIT;
    while std::time::Instant::now() < deadline {
        if reached() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn an_adc_overflow_lights_the_readout_until_the_input_is_fine_again() {
    let library = library(Family::Sp);
    let mut device = open(&library);
    assert!(!overloaded(device.as_ref()));
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    library
        .adapter()
        .push(tone(0.1, 64), crate::ffi::SP_ADC_OVERFLOW, false);
    assert!(wait_for(|| overloaded(device.as_ref())));
    assert!(wait_for(|| !overloaded(device.as_ref())));
    device.rx_stop();
}
