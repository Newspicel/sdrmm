#![allow(clippy::expect_used)]
mod common;

use std::sync::{Arc, Mutex};

use common::{FakeIiod, RAMP};
use sdrmm_device::{
    DeviceDriver, DeviceError, RxSink, Sample, SdrDevice, lock, net::testing::eventually,
};
use sdrmm_device_ad936x::Ad936xDriver;
use sdrmm_wire::{
    Agc, AgcSetting, BandwidthSetting, Coherence, DcArtifact, DeviceBackend, DeviceInfo,
    DeviceSettings, Duplex, ExtraValue, GainKind, GainValue, ReadoutValue, StreamSettings,
};
use serde_json::json;

const SERIAL: &str = "1044734c960500111e002e0041984fc267";

type Lane = Arc<Mutex<Vec<Sample>>>;

fn open(server: &FakeIiod) -> Box<dyn SdrDevice> {
    let driver = Ad936xDriver::new();
    let info = driver
        .resolve(&server.endpoint())
        .expect("an addressable radio");
    driver.open(&info).expect("opens")
}

fn open_both_lanes(server: &FakeIiod) -> Box<dyn SdrDevice> {
    let mut device = open(server);
    device
        .apply(&DeviceSettings {
            rx_inputs: Some(vec![0, 1]),
            ..DeviceSettings::default()
        })
        .expect("both lanes");
    device
}

fn lane_sink(lane: &Lane) -> RxSink {
    let collected = lane.clone();
    RxSink::new(move |samples: &[Sample], _| lock(&collected).extend_from_slice(samples))
}

fn collected(lane: &Lane, at_least: usize) -> Vec<Sample> {
    eventually("samples from the radio", || {
        let got = lock(lane).clone();
        (got.len() >= at_least).then_some(got)
    })
}

fn wrote(server: &FakeIiod, prefix: &str) -> Vec<String> {
    server
        .commands()
        .into_iter()
        .filter(|command| command.starts_with(prefix))
        .collect()
}

#[test]
fn opening_reads_the_radios_own_limits_rather_than_assuming_them() {
    let server = FakeIiod::spawn(1);
    let device = open(&server);
    let caps = device.capabilities();

    assert_eq!(caps.freq_ranges.len(), 1);
    assert_eq!(caps.freq_ranges[0].min, 70e6);
    assert_eq!(caps.freq_ranges[0].max, 6e9);
    assert_eq!(
        caps.sample_rate_ranges[0].min, 260_417.0,
        "the FPGA decimator reaches below the transceiver"
    );
    assert_eq!(caps.bandwidth_ranges[0].max, 56e6);
    assert_eq!(
        caps.gains
            .iter()
            .map(|stage| (
                stage.name.as_str(),
                stage.kind,
                stage.range.min,
                stage.range.max
            ))
            .collect::<Vec<_>>(),
        vec![
            ("TUNER", GainKind::Tuner, -3.0, 71.0),
            ("TX", GainKind::Tx, -89.75, 0.0)
        ]
    );
    assert_eq!(
        caps.antennas,
        vec!["A_BALANCED", "B_BALANCED", "TX_MONITOR1"]
    );
    assert_eq!(caps.duplex, Duplex::Full);
    assert_eq!(caps.rx_streams, 1);
    assert_eq!(caps.tx_streams, 1);
    assert_eq!(caps.coherence, Coherence::None);
    assert_eq!(caps.dc_artifact, DcArtifact::Managed);
    assert!(caps.ppm, "the crystal on this board can be trimmed");
    assert!(!caps.bandwidth_auto);
    assert!(!caps.bias_tee);
    let Agc::Modes { options } = &caps.agc else {
        panic!("the AD936x offers its attack modes: {:?}", caps.agc);
    };
    assert_eq!(
        options
            .iter()
            .map(|option| option.value.as_str())
            .collect::<Vec<_>>(),
        vec!["fast_attack", "slow_attack", "hybrid"]
    );

    let names: Vec<&str> = caps
        .extra
        .iter()
        .map(sdrmm_wire::ExtraSetting::name)
        .collect();
    assert_eq!(
        names,
        vec![
            "quadrature_tracking",
            "rf_dc_tracking",
            "bb_dc_tracking",
            "tx_port"
        ]
    );
}

#[test]
fn a_local_oscillator_a_few_hertz_off_reads_back_as_the_frequency_asked_for() {
    let mut attributes = common::attributes(1);
    attributes.insert(
        "ad9361-phy/OUTPUT/altvoltage0/frequency".to_string(),
        "97999998".to_string(),
    );
    let server = FakeIiod::with(common::context_xml(1), attributes);
    assert_eq!(open(&server).settings().center_hz, Some(98_000_000.0));
}

