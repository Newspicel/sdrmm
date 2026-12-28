use crate::remote_id::DroneIdKey;
use crate::remote_id::HeightReference;
use crate::remote_id::RemoteIdFrame;
use crate::remote_id::RemoteIdLink;
use crate::remote_id::RemoteIdLocation;
use crate::remote_id::RemoteIdMessage;
use crate::remote_id::RemoteIdParams;
use crate::remote_id::RemoteIdPhy;
use crate::remote_id::RemoteIdTransport;
use crate::remote_id::UaStatus;
use crate::remote_id::UaType;
use crate::remote_id::UasIdType;
use num_complex::Complex;
use sdrmm_decoder::NativeChannel;
use sdrmm_wire::{ChannelParams, ChannelSettings};

use super::{RemoteIdChannel, input_rate};
use crate::synth::remote_id::{self as tx, BlePhy, WifiPhy};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, channel_filter};
use sdrmm_decoder_test_support::{complex_noise, settings};
use sdrmm_modem::wifi::Grid;

const ADDRESS: [u8; 6] = [0xC2, 0x11, 0x22, 0x33, 0x44, 0x55];
const WIFI_ADDRESS: [u8; 6] = [0x60, 0x60, 0x1F, 0x12, 0x34, 0x56];
const CHANNEL_37_HZ: f64 = 2_402e6;
const CHANNEL_38_HZ: f64 = 2_426e6;
const DATA_8_HZ: f64 = 2_420e6;
const WIFI_6_HZ: f64 = 2_437e6;

pub(crate) fn decode(
    link: RemoteIdLink,
    frequency_hz: f64,
    iq: &[Complex<f32>],
) -> Vec<RemoteIdFrame> {
    run(link, frequency_hz, iq).0
}

fn run(link: RemoteIdLink, frequency_hz: f64, iq: &[Complex<f32>]) -> (Vec<RemoteIdFrame>, u32) {
    decode_with(link, frequency_hz, iq, Vec::new())
}

pub(crate) fn decode_with(
    link: RemoteIdLink,
    frequency_hz: f64,
    iq: &[Complex<f32>],
    keys: Vec<DroneIdKey>,
) -> (Vec<RemoteIdFrame>, u32) {
    let params = RemoteIdParams { link, keys };
    let channel_params = ChannelParams::new("remote_id", &params).expect("remote_id settings");
    let ctx = ChannelCtx::at(input_rate(&params));
    let tuned = ChannelSettings {
        frequency_hz,
        ..settings(channel_params.clone())
    };
    let mut channel =
        sdrmm_decoder_test_support::Tallied::new(RemoteIdChannel::new(ctx, tuned).expect("builds"));
    let mut filter = channel_filter(&channel_params).expect("filter");
    let mut filtered = Vec::new();
    let mut out = ChannelOutputs::default();
    let mut found = Vec::new();
    for block in iq.chunks(8_192) {
        filter.process(block, &mut filtered);
        out.reset();
        channel.process(&filtered, &mut out);
        found.extend(
            out.events
                .drain(..)
                .filter_map(|event| event.read::<RemoteIdFrame>()),
        );
    }
    (found, channel.losses().rejected())
}

fn location() -> RemoteIdLocation {
    RemoteIdLocation {
        status: UaStatus::Airborne,
        lat: Some(52.520_008_1),
        lon: Some(13.404_954_3),
        track_deg: Some(93.0),
        speed_mps: Some(8.5),
        vertical_speed_mps: Some(1.0),
        pressure_altitude_m: Some(102.5),
        geodetic_altitude_m: Some(140.0),
        height_m: Some(87.0),
        height_reference: HeightReference::Takeoff,
        horizontal_accuracy_m: Some(3.0),
        vertical_accuracy_m: Some(10.0),
        pressure_accuracy_m: None,
        speed_accuracy_mps: Some(1.0),
        seconds_after_hour: Some(2_017.3),
        timestamp_accuracy_s: Some(0.1),
    }
}

fn basic_id() -> RemoteIdMessage {
    RemoteIdMessage::BasicId {
        id_type: UasIdType::SerialNumber,
        ua_type: UaType::Rotorcraft,
        uas_id: "1581F5FJD239C00DW22E".to_owned(),
    }
}

