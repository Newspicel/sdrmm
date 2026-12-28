use num_complex::Complex32;
use sdrmm_decoder_test_support::complex_noise;
use sdrmm_modem::dvb::PACKET;

use super::Receiver;
use crate::builtin::fixtures::ci16_le;

const RATE: f64 = 6_912_000.0;
const BLOCK: usize = 65_536;

/// The first non-null packets of the stream every vector carries.
const HEAD: &[u8] = include_bytes!("../../../../../fixtures/atsc3/rf/media_head.ts");

fn frame_8k() -> Vec<Complex32> {
    ci16_le(include_bytes!(
        "../../../../../fixtures/atsc3/rf/frame_8k_256qam_6m912.sigmf-data"
    ))
}

fn cti_16k() -> Vec<Complex32> {
    ci16_le(include_bytes!(
        "../../../../../fixtures/atsc3/rf/cti_16k_qpsk_6m912.sigmf-data"
    ))
}

fn hti_32k() -> Vec<Complex32> {
    ci16_le(include_bytes!(
        "../../../../../fixtures/atsc3/rf/hti_32k_1024qam_6m912.sigmf-data"
    ))
}

fn short_16k() -> Vec<Complex32> {
    ci16_le(include_bytes!(
        "../../../../../fixtures/atsc3/rf/short_16k_16qam_6m912.sigmf-data"
    ))
}

fn decode(iq: &[Complex32]) -> (Receiver, Vec<[u8; PACKET]>) {
    let mut receiver = Receiver::new(None, false).expect("tables");
    let mut packets = Vec::new();
    for block in iq.chunks(BLOCK) {
        receiver.push(block, &mut packets);
    }
    (receiver, packets)
}

/// Decoded on a thread of its own, what every vector gives and how it is counted stays the same.
#[test]
fn a_decoder_thread_gives_the_same_packets_in_the_same_order() {
    for iq in [frame_8k(), cti_16k(), hti_32k(), short_16k()] {
        let iq = [&iq[..], &iq[iq.len() / 3..], &iq[..]].concat();
        let (here, expected) = decode(&iq);
        let mut beside = Receiver::new(None, true).expect("tables");
        let mut packets = Vec::new();
        for block in iq.chunks(4_096) {
            beside.push(block, &mut packets);
        }
        beside.finish(&mut packets);
        let (here, beside) = (here.status(RATE), beside.status(RATE));
        assert_eq!(packets, expected);
        assert_eq!(
            (beside.frames_ok, beside.frames_bad),
            (here.frames_ok, here.frames_bad)
        );
    }
}

fn null(packet: &[u8]) -> bool {
    packet[1] & 0x1F == 0x1F && packet[2] == 0xFF
}

/// Every FEC frame decodes and the stream's packets come out as sent, from its first.
fn assert_bit_exact(name: &str, iq: &[Complex32], least: usize) {
    let (receiver, packets) = decode(iq);
    let status = receiver.status(RATE);
    assert!(status.locked, "{name}: {status:?}");
    assert_eq!(status.frames_bad, 0, "{name}: {status:?}");
    let sent: Vec<&[u8]> = HEAD.chunks(PACKET).collect();
    let got: Vec<&[u8]> = packets
        .iter()
        .map(|packet| &packet[..])
        .filter(|packet| !null(packet))
        .take(sent.len())
        .collect();
    assert!(got.len() >= least, "{name}: {} packets", got.len());
    assert_eq!(got, sent[..got.len()], "{name}");
}

fn with_noise(iq: &[Complex32], snr_db: f32, seed: u32) -> Vec<Complex32> {
    let power = |x: &[Complex32]| x.iter().map(Complex32::norm_sqr).sum::<f32>() / x.len() as f32;
    let noise = complex_noise(seed, 1.0, iq.len());
    let gain = (power(iq) / power(&noise) / 10f32.powf(snr_db / 10.0)).sqrt();
    iq.iter().zip(noise).map(|(&s, n)| s + n * gain).collect()
}

fn shifted(iq: &[Complex32], hz: f64) -> Vec<Complex32> {
    iq.iter()
        .enumerate()
        .map(|(n, &s)| {
            let phase = std::f64::consts::TAU * hz * n as f64 / RATE;
            s * Complex32::from_polar(1.0, phase as f32)
        })
        .collect()
}

#[test]
fn an_8k_frame_without_time_interleaving_decodes_bit_exact() {
    assert_bit_exact("8K 256-QAM", &frame_8k(), 20);
}

#[test]
fn convolutional_time_interleaving_decodes_bit_exact() {
    assert_bit_exact("16K QPSK CTI", &cti_16k(), 20);
}

#[test]
fn hybrid_time_interleaving_at_32k_decodes_bit_exact() {
    assert_bit_exact("32K 1024-QAM HTI", &hti_32k(), 20);
}

#[test]
fn short_codes_with_reduced_carriers_and_boundary_symbols_decode_bit_exact() {
    assert_bit_exact("16K 16-QAM short", &short_16k(), 20);
}

#[test]
fn qpsk_seven_fifteenths_decodes_at_two_db() {
    assert_bit_exact("QPSK at 2 dB", &with_noise(&cti_16k(), 2.0, 0x3a), 20);
}

#[test]
fn qam_1024_decodes_at_thirty_two_db_from_its_first_frame() {
    assert_bit_exact("1024-QAM at 32 dB", &with_noise(&hti_32k(), 32.0, 0x3b), 20);
}

#[test]
fn a_carrier_far_off_tune_is_found_and_reported() {
    for hz in [-100_000.0, 61_234.0] {
        let iq = with_noise(&shifted(&short_16k(), hz), 25.0, 0x3c);
        assert_bit_exact("offset", &iq, 20);
        let (receiver, _) = decode(&iq);
        let error = f64::from(receiver.status(RATE).frequency_error_hz);
        assert!((error - hz).abs() < 5.0, "{hz} Hz read as {error}");
    }
}

#[test]
fn noise_alone_never_locks() {
    let (receiver, packets) = decode(&complex_noise(0x3d, 1.0, 600_000));
    assert!(!receiver.locked());
    assert!(packets.is_empty());
}

#[test]
fn a_stream_joined_midway_locks_on_the_next_frame() {
    let iq = frame_8k();
    let (receiver, packets) = decode(&iq[iq.len() / 3..]);
    let status = receiver.status(RATE);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.frames_bad, 0, "{status:?}");
    assert!(
        status.frames_ok > 0 && !packets.is_empty(),
        "{status:?} {}",
        packets.len()
    );
}
