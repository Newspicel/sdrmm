//! The WCVB Boston off-air capture of the `MathWorks` ATSC data set: its demodulated symbols
//! decoded and compared packet for packet with the transport stream it carries.

use std::{collections::HashMap, fs};

use super::*;
use crate::atsc::{LEVELS, SEGMENT};

const SEARCH_SEGMENTS: usize = 120;
/// Packets the walk along the stream looks ahead and back when a packet is not where expected.
const REALIGN: usize = 2_000;

fn segments(symbols: &[u8]) -> Vec<Vec<f32>> {
    symbols
        .as_chunks::<SEGMENT>()
        .0
        .iter()
        .map(|segment| {
            segment[4..]
                .iter()
                .map(|&s| LEVELS[usize::from(s & 7)])
                .collect()
        })
        .collect()
}

/// The field place of the file's first segment: the one that repairs the most words.
fn field_offset(segments: &[Vec<f32>]) -> usize {
    let mut best = (0, 0);
    let mut packets = Vec::with_capacity(SEARCH_SEGMENTS);
    for offset in 0..DATA_SEGMENTS {
        let mut decoder = Decoder::new();
        packets.clear();
        for (index, symbols) in segments[..SEARCH_SEGMENTS].iter().enumerate() {
            decoder.push_segment((offset + index) % DATA_SEGMENTS, symbols, &mut packets);
        }
        let ok = decoder.statistics().packets_ok;
        if ok > best.0 {
            best = (ok, offset);
        }
    }
    best.1
}

/// Walks the decoded packets along the stream from `start`, finding each packet at
/// the expected place or, unless it is a null packet that could be any, near it. Returns the
/// packets found and how far the walk jumped.
fn follow(packets: &[[u8; PACKET]], truth: &[&[u8]], start: usize) -> (usize, usize) {
    let mut cursor = start;
    let (mut found, mut skipped) = (0, 0);
    for packet in packets {
        let null = packet[1] & 0x1F == 0x1F && packet[2] == 0xFF;
        let reach = if null { 1 } else { REALIGN };
        let near = (0..reach).flat_map(|step| [cursor + step, cursor.wrapping_sub(step)]);
        if let Some(at) = near
            .filter(|&at| at < truth.len())
            .find(|&at| truth[at] == &packet[..])
        {
            skipped += at.abs_diff(cursor);
            found += 1;
            cursor = at + 1;
        } else {
            cursor += 1;
        }
    }
    (found, skipped)
}

#[test]
#[ignore = "needs ATSC_SYMBOLS=<WCVB_symbols_int8.dat> and ATSC_TS=<wcvb_1.ts>; run in release"]
fn the_wcvb_symbols_decode_to_the_broadcast_stream() {
    let (Ok(symbols), Ok(ts)) = (std::env::var("ATSC_SYMBOLS"), std::env::var("ATSC_TS")) else {
        return;
    };
    let symbols = fs::read(symbols).expect("symbols");
    let ts = fs::read(ts).expect("transport stream");
    let truth: Vec<&[u8]> = ts
        .as_chunks::<PACKET>()
        .0
        .iter()
        .map(<[u8; PACKET]>::as_slice)
        .collect();
    let segments = segments(&symbols);
    let offset = field_offset(&segments);
    let mut decoder = Decoder::new();
    let mut packets = Vec::with_capacity(segments.len());
    for (index, symbols) in segments.iter().enumerate() {
        decoder.push_segment((offset + index) % DATA_SEGMENTS, symbols, &mut packets);
    }
    let statistics = decoder.statistics();
    if let Ok(dump) = std::env::var("ATSC_DUMP") {
        fs::write(dump, packets.concat()).expect("dump");
    }
    let mut places: HashMap<&[u8], usize> = HashMap::new();
    for (at, packet) in truth.iter().enumerate() {
        places.entry(packet).or_insert(at);
    }
    let start = packets
        .iter()
        .enumerate()
        .find_map(|(at, p)| places.get(&p[..]).and_then(|&t| t.checked_sub(at)))
        .expect("no decoded packet is in the stream");
    let (matching, skipped) = follow(&packets, &truth, start);
    println!(
        "field offset {offset}, {} packets from {} segments, stream from packet {start}: \
         {matching} match after jumps of {skipped} packets, RS ok {} bad {} corrected bytes {}",
        packets.len(),
        segments.len(),
        statistics.packets_ok,
        statistics.packets_bad,
        statistics.corrected_bytes
    );
    assert!(matching as u32 + 1 >= statistics.packets_ok);
    assert!(statistics.packets_bad * 500 < statistics.packets_ok);
}
