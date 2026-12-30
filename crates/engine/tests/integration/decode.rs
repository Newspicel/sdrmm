#![allow(clippy::unwrap_used, clippy::expect_used)]

use sdrmm_channels::AcarsMessage;
use sdrmm_channels::AdsbMessage;
use sdrmm_channels::AisMessage;
use sdrmm_channels::AprsPacket;
use sdrmm_channels::AptImage;
use sdrmm_channels::BleAdvert;
use sdrmm_channels::CwSkimmerSpot;
use sdrmm_channels::DectFrame;
use sdrmm_channels::EotMessage;
use sdrmm_channels::ErmesMessage;
use sdrmm_channels::FlexMessage;
use sdrmm_channels::GnssFrame;
use sdrmm_channels::IsmSurveyReport;
use sdrmm_channels::LoraFrame;
use sdrmm_channels::LrptImage;
use sdrmm_channels::MorseText;
use sdrmm_channels::NavtexMessage;
use sdrmm_channels::NoiseFigureReport;
use sdrmm_channels::PerReport;
use sdrmm_channels::PocsagMessage;
use sdrmm_channels::PskText;
use sdrmm_channels::RadiosondeFrame;
use sdrmm_channels::RemoteIdFrame;
use sdrmm_channels::RttyText;
use sdrmm_channels::SameMessage;
use sdrmm_channels::SarsatMessage;
use sdrmm_channels::SelcallSequence;
use sdrmm_channels::SidReport;
use sdrmm_channels::StanagReport;
use sdrmm_channels::TetrapolMessage;
use sdrmm_channels::VorReading;
use sdrmm_channels::WefaxPicture;
use sdrmm_channels::WmbusMessage;
use sdrmm_channels::WsjtMessage;
use sdrmm_channels::WsprSpot;
use sdrmm_wire::BroadcastData;
use sdrmm_wire::DvFrame;
use sdrmm_wire::IdentReport;
use sdrmm_wire::ToneSquelchStatus;
use std::{path::Path, sync::Arc, time::Duration};

use num_complex::Complex;
use sdrmm_channels::AcarsParams;
use sdrmm_channels::AdsbParams;
use sdrmm_channels::AisChannel;
use sdrmm_channels::AisParams;
use sdrmm_channels::AprsMode;
use sdrmm_channels::AprsParams;
use sdrmm_channels::AptParams;
use sdrmm_channels::AvhrrChannel;
use sdrmm_channels::BleBeacon;
use sdrmm_channels::BleParams;
use sdrmm_channels::CwSkimmerParams;
use sdrmm_channels::DatvParams;
use sdrmm_channels::DatvStandard;
use sdrmm_channels::DectBand;
use sdrmm_channels::DectCapability;
use sdrmm_channels::DectCipherState;
use sdrmm_channels::DectParams;
use sdrmm_channels::DectSpan;
use sdrmm_channels::DmrParams;
use sdrmm_channels::DrmMode;
use sdrmm_channels::DrmParams;
use sdrmm_channels::EotArming;
use sdrmm_channels::EotBattery;
use sdrmm_channels::EotParams;
use sdrmm_channels::EotReport;
use sdrmm_channels::EotStatus;
use sdrmm_channels::ErmesParams;
use sdrmm_channels::FlexParams;
use sdrmm_channels::FreeDvParams;
use sdrmm_channels::GnssParams;
use sdrmm_channels::IdentParams;
use sdrmm_channels::IsmKind;
use sdrmm_channels::IsmSurveyParams;
use sdrmm_channels::LoraBandwidth;
use sdrmm_channels::LoraParams;
use sdrmm_channels::LrptMode;
use sdrmm_channels::LrptParams;
use sdrmm_channels::MorseParams;
use sdrmm_channels::NavtexParams;
use sdrmm_channels::NfmParams;
use sdrmm_channels::NfmToneMode;
use sdrmm_channels::NoiseFigureParams;
use sdrmm_channels::PerParams;
use sdrmm_channels::PocsagBaud;
use sdrmm_channels::PocsagParams;
use sdrmm_channels::PskBaud;
use sdrmm_channels::PskParams;
use sdrmm_channels::RadiosondeParams;
use sdrmm_channels::RdsUpdate;
use sdrmm_channels::RemoteIdLink;
use sdrmm_channels::RemoteIdMessage;
use sdrmm_channels::RemoteIdParams;
use sdrmm_channels::RemoteIdTransport;
use sdrmm_channels::RttyParams;
use sdrmm_channels::SameBody;
use sdrmm_channels::SameParams;
use sdrmm_channels::SarsatParams;
use sdrmm_channels::SelcallParams;
use sdrmm_channels::SelcallSystem;
use sdrmm_channels::SidParams;
use sdrmm_channels::SondeType;
use sdrmm_channels::StanagModem;
use sdrmm_channels::StanagParams;
use sdrmm_channels::TetraParams;
use sdrmm_channels::TetrapolParams;
use sdrmm_channels::TetrapolPayload;
use sdrmm_channels::UaType;
use sdrmm_channels::UasIdType;
use sdrmm_channels::VorParams;
use sdrmm_channels::WMBUS_T_C_HZ;
use sdrmm_channels::WefaxIoc;
use sdrmm_channels::WefaxLpm;
use sdrmm_channels::WefaxParams;
use sdrmm_channels::WfmParams;
use sdrmm_channels::WmbusFormat;
use sdrmm_channels::WmbusMode;
use sdrmm_channels::WmbusParams;
use sdrmm_channels::WsjtParams;
use sdrmm_channels::WsprParams;
use sdrmm_channels::YsfParams;
use sdrmm_channels::{AprsEncoderSettings, AprsModulator, MicE, MicEBit, synth};
use sdrmm_channels::{DabMode, DabParams, DabTransmissionMode};
use sdrmm_decoder::broadcast::BroadcastStatus;
use sdrmm_decoder::encoder::{Modulator, NativeModulator, TxPayload};
use sdrmm_device::DeviceRegistry;
use sdrmm_device_recording::RecordingDriver;
use sdrmm_engine::Engine;
use sdrmm_recorder::SigmfWriter;
use sdrmm_wire::{
    ChannelParams, ChannelSettings, DecodedRecord, DecoderEvent, DvFrameKind, Modulation,
    PipelineStage, ServerEvent, SymbolPlane,
};
use tempfile::TempDir;

use crate::common;

const DECODE_TIMEOUT: Duration = Duration::from_secs(90);

const NARROW_DEVICE_RATE: f64 = 240_000.0;
const AUDIO_DEVICE_RATE: f64 = 48_000.0;
const ADSB_DEVICE_RATE: f64 = 2_000_000.0;
const GNSS_DEVICE_RATE: f64 = 2_048_000.0;
const DECT_DEVICE_RATE: f64 = 2_304_000.0;
const HACKRF_DEVICE_RATE: f64 = 20_000_000.0;
const CENTER_HZ: f64 = 145_000_000.0;
fn aprs_burst(frame: Vec<u8>) -> Vec<Complex<f32>> {
    let mut tx = AprsModulator::new(&AprsEncoderSettings {
        mode: AprsMode::Afsk1200,
    })
    .unwrap();
    tx.submit(TxPayload::Frame(frame)).unwrap();
    sdrmm_decoder::encoder::burst(&mut tx)
}

fn engine_for(dir: &Path) -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(10, Box::new(RecordingDriver::new(Some(dir.to_path_buf()))));
    Engine::with_registry(registry, Some(dir.to_path_buf()))
}

fn accelerated_engine_for(dir: &Path) -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(
        10,
        Box::new(RecordingDriver::accelerated(Some(dir.to_path_buf()), 20.0)),
    );
    Engine::with_registry(registry, Some(dir.to_path_buf()))
}

fn plant(dir: &Path, stem: &str, iq: Vec<Complex<f32>>, rate: f64) -> String {
    plant_at(dir, stem, iq, rate, CENTER_HZ)
}

fn plant_at(
    dir: &Path,
    stem: &str,
    mut iq: Vec<Complex<f32>>,
    rate: f64,
    center_hz: f64,
) -> String {
    let min_len = rate as usize;
    if iq.len() < min_len {
        iq.extend(sdrmm_modem::synth::silence(min_len - iq.len()));
    }
    let path = dir.join(stem);
    let mut writer = SigmfWriter::create(&path, rate, center_hz, "decoder fixture").unwrap();
    writer.write_block(&iq).unwrap();
    writer.finalize().unwrap();
    format!("recording:{}", path.file_name().unwrap().display())
}

async fn broadcast_first(
    engine: &Arc<Engine>,
    device_id: &str,
    settings: ChannelSettings,
    want: impl Fn(&BroadcastStatus) -> bool,
) -> BroadcastStatus {
    let mut rx = engine.subscribe_decoded();
    let ds = engine.create_device_set(device_id).unwrap();
    let ch = engine.add_channel(ds, 0, settings).unwrap();
    let found = tokio::time::timeout(DECODE_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Ok(record) if record.device_set == ds && record.channel == ch => {
                    if let Some(status) = record.event.read::<BroadcastStatus>().filter(&want) {
                        return status;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("decoded stream closed")
                }
            }
        }
    })
    .await;
    engine.remove_device_set(ds).unwrap();
    found.expect("a matching broadcast status within the timeout")
}