#[test]
fn the_settings_that_come_back_are_the_ones_the_radio_is_holding() {
    let server = FakeIiod::spawn(1);
    let device = open(&server);
    let settings = device.settings();
    assert_eq!(settings.center_hz, Some(2_400_000_000.0));
    assert_eq!(settings.sample_rate, Some(2_400_000.0));
    assert_eq!(
        settings.bandwidth,
        Some(BandwidthSetting::Manual { hz: 18_000_000.0 })
    );
    assert_eq!(settings.antenna.as_deref(), Some("A_BALANCED"));
    assert_eq!(settings.ppm, Some(0.0));
    assert_eq!(
        settings.gains,
        vec![
            GainValue::new(GainKind::Tuner, 40.0),
            GainValue::new(GainKind::Tx, -10.0),
        ]
    );
    assert_eq!(settings.agc, Some(AgcSetting::off()));
    assert!(
        settings
            .extra
            .iter()
            .any(|extra| extra.name == "quadrature_tracking"),
        "{:?}",
        settings.extra
    );
}

#[test]
fn a_two_by_two_radio_is_recognised_as_one() {
    let server = FakeIiod::spawn(2);
    let device = open_both_lanes(&server);
    let caps = device.capabilities();
    assert_eq!(caps.rx_streams, 2);
    assert_eq!(caps.tx_streams, 2);
    assert_eq!(caps.coherence, Coherence::PhaseCoherent);
    assert!(caps.per_stream.gain);
    assert!(caps.per_stream.agc);
    assert!(!caps.per_stream.antenna);
    assert!(!caps.per_stream.tuning);
    assert_eq!(
        device.settings().streams,
        vec![StreamSettings {
            stream: 1,
            center_hz: None,
            tuning: None,
            gains: vec![
                GainValue::new(GainKind::Tuner, 40.0),
                GainValue::new(GainKind::Tx, -10.0),
            ],
            antenna: None,
            agc: Some(AgcSetting::off()),
        }],
        "the second lane reports its own state"
    );
}

