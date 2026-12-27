use super::*;
use sdrmm_wire::DeviceBackend;

#[tokio::test]
async fn validate_honors_configured_bandwidth_and_sideband() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(250_000.0),
                tuning: Some(Tuning::Manual),
                ..Default::default()
            },
        )
        .unwrap();

    let usb = |offset_hz: f64| ChannelSettings {
        frequency_hz: TEST_CENTER_HZ + offset_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "ssb",
            &SsbParams {
                sideband: Sideband::Usb,
                bandwidth_hz: 10_000.0,
            },
        )
        .expect("ssb settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    };
    let wide_nfm = |offset_hz: f64| ChannelSettings {
        frequency_hz: TEST_CENTER_HZ + offset_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "nfm",
            &NfmParams {
                bandwidth_hz: 25_000.0,
                ..NfmParams::default()
            },
        )
        .expect("nfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    };

    let past_the_edge = engine.add_channel(ds, 0, usb(120_000.0)).unwrap();
    let too_wide = engine.add_channel(ds, 0, wide_nfm(118_000.0)).unwrap();
    let inside_usb = engine.add_channel(ds, 0, usb(-124_000.0)).unwrap();
    let inside_nfm = engine.add_channel(ds, 0, wide_nfm(112_000.0)).unwrap();

    let set = &engine.snapshot().device_sets[0];
    let heard = |id: u32| {
        set.channels
            .iter()
            .find(|channel| channel.id == id)
            .expect("the channel opened")
            .out_of_band
            .is_none()
    };
    assert!(!heard(past_the_edge), "usb sideband runs past the edge");
    assert!(!heard(too_wide), "a 25 kHz channel does not fit there");
    assert!(heard(inside_usb), "the lower sideband fits below the edge");
    assert!(heard(inside_nfm), "a 25 kHz channel fits there");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn patch_retunes_without_error() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(88_500_000.0),
                sample_rate: Some(2_400_000.0),
                ..Default::default()
            },
        )
        .unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.device_sets[0].settings.center_hz, Some(88_500_000.0));
    assert_eq!(snap.device_sets[0].settings.sample_rate, Some(2_400_000.0));
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn faulted_set_reconnects_and_restores_its_channels() {
    let die = Arc::new(AtomicBool::new(false));
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(FaultOnDemandDriver { die: die.clone() }));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:ondemand").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(145_000_000.0),
                ..DeviceSettings::default()
            },
        )
        .unwrap();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: 145_025_000.0,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();
    let mut audio = engine.subscribe_audio(ds, ch).unwrap();

    let mut events = engine.subscribe_events();
    die.store(true, Ordering::SeqCst);
    loop {
        wait_for_deviceset_event(&mut events, ds).await;
        if engine.snapshot().device_sets[0].status == DeviceSetStatus::Error {
            break;
        }
    }

    die.store(false, Ordering::SeqCst);
    let mut known = None;
    let mut missing_once = HashSet::new();
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);

    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running);
    assert_eq!(set.error, None);
    assert_eq!(set.settings.center_hz, Some(145_000_000.0));
    assert_eq!(set.channels.len(), 1);
    assert_eq!(set.channels[0].id, ch);
    assert_eq!(set.channels[0].settings.frequency_hz, 145_025_000.0);

    let packet = tokio::time::timeout(Duration::from_secs(10), audio.recv())
        .await
        .expect("audio within timeout")
        .expect("audio packet after reconnect");
    assert!(!packet.opus.is_empty());
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_patch_reports_what_the_device_holds_not_what_was_asked() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(SnappingDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:snapping").unwrap();

    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(100_400_000.0),
                gains: vec![sdrmm_wire::GainValue {
                    stage: "LNA".to_string(),
                    value_db: 13.0,
                }],
                ..DeviceSettings::default()
            },
        )
        .unwrap();

    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.settings.center_hz, Some(100_000_000.0));
    assert_eq!(
        set.settings
            .gains
            .iter()
            .find(|g| g.stage == "LNA")
            .map(|g| g.value_db),
        Some(16.0),
        "the request was echoed instead of the device's own value"
    );

    engine
        .patch_device(
            ds,
            DeviceSettings {
                antenna: Some("RX2".to_string()),
                ..DeviceSettings::default()
            },
        )
        .unwrap();
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.settings.antenna.as_deref(), Some("RX2"));
    assert_eq!(set.settings.center_hz, Some(100_000_000.0));
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_device_that_reports_no_sample_rate_is_refused() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(RatelessDriver));
    let engine = Engine::with_registry(registry, None);

    let err = engine.create_device_set("rtlsdr:rateless").unwrap_err();
    assert!(err.to_string().contains("sample rate"), "{err}");
    assert!(engine.snapshot().device_sets.is_empty());
}