fn pack() -> Vec<RemoteIdMessage> {
    vec![
        basic_id(),
        RemoteIdMessage::Location(location()),
        RemoteIdMessage::SelfId {
            description_type: 0,
            text: "Bridge inspection".to_owned(),
        },
        RemoteIdMessage::OperatorId {
            id_type: 0,
            operator_id: "DEU12345abcdef".to_owned(),
        },
    ]
}

fn on_air(
    mut signal: Vec<Complex<f32>>,
    rate: f64,
    offset_hz: f64,
    noise: f32,
) -> Vec<Complex<f32>> {
    let gap = (300e-6 * rate) as usize;
    let mut iq = sdrmm_modem::synth::silence(gap);
    sdrmm_modem::synth::scale(&mut signal, 0.3);
    iq.append(&mut signal);
    iq.extend(sdrmm_modem::synth::silence(gap));
    sdrmm_modem::synth::shift(&mut iq, offset_hz, rate);
    sdrmm_modem::synth::add_noise(&mut iq, 7, noise);
    iq
}

#[test]
fn a_legacy_bluetooth_location_carries_the_remembered_id() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    let mut iq = Vec::new();
    for (counter, message) in [basic_id(), RemoteIdMessage::Location(location())]
        .iter()
        .enumerate()
    {
        let pdu = tx::legacy_pdu(ADDRESS, counter as u8, message);
        iq.extend(on_air(
            sdrmm_modem::ble::transmit::rf_packet(&pdu, 0, BlePhy::Le1m, rate),
            rate,
            40e3,
            0.05,
        ));
    }
    let frames = decode(RemoteIdLink::Bluetooth, CHANNEL_37_HZ, &iq);
    assert_eq!(frames.len(), 2, "{frames:?}");
    let last = &frames[1];
    assert_eq!(last.transport, RemoteIdTransport::BluetoothLegacy);
    assert_eq!(last.phy, RemoteIdPhy::Le1m);
    assert_eq!(last.address, "C2:11:22:33:44:55");
    assert_eq!(last.channel, Some(37));
    assert_eq!(last.counter, Some(1));
    assert_eq!(last.uas_id.as_deref(), Some("1581F5FJD239C00DW22E"));
    assert_eq!(last.messages, vec![RemoteIdMessage::Location(location())]);
    assert_eq!(last.position(), Some((52.520_008_1, 13.404_954_3)));
}

fn try_channel(link: RemoteIdLink, frequency_hz: f64) -> Result<RemoteIdChannel, ChannelError> {
    let params = RemoteIdParams {
        link,
        ..RemoteIdParams::default()
    };
    let ctx = ChannelCtx::at(input_rate(&params));
    RemoteIdChannel::new(
        ctx,
        ChannelSettings {
            frequency_hz,
            ..settings(ChannelParams::of(&params).expect("settings"))
        },
    )
}

#[test]
fn the_scope_reads_a_bluetooth_pack_as_two_tight_levels() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    let pdu = tx::legacy_pdu(ADDRESS, 0, &basic_id());
    let iq = on_air(
        sdrmm_modem::ble::transmit::rf_packet(&pdu, 0, BlePhy::Le1m, rate),
        rate,
        40e3,
        0.01,
    );
    let params = RemoteIdParams {
        link: RemoteIdLink::Bluetooth,
        ..RemoteIdParams::default()
    };
    let channel_params = ChannelParams::new("remote_id", &params).expect("remote_id settings");
    let tuned = ChannelSettings {
        frequency_hz: CHANNEL_37_HZ,
        ..settings(channel_params.clone())
    };
    let mut channel = RemoteIdChannel::new(ChannelCtx::at(rate), tuned).expect("builds");
    let mut filtered = Vec::new();
    channel_filter(&channel_params)
        .expect("filter")
        .process(&iq, &mut filtered);
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    channel.process(&filtered, &mut out);
    let tap = &out.symbols;
    assert_eq!(out.events.len(), 1);
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
    assert_eq!(tap.reference.len(), 2);
    assert_eq!(tap.symbols.len(), (pdu.len() + 3) * 8);
    assert_eq!(tap.symbol_rate, sdrmm_modem::ble::SYMBOL_RATE_HZ);
    assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    assert!(
        (tap.freq_error_hz - 40e3).abs() < 5e3,
        "{} Hz",
        tap.freq_error_hz
    );
}