#[test]
fn a_gain_for_the_whole_radio_reaches_both_lanes_and_a_lane_of_its_own_stays_apart() {
    let server = FakeIiod::spawn(2);
    let mut device = open_both_lanes(&server);
    device
        .apply(&DeviceSettings {
            gains: vec![GainValue::new(GainKind::Tuner, 30.0)],
            antenna: Some("B_BALANCED".to_string()),
            streams: vec![StreamSettings {
                stream: 1,
                gains: vec![GainValue::new(GainKind::Tuner, 20.0)],
                ..StreamSettings::default()
            }],
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/hardwaregain"),
        Some("30.000000".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage1/hardwaregain"),
        Some("20.000000".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage1/rf_port_select"),
        Some("B_BALANCED".to_string())
    );
    let lane = device
        .settings()
        .for_stream(1, &device.capabilities().per_stream);
    assert_eq!(lane.gains[0].value_db, 20.0);
    assert_eq!(lane.antenna.as_deref(), Some("B_BALANCED"));
    assert!(
        wrote(&server, "WRITE ad9361-phy INPUT voltage1 rf_port_select").is_empty(),
        "the input switch is set through the first receiver only"
    );
}

#[test]
fn each_lane_runs_its_own_gain_loop_and_reports_the_gain_it_picked() {
    let server = FakeIiod::spawn(2);
    let mut device = open_both_lanes(&server);
    device
        .apply(&DeviceSettings {
            streams: vec![
                StreamSettings {
                    stream: 0,
                    agc: Some(AgcSetting::in_mode(true, "slow_attack")),
                    ..StreamSettings::default()
                },
                StreamSettings {
                    stream: 1,
                    agc: Some(AgcSetting::off()),
                    ..StreamSettings::default()
                },
            ],
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/gain_control_mode"),
        Some("slow_attack".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage1/gain_control_mode"),
        Some("manual".to_string())
    );
    let gains = device.agc_gains().expect("read back");
    assert_eq!(gains.len(), 1, "{gains:?}");
    assert_eq!(gains[0].stream, 0);
    assert_eq!(gains[0].value_db, 40.0);

    device
        .apply(&DeviceSettings {
            agc: Some(AgcSetting::off()),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage1/gain_control_mode"),
        Some("manual".to_string())
    );
    assert!(device.agc_gains().expect("read back").is_empty());
}

#[test]
fn a_retune_follows_the_gain_limits_of_the_new_band() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            center_hz: Some(100e6),
            gains: vec![GainValue::new(GainKind::Tuner, 73.0)],
            ..DeviceSettings::default()
        })
        .expect("the low band reaches 73 dB");
    assert_eq!(device.capabilities().gains[0].range.max, 73.0);
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/hardwaregain"),
        Some("73.000000".to_string())
    );

    device
        .apply(&DeviceSettings {
            center_hz: Some(5.8e9),
            gains: vec![GainValue::new(GainKind::Tuner, 70.0)],
            ..DeviceSettings::default()
        })
        .expect("a gain past the band's reach is clamped to it");
    assert_eq!(device.capabilities().gains[0].range.max, 62.0);
    assert_eq!(device.capabilities().gains[0].range.min, -10.0);
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/hardwaregain"),
        Some("62.000000".to_string())
    );
    assert_eq!(device.settings().gains[0].value_db, 62.0);
}

#[test]
fn a_two_by_two_radio_can_give_one_lane_the_whole_link() {
    let server = FakeIiod::spawn(2);
    let mut device = open(&server);
    assert_eq!(device.capabilities().rx_inputs, vec!["RX1", "RX2"]);
    assert_eq!(
        device.settings().rx_inputs,
        Some(vec![0]),
        "the lanes share one synthesizer, so one is where a radio starts"
    );
    device
        .apply(&DeviceSettings {
            rx_inputs: Some(vec![0, 1]),
            ..DeviceSettings::default()
        })
        .expect("both lanes");
    assert_eq!(device.capabilities().tx_streams, 2);

    device
        .apply(&DeviceSettings {
            rx_inputs: Some(vec![0]),
            ..DeviceSettings::default()
        })
        .expect("one lane");
    assert_eq!(device.capabilities().rx_streams, 1);
    assert_eq!(
        device.capabilities().tx_streams,
        1,
        "the transmit lanes follow"
    );
    assert_eq!(device.settings().rx_inputs, Some(vec![0]));
    assert!(device.settings().streams.is_empty());
    assert!(
        device.tx_start_channels(&[0, 1]).is_err(),
        "the second transmit lane is off too"
    );
    assert!(
        device
            .rx_start(vec![RxSink::new(|_, _| {}), RxSink::new(|_, _| {})])
            .is_err(),
        "the second lane is off"
    );
    let lane: Lane = Arc::default();
    device
        .rx_start(vec![lane_sink(&lane)])
        .expect("one lane streams");
    collected(&lane, 2);
    device.rx_stop();
    assert!(
        server.opened()[0].ends_with("00000003"),
        "{:?}",
        server.opened()
    );

    device
        .apply(&DeviceSettings {
            rx_inputs: Some(vec![0, 1]),
            ..DeviceSettings::default()
        })
        .expect("both lanes again");
    assert_eq!(device.capabilities().rx_streams, 2);
    assert_eq!(
        device.settings().streams.len(),
        1,
        "the second lane reports again"
    );
    assert!(
        device
            .apply(&DeviceSettings {
                rx_inputs: Some(vec![0, 2]),
                ..DeviceSettings::default()
            })
            .is_err()
    );
}

fn inputs(picked: &[u32]) -> DeviceSettings {
    DeviceSettings {
        rx_inputs: Some(picked.to_vec()),
        ..DeviceSettings::default()
    }
}

#[test]
fn one_lane_listens_on_either_receiver() {
    let mut attributes = common::attributes(2);
    attributes.insert(
        "ad9361-phy/INPUT/voltage1/hardwaregain".to_string(),
        "25.000000 dB".to_string(),
    );
    let server = FakeIiod::with(common::context_xml(2), attributes);
    let mut device = open(&server);

    device.apply(&inputs(&[1])).expect("RX2");
    assert_eq!(device.settings().rx_inputs, Some(vec![1]));
    assert_eq!(device.capabilities().rx_streams, 1);
    assert_eq!(
        device.settings().gains[0],
        GainValue::new(GainKind::Tuner, 25.0),
        "the gain read back is the second receiver's"
    );
    assert!(device.apply(&inputs(&[2])).is_err());
    assert!(device.apply(&inputs(&[1, 0])).is_err());

    let lane: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&lane)]).expect("starts");
    collected(&lane, 2);
    device.rx_stop();
    let opened = server.opened();
    assert!(opened[0].ends_with("0000000c"), "{opened:?}");

    device.apply(&inputs(&[0, 1])).expect("both");
    assert_eq!(device.capabilities().rx_streams, 2);
    device.apply(&inputs(&[0])).expect("RX1");
    let lane: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&lane)]).expect("restarts");
    collected(&lane, 2);
    device.rx_stop();
    assert!(server.opened()[1].ends_with("00000003"));
}

#[test]
fn a_board_that_locks_its_ports_offers_no_port_to_pick() {
    let mut attributes = common::attributes(1);
    for way in ["rx", "tx"] {
        attributes.insert(
            format!("ad9361-phy/DEBUG/adi,{way}-rf-port-input-select-lock-enable"),
            "1".to_string(),
        );
    }
    let server = FakeIiod::with(common::context_xml(1), attributes);
    let device = open(&server);
    assert_eq!(device.capabilities().antennas, vec!["A_BALANCED"]);
    assert!(
        device
            .capabilities()
            .extra
            .iter()
            .all(|setting| setting.name() != "tx_port")
    );
}