async fn decode_first(
    engine: &Arc<Engine>,
    device_id: &str,
    settings: ChannelSettings,
    want: impl Fn(&DecoderEvent) -> bool,
) -> DecodedRecord {
    let frequency_hz = settings.frequency_hz;
    let mut rx = engine.subscribe_decoded();
    let ds = engine.create_device_set(device_id).unwrap();
    let ch = engine.add_channel(ds, 0, settings).unwrap();

    let found = tokio::time::timeout(DECODE_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Ok(record) if want(&record.event) => return record,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("decoded stream closed")
                }
            }
        }
    })
    .await;
    let lost: u64 = engine
        .pipeline_health()
        .iter()
        .filter(|queue| queue.device_set == ds && queue.stage == PipelineStage::Capture)
        .map(|queue| queue.health.dropped)
        .sum();
    engine.remove_device_set(ds).unwrap();
    assert_eq!(lost, 0, "a recording lost capture on its way to the DSP");
    let record = found.expect("a matching decode within the timeout");

    assert_eq!(record.device_set, ds, "record names its device set");
    assert_eq!(record.channel, ch, "record names its channel");
    assert_eq!(
        record.freq_hz, frequency_hz,
        "record carries the absolute frequency the channel was tuned to"
    );
    assert!(
        record.at.ends_with('Z') && record.at.len() == "2026-08-09T12:00:00.000000000Z".len(),
        "unexpected timestamp format: {}",
        record.at
    );
    record
}

#[tokio::test]
async fn pocsag_page_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 50_000.0;

    let pages = [synth::pocsag::Page {
        address: 1_234_567,
        function: 3,
        text: "ENGINE E2E".to_owned(),
        numeric: false,
        seal: None,
    }];
    let mut iq = synth::pocsag::transmission(&pages, 1_200, 4_500.0, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "pocsag", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "pocsag",
                &PocsagParams {
                    baud: PocsagBaud::Auto,
                    ..PocsagParams::default()
                },
            )
            .expect("pocsag settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<PocsagMessage>,
    )
    .await;

    let page = record
        .event
        .read::<PocsagMessage>()
        .expect("filtered above");
    assert_eq!(page.address, 1_234_567);
    assert_eq!(page.function, 3);
    assert_eq!(page.baud, 1_200);
    assert_eq!(page.text, "ENGINE E2E");
}

#[tokio::test]
async fn flex_page_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 35_000.0;
    let page = synth::flex::Page {
        address: 345_678,
        text: "FLEX ENGINE E2E".to_owned(),
    };
    let mut iq = synth::flex::transmission(&page, 4, 72, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "flex", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("flex", &FlexParams::default()).expect("flex settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<FlexMessage>,
    )
    .await;
    let message = record.event.read::<FlexMessage>().expect("filtered above");
    assert_eq!(message.address, 345_678);
    assert_eq!(message.text, "FLEX ENGINE E2E");
    assert_eq!((message.cycle, message.frame), (4, 72));
}

#[tokio::test]
async fn ermes_page_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = -30_000.0;
    let page = synth::ermes::Page {
        local_address: 456_789,
        message_number: 6,
        text: "ERMES ENGINE E2E".to_owned(),
        urgent: true,
        alert: 4,
    };
    let mut iq = synth::ermes::transmission(&page, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "ermes", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<ErmesMessage>,
    )
    .await;
    let message = record.event.read::<ErmesMessage>().expect("filtered above");
    assert_eq!(message.local_address, 456_789);
    assert_eq!(message.text, "ERMES ENGINE E2E");
    assert!(message.urgent);
    assert_eq!(message.alert, 4);
}

#[tokio::test]
async fn eot_telemetry_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 25_000.0;
    let status = EotStatus {
        message_type: 1,
        arming: EotArming::Normal,
        pressure_psig: 72,
        battery: EotBattery::Low,
        battery_charge_pct: 41,
        valve_ok: true,
        confirmed: false,
        turbine: false,
        motion: false,
        marker_light: true,
        marker_battery_low: true,
        discretionary: false,
        chaining: 3,
    };
    let rear = synth::eot::Rear {
        unit_address: 31_337,
        status: status.clone(),
    };
    let mut iq = synth::eot::rear_transmission(&rear, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "eot", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("eot", &EotParams::default()).expect("eot settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<EotMessage>,
    )
    .await;
    let message = record.event.read::<EotMessage>().expect("filtered above");
    assert_eq!(message.unit_address, 31_337);
    assert_eq!(message.report, EotReport::Rear(status));
}

#[tokio::test]
async fn a_406_beacon_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = -31_000.0;
    let message = synth::sarsat::epirb_location(synth::sarsat::EpirbFix {
        country: 257,
        mmsi_tail: 987_654,
        lat: 69.6492,
        lon: 18.9553,
    });
    let mut iq = synth::sarsat::transmission(&message, false, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz + 2_400.0, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "sarsat", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("sarsat", &SarsatParams::default())
                .expect("sarsat settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<SarsatMessage>,
    )
    .await;
    let beacon = record
        .event
        .read::<SarsatMessage>()
        .expect("filtered above");
    assert_eq!(beacon.identity.as_deref(), Some("MMSI 257987654"));
    assert_eq!(beacon.pdf2_ok, Some(true));
    let (lat, lon) = beacon.position().expect("located");
    assert!((lat - 69.6492).abs() < 0.001 && (lon - 18.9553).abs() < 0.001);
}

#[tokio::test]
async fn a_tetrapol_control_channel_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 37_500.0;
    let mut iq = synth::tetrapol::control_channel(NARROW_DEVICE_RATE, 2);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "tetrapol", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("tetrapol", &TetrapolParams::default())
                .expect("tetrapol settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<TetrapolMessage>()
                .is_some_and(|message| matches!(message.payload, TetrapolPayload::SystemInfo(_)))
        },
    )
    .await;
    let message = record
        .event
        .read::<TetrapolMessage>()
        .expect("filtered above");
    assert_eq!(message.scrambling, 70);
    assert_eq!(message.station().as_deref(), Some("28.2.7"));
}

#[tokio::test]
async fn a_same_alert_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 25_000.0;
    let header = "ZCZC-WXR-TOR-048201+0030-1232200-KEC55/NW-";
    let mut iq = synth::same::transmission(header, 2, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "same", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("same", &SameParams::default()).expect("same settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<SameMessage>,
    )
    .await;
    let message = record.event.read::<SameMessage>().expect("filtered above");
    assert_eq!(message.raw, header);
    let SameBody::Alert(alert) = message.body else {
        panic!("expected an alert")
    };
    assert_eq!(alert.event_name.as_deref(), Some("Tornado Warning"));
    assert_eq!(alert.locations[0].name.as_deref(), Some("Harris, TX"));
    assert_eq!(alert.station, "KEC55/NW");
}

#[tokio::test]
async fn aprs_packet_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = -40_000.0;

    let frame = AprsModulator::ui_frame(
        "DL1ABC-9",
        "APRS",
        &["WIDE1-1"],
        "!5230.00N/01324.00E>engine e2e",
    );
    let mut iq = sdrmm_modem::synth::resample(
        &aprs_burst(frame),
        AprsModulator::rate_hz(),
        NARROW_DEVICE_RATE,
    );
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "aprs", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "aprs",
                &AprsParams {
                    mode: AprsMode::Afsk1200,
                    ..AprsParams::default()
                },
            )
            .expect("aprs settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<AprsPacket>,
    )
    .await;

    let packet = record.event.read::<AprsPacket>().expect("filtered above");
    assert_eq!(packet.source, "DL1ABC-9");
    assert_eq!(packet.destination, "APRS");
    assert_eq!(packet.path, ["WIDE1-1"]);
    let (lat, lon) = (packet.lat.unwrap(), packet.lon.unwrap());
    assert!((lat - 52.5).abs() < 1e-3, "lat {lat}");
    assert!((lon - 13.4).abs() < 1e-3, "lon {lon}");
}

#[tokio::test]
async fn ais_position_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 25_000.0;

    let report = synth::ais::PositionReport {
        mmsi: 211_234_560,
        lat: 53.5413,
        lon: 9.9846,
        sog_kt: 12.3,
        cog_deg: 178.4,
        heading_deg: 179,
        nav_status: 0,
    };
    let mut iq = synth::ais::burst(&synth::ais::position_payload(&report), NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "ais", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "ais",
                &AisParams {
                    ais_channel: AisChannel::B,
                },
            )
            .expect("ais settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<AisMessage>,
    )
    .await;

    let message = record.event.read::<AisMessage>().expect("filtered above");
    assert_eq!(message.mmsi, 211_234_560);
    assert_eq!(message.msg_type, 1);
    assert_eq!(message.ais_channel, 'B');
    let (lat, lon) = (message.lat.unwrap(), message.lon.unwrap());
    assert!((lat - 53.5413).abs() < 1e-3, "lat {lat}");
    assert!((lon - 9.9846).abs() < 1e-3, "lon {lon}");
    assert!(
        message.nmea.starts_with("!AIVDM"),
        "interop sentence missing: {}",
        message.nmea
    );
}

#[tokio::test]
async fn a_mic_e_packet_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 40_000.0;

    let report = MicE {
        lat: 52.5,
        lon: 13.4,
        speed_kt: 42,
        course_deg: 251,
        symbol: "/j",
        bits: [MicEBit::Standard; 3],
        ..MicE::default()
    };
    let frame = AprsModulator::ui_frame(
        "DL1ABC-7",
        &report.destination(),
        &["WIDE2-2"],
        &report.info(),
    );
    let mut iq = sdrmm_modem::synth::resample(
        &aprs_burst(frame),
        AprsModulator::rate_hz(),
        NARROW_DEVICE_RATE,
    );
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "mice", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("aprs", &AprsParams::default()).expect("aprs settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<AprsPacket>()
                .is_some_and(|p| p.mic_e_message.is_some())
        },
    )
    .await;

    let packet = record.event.read::<AprsPacket>().expect("filtered above");
    assert_eq!(packet.source, "DL1ABC-7");
    assert_eq!(packet.mic_e_message.as_deref(), Some("Off Duty"));
    assert_eq!(packet.speed_kt, Some(42.0));
    assert_eq!(packet.course_deg, Some(251.0));
    assert_eq!(packet.symbol.as_deref(), Some("/j"));
    let (lat, lon) = (packet.lat.unwrap(), packet.lon.unwrap());
    assert!((lat - 52.5).abs() < 1e-3, "lat {lat}");
    assert!((lon - 13.4).abs() < 1e-3, "lon {lon}");
}