#[test]
fn a_bluetooth_channel_off_the_grid_is_refused() {
    for hz in [145e6, 2_401e6, 2_482e6] {
        assert!(matches!(
            try_channel(RemoteIdLink::Bluetooth, hz),
            Err(ChannelError::InvalidSettings(_))
        ));
    }
    assert!(try_channel(RemoteIdLink::Bluetooth, DATA_8_HZ).is_ok());
}

#[test]
fn long_range_packs_decode_on_a_data_channel_at_both_coding_rates() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    for (phy, wire) in [
        (BlePhy::CodedS8, RemoteIdPhy::LeCodedS8),
        (BlePhy::CodedS2, RemoteIdPhy::LeCodedS2),
    ] {
        let pdu = tx::aux_adv_pdu(ADDRESS, 9, &pack());
        let iq = on_air(
            sdrmm_modem::ble::transmit::rf_packet(&pdu, 9, phy, rate),
            rate,
            -60e3,
            0.1,
        );
        let frames = decode(RemoteIdLink::Bluetooth, DATA_8_HZ, &iq);
        assert_eq!(frames.len(), 1, "{phy:?} {frames:?}");
        assert_eq!(frames[0].transport, RemoteIdTransport::BluetoothExtended);
        assert_eq!(frames[0].phy, wire);
        assert_eq!(frames[0].channel, Some(8));
        assert_eq!(frames[0].messages, pack());
    }
}

#[test]
fn the_scope_reads_a_long_range_pack_as_its_coded_bits() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    let pdu = tx::aux_adv_pdu(ADDRESS, 9, &pack());
    let iq = on_air(
        sdrmm_modem::ble::transmit::rf_packet(&pdu, 9, BlePhy::CodedS8, rate),
        rate,
        -60e3,
        0.01,
    );
    let (frames, tap) = scope(RemoteIdLink::Bluetooth, DATA_8_HZ, &iq);
    assert_eq!(frames, 1);
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
    assert_eq!(tap.reference.len(), 2);
    assert_eq!(tap.symbols.len(), 2 * ((pdu.len() + 3) * 8 + 3));
    assert_eq!(tap.symbol_rate, BlePhy::CodedS8.soft_rate_hz());
    assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    assert!(
        (tap.freq_error_hz + 60e3).abs() < 5e3,
        "{} Hz",
        tap.freq_error_hz
    );
}

/// The frames heard and the scope's last fill, as a watched channel sees them.
fn scope(
    link: RemoteIdLink,
    frequency_hz: f64,
    iq: &[Complex<f32>],
) -> (usize, sdrmm_decoder::SymbolTap) {
    let params = RemoteIdParams {
        link,
        ..RemoteIdParams::default()
    };
    let channel_params = ChannelParams::new("remote_id", &params).expect("remote_id settings");
    let tuned = ChannelSettings {
        frequency_hz,
        ..settings(channel_params.clone())
    };
    let ctx = ChannelCtx::at(input_rate(&params));
    let mut channel = RemoteIdChannel::new(ctx, tuned).expect("builds");
    let mut filtered = Vec::new();
    channel_filter(&channel_params)
        .expect("filter")
        .process(iq, &mut filtered);
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    channel.process(&filtered, &mut out);
    (out.events.len(), out.symbols)
}

#[test]
fn a_primary_channel_pointer_carries_no_pack() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    let pdu = tx::ext_adv_pdu(8, BlePhy::CodedS8);
    let iq = on_air(
        sdrmm_modem::ble::transmit::rf_packet(&pdu, 12, BlePhy::CodedS8, rate),
        rate,
        0.0,
        0.05,
    );
    assert!(decode(RemoteIdLink::Bluetooth, CHANNEL_38_HZ, &iq).is_empty());
}