#[tokio::test]
async fn a_snapped_rate_is_what_channels_are_rebuilt_on() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(SnappingDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:snapping").unwrap();
    let channel = engine
        .add_channel(ds, 0, nfm_settings(0.0))
        .expect("hosted channel");

    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(1_024_000.0),
                ..DeviceSettings::default()
            },
        )
        .unwrap();

    let set = &engine.snapshot().device_sets[0];
    assert_eq!(
        set.settings.sample_rate,
        Some(SNAPPED_RATE),
        "the request was echoed instead of the rate the device streams at"
    );
    assert!(
        set.channels.iter().any(|c| c.id == channel),
        "the channel did not survive the rebuild onto the device's rate"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn raising_the_rate_grows_the_capture_ring_to_hold_a_block_at_the_new_rate() {
    const FAST_RATE: f64 = 64_000_000.0 / 7.0;
    let sink = Arc::new(Mutex::new(None));
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(HeldSinkDriver { sink: sink.clone() }));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:held").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(FAST_RATE),
                ..DeviceSettings::default()
            },
        )
        .unwrap();

    let burst = ring_samples(FAST_RATE) / 2;
    assert!(burst > mock_ring(), "the burst must not fit the old ring");
    lock(&sink)
        .as_mut()
        .expect("the radio streams")
        .push(&vec![Complex::new(0.0f32, 0.0); burst]);

    assert_eq!(engine.snapshot().device_sets[0].overruns, 0);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_faulted_set_releases_its_device_so_the_replug_can_reopen_it() {
    let claimed = Arc::new(AtomicBool::new(false));
    let die = Arc::new(AtomicBool::new(false));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(ExclusiveDriver {
            claimed: claimed.clone(),
            die: die.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:exclusive").unwrap();
    assert!(claimed.load(Ordering::SeqCst), "the open must claim it");

    let mut events = engine.subscribe_events();
    die.store(true, Ordering::SeqCst);
    loop {
        wait_for_deviceset_event(&mut events, ds).await;
        if engine.snapshot().device_sets[0].status == DeviceSetStatus::Error {
            break;
        }
    }
    assert!(
        !claimed.load(Ordering::SeqCst),
        "the faulted set is still holding the device"
    );

    die.store(false, Ordering::SeqCst);
    let mut known = None;
    let mut missing_once = HashSet::new();
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Running, "{:?}", set.error);
    assert!(claimed.load(Ordering::SeqCst));
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn reconnect_failure_reports_once_and_keeps_the_set_faulted() {
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(UnopenableDriver {
            opens: AtomicUsize::new(0),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:refuse").unwrap();
    engine.mark_device_fault(ds, DeviceError::Io("unplugged".to_string()));
    let mut events = engine.subscribe_events();

    let mut known = None;
    let mut missing_once = HashSet::new();
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.status, DeviceSetStatus::Error);
    let reported = set.error.clone().expect("reason");
    assert!(
        reported.contains("not reopenable") && reported.contains("still claimed"),
        "unhelpful reason: {reported}"
    );
    assert!(
        events.try_recv().is_ok(),
        "the first failure must reach clients"
    );

    while events.try_recv().is_ok() {}
    engine.hotplug_tick_for_test(&mut known, &mut missing_once);
    assert!(
        events.try_recv().is_err(),
        "an unchanged reason must not re-invalidate every client"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_channel_added_mid_tune_does_not_drag_the_radio_back_to_where_it_was() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let tuned = Arc::new(Mutex::new(Vec::new()));
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(SlowTunerDriver {
            entered_tx,
            release_rx: Mutex::new(Some(release_rx)),
            tuned: tuned.clone(),
        }),
    );
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:slow-tuner").unwrap();

    let patch = {
        let engine = engine.clone();
        tokio::task::spawn_blocking(move || {
            engine.patch_device(
                ds,
                DeviceSettings {
                    center_hz: Some(460_024_499.0),
                    sample_rate: Some(2_048_000.0),
                    ..DeviceSettings::default()
                },
            )
        })
    };
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let added = {
        let engine = engine.clone();
        tokio::task::spawn_blocking(move || {
            engine.add_channel(
                ds,
                0,
                ChannelSettings {
                    frequency_hz: 460_137_500.0,
                    squelch: sdrmm_wire::Squelch::Off,
                    params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                    blanker: Default::default(),
                    if_filter: Default::default(),
                },
            )
        })
    };

    while engine.snapshot().device_sets[0].channels.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    release_tx.send(()).unwrap();
    patch.await.expect("join").expect("the retune lands");
    added.await.expect("join").expect("the channel opens");

    let set = engine.snapshot().device_sets.remove(0);
    let asked = set.settings.center_hz.expect("the radio reports a centre");
    assert_eq!(
        lock(&tuned).last().copied(),
        Some(asked),
        "the radio was left tuned somewhere other than where the device set says"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_converter_offset_moves_what_is_shown_and_leaves_the_radio_still() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(TEST_CENTER_HZ),
                ..Default::default()
            },
        )
        .unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                offset_hz: Some(9.75e9),
                ..Default::default()
            },
        )
        .unwrap();

    let set = engine.snapshot().device_sets[0].clone();
    assert_eq!(set.settings.center_hz, Some(TEST_CENTER_HZ + 9.75e9));
    assert_eq!(set.settings.offset_hz, Some(9.75e9));
    assert_eq!(set.capabilities.freq_ranges[0].min, 9.75e9);
    assert_eq!(set.capabilities.freq_ranges[0].max, 15.75e9);
    let radio = engine.capabilities(ds).unwrap();
    assert_eq!(radio.freq_ranges[0].min, 0.0);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn tuning_through_a_converter_reaches_what_the_radio_alone_cannot() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                center_hz: Some(9.85e9),
                offset_hz: Some(9.75e9),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        engine.snapshot().device_sets[0].settings.center_hz,
        Some(9.85e9)
    );

    let below_the_radio = engine.patch_device(
        ds,
        DeviceSettings {
            center_hz: Some(TEST_CENTER_HZ),
            ..Default::default()
        },
    );
    assert!(
        below_the_radio.is_err(),
        "100 MHz through a 9.75 GHz converter is nothing the radio reaches"
    );
    engine.remove_device_set(ds).unwrap();
}

