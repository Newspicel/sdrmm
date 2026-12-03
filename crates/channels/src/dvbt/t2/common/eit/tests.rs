use super::super::Merge;
use super::*;
use sdrmm_dsp::crc32_mpeg;
use sdrmm_modem::dvb::bb::{Clock, TimedPacket};
use sdrmm_modem::mpegts::{TsWriter, build_section};

const STREAM: u16 = 0x1234;
const NETWORK: u16 = 0x2345;

fn eit(table: u8, stream: u16, events: usize) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&stream.to_be_bytes());
    body.extend_from_slice(&NETWORK.to_be_bytes());
    body.extend_from_slice(&[0, table]);
    body.extend((0..events).map(|i| (i * 7) as u8));
    build_section(table, 0x0042, 3, &body)
}

fn packets(pid: u16, section: &[u8]) -> Vec<[u8; PACKET]> {
    let mut out = Vec::new();
    TsWriter::new().section(pid, section, &mut out);
    out
}

fn learned() -> EitRestore {
    let mut restore = EitRestore::default();
    let mut body = Vec::new();
    body.extend_from_slice(&NETWORK.to_be_bytes());
    body.push(0xff);
    for packet in packets(SDT_PID, &build_section(SDT_ACTUAL, STREAM, 0, &body)) {
        restore.observe(&packet);
    }
    restore
}

fn restored(restore: &mut EitRestore, packets: &[[u8; PACKET]]) -> Vec<[u8; PACKET]> {
    let mut out = packets.to_vec();
    for (i, packet) in out.iter_mut().enumerate() {
        let next = packets
            .get(i + 1)
            .filter(|_| restore.wants_next(&packets[i]));
        restore.restore(packet, next);
    }
    out
}