#[test]
fn a_twenty_megahertz_window_hears_every_bluetooth_channel_in_it() {
    let rate = RemoteIdLink::BluetoothBand.input_rate_hz();
    let mut first = sdrmm_modem::ble::transmit::rf_packet(
        &tx::legacy_pdu(ADDRESS, 1, &basic_id()),
        12,
        BlePhy::Le1m,
        rate,
    );
    let mut second = sdrmm_modem::ble::transmit::rf_packet(
        &tx::aux_adv_pdu([0xD0, 1, 2, 3, 4, 5], 2, &pack()),
        9,
        BlePhy::CodedS8,
        rate,
    );
    sdrmm_modem::synth::shift(&mut second, DATA_8_HZ - CHANNEL_38_HZ, rate);
    first.resize(second.len(), Complex::new(0.0, 0.0));
    let mixed: Vec<Complex<f32>> = first.iter().zip(&second).map(|(a, b)| a + b).collect();
    let frames = decode(
        RemoteIdLink::BluetoothBand,
        CHANNEL_38_HZ,
        &on_air(mixed, rate, 0.0, 0.05),
    );
    let mut channels: Vec<Option<u8>> = frames.iter().map(|frame| frame.channel).collect();
    channels.sort_unstable();
    assert_eq!(channels, vec![Some(8), Some(38)], "{frames:?}");
}

#[test]
fn other_bluetooth_adverts_are_ignored() {
    let rate = RemoteIdLink::Bluetooth.input_rate_hz();
    let mut pdu = vec![0x42, 20];
    pdu.extend(ADDRESS);
    pdu.extend([13, 0xFF, 0x4C, 0x00, 0x02, 0x15, 1, 2, 3, 4, 5, 6, 7, 8]);
    let iq = on_air(
        sdrmm_modem::ble::transmit::rf_packet(&pdu, 39, BlePhy::Le1m, rate),
        rate,
        0.0,
        0.05,
    );
    assert!(decode(RemoteIdLink::Bluetooth, 2_480e6, &iq).is_empty());
}

fn wifi(phy: WifiPhy, short_preamble: bool, mpdu: &[u8]) -> Vec<Complex<f32>> {
    let signal = match phy {
        WifiPhy::Ofdm { mbps } => tx::ofdm(mpdu, mbps),
        _ => tx::dsss(mpdu, phy, short_preamble).unwrap(),
    };
    on_air(signal, RemoteIdLink::Wifi.input_rate_hz(), 35e3, 0.02)
}

#[test]
fn wifi_beacons_decode_at_every_rate() {
    let beacon = tx::build::beacon(
        WIFI_ADDRESS,
        "RID-1581F5FJD",
        17,
        &tx::encode::pack(&pack()),
    );
    let rates = [
        (WifiPhy::Dsss1m, false, RemoteIdPhy::Dsss1m),
        (WifiPhy::Dsss2m, true, RemoteIdPhy::Dsss2m),
        (WifiPhy::Cck5m5, false, RemoteIdPhy::Cck5m5),
        (WifiPhy::Cck11m, true, RemoteIdPhy::Cck11m),
    ]
    .into_iter()
    .chain(
        [6, 9, 12, 18, 24, 36, 48, 54]
            .map(|mbps| (WifiPhy::Ofdm { mbps }, false, RemoteIdPhy::Ofdm)),
    );
    for (phy, short_preamble, wire) in rates {
        let frames = decode(
            RemoteIdLink::Wifi,
            WIFI_6_HZ,
            &wifi(phy, short_preamble, &beacon),
        );
        assert_eq!(frames.len(), 1, "{phy:?}");
        let frame = &frames[0];
        assert_eq!(frame.transport, RemoteIdTransport::WifiBeacon);
        assert_eq!(frame.address, "60:60:1F:12:34:56");
        assert_eq!(frame.ssid.as_deref(), Some("RID-1581F5FJD"));
        assert_eq!(frame.channel, Some(6));
        assert_eq!(frame.counter, Some(17));
        assert_eq!(frame.messages, pack(), "{phy:?}");
        assert_eq!(frame.phy, wire);
    }
}