#[test]
fn a_rate_below_the_transceiver_is_decimated_in_the_fpga() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            sample_rate: Some(500_000.0),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/sampling_frequency"),
        Some("4000000".to_string())
    );
    assert_eq!(
        server.attribute("cf-ad9361-lpc/INPUT/voltage0/sampling_frequency"),
        Some("500000".to_string())
    );
    assert_eq!(
        server.attribute("cf-ad9361-dds-core-lpc/OUTPUT/voltage0/sampling_frequency"),
        Some("500000".to_string()),
        "the transmitter interpolates by as much"
    );
    assert_eq!(device.settings().sample_rate, Some(500_000.0));

    device
        .apply(&DeviceSettings {
            sample_rate: Some(10e6),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("cf-ad9361-lpc/INPUT/voltage0/sampling_frequency"),
        Some("10000000".to_string()),
        "a rate the transceiver makes runs undecimated"
    );
}

#[test]
fn a_radio_with_a_programmable_fir_gets_one_for_every_rate() {
    let xml = common::context_xml(1).replace(
        "<attribute name=\"ensm_mode\" value=\"fdd\" />",
        "<attribute name=\"ensm_mode\" value=\"fdd\" />\n<attribute name=\"filter_fir_config\" />\n\
         <channel id=\"out\" type=\"input\" ><attribute name=\"voltage_filter_fir_en\" \
         filename=\"in_out_voltage_filter_fir_en\" /></channel>",
    );
    let server = FakeIiod::with(xml, common::attributes(1));
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            sample_rate: Some(10e6),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert!(
        server
            .attribute("ad9361-phy//filter_fir_config")
            .is_some_and(|config| config.starts_with("RX 3 GAIN 0 DEC 4\nTX 3 GAIN 0 INT 4\n"))
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/out/voltage_filter_fir_en"),
        Some("1".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/sampling_frequency"),
        Some("10000000".to_string())
    );
}

#[test]
fn a_radio_without_a_programmable_fir_is_left_alone() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            sample_rate: Some(10e6),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert!(wrote(&server, "WRITE ad9361-phy filter_fir_config").is_empty());
}

#[test]
fn applying_settings_reaches_the_radio_as_the_attributes_it_understands() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            center_hz: Some(433_920_000.0),
            sample_rate: Some(4_000_000.0),
            bandwidth: Some(BandwidthSetting::Manual { hz: 3_000_000.0 }),
            antenna: Some("B_BALANCED".to_string()),
            gains: vec![GainValue::new(GainKind::Tuner, 30.0)],
            agc: Some(AgcSetting::in_mode(true, "slow_attack")),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");

    assert_eq!(
        server.attribute("ad9361-phy/OUTPUT/altvoltage0/frequency"),
        Some("433920000".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/OUTPUT/altvoltage1/frequency"),
        Some("433920000".to_string()),
        "the transmit synthesizer follows the dial"
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/sampling_frequency"),
        Some("4000000".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/rf_bandwidth"),
        Some("3000000".to_string())
    );
    assert_ne!(
        server.attribute("ad9361-phy/INPUT/voltage0/hardwaregain"),
        Some("30.000000".to_string()),
        "the AGC holds the receive gain, so it is not written"
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/rf_port_select"),
        Some("B_BALANCED".to_string())
    );
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/gain_control_mode"),
        Some("slow_attack".to_string())
    );

    let settings = device.settings();
    assert_eq!(settings.center_hz, Some(433_920_000.0));
    assert_eq!(settings.sample_rate, Some(4_000_000.0));
    assert_eq!(
        settings.agc,
        Some(AgcSetting::in_mode(true, "slow_attack")),
        "the mode the radio holds is the one reported"
    );
}

#[test]
fn automatic_gain_switches_off_to_manual_and_an_automatic_filter_is_refused() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            agc: Some(AgcSetting::switched(true)),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/gain_control_mode"),
        Some("fast_attack".to_string()),
        "on without a mode takes the first the radio offers"
    );
    device
        .apply(&DeviceSettings {
            agc: Some(AgcSetting::off()),
            ..DeviceSettings::default()
        })
        .expect("the radio took it");
    assert_eq!(
        server.attribute("ad9361-phy/INPUT/voltage0/gain_control_mode"),
        Some("manual".to_string())
    );
    assert_eq!(device.settings().agc, Some(AgcSetting::off()));

    let error = device
        .apply(&DeviceSettings {
            bandwidth: Some(BandwidthSetting::Auto),
            ..DeviceSettings::default()
        })
        .expect_err("this radio has no automatic filter");
    assert!(matches!(error, DeviceError::Unsupported(_)), "{error}");
}