struct BiasTeeRefusingDriver;

impl DeviceDriver for BiasTeeRefusingDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("refusing", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(BiasTeeRefusingDevice {
            capabilities: empty_capabilities(),
            settings: mock_settings(),
        }))
    }
}

struct BiasTeeRefusingDevice {
    capabilities: Capabilities,
    settings: DeviceSettings,
}

impl SdrDevice for BiasTeeRefusingDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        if settings.bias_tee == Some(true) {
            return Err(DeviceError::Io("endpoint stalled".to_string()));
        }
        self.settings.merge_from(settings);
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        single_rx_sink(sinks).map(|_| ())
    }

    fn rx_stop(&mut self) {}
}

#[tokio::test]
async fn a_setting_the_radio_refuses_stays_on_the_set_until_one_is_taken() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(BiasTeeRefusingDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:refusing").unwrap();
    let bias_tee = |on: bool| DeviceSettings {
        bias_tee: Some(on),
        ..DeviceSettings::default()
    };

    engine.patch_device(ds, bias_tee(true)).unwrap_err();
    let refused = engine.snapshot().device_sets[0].refused.clone();
    assert_eq!(
        refused,
        Some(sdrmm_wire::SettingsRefused {
            settings: vec!["bias tee".to_string()],
            error: "device I/O error: endpoint stalled".to_string(),
        })
    );

    engine.patch_device(ds, bias_tee(false)).unwrap();
    assert_eq!(engine.snapshot().device_sets[0].refused, None);
    engine.remove_device_set(ds).unwrap();
}

struct AgcDriver;

impl DeviceDriver for AgcDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("agc", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(AgcDevice {
            capabilities: Capabilities {
                agc: sdrmm_wire::Agc::Switch,
                ..empty_capabilities()
            },
            settings: DeviceSettings {
                agc: Some(sdrmm_wire::AgcSetting::switched(true)),
                ..mock_settings()
            },
        }))
    }
}