#[test]
fn the_scope_reads_wifi_beacons_on_their_own_grid() {
    use sdrmm_wire::SymbolPlane::{Carriers, Complex};
    let beacon = tx::build::beacon(
        WIFI_ADDRESS,
        "RID-1581F5FJD",
        17,
        &tx::encode::pack(&pack()),
    );
    for (phy, grid, rate_hz, plane) in [
        (WifiPhy::Dsss1m, Grid::Bpsk, 1e6, Complex),
        (WifiPhy::Ofdm { mbps: 6 }, Grid::Bpsk, 12e6, Carriers),
        (WifiPhy::Ofdm { mbps: 12 }, Grid::Qpsk, 12e6, Carriers),
    ] {
        let iq = wifi(phy, false, &beacon);
        let (frames, tap) = scope(RemoteIdLink::Wifi, WIFI_6_HZ, &iq);
        assert_eq!(frames, 1, "{phy:?}");
        let table = grid.table().expect("table");
        assert_eq!(tap.plane, Some(plane), "{phy:?}");
        assert_eq!(tap.reference.len(), table.len() * 2, "{phy:?}");
        assert_eq!(tap.symbol_rate, rate_hz, "{phy:?}");
        assert!(!tap.symbols.is_empty(), "{phy:?}");
        assert!(tap.evm < 0.2, "{phy:?} EVM {}", tap.evm);
        assert!(
            (tap.freq_error_hz - 35e3).abs() < 5e3,
            "{phy:?} at {} Hz",
            tap.freq_error_hz
        );
    }
}

#[test]
fn nan_service_discovery_frames_decode() {
    let frame = tx::build::nan(WIFI_ADDRESS, 4, &tx::encode::pack(&pack()));
    let frames = decode(
        RemoteIdLink::Wifi,
        WIFI_6_HZ,
        &wifi(WifiPhy::Ofdm { mbps: 6 }, false, &frame),
    );
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].transport, RemoteIdTransport::WifiNan);
    assert_eq!(frames[0].counter, Some(4));
    assert_eq!(frames[0].messages, pack());
}

#[test]
fn broken_frames_alone_are_counted_without_a_good_one() {
    let mut beacon = tx::build::beacon(WIFI_ADDRESS, "RID", 1, &tx::encode::pack(&pack()));
    let last = beacon.len() - 1;
    beacon[last] ^= 0x55;
    let mut iq = wifi(WifiPhy::Ofdm { mbps: 12 }, false, &beacon);
    iq.extend(wifi(WifiPhy::Ofdm { mbps: 12 }, false, &beacon));
    let (frames, rejected) = run(RemoteIdLink::Wifi, WIFI_6_HZ, &iq);
    assert!(frames.is_empty(), "{frames:?}");
    assert_eq!(rejected, 2);
}

#[test]
fn noise_alone_rejects_nothing() {
    for (link, frequency_hz) in [
        (RemoteIdLink::Wifi, WIFI_6_HZ),
        (RemoteIdLink::Bluetooth, CHANNEL_37_HZ),
        (RemoteIdLink::BluetoothBand, CHANNEL_38_HZ),
    ] {
        let noise = complex_noise(7, 0.3, 2_000_000);
        let (frames, rejected) = run(link, frequency_hz, &noise);
        assert!(frames.is_empty(), "{link:?}");
        assert_eq!(rejected, 0, "{link:?}");
    }
}

#[test]
fn the_signal_generator_scenes_decode() {
    let bluetooth = decode(
        RemoteIdLink::Bluetooth,
        CHANNEL_37_HZ,
        &tx::bluetooth_scene(RemoteIdLink::Bluetooth.input_rate_hz()),
    );
    assert_eq!(bluetooth.len(), 5, "{bluetooth:?}");
    assert!(
        bluetooth
            .iter()
            .all(|frame| frame.uas_id.as_deref() == Some("1581F5FJD239C00DW22E"))
    );
    let wifi = decode(RemoteIdLink::Wifi, 145e6, &tx::wifi_scene().unwrap());
    let transports: Vec<RemoteIdTransport> = wifi.iter().map(|frame| frame.transport).collect();
    assert_eq!(
        transports,
        [RemoteIdTransport::WifiBeacon, RemoteIdTransport::WifiNan]
    );
    for frame in &wifi {
        assert_eq!(frame.messages, tx::demo_drone());
    }
}

mod air;