#[tokio::test]
async fn a_ctcss_tone_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = -30_000.0;

    let len = (NARROW_DEVICE_RATE * 2.0) as usize;
    let audio = synth::nfm::mix(
        &synth::nfm::ctcss_audio(88.5, 0.15, NARROW_DEVICE_RATE, len),
        &sdrmm_modem::synth::tone_audio(1_000.0, 0.6, NARROW_DEVICE_RATE, len),
    );
    let mut iq = sdrmm_modem::synth::fm_modulate(&audio, 2_500.0, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "ctcss", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "nfm",
                &NfmParams {
                    tone_mode: NfmToneMode::Ctcss,
                    ctcss_hz: Some(88.5),
                    ..NfmParams::default()
                },
            )
            .expect("nfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<ToneSquelchStatus>()
                .is_some_and(|t| t.ctcss_hz.is_some())
        },
    )
    .await;

    let status = record
        .event
        .read::<ToneSquelchStatus>()
        .expect("filtered above");
    assert_eq!(status.ctcss_hz, Some(88.5));
    assert_eq!(status.dcs_code, None);
    assert!(status.open, "the tone the channel was set to must open it");
}

#[tokio::test]
async fn selcall_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 5_000.0;
    let mut iq =
        synth::selcall::transmission(SelcallSystem::Ccir1, "12234", AUDIO_DEVICE_RATE).unwrap();
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);
    let device = plant(dir.path(), "selcall_ccir1", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "selcall",
                &SelcallParams {
                    system: SelcallSystem::Ccir1,
                },
            )
            .expect("selcall settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<SelcallSequence>,
    )
    .await;
    let call = record
        .event
        .read::<SelcallSequence>()
        .expect("filtered above");
    assert_eq!(call.code, "12234");
    assert_eq!(call.system, SelcallSystem::Ccir1);
}

#[tokio::test]
async fn a_meshtastic_text_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let rate = 1_000_000.0;
    let offset_hz = -180_000.0;
    let mut iq = synth::lora::meshtastic_scene(rate);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, rate);
    let device = plant(dir.path(), "meshtastic_long_fast", iq, rate);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "lora",
                &LoraParams {
                    bandwidth: LoraBandwidth::Khz250,
                    ..LoraParams::default()
                },
            )
            .expect("lora settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<LoraFrame>()
                .is_some_and(|frame| frame.decoded.is_some())
        },
    )
    .await;
    let frame = record.event.read::<LoraFrame>().expect("filtered above");
    assert_eq!(frame.spreading_factor, 11);
    assert_eq!(frame.station().as_deref(), Some("!5d12a7c3"));
    assert!(
        frame.summary().contains("SDRmm MESH FIXTURE"),
        "{}",
        frame.summary()
    );
}

#[tokio::test]
async fn freedv_recording_survives_the_virtual_device_and_acquires_sync() {
    const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/freedv_1600_8k.sigmf-data");
    let iq = FIXTURE
        .as_chunks::<8>()
        .0
        .iter()
        .map(|sample| {
            Complex::new(
                f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
                f32::from_le_bytes([sample[4], sample[5], sample[6], sample[7]]),
            )
        })
        .collect();
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "freedv_1600", iq, 8_000.0);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("freedv", &FreeDvParams::default())
                .expect("freedv settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<DvFrame>()
                .is_some_and(|frame| frame.mode == "FreeDV" && frame.kind == DvFrameKind::Header)
        },
    )
    .await;
    let frame = record.event.read::<DvFrame>().expect("filtered above");
    assert_eq!(frame.opcode.as_deref(), Some("1600"));
}

#[tokio::test]
async fn a_recorded_stanag_4285_signal_is_named_through_the_engine() {
    const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/stanag/stanag_4285_9k6.sigmf-data");
    let iq = FIXTURE
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| {
            Complex::new(
                f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0,
                f32::from(i16::from_le_bytes([sample[2], sample[3]])) / 32_768.0,
            )
        })
        .collect();
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "stanag_4285", iq, 9_600.0);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("stanag", &StanagParams::default())
                .expect("stanag settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<StanagReport>,
    )
    .await;
    let report = record.event.read::<StanagReport>().expect("filtered above");
    assert_eq!(report.modem, Some(StanagModem::Stanag4285));
    let carrier_hz = report.frequency_hz.unwrap() - CENTER_HZ;
    assert!((carrier_hz - 1_800.0).abs() < 50.0, "{report:?}");
}

#[tokio::test]
async fn adsb_squitter_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 0.0;

    let icao = 0x3C_6444;
    let frames = vec![
        synth::adsb::squitter(icao, synth::adsb::me_identification("DLH123")),
        synth::adsb::squitter(
            icao,
            synth::adsb::me_airborne_position(38_000, 52.2572, 3.9190, false),
        ),
        synth::adsb::squitter(
            icao,
            synth::adsb::me_airborne_position(38_000, 52.2657, 3.9184, true),
        ),
    ];
    let iq = synth::adsb::transmission(&frames, 500.0, 0.8, ADSB_DEVICE_RATE);

    let device = plant(dir.path(), "adsb", iq, ADSB_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("adsb", &AdsbParams::default()).expect("adsb settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| event.read::<AdsbMessage>().is_some_and(|a| a.lat.is_some()),
    )
    .await;

    let message = record.event.read::<AdsbMessage>().expect("filtered above");
    assert_eq!(message.icao, "3C6444");
    assert_eq!(message.df, Some(17));
    assert_eq!(message.altitude_ft, Some(38_000));
    let (lat, lon) = (message.lat.unwrap(), message.lon.unwrap());
    assert!((lat - 52.2657).abs() < 0.02, "lat {lat}");
    assert!((lon - 3.9184).abs() < 0.02, "lon {lon}");
}

#[tokio::test]
async fn gps_ca_acquisition_survives_virtual_device_playback() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let iq = synth::gnss::acquisition(7, 1_000.0, 317, 1_000);
    let device = plant(dir.path(), "gps-l1-ca", iq, GNSS_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "gnss",
                &GnssParams {
                    doppler_hz: 2_000,
                    threshold: 2.5,
                },
            )
            .expect("gnss settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<GnssFrame>()
                .is_some_and(|frame| frame.prn == 7)
        },
    )
    .await;
    let frame = record.event.read::<GnssFrame>().expect("filtered above");
    assert_eq!(frame.doppler_hz, 1_000.0);
    assert!((frame.code_phase_chips - 158.34).abs() < 0.6);
    assert!(frame.cn0_db_hz > 40.0);
}

#[tokio::test]
async fn vor_radial_survives_virtual_device_playback() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let iq = synth::vor::transmission(123.0, 2);
    let device = plant(dir.path(), "vor", iq, synth::vor::RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("vor", &VorParams::default()).expect("vor settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<VorReading>,
    )
    .await;
    let reading = record.event.read::<VorReading>().expect("filtered above");
    let error = (reading.radial_deg - 123.0 + 180.0).rem_euclid(360.0) - 180.0;
    assert!(error.abs() < 0.5, "radial {}", reading.radial_deg);
    assert!(reading.confidence > 0.8);
}

#[tokio::test]
async fn a_mode_s_identity_reply_survives_the_ddc_and_reaches_the_decoded_stream() {
    const RATE: f64 = 4_800_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let icao = 0x40_621D;

    let frames = vec![
        synth::adsb::all_call_reply(icao, 5, 0),
        synth::adsb::identity_reply(icao, "7421", 0),
        synth::adsb::altitude_reply(icao, 24_000, 0),
    ];
    let iq = synth::adsb::transmission(&frames, 500.0, 0.8, RATE);

    let device = plant(dir.path(), "modes", iq, RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("adsb", &AdsbParams::default()).expect("adsb settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| event.read::<AdsbMessage>().is_some_and(|a| a.df == Some(5)),
    )
    .await;

    let message = record.event.read::<AdsbMessage>().expect("filtered above");
    assert_eq!(message.icao, "40621D");
    assert_eq!(message.squawk.as_deref(), Some("7421"));
    assert_eq!(message.type_code, None);
}

#[tokio::test]
async fn rtty_text_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 5_000.0;
    let params = RttyParams::default();

    let mut iq = synth::rtty::transmission(
        "CQ CQ DE DL1ABC K\r\n",
        params.baud,
        params.shift_hz,
        params.stop_bits.periods(),
        AUDIO_DEVICE_RATE,
    );
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);

    let device = plant(dir.path(), "rtty", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("rtty", &params).expect("rtty settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<RttyText>()
                .is_some_and(|t| t.text.contains("CQ CQ DE DL1ABC"))
        },
    )
    .await;

    let text = record.event.read::<RttyText>().expect("filtered above");
    assert_eq!(text.text, "CQ CQ DE DL1ABC K\n");
}

