use sdrmm_crypto::Sm2PrivateKey;
use sdrmm_modem::ocusync::{
    Frame, PAYLOAD_BYTES, Receiver, Sink,
    transmit::{Layout, burst},
};

use super::{
    build::{Flight, flight, handover, purpose, sealed, slot},
    packet::{self, Packet},
};
use crate::remote_id::{
    DroneIdKey, DroneIdSeal, RemoteIdFrame, RemoteIdLink, RemoteIdMessage, RemoteIdTransport,
    UaStatus, ble::tests::bytes, tests::decode_with,
};

const CENTRE_HZ: f64 = 2_429.5e6;
const SESSION_KEY: [u8; 16] = [0x5A; 16];
/// A block a DJI drone really sent, from the public v3 specification's tests.
const OFF_AIR: &str = "8710494e4650fcf6ec7263c310cc5f7061ed6d0052b180e7d2a20fe67a1bf117\
                       2ae25d1f6c4e557044d2b2bd9669c48f46ec91f21207670fddef5602c79ce7b4\
                       ff0dec18d18d1b0215f8e79617f42a2f238ac2d835d6d711d87f1965890402cb\
                       dc02009a4c2d95f28192bdf4848080c11f5c7574f1f279d08d47136300f0a818\
                       775a2000586480e3195700000000000000000000000000000000000000000000\
                       000000000000000000ac18bbd3";

const DRONE: Flight<'static> = Flight {
    serial: "1581F5FJD239C0",
    drone: (52.52, 13.405),
    pilot: (52.51, 13.4),
    home: (52.511, 13.401),
    altitude_m: 120,
    height_dm: 455,
    velocity_cms: [300, -400, 50],
    yaw_cdeg: -9_000,
    time_ms: 1_791_460_800_123,
    product: 58,
    identity: "1234567890",
};

fn receiver_key() -> Sm2PrivateKey {
    Sm2PrivateKey::new([0x21; 32]).unwrap()
}

fn keys(key: &[u8]) -> Vec<DroneIdKey> {
    vec![DroneIdKey {
        key: sdrmm_crypto::hex_string(key),
    }]
}

fn heard(contents: &[Vec<u8>], keys: Vec<DroneIdKey>) -> Vec<RemoteIdFrame> {
    let mut iq = sdrmm_modem::synth::silence(4_000);
    for content in contents {
        iq.extend(burst(&slot(content), Layout::Eight));
        iq.extend(sdrmm_modem::synth::silence(16_000));
    }
    sdrmm_modem::synth::scale(&mut iq, 0.3);
    sdrmm_modem::synth::add_noise(&mut iq, 11, 0.03);
    let (frames, rejected) = decode_with(RemoteIdLink::OcuSync, CENTRE_HZ, &iq, keys);
    assert_eq!(rejected, 0);
    frames
}

fn assert_flight(frame: &RemoteIdFrame) {
    assert_eq!(frame.uas_id.as_deref(), Some(DRONE.serial));
    let location = frame.location().unwrap();
    assert_eq!(location.status, UaStatus::Airborne);
    assert!((location.lat.unwrap() - DRONE.drone.0).abs() < 1e-5);
    assert!((location.lon.unwrap() - DRONE.drone.1).abs() < 1e-5);
    assert_eq!(location.height_m, Some(45.5));
    assert_eq!(location.speed_mps, Some(5.0));
    let system = frame.system().unwrap();
    assert!((system.operator_lat.unwrap() - DRONE.pilot.0).abs() < 1e-5);
    assert_eq!(system.timestamp, Some(1_791_460_800));
    let dji = frame.dji.as_ref().unwrap();
    assert_eq!(dji.model.as_deref(), Some("Mavic Air 2"));
    assert!((dji.home_lon.unwrap() - DRONE.home.1).abs() < 1e-5);
    assert_eq!(dji.frequency_hz, Some(CENTRE_HZ));
}

#[test]
fn a_drone_in_the_clear_gives_its_flight_and_purpose() {
    let frames = heard(
        &[flight(7, &DRONE), purpose(DRONE.serial, "Roof survey")],
        Vec::new(),
    );
    let [first, second] = &frames[..] else {
        panic!("{frames:?}");
    };
    assert_eq!(first.transport, RemoteIdTransport::OcuSync);
    assert_flight(first);
    assert_eq!(first.dji.as_ref().unwrap().seal, None);
    assert_eq!(second.uas_id.as_deref(), Some(DRONE.serial));
    assert!(second.messages.contains(&RemoteIdMessage::SelfId {
        description_type: 0,
        text: "Roof survey".to_owned(),
    }));
}

