use super::*;

/// What a sink says that ended at a rate it did not start with.
const ENDED: &str = "stopped when the radio restarted: it came back at another sample rate";

#[tokio::test]
async fn device_fault_surfaces_and_removal_completes() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(DyingDriver));
    let engine = Engine::with_registry(registry, None);
    let mut events = engine.subscribe_events();
    let ds = engine.create_device_set("rtlsdr:dying").unwrap();

    wait_for_deviceset_event(&mut events, ds).await;

    let snap = engine.snapshot();
    assert_eq!(snap.device_sets[0].status, DeviceSetStatus::Error);
    assert!(
        snap.device_sets[0]
            .error
            .as_deref()
            .unwrap()
            .contains("mock stream died"),
        "fault message must surface: {:?}",
        snap.device_sets[0].error
    );
    assert_eq!(snap.device_sets[0].device.label, "Mock dying");
    assert_eq!(snap.device_sets[0].device.serial.as_deref(), Some("MOCK-1"));
    assert!(snap.device_sets[0].device.profile.is_none());

    let removal = {
        let engine = engine.clone();
        tokio::task::spawn_blocking(move || engine.remove_device_set(ds))
    };
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("removal must not hang on a dead capture thread")
        .expect("join")
        .expect("remove ok");
}

#[tokio::test]
async fn fault_raised_before_insert_still_surfaces() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(InstantFailDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:instafail").unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let snap = engine.snapshot();
        let set = snap
            .device_sets
            .iter()
            .find(|s| s.id == ds)
            .expect("faulted set must stay listed");
        if set.status == DeviceSetStatus::Error {
            assert!(
                set.error
                    .as_deref()
                    .expect("error message")
                    .contains("died at start"),
                "fault message must surface: {:?}",
                set.error
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "set stuck in {:?} without surfacing the fault",
            set.status
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn probe_disappearance_faults_running_set_after_two_misses() {
    let present = Arc::new(AtomicBool::new(true));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(VanishingDriver {
            present: present.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let mut events = engine.subscribe_events();
    let ds = engine.create_device_set("rtlsdr:vanish").unwrap();

    let mut known = None;
    let mut missing_once = HashSet::new();
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    assert_eq!(
        engine.snapshot().device_sets[0].status,
        DeviceSetStatus::Running,
        "present device must not be faulted"
    );

    present.store(false, Ordering::SeqCst);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    assert_eq!(
        engine.snapshot().device_sets[0].status,
        DeviceSetStatus::Running,
        "one missed probe may be a transient enumerate hiccup"
    );

    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let snap = engine.snapshot();
    assert_eq!(snap.device_sets[0].status, DeviceSetStatus::Error);
    assert!(
        snap.device_sets[0]
            .error
            .as_deref()
            .unwrap()
            .contains("disappeared from probe"),
        "unplug reason must surface: {:?}",
        snap.device_sets[0].error
    );
    assert!(snap.device_sets[0].fault.is_some());
    wait_for_deviceset_event(&mut events, ds).await;
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_returned_radio_runs_without_its_old_fault() {
    let present = Arc::new(AtomicBool::new(true));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(VanishingDriver {
            present: present.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:vanish").unwrap();

    let mut known = None;
    let mut missing_once = HashSet::new();
    present.store(false, Ordering::SeqCst);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    assert!(engine.snapshot().device_sets[0].fault.is_some());

    present.store(true, Ordering::SeqCst);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running);
    assert_eq!(set.error, None);
    assert_eq!(set.fault, None, "a running radio reports no fault");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_viewers_overlap_outlives_a_replug() {
    let present = Arc::new(AtomicBool::new(true));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(VanishingDriver {
            present: present.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:vanish").unwrap();
    let wanted = || {
        let runtime = engine.lock().device_sets[&ds].runtime.clone();
        let _viewer = engine.subscribe_spectrum(ds, 0).unwrap();
        let tap = lock_runtime(&runtime).taps().remove(0);
        tap.watch()
    };
    let full = sdrmm_wire::SpectrumOverlap::Full;
    let claim = engine.claim_spectrum_overlap(ds, 0, full).unwrap();
    assert_eq!(wanted(), crate::runtime::Watch::Viewer(full));

    let mut before = engine.subscribe_spectrum(ds, 0).unwrap();
    engine.mark_device_fault(ds, DeviceError::Io("pulled".to_owned()));
    engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());
    assert_eq!(
        engine.snapshot().device_sets[0].status,
        DeviceSetStatus::Running
    );
    assert_eq!(wanted(), crate::runtime::Watch::Viewer(full));
    let old = tokio::time::timeout(Duration::from_secs(5), before.recv())
        .await
        .expect("readers of the lost radio hear it close");
    assert!(matches!(old, Err(broadcast::error::RecvError::Closed)));

    drop(claim);
    assert_eq!(
        wanted(),
        crate::runtime::Watch::Viewer(sdrmm_wire::SpectrumOverlap::Auto)
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_radio_another_program_holds_is_refused_by_name() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(BusyDriver));
    let engine = Engine::with_registry(registry, None);

    let refused = engine.create_device_set("rtlsdr:busy").unwrap_err();
    assert!(refused.is_conflict(), "{refused}");
    assert!(
        refused.to_string().contains("in use by another program"),
        "the reason must say the radio is taken, not just fail: {refused}"
    );
    assert!(
        engine.snapshot().device_sets.is_empty(),
        "a refused open must leave no half-built set behind"
    );
}

#[tokio::test]
async fn a_quiet_bus_is_enumerated_once_not_on_every_tick() {
    let probes = Arc::new(AtomicUsize::new(0));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(CountingDriver {
            probes: probes.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);

    let mut known = None;
    let mut missing_once = HashSet::new();
    let mut gate = crate::hotplug::ProbeGate::default();
    for _ in 0..5 {
        engine.hotplug_tick(&mut known, &mut missing_once, &mut gate, false);
    }

    assert_eq!(
        probes.load(Ordering::SeqCst),
        1,
        "vendor drivers must not be woken while the USB bus is unchanged"
    );

    engine.hotplug_tick(&mut known, &mut missing_once, &mut gate, true);
    assert_eq!(
        probes.load(Ordering::SeqCst),
        2,
        "a plugged or unplugged radio must be enumerated at once"
    );
}

#[tokio::test]
async fn hotplug_tick_emits_only_on_probe_change() {
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(FlappingDriver {
            probes: AtomicUsize::new(0),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let mut events = engine.subscribe_events();

    let mut known = None;
    let mut missing_once = HashSet::new();
    assert!(
        !engine.hotplug_tick_for_test(&mut known, &mut missing_once),
        "first probe is baseline"
    );
    assert!(
        engine.hotplug_tick_for_test(&mut known, &mut missing_once),
        "attach must be detected"
    );

    let ev = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("event within timeout")
        .expect("event");
    assert!(matches!(
        ev,
        ServerEvent::StateChanged {
            scope: StateScope::Devices
        }
    ));

    assert!(
        !engine.hotplug_tick_for_test(&mut known, &mut missing_once),
        "steady state stays quiet"
    );
}

#[tokio::test]
async fn a_radio_its_sender_retunes_is_opened_again_where_it_is_now() {
    let driver = MovingDriver::default();
    let (center, moved) = (driver.center.clone(), driver.moved.clone());
    center.store(100_000_000, Ordering::SeqCst);
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(driver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:moving").unwrap();
    let mut known = None;
    let mut missing_once = HashSet::new();

    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let held = engine.snapshot();
    assert_eq!(held.device_sets[0].status, DeviceSetStatus::Running);
    assert_eq!(held.device_sets[0].settings.center_hz, Some(100e6));

    center.store(433_920_000, Ordering::SeqCst);
    moved.store(true, Ordering::SeqCst);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let followed = engine.snapshot();
    assert_eq!(followed.device_sets[0].status, DeviceSetStatus::Running);
    assert_eq!(followed.device_sets[0].error, None);
    assert_eq!(
        followed.device_sets[0].fault, None,
        "a sender's move is no fault"
    );
    assert_eq!(followed.device_sets[0].settings.center_hz, Some(433.92e6));
    assert!(!moved.load(Ordering::SeqCst), "opened once, not again");
    engine.remove_device_set(ds).unwrap();
}

/// A radio on a server another client steers: it says where it was put and takes that over with
/// the next settings applied.
#[derive(Clone, Default)]
struct SharedDriver {
    outside: Arc<Mutex<Option<DeviceSettings>>>,
    applied: Arc<Mutex<Vec<DeviceSettings>>>,
    sink: Arc<Mutex<Option<RxSink>>>,
}

/// A rate the shared radio refuses, after it was told all the same.
const REFUSED_RATE: f64 = 1e6;

struct SharedDevice {
    capabilities: Capabilities,
    settings: DeviceSettings,
    shared: SharedDriver,
}

fn shared_radio(recordings: Option<PathBuf>) -> (Arc<Engine>, u32, SharedDriver) {
    let shared = SharedDriver::default();
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(shared.clone()));
    let engine = Engine::with_registry(registry, recordings);
    let ds = engine.create_device_set("rtlsdr:shared").unwrap();
    shared.applied.lock().unwrap().clear();
    (engine, ds, shared)
}

fn move_outside(shared: &SharedDriver, center_hz: Option<f64>, sample_rate: Option<f64>) {
    *shared.outside.lock().unwrap() = Some(DeviceSettings {
        center_hz,
        sample_rate,
        ..DeviceSettings::default()
    });
}

impl DeviceDriver for SharedDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("shared", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(SharedDevice {
            capabilities: empty_capabilities(),
            settings: mock_settings(),
            shared: self.clone(),
        }))
    }
}

impl SdrDevice for SharedDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        let moved = self.shared.outside.lock().unwrap().take();
        if let Some(moved) = moved {
            self.settings.merge_from(&moved);
        }
        self.shared.applied.lock().unwrap().push(settings.clone());
        if settings.sample_rate == Some(REFUSED_RATE) {
            return Err(DeviceError::Unsupported("too fast".to_owned()));
        }
        self.settings.merge_from(settings);
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        *self.shared.sink.lock().unwrap() = Some(single_rx_sink(sinks)?);
        Ok(())
    }

    fn rx_stop(&mut self) {
        self.shared.sink.lock().unwrap().take();
    }

    fn retuned(&self) -> Option<DeviceSettings> {
        self.shared.outside.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_radio_another_client_retunes_is_followed_without_a_retune_of_ours() {
    let (engine, ds, shared) = shared_radio(None);
    move_outside(&shared, Some(433.92e6), None);

    engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());

    let followed = engine.snapshot();
    let set = &followed.device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running);
    assert_eq!(set.settings.center_hz, Some(433.92e6));
    assert_eq!(
        set.settings.tuning,
        Some(Tuning::Manual),
        "auto tuning would fight the other client"
    );
    assert_eq!(
        *shared.applied.lock().unwrap(),
        vec![DeviceSettings::default()],
        "nothing may go back to the radio"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_patch_that_meets_a_move_by_another_client_follows_the_move_first() {
    let dir = tempfile::TempDir::new().unwrap();
    let (engine, ds, shared) = shared_radio(Some(dir.path().to_path_buf()));
    engine.start_recording(ds, 0, None).expect("recording");
    move_outside(&shared, None, Some(500_000.0));

    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(144.8e6),
                ..DeviceSettings::default()
            },
        )
        .expect("patched");

    let set = engine.snapshot().device_sets.remove(0);
    assert_eq!(set.status, DeviceSetStatus::Running);
    assert_eq!(set.settings.sample_rate, Some(500_000.0));
    assert_eq!(set.settings.center_hz, Some(144.8e6));
    assert_eq!(
        set.recording.expect("listed").error.as_deref(),
        Some(ENDED),
        "two rates in one file"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_refused_patch_still_follows_the_move_it_met() {
    let (engine, ds, shared) = shared_radio(None);
    move_outside(&shared, Some(433.92e6), None);

    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(REFUSED_RATE),
                ..DeviceSettings::default()
            },
        )
        .expect_err("refused");

    let set = engine.snapshot().device_sets.remove(0);
    assert_eq!(set.settings.center_hz, Some(433.92e6));
    assert_eq!(set.settings.tuning, Some(Tuning::Manual));
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn an_export_and_a_time_machine_end_when_another_client_changes_the_rate() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let (engine, ds, shared) = shared_radio(None);
    engine.arm_pre_roll(ds, "tm", 0, 1).expect("armed");
    engine
        .start_network_export(ds, "net", 0, &replug::udp_export(&receiver))
        .expect("exporting");
    let push = || {
        if let Some(sink) = shared.sink.lock().unwrap().as_mut() {
            sink.push(&[Complex::new(0.1, 0.0); 1024]);
        }
    };
    let sent = || {
        engine.snapshot().device_sets[0]
            .network_export
            .as_ref()
            .map_or_default(|export| export.samples)
    };
    replug::until("the export never sent", || {
        push();
        sent() > 0
    })
    .await;

    move_outside(&shared, None, Some(500_000.0));
    engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());

    replug::until("the writers went on at another rate", || {
        push();
        replug::writers_run(&engine, ds) == (false, false)
    })
    .await;
    let before = sent();
    push();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(sent(), before);
    let set = engine.snapshot().device_sets.remove(0);
    let export = set.network_export.expect("listed");
    assert_eq!(export.error.as_deref(), Some(ENDED));
    let history = set.pre_roll.expect("listed");
    assert_eq!(history.error.as_deref(), Some(ENDED));
    engine.remove_device_set(ds).unwrap();
}

/// A radio that is always listed and whose second open, the first after a fault, fails.
struct LateDriver(Arc<AtomicUsize>);

impl DeviceDriver for LateDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("late", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err(DeviceError::Io("connection refused".to_string()));
        }
        Ok(Box::new(SilentDevice {
            capabilities: empty_capabilities(),
            settings: mock_settings(),
        }))
    }
}

fn late_engine() -> (Arc<Engine>, u32, Arc<AtomicUsize>) {
    let opens = Arc::new(AtomicUsize::new(0));
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(LateDriver(opens.clone())));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:late").unwrap();
    (engine, ds, opens)
}

#[tokio::test]
async fn a_faulted_radio_is_reopened_while_the_bus_stays_quiet() {
    let (engine, ds, opens) = late_engine();
    let mut known = None;
    let mut missing_once = HashSet::new();
    let mut gate = crate::hotplug::ProbeGate::default();
    engine.hotplug_tick(&mut known, &mut missing_once, &mut gate, false);
    engine.mark_device_fault(ds, DeviceError::Io("the server hung up".to_string()));
    engine.hotplug_tick(&mut known, &mut missing_once, &mut gate, false);
    engine.reopen_tick(Instant::now());
    assert_eq!(opens.load(Ordering::SeqCst), 1, "the wait is not over");

    engine.reopen_tick(Instant::now() + Duration::from_secs(2));
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Error);
    let reported = set.error.as_deref().unwrap();
    assert!(reported.contains("connection refused"), "{reported}");

    engine.reopen_tick(Instant::now() + Duration::from_secs(1));
    assert_eq!(opens.load(Ordering::SeqCst), 2, "the wait doubled");
    engine.reopen_tick(Instant::now() + Duration::from_secs(3));
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_radio_that_ended_the_session_is_not_dialled_again() {
    let (engine, ds, opens) = late_engine();
    engine.mark_device_fault(ds, DeviceError::Refused("kicked".to_string()));
    engine.reopen_tick(Instant::now() + Duration::from_secs(3600));
    engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(
        engine.snapshot().device_sets[0].status,
        DeviceSetStatus::Error
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_vanished_radio_faults_without_a_second_bus_change() {
    let present = Arc::new(AtomicBool::new(true));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(VanishingDriver {
            present: present.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:vanish").unwrap();
    let mut known = None;
    let mut missing_once = HashSet::new();
    let mut gate = crate::hotplug::ProbeGate::default();
    let mut tick = |woken| {
        engine.hotplug_tick(&mut known, &mut missing_once, &mut gate, woken);
        engine.snapshot().device_sets[0].status
    };
    tick(false);
    present.store(false, Ordering::SeqCst);
    assert_eq!(tick(true), DeviceSetStatus::Running);
    assert_eq!(tick(false), DeviceSetStatus::Error);
    engine.remove_device_set(ds).unwrap();
}

/// A radio on this machine that is gone while `present` is false.
struct UnpluggedDriver {
    present: Arc<AtomicBool>,
    opens: Arc<AtomicUsize>,
}

impl DeviceDriver for UnpluggedDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        let present = self.present.load(Ordering::SeqCst);
        present
            .then(|| mock_info("unplugged", None))
            .into_iter()
            .collect()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        if !self.present.load(Ordering::SeqCst) {
            return Err(DeviceError::NotFound(info.id()));
        }
        Ok(Box::new(SilentDevice {
            capabilities: empty_capabilities(),
            settings: mock_settings(),
        }))
    }
}

#[tokio::test]
async fn an_unplugged_radio_is_left_alone_until_the_bus_changes() {
    let present = Arc::new(AtomicBool::new(true));
    let opens = Arc::new(AtomicUsize::new(0));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(UnpluggedDriver {
            present: present.clone(),
            opens: opens.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:unplugged").unwrap();
    let mut known = None;
    let mut missing_once = HashSet::new();
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);

    present.store(false, Ordering::SeqCst);
    engine.mark_device_fault(ds, DeviceError::Io("unplugged".to_string()));
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    for minutes in 1..5 {
        engine.reopen_tick(Instant::now() + Duration::from_secs(60 * minutes));
    }
    let tried = opens.load(Ordering::SeqCst);
    assert!(tried <= 2, "searched {} times for it", tried - 1);

    present.store(true, Ordering::SeqCst);
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    engine.remove_device_set(ds).unwrap();
}

/// A radio whose second open, the first after a fault, waits until told.
struct SlowReturnDriver {
    opens: AtomicUsize,
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    released: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl DeviceDriver for SlowReturnDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("slow", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        if self.opens.fetch_add(1, Ordering::SeqCst) == 1 {
            let _ = lock(&self.entered).send(());
            let _ = lock(&self.released).recv_timeout(Duration::from_secs(5));
        }
        Ok(Box::new(SilentDevice {
            capabilities: empty_capabilities(),
            settings: mock_settings(),
        }))
    }
}

#[test]
fn a_radio_being_reopened_is_not_opened_beside_it() {
    let (entered, waiting) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(SlowReturnDriver {
            opens: AtomicUsize::new(0),
            entered: Mutex::new(entered),
            released: Mutex::new(released),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:slow").unwrap();
    engine.mark_device_fault(ds, DeviceError::Io("the server hung up".to_string()));
    let reopening = std::thread::spawn({
        let engine = engine.clone();
        move || engine.reopen_tick(Instant::now() + Duration::from_secs(2))
    });
    waiting
        .recv_timeout(Duration::from_secs(5))
        .expect("the driver is inside open");
    engine.remove_device_set(ds).unwrap();
    let refused = engine
        .create_device_set("rtlsdr:slow")
        .expect_err("still being opened");
    assert!(
        matches!(&refused, EngineError::DeviceOpening(_)),
        "{refused}"
    );

    release.send(()).expect("still opening");
    reopening.join().expect("the attempt ends");
    let ds = engine.create_device_set("rtlsdr:slow").expect("free again");
    engine.remove_device_set(ds).unwrap();
}