#[test]
fn a_setting_the_radio_refuses_surfaces_instead_of_being_believed() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    server.refuse("WRITE", -22);
    let error = device
        .apply(&DeviceSettings {
            center_hz: Some(433_920_000.0),
            ..DeviceSettings::default()
        })
        .expect_err("the radio refused it");
    assert!(matches!(error, DeviceError::Unsupported(_)), "{error}");
    assert!(error.to_string().contains("frequency"), "{error}");
    assert_eq!(
        device.settings().center_hz,
        Some(2_400_000_000.0),
        "a refused setting must not be reported as taken"
    );
}

#[test]
fn a_refusal_part_way_leaves_the_settings_describing_what_the_radio_holds() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    server.refuse("WRITE ad9361-phy OUTPUT altvoltage0 frequency", -22);
    let error = device
        .apply(&DeviceSettings {
            sample_rate: Some(4_000_000.0),
            center_hz: Some(433_920_000.0),
            ..DeviceSettings::default()
        })
        .expect_err("the dial was refused");
    assert!(error.to_string().contains("frequency"), "{error}");
    assert_eq!(
        device.settings().sample_rate,
        Some(4_000_000.0),
        "the rate was written before the refusal and the radio is converting at it"
    );
    assert_eq!(device.settings().center_hz, Some(2_400_000_000.0));
}

#[test]
fn a_setting_outside_the_radios_limits_never_reaches_it() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let before = server.commands().len();
    let error = device
        .apply(&DeviceSettings {
            center_hz: Some(10e9),
            ..DeviceSettings::default()
        })
        .expect_err("refused before it is sent");
    assert!(error.to_string().contains("tuning range"), "{error}");
    assert_eq!(server.commands().len(), before);
}

#[test]
fn receiving_delivers_the_samples_the_buffer_carried() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let lane: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&lane)]).expect("starts");

    let samples = collected(&lane, RAMP.len() / 2);
    device.rx_stop();

    assert!((samples[0].re - 0.0).abs() < 1e-6);
    assert!((samples[0].im - 1.0 / 2048.0).abs() < 1e-6);
    assert!((samples[1].re + 1.0 / 2048.0).abs() < 1e-6);
    assert!((samples[1].im - 2047.0 / 2048.0).abs() < 1e-6);
    assert!((samples[2].re + 1.0).abs() < 1e-6);

    let opened = server.opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(
        opened[0].starts_with("OPEN cf-ad9361-lpc "),
        "the receive buffer is the converter interface: {opened:?}"
    );
    assert!(
        opened[0].ends_with("00000003"),
        "one lane enables two scan elements: {opened:?}"
    );
    assert!(
        server.connections() >= 2,
        "the buffer gets a conversation of its own"
    );
}

#[test]
fn stopping_gives_the_buffer_back_so_the_next_start_gets_one() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let first: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&first)]).expect("starts");
    collected(&first, 2);
    device.rx_stop();

    let second: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&second)]).expect("restarts");
    collected(&second, 2);
    device.rx_stop();
    assert_eq!(
        server.opened().len(),
        2,
        "each start opens a buffer of its own: {:?}",
        server.opened()
    );
}

/// Four scan elements repeat the pattern, so lane 0 takes the first pair of every four counts
/// and lane 1 the second.
#[test]
fn two_lanes_arrive_split_apart_and_sample_aligned() {
    let server = FakeIiod::spawn(2);
    let mut device = open_both_lanes(&server);
    let first: Lane = Arc::default();
    let second: Lane = Arc::default();
    device
        .rx_start(vec![lane_sink(&first), lane_sink(&second)])
        .expect("starts");

    let left = collected(&first, 4);
    let right = collected(&second, 4);
    device.rx_stop();

    assert!((left[0].re - 0.0).abs() < 1e-6);
    assert!((left[0].im - 1.0 / 2048.0).abs() < 1e-6);
    assert!((right[0].re + 1.0 / 2048.0).abs() < 1e-6);
    assert!((right[0].im - 2047.0 / 2048.0).abs() < 1e-6);
    assert!((left[1].re + 1.0).abs() < 1e-6);

    assert!(
        server.opened()[0].ends_with("0000000f"),
        "two lanes enable four scan elements: {:?}",
        server.opened()
    );
}

#[test]
fn a_radio_that_stops_answering_reports_it_rather_than_going_quiet() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let faults = Arc::new(Mutex::new(Vec::new()));
    let told = faults.clone();
    server.refuse("READBUF", -5);
    device
        .rx_start(vec![RxSink::with_fatal_handler(
            |_, _| {},
            move |error| lock(&told).push(error.to_string()),
        )])
        .expect("starts");

    let fault = eventually("a fault to reach the engine", || {
        lock(&faults).first().cloned()
    });
    device.rx_stop();
    assert!(fault.contains("restart attempts"), "{fault}");
}

