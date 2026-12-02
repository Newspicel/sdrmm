use sdrmm_dsp::math::rng::Rng;
use sdrmm_test_support::assert_no_alloc;

use super::*;
use crate::atsc::{Encoder, FIELD_SEGMENTS, SEGMENT, field_sync};

fn stream(count: usize, seed: u64) -> Vec<[u8; PACKET]> {
    let mut rng = Rng::mixed(seed);
    (0..count)
        .map(|index| {
            let mut packet = [0u8; PACKET];
            packet[0] = SYNC;
            for byte in &mut packet[1..] {
                *byte = rng.bits() as u8;
            }
            packet[1] &= 0x1F;
            packet[3] = (index % 256) as u8;
            packet
        })
        .collect()
}

/// The data segments of `packets`, each with its index in the field.
fn transmit(packets: &[[u8; PACKET]]) -> Vec<(usize, Vec<f32>)> {
    let mut encoder = Encoder::new();
    let mut symbols = Vec::new();
    for packet in packets {
        encoder.push(packet, &mut symbols);
    }
    symbols
        .as_chunks::<SEGMENT>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(index, segment)| {
            let place = index % FIELD_SEGMENTS;
            (place > 0).then(|| (place - 1, segment[4..].to_vec()))
        })
        .collect()
}

fn receive(segments: &[(usize, Vec<f32>)], decoder: &mut Decoder) -> Vec<[u8; PACKET]> {
    let mut packets = Vec::new();
    for (index, symbols) in segments {
        decoder.push_segment(*index, symbols, &mut packets);
    }
    packets
}

fn aligned(sent: &[[u8; PACKET]], received: &[[u8; PACKET]]) -> usize {
    let first = sent
        .iter()
        .position(|p| *p == received[0])
        .unwrap_or(usize::MAX);
    assert_ne!(first, usize::MAX, "the first packet was never sent");
    received
        .iter()
        .zip(&sent[first..])
        .filter(|(a, b)| a == b)
        .count()
}

#[test]
fn a_clean_stream_comes_back_packet_for_packet() {
    let sent = stream(3 * DATA_SEGMENTS, 7);
    let segments = transmit(&sent);
    let mut decoder = Decoder::new();
    let received = receive(&segments, &mut decoder);
    let statistics = decoder.statistics();
    assert!(received.len() > 2 * DATA_SEGMENTS, "{}", received.len());
    assert_eq!(aligned(&sent, &received), received.len());
    assert_eq!(statistics.packets_bad, 0);
    assert_eq!(statistics.corrected_bytes, 0);
}

#[test]
fn the_field_sync_follows_the_data() {
    let sent = stream(2 * DATA_SEGMENTS, 8);
    let mut encoder = Encoder::new();
    let mut symbols = Vec::new();
    for packet in &sent {
        encoder.push(packet, &mut symbols);
    }
    assert_eq!(symbols.len(), 2 * FIELD_SEGMENTS * SEGMENT);
    let second = &symbols[FIELD_SEGMENTS * SEGMENT..];
    for index in 0..field_sync::KNOWN {
        assert_eq!(symbols[index], field_sync::known(index, false));
        assert_eq!(second[index], field_sync::known(index, true));
    }
    assert_eq!(
        second[field_sync::PRECODE_AT..SEGMENT],
        symbols[FIELD_SEGMENTS * SEGMENT - 12..FIELD_SEGMENTS * SEGMENT]
    );
}

#[test]
fn noise_is_repaired_and_counted() {
    let sent = stream(3 * DATA_SEGMENTS, 9);
    let mut segments = transmit(&sent);
    let mut rng = Rng::mixed(10);
    for (_, symbols) in &mut segments {
        for value in symbols.iter_mut() {
            *value += 1.1 * rng.complex_normal().re as f32;
        }
    }
    let mut decoder = Decoder::new();
    let received = receive(&segments, &mut decoder);
    let statistics = decoder.statistics();
    assert_eq!(aligned(&sent, &received), received.len());
    assert_eq!(statistics.packets_bad, 0);
    assert!(statistics.corrected_bytes > 0);
}

#[test]
fn a_lost_segment_restarts_and_marks_nothing_twice() {
    let sent = stream(4 * DATA_SEGMENTS, 11);
    let mut segments = transmit(&sent);
    segments.remove(400);
    let mut decoder = Decoder::new();
    let received = receive(&segments, &mut decoder);
    let statistics = decoder.statistics();
    assert_eq!(statistics.packets_bad, 0);
    let late = &received[received.len() - DATA_SEGMENTS..];
    assert_eq!(aligned(&sent, late), DATA_SEGMENTS);
}

#[test]
fn a_ruined_packet_is_flagged() {
    let sent = stream(3 * DATA_SEGMENTS, 12);
    let mut segments = transmit(&sent);
    for (_, symbols) in &mut segments[200..207] {
        for value in symbols.iter_mut() {
            *value = -*value;
        }
    }
    let mut decoder = Decoder::new();
    let received = receive(&segments, &mut decoder);
    let statistics = decoder.statistics();
    assert!(statistics.packets_bad > 0);
    let flagged = received
        .iter()
        .filter(|p| p[1] & TRANSPORT_ERROR != 0)
        .count();
    assert_eq!(flagged, statistics.packets_bad as usize);
}

#[test]
fn decoding_a_segment_allocates_nothing() {
    let sent = stream(2 * DATA_SEGMENTS, 13);
    let segments = transmit(&sent);
    let mut decoder = Decoder::new();
    let mut packets = Vec::with_capacity(4 * DATA_SEGMENTS);
    for (index, symbols) in &segments[..DATA_SEGMENTS] {
        decoder.push_segment(*index, symbols, &mut packets);
    }
    assert_no_alloc("atsc segment", || {
        for (index, symbols) in &segments[DATA_SEGMENTS..] {
            decoder.push_segment(*index, symbols, &mut packets);
        }
    });
}

#[test]
fn the_byte_error_rate_counts_refused_words_at_half_their_parity() {
    let statistics = Statistics {
        packets_ok: 1,
        packets_bad: 1,
        corrected_bytes: 4,
    };
    assert_eq!(statistics.byte_error_rate(), Some(14.0 / 414.0));
}

mod wcvb;