#[test]
fn an_encrypted_drone_shows_without_a_key_and_opens_with_its_session_key() {
    let content = [sealed(&SESSION_KEY, [1; 8], &flight(7, &DRONE)).unwrap()];
    let locked = heard(&content, keys(&[0x11; 16]));
    assert_eq!(locked.len(), 1);
    assert_eq!(locked[0].uas_id, None);
    assert_eq!(locked[0].address.len(), 8);
    assert!(locked[0].messages.is_empty());
    assert_eq!(
        locked[0].dji.as_ref().unwrap().seal,
        Some(DroneIdSeal::Locked)
    );
    let opened = heard(&content, keys(&SESSION_KEY));
    assert_flight(&opened[0]);
    assert_eq!(
        opened[0].dji.as_ref().unwrap().seal,
        Some(DroneIdSeal::Opened)
    );
    assert_eq!(opened[0].address, locked[0].address);
}

#[test]
fn a_private_key_unwraps_the_session_key_for_what_follows() {
    let receiver = receiver_key().public_key().unwrap();
    let one_time = Sm2PrivateKey::new([0x43; 32]).unwrap();
    let contents = [
        handover(&SESSION_KEY, &receiver, &one_time, [2; 8], &DRONE).unwrap(),
        sealed(&SESSION_KEY, [3; 8], &flight(8, &DRONE)).unwrap(),
    ];
    let frames = heard(&contents, keys(&[0x21; 32]));
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].uas_id.as_deref(), Some(DRONE.serial));
    assert!((frames[0].position().unwrap().0 - DRONE.drone.0).abs() < 1e-5);
    assert_flight(&frames[1]);
    let locked = heard(&contents, Vec::new());
    assert!(locked.iter().all(|frame| frame.uas_id.is_none()));
}

#[test]
fn an_off_air_encrypted_packet_names_its_session() {
    let block: [u8; PAYLOAD_BYTES] = *bytes(OFF_AIR).first_chunk().unwrap();
    let Some(Packet::Sealed(found)) = packet::read(&block) else {
        panic!("no encrypted packet");
    };
    assert_eq!(found.kind, 0x10);
    assert_eq!(found.session, [0xFC, 0xF6, 0xEC, 0x72]);
    assert_eq!(found.data.len(), 109);
    let mut broken = block;
    broken[40] ^= 4;
    assert_eq!(packet::read(&broken), None);
}

#[test]
fn a_key_of_the_wrong_length_is_refused() {
    let mut held = super::Keys::default();
    assert!(held.set(&keys(&[1; 15])).is_err());
    assert!(held.set(&keys(&[0; 32])).is_err());
    assert!(held.set(&[DroneIdKey::default()]).is_ok());
}

#[derive(Default)]
struct Offsets(Vec<f64>);

impl Sink for Offsets {
    fn frame(&mut self, frame: Frame<'_>) {
        self.0.push(frame.offset_hz);
    }
}

fn off_air(data: &[u8]) -> Vec<RemoteIdFrame> {
    let mut iq = sdrmm_decoder_test_support::cf32_le(data);
    iq.extend(sdrmm_modem::synth::silence(16_000));
    let mut offsets = Offsets::default();
    let mut receiver = Receiver::new();
    receiver.process(&iq, &mut offsets);
    assert_eq!(receiver.rejected(), 0);
    let (frames, rejected) = decode_with(RemoteIdLink::OcuSync, CENTRE_HZ, &iq, Vec::new());
    assert_eq!(rejected, 0);
    assert_eq!(frames.len(), offsets.0.len());
    frames
}

#[test]
fn a_recorded_mavic_air_2_gives_its_serial_position_and_model() {
    let frames = off_air(include_bytes!(
        "../../../../../fixtures/remote_id_ocusync_mavic_air_2_15m36.sigmf-data"
    ));
    let [purpose, flight] = &frames[..] else {
        panic!("{frames:?}");
    };
    for frame in [purpose, flight] {
        assert_eq!(frame.uas_id.as_deref(), Some("1WNBH3900201N1"));
    }
    let dji = flight.dji.as_ref().unwrap();
    assert_eq!(dji.model.as_deref(), Some("Mavic Air 2"));
    assert_eq!(flight.location().unwrap().status, UaStatus::Airborne);
    let (lat, lon) = flight.position().unwrap();
    assert!(
        (lat - 51.446).abs() < 0.01 && (lon - 7.267).abs() < 0.01,
        "{lat} {lon}"
    );
}

#[test]
fn a_recorded_mini_2_without_a_fix_still_places_its_pilot() {
    let frames = off_air(include_bytes!(
        "../../../../../fixtures/remote_id_ocusync_mini_2_15m36.sigmf-data"
    ));
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].uas_id.as_deref(), Some("SysSecWasHere"));
    assert_eq!(frames[0].position(), None);
    assert!(frames[0].system().unwrap().operator_lat.is_some());
    assert_eq!(
        frames[0].dji.as_ref().unwrap().model.as_deref(),
        Some("Mini 2")
    );
}