#[test]
fn transmitting_hands_the_radio_the_samples_it_was_given() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let mut stream = device.tx_start().expect("a transmit stream");
    let samples = [
        Sample::new(0.5, -0.5),
        Sample::new(0.0, 1.0),
        Sample::new(-1.0, 0.25),
    ];
    let accepted = stream
        .write(&samples, std::time::Duration::from_secs(1), false)
        .expect("the radio took it");
    assert_eq!(accepted, samples.len());
    stream.stop().expect("stops");

    let sent = server.transmitted();
    assert_eq!(sent.len(), samples.len() * 4);
    let words: Vec<i16> = sent
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    assert_eq!(
        words,
        vec![16_384, -16_384, 0, i16::MAX, i16::MIN, 8_192],
        "samples reach the transmitter at the scale they were handed over at"
    );
    assert!(
        server
            .opened()
            .iter()
            .any(|open| open.starts_with("OPEN cf-ad9361-dds-core-lpc ")),
        "{:?}",
        server.opened()
    );
}

#[test]
fn dropping_a_stopped_transmit_stream_does_not_release_the_stream_that_replaced_it() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let mut first = device.tx_start().expect("a transmit stream");
    first.stop().expect("stops");
    let second = device.tx_start().expect("the claim was given back");
    drop(first);
    assert!(
        device.tx_start().is_err(),
        "the second stream still holds the transmitter"
    );
    drop(second);
    device.tx_start().expect("and gives it back when it goes");
}

#[test]
fn a_radio_can_receive_and_transmit_at_the_same_time() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let lane: Lane = Arc::default();
    device.rx_start(vec![lane_sink(&lane)]).expect("receives");
    let mut stream = device.tx_start().expect("transmits alongside");
    collected(&lane, 2);
    stream.stop().expect("stops");
    device.rx_stop();
    assert!(!wrote(&server, "READBUF").is_empty());
    assert_eq!(wrote(&server, "WRITEBUF").len(), 0, "nothing was sent yet");
}

#[test]
fn asking_for_more_lanes_than_the_radio_has_is_refused() {
    let server = FakeIiod::spawn(1);
    let mut device = open(&server);
    let error = device
        .rx_start(vec![RxSink::new(|_, _| {}), RxSink::new(|_, _| {})])
        .expect_err("refused");
    assert!(error.to_string().contains("1 rx streams"), "{error}");
    let Err(error) = device.tx_start_channels(&[0, 1]) else {
        panic!("a second transmit lane must be refused");
    };
    assert!(error.to_string().contains("1 tx streams"), "{error}");
}

#[test]
fn a_radio_that_is_not_an_ad936x_is_refused_by_name() {
    let xml = "<context name=\"n\" ><device id=\"iio:device0\" name=\"xadc\" >\
               <channel id=\"voltage0\" type=\"input\" >\
               <attribute name=\"raw\" value=\"1\" /></channel></device></context>";
    let server = FakeIiod::with(xml.to_string(), std::collections::HashMap::new());
    let driver = Ad936xDriver::new();
    let info = driver.resolve(&server.endpoint()).expect("addressable");
    let Err(error) = driver.open(&info) else {
        panic!("a radio that is not an AD936x must be refused");
    };
    assert!(matches!(error, DeviceError::Unsupported(_)), "{error}");
    assert!(error.to_string().contains("xadc"), "{error}");
}

#[test]
fn a_radio_at_an_address_it_was_told_about_is_listed_without_a_search() {
    let server = FakeIiod::spawn(1);
    let driver = Ad936xDriver::searching([]);
    assert!(networked(driver.probe()).is_empty());
    let info = driver.resolve(&server.endpoint()).expect("addressable");
    assert_eq!(info.driver, DeviceBackend::AD936X);
    assert!(driver.probe().contains(&info));
    assert!(driver.probe_deep().contains(&info));
}

#[test]
fn a_search_tries_the_addresses_it_was_given_and_names_what_it_finds_by_serial() {
    let server = FakeIiod::spawn(1);
    let driver = Ad936xDriver::searching([server.endpoint(), "127.0.0.1:1".to_string()]);
    assert!(
        networked(driver.probe()).is_empty(),
        "nothing is known before a search"
    );
    let found = networked(driver.probe_deep());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].key, server.endpoint());
    assert_eq!(found[0].serial.as_deref(), Some(SERIAL));
    assert_eq!(
        found[0].label,
        format!("AntSDR AD9361 {}", server.endpoint())
    );
    assert!(driver.probe().contains(&found[0]), "and it stays known");
}