#[tokio::test]
async fn psk_text_survives_the_ddc_and_reaches_the_decoded_stream() {
    for (stem, baud, want) in [
        ("psk31", PskBaud::Psk31, "PSK31 ENGINE"),
        ("psk250", PskBaud::Psk250, "PSK250 ENGINE"),
    ] {
        let dir = TempDir::new().unwrap();
        let engine = accelerated_engine_for(dir.path());
        let offset_hz = 5_000.0;
        let iq = synth::psk::transmission(&format!("{want}\n"), baud.rate())
            .expect("a synthetic signal");
        let mut iq = sdrmm_modem::synth::resample(&iq, 8_000.0, AUDIO_DEVICE_RATE);
        sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);
        let device = plant(dir.path(), stem, iq, AUDIO_DEVICE_RATE);
        let record = decode_first(
            &engine,
            &device,
            ChannelSettings {
                frequency_hz: CENTER_HZ + offset_hz,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new(
                    "psk",
                    &PskParams {
                        baud,
                        ..PskParams::default()
                    },
                )
                .expect("psk settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
            |event| {
                event
                    .read::<PskText>()
                    .is_some_and(|text| text.text.contains(want))
            },
        )
        .await;
        let text = record.event.read::<PskText>().expect("filtered above");
        assert_eq!(text.baud, baud);
        assert!(text.text.contains(want), "decoded {:?}", text.text);
    }
}

fn wsjt(event: &DecoderEvent) -> Option<WsjtMessage> {
    event.payload::<WsjtMessage>()
}

#[tokio::test]
async fn ft8_message_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = -8_000.0;
    let iq = synth::weak_signal::ft8_slot("W1AW", "FN42", 1_500.0).expect("a synthetic signal");
    let mut iq = sdrmm_modem::synth::resample(&iq, 12_000.0, AUDIO_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);
    let device = plant(dir.path(), "ft8", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event.kind == "ft8" && wsjt(event).is_some_and(|message| message.text.contains("W1AW"))
        },
    )
    .await;
    let message = wsjt(&record.event).expect("filtered above");
    assert!(message.text.contains("CQ W1AW FN42"), "{}", message.text);
    assert!((message.audio_hz - 1_500.0).abs() < 10.0);
}

#[tokio::test]
async fn ft4_message_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 8_000.0;
    let iq = synth::weak_signal::ft4_slot("JA1ABC", "PM95", 1_000.0).expect("a synthetic signal");
    let mut iq = sdrmm_modem::synth::resample(&iq, 12_000.0, AUDIO_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);
    let device = plant(dir.path(), "ft4", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ft4", &WsjtParams::default()).expect("ft4 settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event.kind == "ft4"
                && wsjt(event).is_some_and(|message| message.text.contains("JA1ABC"))
        },
    )
    .await;
    let message = wsjt(&record.event).expect("filtered above");
    assert!(message.text.contains("CQ JA1ABC PM95"), "{}", message.text);
    assert!((message.audio_hz - 1_000.0).abs() < 20.0);
}

#[tokio::test]
async fn wspr_spot_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let iq =
        synth::weak_signal::wspr_slot("K1ABC", "FN42", 37, 1_500.0).expect("a synthetic signal");
    let iq = sdrmm_modem::synth::resample(&iq, 12_000.0, AUDIO_DEVICE_RATE);
    let device = plant(dir.path(), "wspr", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("wspr", &WsprParams::default()).expect("wspr settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<WsprSpot>()
                .is_some_and(|spot| spot.callsign == "K1ABC")
        },
    )
    .await;
    let spot = record.event.read::<WsprSpot>().expect("filtered above");
    assert_eq!(spot.grid.as_deref(), Some("FN42"));
    assert_eq!(spot.power_dbm, 37);
}

#[tokio::test]
async fn morse_text_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = -5_000.0;

    let mut iq =
        sdrmm_modem::synth::morse::transmission("CQ DE DL1ABC K", 20.0, 0.0, AUDIO_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);

    let device = plant(dir.path(), "morse", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("morse", &MorseParams::default()).expect("morse settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<MorseText>()
                .is_some_and(|m| m.text.contains("DL1ABC"))
        },
    )
    .await;

    let text = record.event.read::<MorseText>().expect("filtered above");
    assert!(
        (10.0..40.0).contains(&text.wpm),
        "speed estimate {} wpm is not plausible for 20 wpm sending",
        text.wpm
    );
}

#[tokio::test]
async fn cw_skimmer_spot_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let mut iq = sdrmm_modem::synth::morse::transmission(
        "VVV VVV CQ DE ENGINE K",
        20.0,
        3_500.0,
        NARROW_DEVICE_RATE,
    );
    iq.extend(sdrmm_modem::synth::silence(NARROW_DEVICE_RATE as usize * 4));
    let device = plant(dir.path(), "cw-skimmer", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "cw_skimmer",
                &CwSkimmerParams {
                    bandwidth_hz: 16_000.0,
                    threshold_db: 8.0,
                    max_signals: 8,
                    wpm: None,
                },
            )
            .expect("cw_skimmer settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event.read::<CwSkimmerSpot>().is_some_and(|spot| {
                spot.text.contains("ENGINE") && (spot.offset_hz - 3_500.0).abs() < 80.0
            })
        },
    )
    .await;
    let spot = record
        .event
        .read::<CwSkimmerSpot>()
        .expect("filtered above");
    assert!((15.0..25.0).contains(&spot.wpm), "{}", spot.wpm);
}

#[tokio::test]
async fn navtex_broadcast_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = -3_000.0;

    let mut iq = synth::navtex::transmission(
        "ZCZC DA07\r\nGALE WARNING\r\nGERMAN BIGHT\r\nNNNN",
        AUDIO_DEVICE_RATE,
    );
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);

    let device = plant(dir.path(), "navtex", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("navtex", &NavtexParams::default())
                .expect("navtex settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| event.read::<NavtexMessage>().is_some_and(|m| m.complete),
    )
    .await;

    let message = record
        .event
        .read::<NavtexMessage>()
        .expect("filtered above");
    assert_eq!(message.station, Some('D'));
    assert_eq!(
        message.subject_name.as_deref(),
        Some("Navigational warning")
    );
    assert_eq!(message.serial, Some(7));
    assert_eq!(message.text, "GALE WARNING\nGERMAN BIGHT");
}

#[tokio::test]
async fn acars_block_survives_the_ddc_and_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = -40_000.0;

    let block = synth::acars::Block {
        mode: '2',
        registration: ".D-AIBC",
        ack: '\x15',
        label: "H1",
        block_id: '3',
        seq_no: Some("M01A"),
        flight: Some("LH0400"),
        text: "ENGINE E2E",
        more: false,
    };
    let mut iq = synth::acars::transmission(&block, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);

    let device = plant(dir.path(), "acars", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("acars", &AcarsParams::default()).expect("acars settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<AcarsMessage>,
    )
    .await;

    let message = record.event.read::<AcarsMessage>().expect("filtered above");
    assert_eq!(message.registration, "D-AIBC");
    assert_eq!(message.label, "H1");
    assert!(message.downlink);
    assert_eq!(message.flight.as_deref(), Some("LH0400"));
    assert_eq!(message.text, "ENGINE E2E");
}

#[tokio::test]
async fn ysf_callsigns_survive_a_recorded_virtual_device() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let call = synth::ysf::Call::default();
    let iq = synth::ysf::transmission_with_callsigns(
        &synth::ysf::Fich::default(),
        &call,
        AUDIO_DEVICE_RATE,
    );
    let device = plant(dir.path(), "ysf-callsigns", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ysf", &YsfParams::default()).expect("ysf settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event.read::<DvFrame>().is_some_and(|frame| {
                frame.mode == "YSF"
                    && frame.kind == DvFrameKind::Header
                    && frame.source_call.as_deref() == Some("DL1ABC")
            })
        },
    )
    .await;

    let frame = record.event.read::<DvFrame>().expect("filtered above");
    assert_eq!(frame.kind, DvFrameKind::Header);
    assert_eq!(frame.destination_call.as_deref(), Some("ALL"));
    assert_eq!(frame.source_call.as_deref(), Some("DL1ABC"));
    assert_eq!(frame.via.as_deref(), Some("DB0XYZ → DB0ABC"));
}

#[tokio::test]
async fn a_tetra_group_call_survives_the_ddc() {
    const TETRA_DEVICE_RATE: f64 = 288_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 50_000.0;
    let downlink = synth::tetra::sample(synth::tetra::Cell::default());
    let mut iq = sdrmm_modem::synth::resample(
        &downlink.modulate(),
        synth::tetra::SAMPLE_RATE_HZ,
        TETRA_DEVICE_RATE,
    );
    sdrmm_modem::synth::shift(&mut iq, offset_hz, TETRA_DEVICE_RATE);
    let device = plant(dir.path(), "tetra", iq, TETRA_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("tetra", &TetraParams::default()).expect("tetra settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<DvFrame>()
                .is_some_and(|frame| frame.mode == "TETRA" && frame.kind == DvFrameKind::Header)
        },
    )
    .await;

    let frame = record.event.read::<DvFrame>().expect("filtered above");
    assert_eq!(frame.opcode.as_deref(), Some("D-SETUP"));
    assert_eq!(frame.destination, Some(synth::tetra::GROUP));
    assert_eq!(frame.source, Some(synth::tetra::CALLER));
    assert_eq!(frame.system_id, Some(synth::tetra::Cell::default().mcc));
}

