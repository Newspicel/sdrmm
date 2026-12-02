use num_complex::Complex;
use sdrmm_modem::atsc::{DATA_SEGMENTS, PACKET};
use sdrmm_test_support::assert_no_alloc;

use super::*;

mod offair;
mod synth;

use synth::Channel;

/// Received packets that match what was sent in the same place of the stream.
fn matching(sent: &[[u8; PACKET]], received: &[[u8; PACKET]]) -> usize {
    let start = received.iter().enumerate().find_map(|(index, packet)| {
        let at = sent.iter().position(|p| p == packet)?;
        at.checked_sub(index)
    });
    let Some(start) = start else {
        return 0;
    };
    received
        .iter()
        .zip(&sent[start..])
        .filter(|(a, b)| a == b)
        .count()
}

fn run(channel: &Channel, fields: usize) -> (Vec<[u8; PACKET]>, Vec<[u8; PACKET]>, Receiver) {
    let sent = synth::packets(fields * DATA_SEGMENTS, 5);
    let samples = synth::receive(&sent, channel);
    let mut receiver = Receiver::new();
    let mut received = Vec::new();
    for block in samples.chunks(10_000) {
        receiver.push(block, &mut received);
    }
    (sent, received, receiver)
}

fn assert_decodes(channel: &Channel, fields: usize, least: usize) -> Report {
    let (sent, received, receiver) = run(channel, fields);
    let report = receiver.report();
    let good = matching(&sent, &received);
    println!(
        "{channel:?}: {good} of {} received match, {report:?}",
        received.len()
    );
    assert!(good >= least, "{good} packets, {report:?}");
    assert!(receiver.locked());
    report
}

#[test]
fn a_clean_signal_decodes_every_packet() {
    let report = assert_decodes(&Channel::default(), 4, 2 * DATA_SEGMENTS);
    assert_eq!(report.packets_bad, 0);
    assert!(report.snr_db > 25.0, "{report:?}");
}

#[test]
fn carrier_and_clock_offsets_are_followed() {
    for (carrier_hz, ppm) in [(45e3, 90.0), (-48e3, -95.0), (1234.0, 0.0)] {
        let channel = Channel {
            carrier_hz,
            ppm,
            gain: 3e-3,
            phase: 2.0,
            snr_db: Some(30.0),
            ..Channel::default()
        };
        let report = assert_decodes(&channel, 4, 2 * DATA_SEGMENTS);
        assert!(
            (f64::from(report.carrier_offset_hz) - carrier_hz).abs() < 50.0,
            "{report:?}"
        );
    }
}

#[test]
fn echoes_are_equalized() {
    let channel = Channel {
        echoes: vec![
            (40.0, Complex::from_polar(0.4, 1.0)),
            (-6.0, Complex::from_polar(0.2, -2.0)),
            (150.0, Complex::from_polar(0.25, 0.5)),
        ],
        snr_db: Some(28.0),
        ..Channel::default()
    };
    assert_decodes(&channel, 5, 2 * DATA_SEGMENTS + DATA_SEGMENTS / 2);
}

#[test]
fn noise_near_threshold_is_repaired() {
    let channel = Channel {
        snr_db: Some(14.0),
        ..Channel::default()
    };
    let report = assert_decodes(&channel, 4, 2 * DATA_SEGMENTS);
    assert!(report.corrected_bytes > 0);
}

#[test]
fn the_steady_state_allocates_nothing() {
    let sent = synth::packets(4 * DATA_SEGMENTS, 6);
    let samples = synth::receive(&sent, &Channel::default());
    let mut receiver = Receiver::new();
    let mut received = Vec::with_capacity(4 * DATA_SEGMENTS);
    let (warm, steady) = samples.split_at(samples.len() / 2);
    receiver.push(warm, &mut received);
    assert!(receiver.locked(), "{:?}", receiver.report());
    assert_no_alloc("8-VSB receiver", || receiver.push(steady, &mut received));
}

#[test]
fn the_tap_hands_over_equalized_levels() {
    let samples = synth::receive(&synth::packets(3 * DATA_SEGMENTS, 7), &Channel::default());
    let (first, rest) = samples.split_at(2 * samples.len() / 3);
    let mut receiver = Receiver::new();
    receiver.push(first, &mut Vec::new());
    let mut tap = SymbolTap::default();
    tap.set_wanted(true);
    receiver.request_tap();
    receiver.push(rest, &mut Vec::new());
    receiver.tap(&mut tap, INPUT_RATE);
    assert_eq!(tap.symbols.len(), TAP_SYMBOLS);
    assert_eq!(tap.reference.len(), 8);
    assert!(tap.mer_db > 20.0, "{}", tap.mer_db);
}

#[test]
fn the_status_carries_the_receiver_fields() {
    let (_, _, receiver) = run(&Channel::default(), 3);
    let status = receiver.status(INPUT_RATE);
    assert!(status.locked);
    assert_eq!(status.code_rate.as_deref(), Some("8VSB"));
    assert!(status.frames_ok > 0);
    assert_eq!(status.frames_bad, 0);
    assert_eq!(status.data_error, None);
}

#[test]
fn noise_alone_never_locks() {
    let mut rng = sdrmm_dsp::math::rng::Rng::mixed(3);
    let noise: Vec<Complex<f32>> = (0..1_000_000)
        .map(|_| {
            let v = rng.complex_normal();
            Complex::new(v.re as f32, v.im as f32)
        })
        .collect();
    let mut receiver = Receiver::new();
    let mut packets = Vec::new();
    receiver.push(&noise, &mut packets);
    assert!(!receiver.locked());
    assert!(packets.is_empty());
}