#[test]
fn opening_a_radio_by_two_addresses_lists_it_once_by_its_serial() {
    let server = FakeIiod::spawn(1);
    let driver = Ad936xDriver::searching([]);
    let port = server
        .endpoint()
        .rsplit(':')
        .next()
        .expect("port")
        .to_string();
    let by_address = driver.resolve(&server.endpoint()).expect("addressable");
    let by_name = driver
        .resolve(&format!("localhost:{port}"))
        .expect("addressable");
    drop(driver.open(&by_address).expect("opens"));
    drop(driver.open(&by_name).expect("opens"));
    let listed = networked(driver.probe());
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].serial.as_deref(), Some(SERIAL));
}

fn networked(listed: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    listed
        .into_iter()
        .filter(|info| !info.key.starts_with("usb-"))
        .collect()
}

fn writes_of(server: &FakeIiod, needle: &str) -> usize {
    server
        .commands()
        .iter()
        .filter(|command| command.starts_with("WRITE") && command.contains(needle))
        .count()
}

fn one_extra(name: &str, value: serde_json::Value) -> DeviceSettings {
    DeviceSettings {
        extra: vec![ExtraValue {
            name: name.to_string(),
            value,
        }],
        ..DeviceSettings::default()
    }
}

fn tune_to(device: &mut Box<dyn SdrDevice>, hz: f64) {
    device
        .apply(&DeviceSettings {
            center_hz: Some(hz),
            ..DeviceSettings::default()
        })
        .expect("retunes");
}

#[test]
fn readouts_carry_the_chip_temperature_and_every_lanes_signal_level() {
    let server = common::antsdr(2);
    let mut device = open(&server);
    device
        .apply(&DeviceSettings {
            rx_inputs: Some(vec![0, 1]),
            ..DeviceSettings::default()
        })
        .expect("both lanes");
    let readouts = device.readouts().expect("readouts");
    let values: Vec<(&str, Option<u32>, f64)> = readouts
        .iter()
        .map(|readout| match readout.value {
            ReadoutValue::Number { value, .. } => (readout.name.as_str(), readout.stream, value),
            ReadoutValue::Flag { .. } => panic!("no flag on this radio"),
        })
        .collect();
    assert_eq!(
        values,
        vec![
            ("temperature", None, 43.9),
            ("rssi", Some(0), -86.75),
            ("rssi", Some(1), -87.75),
        ]
    );
}

#[test]
fn a_frequency_visited_again_is_recalled_from_a_fastlock_profile() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    for hz in [868e6, 869e6, 868e6, 869e6] {
        tune_to(&mut device, hz);
    }
    assert_eq!(writes_of(&server, "altvoltage0 frequency"), 2);
    assert_eq!(writes_of(&server, "altvoltage0 fastlock_store"), 2);
    assert_eq!(writes_of(&server, "altvoltage0 fastlock_recall"), 2);
    assert_eq!(device.settings().center_hz, Some(869e6));
    assert_eq!(
        writes_of(&server, "altvoltage1 frequency"),
        0,
        "a sleeping transmit synthesizer is not retuned"
    );
}

#[test]
fn the_transmit_synthesizer_sleeps_until_a_tone_needs_it() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    let powerdown = || server.attribute("ad9361-phy/OUTPUT/altvoltage1/powerdown");
    assert_eq!(powerdown().as_deref(), Some("1"));
    tune_to(&mut device, 433.92e6);
    device
        .apply(&DeviceSettings {
            extra: vec![
                ExtraValue {
                    name: "tone_1".to_string(),
                    value: json!(true),
                },
                ExtraValue {
                    name: "tone_1_hz".to_string(),
                    value: json!(-25_000.0),
                },
                ExtraValue {
                    name: "tone_1_dbfs".to_string(),
                    value: json!(-20.0),
                },
            ],
            ..DeviceSettings::default()
        })
        .expect("a tone");
    assert_eq!(powerdown().as_deref(), Some("0"));
    assert_eq!(
        server
            .attribute("ad9361-phy/OUTPUT/altvoltage1/frequency")
            .as_deref(),
        Some("433920000"),
        "the synthesizer wakes on the frequency it missed"
    );
    let dds = |channel: &str, attr: &str| {
        server.attribute(&format!("cf-ad9361-dds-core-lpc/OUTPUT/{channel}/{attr}"))
    };
    assert_eq!(dds("altvoltage0", "scale").as_deref(), Some("0.100000"));
    assert_eq!(dds("altvoltage2", "phase").as_deref(), Some("180000"));
    assert_eq!(dds("altvoltage0", "frequency").as_deref(), Some("25000"));

    device
        .apply(&one_extra("tone_1", json!(false)))
        .expect("silence");
    assert_eq!(dds("altvoltage0", "scale").as_deref(), Some("0.000000"));
    assert_eq!(powerdown().as_deref(), Some("1"));
}