#[tokio::test]
async fn ident_names_an_unknown_transmission_end_to_end() {
    const IDENT_DEVICE_RATE: f64 = 480_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 60_000.0;

    let call = synth::dmr::Call::default();
    let one = synth::dmr::transmission(&call, IDENT_DEVICE_RATE);
    let mut iq: Vec<Complex<f32>> = Vec::new();
    for _ in 0..3 {
        iq.extend_from_slice(&one);
    }
    sdrmm_modem::synth::shift(&mut iq, offset_hz, IDENT_DEVICE_RATE);

    let device = plant(dir.path(), "ident", iq, IDENT_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "ident",
                &IdentParams {
                    interval_ms: 500,
                    ..IdentParams::default()
                },
            )
            .expect("ident settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<IdentReport>()
                .is_some_and(|r| r.best().is_some_and(|m| m.confirmed))
        },
    )
    .await;

    let report = record.event.read::<IdentReport>().expect("filtered above");
    let signal = report.loudest().expect("filtered above");
    assert_eq!(signal.modulation, Modulation::Fsk4);
    let best = signal.best().expect("filtered above");
    assert_eq!(best.name, "DMR");
    assert_eq!(best.type_id.as_deref(), Some("dmr"));
    assert!(
        (signal.symbol_rate_hz.unwrap_or_default() - 4_800.0).abs() < 250.0,
        "symbol rate {:?}",
        signal.symbol_rate_hz
    );
    assert!(
        signal.center_offset_hz.abs() < 1_000.0,
        "off tune by {} Hz",
        signal.center_offset_hz
    );
    assert!(
        (signal.frequency_hz - (CENTER_HZ + offset_hz)).abs() < 1_000.0,
        "placed at {} Hz",
        signal.frequency_hz
    );
}

#[tokio::test]
async fn a_dab_ensemble_locks_through_a_virtual_device() {
    for mode in [
        DabTransmissionMode::I,
        DabTransmissionMode::Ii,
        DabTransmissionMode::Iii,
        DabTransmissionMode::Iv,
    ] {
        const DEVICE_RATE: f64 = 2_400_000.0;
        let dir = TempDir::new().unwrap();
        let engine = engine_for(dir.path());
        let iq = sdrmm_modem::synth::resample(
            &synth::dab::ensemble_for_mode(mode, 16).expect("a synthetic signal"),
            2_048_000.0,
            DEVICE_RATE,
        );
        let device = plant(dir.path(), "dab-ensemble", iq, DEVICE_RATE);
        let status = broadcast_first(
            &engine,
            &device,
            ChannelSettings {
                frequency_hz: CENTER_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new(
                    "dab",
                    &DabParams {
                        transmission_mode: mode,
                        ..DabParams::default()
                    },
                )
                .expect("dab settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
            |status| status.locked && !status.services.is_empty(),
        )
        .await;
        assert_eq!(
            status.ensemble_label.as_deref(),
            Some(synth::dab::ENSEMBLE_LABEL)
        );
        assert_eq!(status.ensemble_id, Some(u32::from(synth::dab::ENSEMBLE_ID)));
        assert_eq!(status.services.len(), 2, "{status:?}");
        assert_eq!(status.services[0].label, "Rust FM");
        assert!(status.snr_db > 10.0, "{status:?}");
    }
}

#[tokio::test]
async fn a_dvb_s_transport_stream_names_its_program() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "dvb-s", synth::datv::dvbs(4), 2_000_000.0);
    let status = broadcast_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "datv",
                &DatvParams {
                    standard: DatvStandard::DvbS,
                    symbol_rate: synth::datv::SYMBOL_RATE,
                    code_rate: synth::datv::CODE_RATE,
                    ..DatvParams::default()
                },
            )
            .expect("datv settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |status| !status.services.is_empty(),
    )
    .await;
    assert_eq!(status.system, "dvb_s");
    assert_eq!(status.label.as_deref(), Some(synth::datv::PROGRAM_NAME));
    assert_eq!(status.code_rate.as_deref(), Some("3/4"));
    assert!(status.frames_ok > 20, "{status:?}");
}

fn datv_qpsk_fixture() -> Vec<Complex<f32>> {
    let points = [
        Complex::new(0.7, 0.7),
        Complex::new(-0.7, 0.7),
        Complex::new(-0.7, -0.7),
        Complex::new(0.7, -0.7),
    ];
    let mut iq = Vec::with_capacity(2_000_000);
    let mut state = 0x1234_5678u32;
    for _ in 0..250_000 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        iq.extend(std::iter::repeat_n(points[(state >> 24) as usize % 4], 8));
    }
    iq
}

#[tokio::test]
async fn datv_qpsk_lock_is_reported() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "datv-qpsk", datv_qpsk_fixture(), 2_000_000.0);
    let status = broadcast_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "datv",
                &DatvParams {
                    standard: DatvStandard::DvbS2,
                    symbol_rate: 250_000.0,
                    ..DatvParams::default()
                },
            )
            .expect("datv settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |status| status.system == "dvb_s2" && status.locked,
    )
    .await;
    assert_eq!(status.symbol_rate, Some(250_000.0));
}

#[tokio::test]
async fn drm30_lock_is_reported() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(
        dir.path(),
        "drm30-mode-b",
        synth::drm::signal(synth::drm::defaults(synth::drm::Robustness::B), 3)
            .expect("a synthetic signal"),
        synth::drm::RATE_HZ,
    );
    let status = broadcast_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "drm",
                &DrmParams {
                    mode: DrmMode::Drm30,
                    bandwidth_hz: 10_000.0,
                    ..DrmParams::default()
                },
            )
            .expect("drm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |status| status.system == "drm30" && status.locked,
    )
    .await;
    assert!(status.frequency_error_hz.abs() < 30.0, "{status:?}");
}

#[tokio::test]
async fn adsb_decodes_at_an_rtl_sdr_rate_the_ddc_could_not_have_resampled() {
    const RTL_RATE: f64 = 2_048_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());

    let icao = 0x3C_6444;
    let frames = vec![
        synth::adsb::squitter(icao, synth::adsb::me_identification("DLH123")),
        synth::adsb::squitter(
            icao,
            synth::adsb::me_airborne_position(38_000, 52.2572, 3.9190, false),
        ),
        synth::adsb::squitter(
            icao,
            synth::adsb::me_airborne_position(38_000, 52.2657, 3.9184, true),
        ),
    ];
    let iq = synth::adsb::transmission_at_phase(&frames, 500.0, 0.8, RTL_RATE, 0.37);

    let device = plant(dir.path(), "adsb-rtl", iq, RTL_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("adsb", &AdsbParams::default()).expect("adsb settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| event.read::<AdsbMessage>().is_some_and(|a| a.lat.is_some()),
    )
    .await;

    let message = record.event.read::<AdsbMessage>().expect("filtered above");
    assert_eq!(message.icao, "3C6444");
    assert_eq!(message.altitude_ft, Some(38_000));
}

#[tokio::test]
async fn adsb_decodes_from_a_wideband_radio_through_the_resampler() {
    const RATE: f64 = 10_000_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 1_000_000.0;
    let icao = 0x3C_6444;
    let frames = vec![synth::adsb::squitter(
        icao,
        synth::adsb::me_identification("DLH123"),
    )];
    let mut iq = synth::adsb::transmission(&frames, 500.0, 0.8, RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, RATE);
    let device = plant(dir.path(), "wideband", iq, RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("adsb", &AdsbParams::default()).expect("adsb settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<AdsbMessage>()
                .is_some_and(|a| a.callsign.is_some())
        },
    )
    .await;
    let message = record.event.read::<AdsbMessage>().expect("filtered above");
    assert_eq!(message.icao, "3C6444");
    assert_eq!(message.callsign.as_deref(), Some("DLH123"));
}

#[tokio::test]
async fn rds_station_survives_the_ddc_and_reaches_the_decoded_stream() {
    const RATE: f64 = 960_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 200_000.0;

    let station = synth::rds::Station {
        pi: 0xD3C2,
        ps: "SDR-M4  ".to_owned(),
        radiotext: "engine end to end".to_owned(),
        pty: 10,
        tp: true,
        ta: false,
        music: true,
        alt_freqs_hz: vec![89_800_000.0, 95_500_000.0],
    };
    let mut iq = synth::rds::transmission(&station, 6.0, Some(1_000.0), RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, RATE);

    let device = plant(dir.path(), "rds", iq, RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "wfm",
                &WfmParams {
                    deemphasis_us: 50.0,
                    stereo: false,
                },
            )
            .expect("wfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| event.read::<RdsUpdate>().is_some_and(|u| u.ps.is_some()),
    )
    .await;

    let update = record.event.read::<RdsUpdate>().expect("filtered above");
    assert_eq!(update.pi.as_deref(), Some("D3C2"));
    assert_eq!(update.ps.as_deref(), Some("SDR-M4"));
    assert_eq!(update.pty, Some(10));
    assert_eq!(update.tp, Some(true));
    assert!(update.groups > 0, "groups counted");
}

async fn next_rds(rx: &mut tokio::sync::broadcast::Receiver<DecodedRecord>) -> RdsUpdate {
    tokio::time::timeout(DECODE_TIMEOUT, async {
        loop {
            if let Ok(record) = rx.recv().await
                && let Some(update) = record.event.read::<RdsUpdate>()
            {
                return update;
            }
        }
    })
    .await
    .expect("an RDS update within the timeout")
}