struct AgcDevice {
    capabilities: Capabilities,
    settings: DeviceSettings,
}

impl SdrDevice for AgcDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        self.settings.merge_from(settings);
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        single_rx_sink(sinks).map(|_| ())
    }

    fn rx_stop(&mut self) {}

    fn agc_gains(&self) -> Result<Vec<sdrmm_wire::AgcGain>, DeviceError> {
        Ok(vec![sdrmm_wire::AgcGain {
            stream: 0,
            value_db: 28.0,
        }])
    }

    fn readouts(&self) -> Result<Vec<sdrmm_wire::Readout>, DeviceError> {
        Ok(vec![sdrmm_wire::Readout::number(
            "temperature",
            "Chip",
            43.9,
            "°C",
        )])
    }
}

#[tokio::test]
async fn a_running_radio_reports_its_readouts_every_tick() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(AgcDriver));
    let engine = Engine::with_registry(registry, None);
    let mut events = engine.subscribe_events();
    let ds = engine.create_device_set("rtlsdr:agc").unwrap();
    engine.sink_tick();
    let readouts = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            ServerEvent::DeviceReadouts {
                device_set,
                readouts,
            } if device_set == ds => Some(readouts),
            _ => None,
        })
        .expect("a readout event");
    assert_eq!(readouts[0].label, "Chip");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn the_gain_an_agc_settled_on_is_read_back_while_it_runs() {
    let mut registry = DeviceRegistry::new();
    registry.register(50, Box::new(AgcDriver));
    let engine = Engine::with_registry(registry, None);
    let ds = engine.create_device_set("rtlsdr:agc").unwrap();
    let tick = || engine.hotplug_tick_for_test(&mut None, &mut HashSet::new());

    tick();
    assert_eq!(
        engine.snapshot().device_sets[0].agc_gains,
        [sdrmm_wire::AgcGain {
            stream: 0,
            value_db: 28.0
        }]
    );

    engine
        .patch_device(
            ds,
            DeviceSettings {
                agc: Some(sdrmm_wire::AgcSetting::switched(false)),
                ..DeviceSettings::default()
            },
        )
        .unwrap();
    tick();
    assert!(engine.snapshot().device_sets[0].agc_gains.is_empty());
    engine.remove_device_set(ds).unwrap();
}

/// A radio that takes its time to say what it can do once it was told something.
struct SlowTalker {
    capabilities: Capabilities,
    settings: DeviceSettings,
    told: bool,
    asked: mpsc::Sender<()>,
    answer: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
}

impl SdrDevice for SlowTalker {
    fn capabilities(&self) -> &Capabilities {
        if self.told
            && let Some(answer) = self.answer.lock().unwrap().take()
        {
            self.asked.send(()).unwrap();
            let _ = answer.recv();
        }
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        self.told |= settings.center_hz == Some(144.8e6);
        self.settings.merge_from(settings);
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        single_rx_sink(sinks).map(|_| ())
    }

    fn rx_stop(&mut self) {}
}

#[tokio::test]
async fn a_radio_slow_to_say_what_it_can_do_holds_up_nothing_else() {
    let engine = virtual_engine();
    let (asked, was_asked) = mpsc::channel();
    let (release, answer) = mpsc::channel();
    let ds = engine
        .create_opened_set(
            mock_info("slow", None),
            Box::new(SlowTalker {
                capabilities: empty_capabilities(),
                settings: mock_settings(),
                told: false,
                asked,
                answer: Arc::new(Mutex::new(Some(answer))),
            }),
            sdrmm_wire::RadioUse::Receive,
        )
        .unwrap();
    let patching = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.patch_device(
                ds,
                DeviceSettings {
                    center_hz: Some(144.8e6),
                    ..DeviceSettings::default()
                },
            )
        })
    };
    was_asked
        .recv_timeout(Duration::from_secs(5))
        .expect("the patch asks what the radio can do");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut free = false;
    while !free && Instant::now() < deadline {
        free = engine.inner.try_lock().is_ok();
    }
    release.send(()).unwrap();
    patching.join().unwrap().expect("patched");
    assert!(free, "the engine waited for the radio");
    engine.remove_device_set(ds).unwrap();
}