fn steady_tone() -> DeviceSettings {
    DeviceSettings {
        extra: [("tone_1", json!(true)), ("tone_1_hz", json!(25_000.0))]
            .into_iter()
            .map(|(name, value)| ExtraValue {
                name: name.to_string(),
                value,
            })
            .collect(),
        ..DeviceSettings::default()
    }
}

fn tx_powerdown(server: &FakeIiod) -> Option<String> {
    server.attribute("ad9361-phy/OUTPUT/altvoltage1/powerdown")
}

#[test]
fn closing_the_radio_takes_a_test_tone_off_the_air() {
    let server = common::antsdr(2);
    let mut device = open(&server);
    device.apply(&steady_tone()).expect("a tone");
    let scale = |channel: usize| {
        server
            .attribute(&format!(
                "cf-ad9361-dds-core-lpc/OUTPUT/altvoltage{channel}/scale"
            ))
            .expect("a scale")
    };
    assert_ne!(scale(0), "0.000000");
    assert_eq!(tx_powerdown(&server).as_deref(), Some("0"));
    drop(device);
    for channel in 0..8 {
        assert_eq!(scale(channel), "0.000000", "altvoltage{channel}");
    }
    assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
}

#[test]
fn a_tone_the_radio_will_not_silence_still_loses_its_synthesizer() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    device.apply(&steady_tone()).expect("a tone");
    server.refuse("WRITE cf-ad9361-dds-core-lpc", -5);
    drop(device);
    assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
}

#[test]
fn the_transmit_synthesizer_sleeps_again_once_the_stream_ends() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    for _ in 0..2 {
        let mut stream = device.tx_start().expect("a transmit stream");
        assert_eq!(tx_powerdown(&server).as_deref(), Some("0"));
        stream.stop().expect("stops");
        assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
    }
}

#[test]
fn a_transmitter_that_could_not_be_tuned_is_powered_down_again() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
    server.refuse("WRITE ad9361-phy OUTPUT altvoltage1 frequency", -5);
    assert!(device.tx_start().is_err(), "the dial was refused");
    assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
}

#[test]
fn a_tone_keeps_the_synthesizer_awake_after_a_stream_ends() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    device.apply(&steady_tone()).expect("a tone");
    drop(device.tx_start().expect("a transmit stream"));
    assert_eq!(tx_powerdown(&server).as_deref(), Some("0"));
    device
        .apply(&one_extra("tone_1", json!(false)))
        .expect("silence");
    assert_eq!(tx_powerdown(&server).as_deref(), Some("1"));
}

#[test]
fn chip_settings_reach_their_attributes_and_registers() {
    let server = common::antsdr(1);
    let mut device = open(&server);
    let held = |name: &str| {
        device
            .settings()
            .extra
            .iter()
            .find(|extra| extra.name == name)
            .map(|extra| extra.value.clone())
    };
    assert_eq!(held("agc_high"), Some(json!(-11.0)));
    assert_eq!(held("rate_governor"), Some(json!("nominal")));
    assert_eq!(held("tone_1"), Some(json!(false)));

    device
        .apply(&one_extra("rate_governor", json!("highest_osr")))
        .expect("a governor");
    device
        .apply(&one_extra("agc_high", json!(-8.0)))
        .expect("a threshold");
    assert_eq!(
        server.attribute("ad9361-phy//trx_rate_governor").as_deref(),
        Some("highest_osr")
    );
    let registers = server.attributes();
    assert_eq!(
        common::register(&registers, 0x101),
        0x88,
        "the threshold bits change and the rest of the register stays"
    );
    assert!(
        device
            .apply(&one_extra("agc_low", json!(-5.0)))
            .expect_err("refused")
            .to_string()
            .contains("below the high one")
    );
    assert!(
        device.apply(&one_extra("ensm", json!("pinctrl"))).is_err(),
        "a state this driver does not offer is refused"
    );
}

#[test]
fn a_trim_is_counted_from_the_factory_crystal_so_it_does_not_grow_on_every_open() {
    let xml = common::context_xml(1).replacen(
        "<context-attribute name=\"hw_serial\"",
        "<context-attribute name=\"ad9361-phy,xo_correction\" value=\"40000000\" />\n<context-attribute name=\"hw_serial\"",
        1,
    );
    let mut attributes = common::attributes(1);
    attributes.insert(
        "ad9361-phy//xo_correction".to_string(),
        "40000480".to_string(),
    );
    let server = FakeIiod::with(xml, attributes);
    let mut device = open(&server);
    assert_eq!(device.settings().ppm, Some(12.0));
    device
        .apply(&DeviceSettings {
            ppm: Some(12.0),
            ..DeviceSettings::default()
        })
        .expect("the same trim");
    assert_eq!(
        server.attribute("ad9361-phy//xo_correction").as_deref(),
        Some("40000480")
    );
}