#[tokio::test]
async fn retuning_resets_the_decoder_through_the_engine_path() {
    const RATE: f64 = 960_000.0;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 200_000.0;

    let station = synth::rds::Station {
        pi: 0xD3C2,
        ps: "RETUNE  ".to_owned(),
        radiotext: "retune resets the picture".to_owned(),
        pty: 10,
        tp: true,
        ta: false,
        music: true,
        alt_freqs_hz: Vec::new(),
    };
    let mut iq = synth::rds::transmission(&station, 12.0, Some(1_000.0), RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, RATE);
    let device = plant(dir.path(), "rds_retune", iq, RATE);

    let settings = |offset_hz: f64| ChannelSettings {
        frequency_hz: CENTER_HZ + offset_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "wfm",
            &WfmParams {
                deemphasis_us: 50.0,
                stereo: false,
            },
        )
        .expect("wfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    };

    let mut rx = engine.subscribe_decoded();
    let ds = engine.create_device_set(&device).unwrap();
    let ch = engine.add_channel(ds, 0, settings(offset_hz)).unwrap();

    let mut before = next_rds(&mut rx).await;
    while before.groups < 10 {
        before = next_rds(&mut rx).await;
    }
    engine
        .patch_channel(ds, ch, settings(offset_hz + 5_000.0))
        .unwrap();

    let after = next_rds(&mut rx).await;
    engine.remove_device_set(ds).unwrap();
    assert!(
        after.groups < before.groups,
        "the retune did not reset the decoder: {} groups before, {} after",
        before.groups,
        after.groups
    );
}

#[tokio::test]
async fn a_dmr_call_reaches_the_symbol_stream_with_its_measurement() {
    let call = synth::dmr::Call::default();
    let iq = synth::dmr::transmission(&call, AUDIO_DEVICE_RATE);
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "dmr_symbols", iq, AUDIO_DEVICE_RATE);

    let ds = engine.create_device_set(&device).unwrap();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: CENTER_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("dmr", &DmrParams::default()).expect("dmr settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();

    let mut rx = engine.subscribe_symbols(ds, ch).unwrap();
    let block = tokio::time::timeout(DECODE_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Ok(block) => return block,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("symbol stream closed")
                }
            }
        }
    })
    .await
    .expect("a symbol block within the timeout");
    engine.remove_device_set(ds).unwrap();

    assert_eq!(block.plane, SymbolPlane::Level);
    assert_eq!(block.symbol_rate, 4_800.0);
    assert_eq!(&*block.reference, &[1.0, 3.0, -1.0, -3.0]);
    assert_eq!(block.symbols.len(), 480);
    assert!(
        block.symbols.iter().all(|s| s.is_finite()),
        "the cloud carried a value nothing can plot"
    );
    assert!(
        block.margin > 1.5,
        "a fixture call left only {} of slicing margin",
        block.margin
    );
    assert!(
        block.mer_db > 8.0,
        "a fixture call measured {} dB MER",
        block.mer_db
    );
}

#[tokio::test]
async fn an_analog_channel_never_pretends_to_have_symbols() {
    let iq = synth::dmr::transmission(&synth::dmr::Call::default(), AUDIO_DEVICE_RATE);
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(dir.path(), "nfm_no_symbols", iq, AUDIO_DEVICE_RATE);

    let ds = engine.create_device_set(&device).unwrap();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: CENTER_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();

    let mut rx = engine.subscribe_symbols(ds, ch).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await;
    engine.remove_device_set(ds).unwrap();
    assert!(got.is_err(), "an FM channel published a symbol block");
}

#[tokio::test]
async fn a_dect_base_station_survives_the_ddc_and_reports_its_identity_and_security() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());

    let station = synth::dect::Station {
        rfpi: 0x0001_234D_5E6D,
        carrier: 4,
        slot: 2,
        slot_pair: 2,
        capabilities: synth::dect::capability_bits(&[17, 33, 36, 37]),
        ..synth::dect::Station::default()
    };
    let iq = synth::dect::dummy_bearer(&station, 40);

    let device = plant(dir.path(), "dect", iq, DECT_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("dect", &DectParams::default()).expect("dect settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<DectFrame>()
                .is_some_and(|f| f.identity.is_some())
        },
    )
    .await;

    let frame = record.event.read::<DectFrame>().expect("filtered above");
    let identity = frame.identity.unwrap();
    assert_eq!(identity.rfpi, "01234D5E6D");
    assert_eq!(identity.emc, Some(0x1234));
}

#[tokio::test]
async fn damaged_dect_bursts_surface_as_rejected_channel_state() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let broken = synth::dect::modulate(true, synth::dect::nt(0x0001_234D_5E6D) ^ 0xFF_0000);
    let frame = (DECT_DEVICE_RATE / 100.0) as usize;
    let mut iq = vec![Complex::default(); 40 * frame];
    for start in (0..iq.len()).step_by(frame) {
        iq[start..start + broken.len()].copy_from_slice(&broken);
    }
    let device = plant(dir.path(), "dect-damaged", iq, DECT_DEVICE_RATE);
    let mut decoded = engine.subscribe_decoded();
    let ds = engine.create_device_set(&device).unwrap();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: CENTER_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("dect", &DectParams::default()).expect("dect settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();
    let rejected = tokio::time::timeout(DECODE_TIMEOUT, async {
        loop {
            let snapshot = engine.snapshot();
            let rejected = snapshot
                .device_sets
                .iter()
                .find(|set| set.id == ds)
                .and_then(|set| set.channels.iter().find(|channel| channel.id == ch))
                .map_or(0, |channel| channel.rejected);
            if rejected > 0 {
                return rejected;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("rejected bursts never reached the snapshot");
    let mut events = engine.subscribe_events();
    engine.hotplug_tick_for_test(&mut None, &mut std::collections::HashSet::new());
    let announced = std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
        matches!(
            event,
            ServerEvent::StateChanged {
                scope: sdrmm_wire::StateScope::DeviceSet(id)
            } if id == ds
        )
    });
    engine.remove_device_set(ds).unwrap();
    assert!(
        announced,
        "the climbing count never invalidated the device set"
    );
    assert!(rejected > 0);
    assert!(decoded.try_recv().is_err(), "a damaged burst was decoded");
}

#[tokio::test]
async fn a_twenty_megasample_capture_carries_a_call_on_one_of_ten_dect_carriers() {
    const FRAMES: usize = 80;
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let band = DectBand::Eu;
    let base = synth::dect::tone(1_000.0, 0.3, FRAMES * 80);
    let handset = vec![0i16; FRAMES * 80];
    let mut air = synth::dect::Air::band(band, FRAMES);
    synth::dect::Call {
        station: synth::dect::Station {
            rfpi: 0x0001_234D_5E6D,
            carrier: 6,
            slot: 4,
            ..synth::dect::Station::default()
        },
        pmid: 0x1_2345,
        first_frame: 0,
        base: &base,
        handset: &handset,
        grant_at: None,
    }
    .transmit(&mut air, FRAMES);
    for carrier in [0u8, 9] {
        air.dummy_bearer(
            &synth::dect::Station {
                rfpi: 0x0055_5555_5550 + u64::from(carrier),
                carrier,
                slot: 9,
                ..synth::dect::Station::default()
            },
            FRAMES,
        );
    }
    let mut ddc = sdrmm_dsp::Ddc::new(air.rate(), HACKRF_DEVICE_RATE, 0.0).unwrap();
    let mut iq = Vec::new();
    ddc.process(&air.into_iq(), &mut iq);

    let device = plant_at(
        dir.path(),
        "dect_band",
        iq,
        HACKRF_DEVICE_RATE,
        band.center_hz(),
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: band.center_hz(),
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "dect",
                &DectParams {
                    span: DectSpan::Band,
                    ..DectParams::default()
                },
            )
            .expect("dect settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<DectFrame>()
                .is_some_and(|f| f.voice.is_some_and(|voice| voice.playing))
        },
    )
    .await;

    let frame = record.event.read::<DectFrame>().expect("filtered above");
    assert_eq!(frame.carrier, Some(6));
    assert_eq!(frame.voice.map(|voice| voice.x_crc_errors), Some(0));
}

#[tokio::test]
async fn a_dect_capabilities_broadcast_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());

    let station = synth::dect::Station {
        rfpi: 0x0001_234D_5E6D,
        capabilities: synth::dect::capability_bits(&[17, 33, 36, 37]),
        ..synth::dect::Station::default()
    };
    let iq = synth::dect::dummy_bearer(&station, 40);

    let device = plant(dir.path(), "dect_caps", iq, DECT_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("dect", &DectParams::default()).expect("dect settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<DectFrame>()
                .is_some_and(|f| !f.capabilities.is_empty())
        },
    )
    .await;

    let frame = record.event.read::<DectFrame>().expect("filtered above");
    assert!(frame.has(DectCapability::StandardAuthentication));
    assert!(frame.has(DectCapability::StandardCiphering));
    assert_eq!(frame.security.authentication_supported, Some(true));
    assert_eq!(frame.security.ciphering_supported, Some(true));
    assert_eq!(frame.security.cipher_state, DectCipherState::Clear);
}

