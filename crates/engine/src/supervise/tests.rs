use std::{
    collections::HashSet,
    sync::mpsc,
    time::{Duration, Instant},
};

use sdrmm_channels::NfmParams;
use sdrmm_decoder::encoder::EncoderParams;
use sdrmm_device::DeviceRegistry;
use sdrmm_device_virtual::VirtualDriver;
use sdrmm_wire::{
    AudioProcessing, ChannelParams, ChannelSettings, DeviceSetStatus, HuntSettings, ScanRange,
    ScanSettings, Squelch, TransmitPhase, TransmitSettings,
};

use super::*;
use crate::{TransmitRequest, TransmitSource, encoders::EncoderSpec, runtime::DspCommand};

const DEADLINE: Duration = Duration::from_secs(20);
const SERVICES: [&str; 7] = [
    "sdrmm-fault",
    "sdrmm-decoded",
    "sdrmm-images",
    "sdrmm-trunk",
    "sdrmm-hotplug",
    "sdrmm-reopen",
    "sdrmm-levels",
];

fn engine() -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(10, Box::new(VirtualDriver::new()));
    Engine::with_registry(registry, None)
}

/// Starts the services a server adds. The prober reattaches a faulted radio that is still
/// there, so its fault shows on the set only until then.
fn serve(engine: &Arc<Engine>) {
    engine
        .start_hotplug_prober(Duration::from_millis(50))
        .expect("hotplug");
    engine
        .start_level_meter(Duration::from_millis(50))
        .expect("levels");
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "never {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Runs `work` on its own thread and fails if it has not returned by the deadline.
fn returns(what: &str, work: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    finished
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("{what} never returned"));
}

fn decoder(engine: &Engine, ds: u32) -> u32 {
    let center = engine.snapshot().device_sets[0]
        .settings
        .center_hz
        .expect("a tuned radio");
    let settings = ChannelSettings {
        frequency_hz: center,
        squelch: Squelch::Off,
        params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    };
    engine.add_channel(ds, 0, settings).expect("a decoder")
}

fn spec() -> EncoderSpec {
    EncoderSpec {
        params: EncoderParams::bare("nfm"),
        audio: AudioProcessing::default(),
    }
}

fn first_set(engine: &Engine) -> sdrmm_wire::DeviceSet {
    engine.snapshot().device_sets.remove(0)
}

fn panicked(error: Option<&str>, thread: &str) -> bool {
    error.is_some_and(|error| error.contains(thread) && error.contains("panicked"))
}

/// An owner of a supervised thread: how to start it, make it panic, count the panics clients
/// can read, and stop it.
struct Owner {
    name: &'static str,
    start: fn(&Arc<Engine>) -> (u32, u32),
    inject: fn(&Engine, u32, u32),
    panics: fn(&Engine, u32, u32) -> u64,
    stop: fn(&Arc<Engine>, u32, u32),
}

fn lane_panics(engine: &Engine) -> u64 {
    engine
        .thread_faults()
        .iter()
        .find(|fault| fault.thread == "sdrmm-dsp-0")
        .map_or(0, |fault| fault.panics)
}

fn faulted_by_its_lane(engine: &Engine) -> bool {
    let set = first_set(engine);
    set.status == DeviceSetStatus::Error && panicked(set.error.as_deref(), "sdrmm-dsp-0")
}

fn hunt_panicked(engine: &Engine, ds: u32) -> bool {
    first_set(engine)
        .hunts
        .first()
        .is_some_and(|hunt| panicked(hunt.error.as_deref(), &format!("sdrmm-hunt-{ds}")))
}