/// Packs sections back to back, so one can start near the end of a packet.
fn pack(pid: u16, sections: &[Vec<u8>]) -> Vec<[u8; PACKET]> {
    let mut starts = Vec::new();
    let mut stream = Vec::new();
    for section in sections {
        starts.push(stream.len());
        stream.extend_from_slice(section);
        stream.extend_from_slice(&crc32_mpeg(section).to_be_bytes());
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at < stream.len() {
        let mut packet = [STUFFING; PACKET];
        packet[..4].copy_from_slice(&[
            0x47,
            (pid >> 8) as u8,
            pid as u8,
            0x10 | (out.len() % 16) as u8,
        ]);
        let mut write = 4;
        if let Some(start) = starts
            .iter()
            .find(|&&start| (at..at + PACKET - 5).contains(&start))
        {
            packet[1] |= 0x40;
            packet[4] = (start - at) as u8;
            write = 5;
        }
        let count = (PACKET - write).min(stream.len() - at);
        packet[write..write + count].copy_from_slice(&stream[at..at + count]);
        at += count;
        out.push(packet);
    }
    out
}

/// Two sections of the decoded TS's EIT "other", the second starting `tail` bytes before the
/// end of the first packet, and the same sections as "actual".
fn split(tail: usize) -> (Vec<[u8; PACKET]>, Vec<[u8; PACKET]>) {
    let first = PACKET - 5 - tail - 18;
    let sections = |first_table, second_table| {
        pack(
            EIT_PID,
            &[
                eit(first_table, STREAM, first),
                eit(second_table, STREAM, 300),
            ],
        )
    };
    (sections(0x4f, 0x61), sections(0x4e, 0x51))
}

#[test]
fn a_header_split_over_two_packets_is_completed_from_the_next() {
    for tail in 1..EIT_HEADER {
        let (other, actual) = split(tail);
        assert_eq!(restored(&mut learned(), &other), actual, "tail {tail}");
    }
}

fn timed(from: usize, packets: &[[u8; PACKET]]) -> Vec<TimedPacket> {
    packets
        .iter()
        .enumerate()
        .map(|(i, &data)| TimedPacket {
            data,
            clock: Some(Clock::Counter {
                value: 10 * (from + i) as u32,
                bits: 15,
            }),
        })
        .collect()
}

fn filler(pid: u16) -> [u8; PACKET] {
    let mut packet = [0; PACKET];
    packet[..4].copy_from_slice(&[0x47, (pid >> 8) as u8, pid as u8, 0x10]);
    packet
}

/// A merge whose data PLP carries the SDT then nulls, and whose common PLP carries the first
/// packet of a split EIT header in slot 1.
fn merge_with_split_header(slots: usize) -> (Merge, Vec<[u8; PACKET]>, Vec<[u8; PACKET]>) {
    let mut body = NETWORK.to_be_bytes().to_vec();
    body.push(0xff);
    let sdt = packets(SDT_PID, &build_section(SDT_ACTUAL, STREAM, 0, &body))[0];
    let mut data = vec![filler(0x1fff); slots];
    data[0] = sdt;
    let mut merge = Merge::default();
    merge.append(0, &timed(0, &data)).unwrap();
    let (other, actual) = split(5);
    (merge, other, actual)
}

#[test]
fn the_merge_holds_a_split_header_until_its_next_packet_arrives() {
    let (mut merge, other, actual) = merge_with_split_header(4);
    let mut output = Vec::with_capacity(8);
    merge
        .append(1, &timed(0, &[filler(0x100), other[0]]))
        .unwrap();
    merge.drain(&mut output).unwrap();
    assert_eq!(output.len(), 1);
    merge
        .append(1, &timed(2, &[filler(0x100), other[1]]))
        .unwrap();
    merge.drain(&mut output).unwrap();
    assert_eq!(output.len(), 4);
    assert_eq!(output[1], actual[0]);
    assert_eq!(output[3], actual[1]);
}

#[test]
fn the_merge_lets_a_split_header_go_once_its_next_packet_is_too_far() {
    let slots = 3 + LOOKAHEAD as usize;
    let (mut merge, other, actual) = merge_with_split_header(slots);
    let mut common = vec![filler(0x100); slots];
    common[1] = other[0];
    merge.append(1, &timed(0, &common)).unwrap();
    let mut output = Vec::with_capacity(slots);
    merge.drain(&mut output).unwrap();
    assert_eq!(output.len(), slots);
    let split = PACKET - 5;
    assert_eq!(output[1][..split], actual[0][..split]);
    assert_eq!(output[1][split..], other[0][split..]);
}

#[test]
fn eit_other_of_the_decoded_stream_becomes_actual_across_packets() {
    for (other, actual, events) in [(0x4f, 0x4e, 20), (0x61, 0x51, 400), (0x60, 0x50, 900)] {
        let mut restore = learned();
        let got = restored(&mut restore, &packets(EIT_PID, &eit(other, STREAM, events)));
        assert_eq!(
            got,
            packets(EIT_PID, &eit(actual, STREAM, events)),
            "{other:#x}"
        );
    }
}

#[test]
fn eit_of_other_streams_and_before_the_sdt_passes_unchanged() {
    let foreign = packets(EIT_PID, &eit(0x60, STREAM + 1, 300));
    assert_eq!(restored(&mut learned(), &foreign), foreign);
    let own = packets(EIT_PID, &eit(0x60, STREAM, 300));
    assert_eq!(restored(&mut EitRestore::default(), &own), own);
}

#[test]
fn a_corrupt_section_keeps_its_error() {
    let mut restore = learned();
    let good = restored(&mut restore, &packets(EIT_PID, &eit(0x60, STREAM, 300)));
    let mut damaged = packets(EIT_PID, &eit(0x60, STREAM, 300));
    damaged[0][60] ^= 0x10;
    let mut restore = learned();
    let mut expected = good.clone();
    expected[0][60] ^= 0x10;
    assert_eq!(restored(&mut restore, &damaged), expected);
    assert_eq!(crc32_mpeg(&section(&good)), 0);
    assert_ne!(crc32_mpeg(&section(&expected)), 0);
}

fn section(packets: &[[u8; PACKET]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for packet in packets {
        let range = payload(packet).unwrap();
        let skip = usize::from(unit_start(packet));
        bytes.extend_from_slice(&packet[range.start + skip..range.end]);
    }
    let length = 3 + (usize::from(bytes[1] & 0x0f) << 8 | usize::from(bytes[2]));
    bytes.truncate(length);
    bytes
}