#[tokio::test]
async fn broadcast_audio_reaches_stereo_opus_through_virtual_devices() {
    for system in ["DAB+", "DAB", "DVB-S", "DVB-S2"] {
        let dir = TempDir::new().unwrap();
        let engine = engine_for(dir.path());
        let (iq, rate, params) = match system {
            "DAB+" => (
                synth::dab::ensemble(30).expect("a synthetic signal"),
                2048000.0,
                ChannelParams::new(
                    "dab",
                    &DabParams {
                        mode: DabMode::DabPlus,
                        ..DabParams::default()
                    },
                )
                .expect("dab settings"),
            ),
            "DAB" => (
                synth::dab::ensemble(30).expect("a synthetic signal"),
                2048000.0,
                ChannelParams::new(
                    "dab",
                    &DabParams {
                        mode: DabMode::Dab,
                        ..DabParams::default()
                    },
                )
                .expect("dab settings"),
            ),
            "DVB-S" => (
                synth::datv::dvbs(4),
                2000000.0,
                ChannelParams::new(
                    "datv",
                    &DatvParams {
                        symbol_rate: synth::datv::SYMBOL_RATE,
                        code_rate: synth::datv::CODE_RATE,
                        ..DatvParams::default()
                    },
                )
                .expect("datv settings"),
            ),
            "DVB-S2" => (
                synth::datv::dvbs2(4).expect("a synthetic signal"),
                2000000.0,
                ChannelParams::new(
                    "datv",
                    &DatvParams {
                        standard: DatvStandard::DvbS2,
                        symbol_rate: synth::datv::SYMBOL_RATE,
                        ..DatvParams::default()
                    },
                )
                .expect("datv settings"),
            ),
            _ => unreachable!(),
        };
        let mut statuses = engine.subscribe_decoded();
        let device = plant(dir.path(), "broadcast-audio", iq, rate);
        let ds = engine.create_device_set(&device).unwrap();
        let ch = engine
            .add_channel(
                ds,
                0,
                ChannelSettings {
                    frequency_hz: CENTER_HZ,
                    squelch: sdrmm_wire::Squelch::Off,
                    params,
                    blanker: Default::default(),
                    if_filter: Default::default(),
                },
            )
            .unwrap();
        let mut receiver = engine.subscribe_audio(ds, ch).unwrap();
        let mut packets = Vec::new();
        for _ in 0..12 {
            let next = tokio::time::timeout(Duration::from_secs(12), receiver.recv()).await;
            if let Ok(Ok(packet)) = next {
                packets.push(packet);
            } else {
                let mut last = None;
                while let Ok(record) = statuses.try_recv() {
                    last = Some(record.event);
                }
                panic!("{system:?}: audio stalled, last status {last:?}");
            }
        }

        assert!(
            packets.iter().all(|packet| packet.channels == 2),
            "{system:?}"
        );
        let mut decoder = opus::Decoder::new(48000, opus::Channels::Stereo).unwrap();
        let mut channels = vec![Vec::new(), Vec::new()];
        let mut pcm = vec![0.0; 1920];
        for packet in &packets {
            let frames = decoder.decode_float(&packet.opus, &mut pcm, false).unwrap();
            for (index, sample) in pcm[..frames * 2].iter().enumerate() {
                channels[index % 2].push(*sample);
            }
        }
        if system == "DAB+" {
            for (samples, frequency) in channels.iter().zip([700.0, 1300.0]) {
                let power = |frequency: f64| {
                    let sum = samples.iter().enumerate().fold(
                        Complex::new(0.0f64, 0.0),
                        |sum, (i, sample)| {
                            sum + Complex::from_polar(
                                f64::from(*sample),
                                std::f64::consts::TAU * frequency * i as f64 / 48000.0,
                            )
                        },
                    );
                    sum.norm_sqr()
                };
                assert!(power(frequency) > 10.0 * power(2300.0));
            }
        } else {
            common::assert_tone_dominates(&channels);
        }

        engine.remove_device_set(ds).unwrap();
    }
}

#[tokio::test]
async fn dab_pad_slideshow_crosses_the_virtual_receiver_and_decoded_event_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let device = plant(
        dir.path(),
        "dab-slideshow",
        synth::dab::ensemble(30).expect("a synthetic signal"),
        2_048_000.0,
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("dab", &DabParams::default()).expect("dab settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<BroadcastData>,
    )
    .await;
    let data = record
        .event
        .read::<BroadcastData>()
        .expect("a BroadcastData event");
    assert_eq!(data.name, "slide.png");
    assert_eq!(data.media_type, "image/png");
    assert_eq!(
        data.bytes,
        include_bytes!("../../../../fixtures/broadcast_audio/slideshow.png")
    );
}

#[tokio::test]
async fn an_aprs_weather_report_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let frame = AprsModulator::ui_frame(
        "DL1WX-13",
        "APRS",
        &[],
        "!4903.50N/07201.75W_220/004g005t077r000p000P000h50b09900",
    );
    let iq = sdrmm_modem::synth::resample(
        &aprs_burst(frame),
        AprsModulator::rate_hz(),
        NARROW_DEVICE_RATE,
    );
    let device = plant(dir.path(), "aprs_wx", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("aprs", &AprsParams::default()).expect("aprs settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<AprsPacket>()
                .is_some_and(|p| p.weather.is_some())
        },
    )
    .await;
    let packet = record.event.read::<AprsPacket>().expect("filtered above");
    let weather = packet.weather.unwrap();
    assert_eq!(weather.wind_dir_deg, Some(220));
    assert_eq!(weather.humidity_pct, Some(50));
}

#[tokio::test]
async fn an_rs41_radiosonde_survives_the_ddc_and_reports_its_position() {
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 25_000.0;
    let native = synth::radiosonde::transmission(SondeType::Rs41, 6, AUDIO_DEVICE_RATE);
    let mut iq = sdrmm_modem::synth::resample(&native, AUDIO_DEVICE_RATE, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "rs41", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("radiosonde", &RadiosondeParams::default())
                .expect("radiosonde settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<RadiosondeFrame>()
                .is_some_and(|f| f.lat.is_some())
        },
    )
    .await;
    let frame = record
        .event
        .read::<RadiosondeFrame>()
        .expect("filtered above");
    let truth = synth::radiosonde::flight(SondeType::Rs41);
    assert_eq!(frame.sonde, SondeType::Rs41);
    assert_eq!(frame.serial, truth.serial);
    assert!(
        sdrmm_wire::present::EventPayload::present(
            &frame,
            &<RadiosondeFrame as sdrmm_wire::EventContract>::KIND
        )
        .place
        .is_some()
    );
}

#[tokio::test]
async fn a_noaa_apt_pass_reaches_the_decoded_stream() {
    const APT_RATE: f64 = 60_000.0;
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 50_000.0;
    let native = synth::apt::transmission(160, AvhrrChannel::Ch2, AvhrrChannel::Ch4, APT_RATE);
    let mut iq = sdrmm_modem::synth::resample(&native, APT_RATE, NARROW_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    iq.extend(sdrmm_modem::synth::silence(
        (NARROW_DEVICE_RATE * 12.0) as usize,
    ));
    let device = plant(dir.path(), "apt", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("apt", &AptParams::default()).expect("apt settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<AptImage>,
    )
    .await;
    let image = record.event.read::<AptImage>().expect("filtered above");
    assert!(image.lines >= 150, "{} lines", image.lines);
    assert_eq!(image.channel_a, Some(AvhrrChannel::Ch2));
    assert_eq!(image.channel_b, Some(AvhrrChannel::Ch4));
}

#[tokio::test]
async fn a_wefax_chart_reaches_the_decoded_stream() {
    const WEFAX_RATE: f64 = 12_000.0;
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 5_000.0;
    let chart = synth::wefax::bars(WefaxIoc::Ioc576, 60);
    let native = synth::wefax::transmission(WefaxIoc::Ioc576, WefaxLpm::Lpm240, &chart, WEFAX_RATE);
    let mut iq = sdrmm_modem::synth::resample(&native, WEFAX_RATE, AUDIO_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, AUDIO_DEVICE_RATE);
    let device = plant(dir.path(), "wefax", iq, AUDIO_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "wefax",
                &WefaxParams {
                    lpm: WefaxLpm::Lpm240,
                    ..WefaxParams::default()
                },
            )
            .expect("wefax settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<WefaxPicture>,
    )
    .await;
    let picture = record.event.read::<WefaxPicture>().expect("filtered above");
    assert!(picture.complete);
    assert_eq!(picture.lines, 60);
    assert_eq!(picture.width, 1_810);
}

#[tokio::test]
async fn a_meteor_lrpt_pass_reaches_the_decoded_stream() {
    const LRPT_RATE: f64 = 288_000.0;
    const LRPT_DEVICE_RATE: f64 = 576_000.0;
    let dir = TempDir::new().unwrap();
    let engine = accelerated_engine_for(dir.path());
    let offset_hz = 100_000.0;
    let native = synth::lrpt::transmission(LrptMode::Oqpsk72, 4, LRPT_RATE);
    let mut iq = sdrmm_modem::synth::resample(&native, LRPT_RATE, LRPT_DEVICE_RATE);
    sdrmm_modem::synth::shift(&mut iq, offset_hz, LRPT_DEVICE_RATE);
    iq.extend(sdrmm_modem::synth::silence(
        (LRPT_DEVICE_RATE * 4.0) as usize,
    ));
    let device = plant(dir.path(), "lrpt", iq, LRPT_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("lrpt", &LrptParams::default()).expect("lrpt settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<LrptImage>,
    )
    .await;
    let image = record.event.read::<LrptImage>().expect("filtered above");
    assert_eq!(image.width, 1_568);
    assert_eq!(image.lines, 32);
    assert_eq!(image.frames_failed, 0);
    assert_eq!(image.packets_lost, 0);
}

fn drone_pack() -> Vec<RemoteIdMessage> {
    vec![
        RemoteIdMessage::BasicId {
            id_type: UasIdType::SerialNumber,
            ua_type: UaType::Rotorcraft,
            uas_id: "1581F5FJD239C00DW22E".to_owned(),
        },
        RemoteIdMessage::OperatorId {
            id_type: 0,
            operator_id: "DEU12345abcdef".to_owned(),
        },
    ]
}

#[tokio::test]
async fn a_long_range_remote_id_pack_survives_the_ddc() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let center_hz = 2_424_000_000.0;
    let channel_hz = 2_420_000_000.0;
    let pdu = synth::remote_id::aux_adv_pdu([0xC6, 1, 2, 3, 4, 5], 3, &drone_pack());
    let mut iq = sdrmm_modem::ble::transmit::rf_packet(
        &pdu,
        9,
        synth::remote_id::BlePhy::CodedS8,
        HACKRF_DEVICE_RATE,
    );
    sdrmm_modem::synth::scale(&mut iq, 0.3);
    sdrmm_modem::synth::shift(&mut iq, channel_hz - center_hz, HACKRF_DEVICE_RATE);
    let mut padded = sdrmm_modem::synth::silence(20_000);
    padded.append(&mut iq);
    let device = plant_at(
        dir.path(),
        "remote_id_ble",
        padded,
        HACKRF_DEVICE_RATE,
        center_hz,
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: channel_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("remote_id", &RemoteIdParams::default())
                .expect("remote_id settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<RemoteIdFrame>,
    )
    .await;
    let frame = record
        .event
        .read::<RemoteIdFrame>()
        .expect("filtered above");
    assert_eq!(frame.transport, RemoteIdTransport::BluetoothExtended);
    assert_eq!(frame.channel, Some(8));
    assert_eq!(frame.messages, drone_pack());
}

#[tokio::test]
async fn a_remote_id_wifi_beacon_reaches_the_decoded_stream() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let channel_hz = 2_437_000_000.0;
    let pack = synth::remote_id::encode::pack(&drone_pack());
    let beacon = synth::remote_id::build::beacon([0x60, 0x60, 0x1F, 1, 2, 3], "RID", 9, &pack);
    let mut iq = synth::remote_id::dsss(&beacon, synth::remote_id::WifiPhy::Dsss1m, false).unwrap();
    sdrmm_modem::synth::scale(&mut iq, 0.3);
    let mut padded = sdrmm_modem::synth::silence(20_000);
    padded.append(&mut iq);
    let device = plant_at(
        dir.path(),
        "remote_id_wifi",
        padded,
        HACKRF_DEVICE_RATE,
        channel_hz,
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: channel_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "remote_id",
                &RemoteIdParams {
                    link: RemoteIdLink::Wifi,
                    ..RemoteIdParams::default()
                },
            )
            .expect("remote_id settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<RemoteIdFrame>,
    )
    .await;
    let frame = record
        .event
        .read::<RemoteIdFrame>()
        .expect("filtered above");
    assert_eq!(frame.transport, RemoteIdTransport::WifiBeacon);
    assert_eq!(frame.channel, Some(6));
    assert_eq!(frame.uas_id.as_deref(), Some("1581F5FJD239C00DW22E"));
}

#[tokio::test]
async fn an_ocusync_drone_id_survives_resampling_from_a_faster_radio() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let channel_hz = 2_429_500_000.0;
    let center_hz = channel_hz - 3_000_000.0;
    let mut scene = synth::remote_id::ocusync_scene().unwrap();
    sdrmm_modem::synth::scale(&mut scene, 0.3);
    let mut iq = Vec::new();
    sdrmm_dsp::Ddc::new(
        RemoteIdLink::OcuSync.input_rate_hz(),
        HACKRF_DEVICE_RATE,
        0.0,
    )
    .unwrap()
    .process(&scene, &mut iq);
    sdrmm_modem::synth::shift(&mut iq, channel_hz - center_hz, HACKRF_DEVICE_RATE);
    let device = plant_at(
        dir.path(),
        "remote_id_ocusync",
        iq,
        HACKRF_DEVICE_RATE,
        center_hz,
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: channel_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "remote_id",
                &RemoteIdParams {
                    link: RemoteIdLink::OcuSync,
                    ..RemoteIdParams::default()
                },
            )
            .expect("remote_id settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<RemoteIdFrame>()
                .is_some_and(|frame| frame.uas_id.is_some())
        },
    )
    .await;
    let frame = record
        .event
        .read::<RemoteIdFrame>()
        .expect("filtered above");
    assert_eq!(frame.transport, RemoteIdTransport::OcuSync);
    assert_eq!(frame.uas_id.as_deref(), Some("SDRMMDEMO00001"));
}