const OWNERS: [Owner; 6] = [
    Owner {
        name: "lane",
        start: |engine| (engine.create_device_set("virtual:band").expect("radio"), 0),
        inject: |engine, ds, _| {
            engine.lock().device_sets[&ds]
                .send_dsp(0, DspCommand::Hold(Box::new(|| panic!("injected"))));
        },
        panics: |engine, _, _| lane_panics(engine),
        stop: |engine, ds, _| engine.remove_device_set(ds).expect("removed"),
    },
    Owner {
        name: "transmit",
        start: |engine| {
            let ds = engine
                .create_device_set("virtual:transceiver")
                .expect("radio");
            engine.run_encoder("enc", &spec()).expect("encoder");
            let request = TransmitRequest {
                lanes: vec![0],
                array: None,
                node: "tx".to_owned(),
                source: TransmitSource::Encoded {
                    node: "enc".to_owned(),
                    type_id: "nfm".to_owned(),
                },
                settings: TransmitSettings::default(),
            };
            engine.arm_transmitter(ds, &request).expect("armed");
            (ds, 0)
        },
        inject: |engine, ds, _| {
            if let Some(transmit) = &engine.lock().device_sets[&ds].transmit {
                transmit.thread().inject_panic();
            }
        },
        panics: |engine, _, _| {
            u64::from(first_set(engine).transmit.is_some_and(|transmit| {
                transmit.phase == TransmitPhase::Idle
                    && panicked(transmit.error.as_deref(), "sdrmm-transmit")
            }))
        },
        stop: |engine, ds, _| {
            engine.disarm_transmitter(ds, "tx").expect("disarmed");
            engine.retain_encoders(&HashSet::new());
            engine.remove_device_set(ds).expect("removed");
        },
    },
    Owner {
        name: "hunt",
        start: |engine| {
            let ds = engine.create_device_set("virtual:band").expect("radio");
            let channel = decoder(engine, ds);
            engine
                .start_hunt(ds, HuntSettings::for_channel(channel))
                .expect("hunting");
            (ds, channel)
        },
        inject: |engine, ds, channel| {
            engine.lock().device_sets[&ds].hunts[&channel]
                .thread()
                .inject_panic();
        },
        panics: |engine, ds, _| u64::from(hunt_panicked(engine, ds)),
        stop: |engine, ds, channel| {
            engine.stop_hunt(ds, channel).expect("stopped");
            engine.remove_device_set(ds).expect("removed");
        },
    },
    Owner {
        name: "scanner",
        start: |engine| {
            let ds = engine.create_device_set("virtual:band").expect("radio");
            let channel = decoder(engine, ds);
            let center = first_set(engine).settings.center_hz.expect("tuned");
            let settings = ScanSettings {
                ranges: vec![ScanRange {
                    start_hz: center - 100_000.0,
                    stop_hz: center + 100_000.0,
                    step_hz: 25_000.0,
                }],
                ..ScanSettings::for_channel(channel)
            };
            engine.start_scan(ds, settings).expect("scanning");
            (ds, channel)
        },
        inject: |engine, ds, channel| {
            if let Some(thread) = engine.lock().device_sets[&ds].scanners[&channel].thread() {
                thread.inject_panic();
            }
        },
        panics: |engine, ds, _| {
            u64::from(first_set(engine).scanners.first().is_some_and(|scanner| {
                panicked(scanner.error.as_deref(), &format!("sdrmm-scan-{ds}"))
            }))
        },
        stop: |engine, ds, channel| {
            engine.stop_scan(ds, channel).expect("stopped");
            engine.remove_device_set(ds).expect("removed");
        },
    },
    Owner {
        name: "encoder",
        start: |engine| {
            engine.run_encoder("enc", &spec()).expect("encoder");
            (0, 0)
        },
        inject: |engine, _, _| {
            if let Some(thread) = engine.encoders().thread("enc") {
                thread.inject_panic();
            }
        },
        panics: |engine, _, _| {
            u64::from(engine.thread_faults().iter().any(|fault| {
                fault.node.as_deref() == Some("enc") && fault.error.contains("panicked")
            }))
        },
        stop: |engine, _, _| engine.retain_encoders(&HashSet::new()),
    },
    Owner {
        name: "voice",
        start: |engine| {
            engine.run_encoder("enc", &spec()).expect("encoder");
            (0, 0)
        },
        inject: |engine, _, _| {
            if let Some(thread) = engine.encoders().voice_thread("enc") {
                thread.inject_panic();
            }
        },
        panics: |engine, _, _| {
            u64::from(engine.thread_faults().iter().any(|fault| {
                fault.node.as_deref() == Some("enc")
                    && fault.thread == "sdrmm-encoder-voice"
                    && fault.error.contains("panicked")
            }))
        },
        stop: |engine, _, _| engine.retain_encoders(&HashSet::new()),
    },
];

#[test]
fn every_supervised_thread_that_panics_is_shown_and_still_stops() {
    let engine = engine();
    serve(&engine);
    for owner in &OWNERS {
        let (ds, channel) = (owner.start)(&engine);
        let shown = (owner.panics)(&engine, ds, channel);
        (owner.inject)(&engine, ds, channel);
        until(&format!("{} showed its panic", owner.name), || {
            (owner.panics)(&engine, ds, channel) > shown
        });
        let held = engine.clone();
        let stop = owner.stop;
        returns(&format!("stopping the {}", owner.name), move || {
            stop(&held, ds, channel);
        });
    }
    for name in SERVICES {
        services_inject(&engine, name);
        until(&format!("{name} showed its panic"), || {
            engine
                .thread_faults()
                .iter()
                .any(|fault| fault.thread == name && fault.error.contains("panicked"))
        });
    }
    let gone = Arc::downgrade(&engine);
    returns("dropping the engine", move || drop(engine));
    until("the engine is gone", || gone.strong_count() == 0);
}

fn services_inject(engine: &Engine, name: &str) {
    let services = engine
        .services
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let running = services
        .iter()
        .find(|running| running.name == name)
        .unwrap_or_else(|| panic!("no service {name}"));
    running.thread.inject_panic();
}