#[tokio::test]
async fn a_ble_beacon_survives_the_ddc() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let center_hz = 2_430_000_000.0;
    let channel_hz = 2_426_000_000.0;
    let mut iq = synth::ble::scene(HACKRF_DEVICE_RATE);
    sdrmm_modem::synth::scale(&mut iq, 0.3);
    sdrmm_modem::synth::shift(&mut iq, channel_hz - center_hz, HACKRF_DEVICE_RATE);
    let device = plant_at(dir.path(), "ble", iq, HACKRF_DEVICE_RATE, center_hz);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: channel_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ble", &BleParams::default()).expect("ble settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<BleAdvert>()
                .is_some_and(|advert| matches!(advert.beacon, Some(BleBeacon::Ibeacon { .. })))
        },
    )
    .await;
    let advert = record.event.read::<BleAdvert>().expect("filtered above");
    assert_eq!(advert.channel, Some(38));
    assert!(matches!(
        advert.beacon,
        Some(BleBeacon::Ibeacon {
            major: 7,
            minor: 300,
            ..
        })
    ));
}

#[tokio::test]
async fn the_2_4_ghz_survey_reports_each_second() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let channel_hz = 2_437_000_000.0;
    let scene = synth::ism_survey::scene();
    let mut iq = Vec::with_capacity(scene.len() * 11);
    for _ in 0..11 {
        iq.extend_from_slice(&scene);
    }
    sdrmm_modem::synth::add_noise(&mut iq, 9, 0.01);
    let device = plant_at(dir.path(), "ism", iq, HACKRF_DEVICE_RATE, channel_hz);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: channel_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("ism_survey", &IsmSurveyParams::default())
                .expect("ism_survey settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<IsmSurveyReport>,
    )
    .await;
    let report = record
        .event
        .read::<IsmSurveyReport>()
        .expect("filtered above");
    let kinds: Vec<IsmKind> = report.kinds.iter().map(|load| load.kind).collect();
    for kind in [
        IsmKind::Wifi,
        IsmKind::Bluetooth,
        IsmKind::Ieee802154,
        IsmKind::MicrowaveOven,
    ] {
        assert!(kinds.contains(&kind), "{kind:?} missing from {report:?}");
    }
}

#[tokio::test]
async fn a_wmbus_meter_beside_the_centre_survives_the_ddc() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let rate = 1_200_000.0;
    let center_hz = 868_625_000.0;
    let mut iq = synth::wmbus::telegram(
        WmbusMode::T,
        WmbusFormat::A,
        &synth::wmbus::WATER_METER,
        rate,
    );
    sdrmm_modem::synth::shift(&mut iq, WMBUS_T_C_HZ - center_hz, rate);
    sdrmm_modem::synth::add_noise(&mut iq, 5, 0.05);
    let device = plant_at(dir.path(), "wmbus", iq, rate, center_hz);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: WMBUS_T_C_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("wmbus", &WmbusParams::default()).expect("wmbus settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<WmbusMessage>,
    )
    .await;
    let message = record.event.read::<WmbusMessage>().expect("filtered above");
    assert_eq!(message.station(), "SEN 33225544");
    assert_eq!(message.summary(), "Water SEN 33225544 · Volume 123.529 m³");
}

#[tokio::test]
async fn per_frames_survive_the_ddc_and_are_counted() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let offset_hz = 25_000.0;
    let params = PerParams::default();
    let mut iq = sdrmm_modem::synth::silence((0.2 * NARROW_DEVICE_RATE) as usize);
    iq.extend(synth::per::frames(&params, 0..50, NARROW_DEVICE_RATE));
    sdrmm_modem::synth::shift(&mut iq, offset_hz, NARROW_DEVICE_RATE);
    let device = plant(dir.path(), "per", iq, NARROW_DEVICE_RATE);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ + offset_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("per", &params).expect("per settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<PerReport>()
                .is_some_and(|report| report.restarts > 0)
        },
    )
    .await;
    let report = record.event.read::<PerReport>().expect("filtered above");
    assert!(report.received > 50, "{report:?}");
    assert_eq!(report.missed, 0, "{report:?}");
    assert_eq!(report.errored, 0, "{report:?}");
}

#[tokio::test]
async fn a_switched_noise_source_reads_a_noise_figure_end_to_end() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let rate = 500_000.0;
    let device = plant(
        dir.path(),
        "noise_figure",
        synth::noise_figure::switched(10.0, 1.5, rate),
        rate,
    );
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: CENTER_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("noise_figure", &NoiseFigureParams::default())
                .expect("noise_figure settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        |event| {
            event
                .read::<NoiseFigureReport>()
                .is_some_and(|report| report.nf_db.is_some())
        },
    )
    .await;
    let report = record
        .event
        .read::<NoiseFigureReport>()
        .expect("filtered above");
    assert!(
        report.y_db.is_some_and(|y| (y - 10.0).abs() < 0.3),
        "{report:?}"
    );
}

#[tokio::test]
async fn vlf_stations_reach_the_sid_monitor() {
    let dir = TempDir::new().unwrap();
    let engine = engine_for(dir.path());
    let centre_hz = 30_000.0;
    let iq = synth::sid::carriers(&[(23_400.0, 0.1)], centre_hz, 3.0, AUDIO_DEVICE_RATE, 11);
    let device = plant_at(dir.path(), "sid", iq, AUDIO_DEVICE_RATE, centre_hz);
    let record = decode_first(
        &engine,
        &device,
        ChannelSettings {
            frequency_hz: centre_hz,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "sid",
                &SidParams {
                    report_s: 1,
                    ..SidParams::default()
                },
            )
            .expect("sid settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        },
        sdrmm_wire::DecoderEvent::is::<SidReport>,
    )
    .await;
    let report = record.event.read::<SidReport>().expect("filtered above");
    let dho = report
        .stations
        .iter()
        .find(|station| station.call == "DHO38")
        .expect("DHO38 in view");
    assert!(dho.snr_db > 20.0, "{report:?}");
}