#[test]
fn a_lane_that_panicked_stays_shown_once_its_radio_is_reattached() {
    let engine = engine();
    let lane = &OWNERS[0];
    let (ds, channel) = (lane.start)(&engine);
    let filed = lane_panics(&engine);
    (lane.inject)(&engine, ds, channel);
    until("the lane faulted its radio", || {
        faulted_by_its_lane(&engine)
    });
    engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());
    let set = first_set(&engine);
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    assert!(lane_panics(&engine) > filed, "{:?}", engine.thread_faults());
}

#[test]
fn services_and_hunts_hold_the_engine_only_while_they_tick() {
    let engine = engine();
    serve(&engine);
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let channel = decoder(&engine, ds);
    let held = Arc::strong_count(&engine);
    engine
        .start_hunt(
            ds,
            HuntSettings {
                interval_ms: 20,
                ..HuntSettings::for_channel(channel)
            },
        )
        .expect("hunting");
    until("the hunt read a level", || {
        first_set(&engine).hunts[0].readings > 0
    });
    until("nothing but the test holds the engine", || {
        Arc::strong_count(&engine) == held
    });
    let gone = Arc::downgrade(&engine);
    returns("dropping a hunting engine", move || drop(engine));
    until("the engine is gone", || gone.strong_count() == 0);
}

#[test]
fn a_tick_that_panics_is_counted_and_the_service_serves_on() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let (items, inbox) = mpsc::channel::<u32>();
    let (served, heard) = mpsc::channel();
    engine
        .spawn_service(
            "test-inbox",
            Inbox(inbox, move |_: &Arc<Engine>, item| {
                assert!(item != 1, "item {item} is bad");
                let _ = served.send(item);
            }),
        )
        .expect("service");
    for item in [1, 2] {
        items.send(item).expect("the service listens");
    }
    assert_eq!(heard.recv_timeout(DEADLINE), Ok(2));
    let mut faults = engine.thread_faults();
    faults.retain(|fault| fault.thread == "test-inbox");
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].thread, "test-inbox");
    assert_eq!(faults[0].panics, 1);
    assert!(
        faults[0].error.contains("item 1 is bad"),
        "{}",
        faults[0].error
    );
}

#[test]
fn a_receive_ends_on_stop_and_on_a_closed_channel() {
    let (tx, rx) = mpsc::channel::<u8>();
    let stop = Stop::default();
    let soon = Some(Instant::now() + Duration::from_millis(10));
    assert!(matches!(receive(&stop, &rx, soon), Received::Idle));
    tx.send(7).expect("open");
    assert!(matches!(receive(&stop, &rx, None), Received::Item(7)));
    stop.request();
    assert!(matches!(receive(&stop, &rx, None), Received::Closed));
    drop(tx);
    assert!(matches!(
        receive(&Stop::default(), &rx, None),
        Received::Closed
    ));
}

#[test]
fn a_service_that_ends_while_the_engine_lives_is_shown() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let (items, inbox) = mpsc::channel::<u32>();
    engine
        .spawn_service("test-ended", Inbox(inbox, |_: &Arc<Engine>, _| {}))
        .expect("service");
    drop(items);
    until("the ended service showed", || {
        engine
            .thread_faults()
            .iter()
            .any(|fault| fault.thread == "test-ended" && fault.error == "test-ended stopped")
    });
}

#[test]
fn a_decoder_s_helper_that_panics_is_listed_with_the_engine_s_threads() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let built = std::thread::Builder::new()
        .name("test-decoder-helper".to_owned())
        .spawn(|| sdrmm_decoder::helper::unit(|| -> u8 { panic!("the build broke") }))
        .expect("a thread")
        .join()
        .expect("the helper lived");
    assert_eq!(built, None);
    let faults = engine.thread_faults();
    assert!(
        faults.iter().any(|fault| {
            fault.thread == "test-decoder-helper" && fault.error.contains("the build broke")
        }),
        "{faults:?}"
    );
}

#[test]
fn a_helper_that_panics_is_filed_where_the_engine_reads_it() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let filed = |panics: u64, said: &str| {
        engine.thread_faults().iter().any(|fault| {
            fault.thread == "test-helper" && fault.panics == panics && fault.error.contains(said)
        })
    };
    let (served, heard) = mpsc::channel();
    let thread = helper("test-helper", Latency::Ordinary, move |stop| {
        for item in [1, 2] {
            let done = unit(|| {
                assert!(item != 1, "item {item} is bad");
                item
            });
            let _ = served.send(done);
        }
        while stop.sleep(Duration::from_millis(5)) {}
    })
    .expect("helper");
    assert_eq!(heard.recv_timeout(DEADLINE), Ok(None));
    assert_eq!(heard.recv_timeout(DEADLINE), Ok(Some(2)));
    assert!(filed(1, "item 1 is bad"), "{:?}", engine.thread_faults());
    thread.inject_panic();
    until("the helper's own panic showed", || {
        filed(2, "test-helper panicked")
    });
}
