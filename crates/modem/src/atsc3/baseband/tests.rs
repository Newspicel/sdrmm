use super::*;
use crate::atsc3::alp::{Datagram, Demux, NullPackets, Sink};
use crate::atsc3::{CodeRate, FecFrame, FecType, OuterCode};
use crate::dvb::PACKET;

/// Kpayload with BCH, CRC and no outer code, transcribed from A/322 Table 6.1.
const LONG_TABLE: [[usize; 3]; 12] = [
    [8448, 8608, 8640],
    [12768, 12928, 12960],
    [17088, 17248, 17280],
    [21408, 21568, 21600],
    [25728, 25888, 25920],
    [30048, 30208, 30240],
    [34368, 34528, 34560],
    [38688, 38848, 38880],
    [43008, 43168, 43200],
    [47328, 47488, 47520],
    [51648, 51808, 51840],
    [55968, 56128, 56160],
];

/// The same from Table 6.2.
const SHORT_TABLE: [[usize; 3]; 12] = [
    [1992, 2128, 2160],
    [3072, 3208, 3240],
    [4152, 4288, 4320],
    [5232, 5368, 5400],
    [6312, 6448, 6480],
    [7392, 7528, 7560],
    [8472, 8608, 8640],
    [9552, 9688, 9720],
    [10632, 10768, 10800],
    [11712, 11848, 11880],
    [12792, 12928, 12960],
    [13872, 14008, 14040],
];

#[test]
fn packet_sizes_follow_tables_6_1_and_6_2() {
    for (frame, table) in [(FecFrame::Long, LONG_TABLE), (FecFrame::Short, SHORT_TABLE)] {
        for (rate, row) in CodeRate::ALL.into_iter().zip(table) {
            for (outer, bits) in [OuterCode::Bch, OuterCode::Crc, OuterCode::None]
                .into_iter()
                .zip(row)
            {
                assert_eq!(packet_bytes(FecType { outer, frame }, rate) * 8, bits);
            }
        }
    }
    let longest = FecType {
        outer: OuterCode::None,
        frame: FecFrame::Long,
    };
    assert_eq!(packet_bytes(longest, CodeRate::R13_15), LONGEST);
}

#[test]
fn the_scrambling_sequence_starts_as_a322_prints_it() {
    assert_eq!(SEQUENCE[..3], [0b1100_0000, 0b0110_1101, 0b0011_1111]);
    let running: Vec<u8> = Sequence::default().take(LONGEST + 500).collect();
    assert_eq!(running[..LONGEST], SEQUENCE[..]);
    let mut long = vec![0u8; LONGEST + 500];
    scramble(&mut long);
    assert_eq!(long, running);
    scramble(&mut long);
    assert!(long.iter().all(|&byte| byte == 0));
    let mut bits: Vec<bool> = (0..320).map(|index| index % 3 == 0).collect();
    let original = bits.clone();
    scramble_bits(&mut bits);
    assert_ne!(bits, original);
    scramble_bits(&mut bits);
    assert_eq!(bits, original);
}

#[test]
fn the_pointer_example_of_5_2_2_1_round_trips() {
    let header = Header::new(130, Optional::Absent, None);
    let mut packet = [0xAA; 200];
    assert_eq!(header.write(&mut packet), Ok(2));
    assert_eq!(packet[..2], [0b1000_0010, 0b0000_0100]);
    assert_eq!(Header::parse(&packet), Ok(header));
    let short = Header::new(5, Optional::Absent, None);
    assert_eq!(short.size(), 1);
    assert_eq!(short.write(&mut packet), Ok(1));
    assert_eq!(packet[0], 5);
}

#[test]
fn the_counter_example_of_5_2_2_3_1_is_eight_bytes() {
    let optional = Optional::Short(Extension {
        kind: COUNTER,
        length: 5,
    });
    let header = Header::new(0, optional, Some(0xBEEF));
    let mut packet = [0xAA; 100];
    assert_eq!(header.write(&mut packet), Ok(8));
    assert_eq!(packet[2], 5);
    assert_eq!(packet[3..8], [0xBE, 0xEF, 0, 0, 0]);
    assert_eq!(Header::parse(&packet), Ok(header));
}

#[test]
fn every_extension_mode_round_trips() {
    let mut extensions = [Extension::default(); 7];
    extensions[0] = Extension { kind: 3, length: 4 };
    extensions[1] = Extension {
        kind: COUNTER,
        length: 2,
    };
    let headers = [
        Header::new(
            NO_START,
            Optional::Long(Extension {
                kind: PADDING,
                length: 900,
            }),
            None,
        ),
        Header::new(
            77,
            Optional::Long(Extension {
                kind: COUNTER,
                length: 40,
            }),
            Some(65_535),
        ),
        Header::new(
            0,
            Optional::Short(Extension {
                kind: PADDING,
                length: 0,
            }),
            None,
        ),
        Header::new(
            3,
            Optional::Mixed {
                length: 20,
                count: 2,
                extensions,
            },
            Some(4_660),
        ),
    ];
    for header in headers {
        let mut packet = vec![0xAA; 1_194];
        let length = header.write(&mut packet).expect("a header that fits");
        assert_eq!(length, header.size());
        assert_eq!(Header::parse(&packet), Ok(header), "{header:?}");
    }
}

#[test]
fn broken_headers_are_refused() {
    assert_eq!(Header::parse(&[]), Err(BasebandError::Short));
    assert_eq!(Header::parse(&[0x80]), Err(BasebandError::Short));
    assert_eq!(Header::parse(&[10, 1, 2]), Err(BasebandError::Pointer));
    let long = Optional::Long(Extension {
        kind: PADDING,
        length: 50,
    });
    let mut packet = [0u8; 60];
    Header::new(0, long, None)
        .write(&mut packet)
        .expect("a header that fits");
    assert_eq!(Header::parse(&packet[..30]), Err(BasebandError::Short));
    let mixed_of_one = [0x80, 0x03, 0x01 << 5 | 2, 0x00, 0x00, 0x02, 0, 0, 0];
    assert_eq!(Header::parse(&mixed_of_one), Err(BasebandError::Extension));
    let short_counter = [0x80, 0x01, 1, 0, 0];
    assert_eq!(Header::parse(&short_counter), Err(BasebandError::Extension));
}

/// Generic and transport ALP packets of varied lengths, some longer than a baseband packet.
fn alp_stream() -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    for index in 0..60usize {
        let mut packet = if index % 3 == 0 {
            let mut ts = vec![0xE2];
            ts.extend((0..187).map(|byte| (byte + index) as u8));
            ts
        } else {
            let length = 1 + index * 97 % 1_500;
            let mut generic = vec![0x40 | (length >> 8) as u8, length as u8];
            generic.extend((0..length).map(|byte| (byte * 7 + index) as u8));
            generic
        };
        packet.shrink_to_fit();
        packets.push(packet);
    }
    packets
}

fn packed(size: usize, counter: bool, packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut packer = Packer::new(size, counter);
    for packet in packets {
        packer.push(packet);
    }
    let mut out = Vec::new();
    while packer.pending() > 0 {
        let mut packet = vec![0u8; size];
        packer.fill(&mut packet).expect("a packet");
        out.push(packet);
    }
    out
}

fn deframed(deframer: &mut Deframer, packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for packet in packets {
        deframer
            .push(packet, &mut |alp: &[u8]| out.push(alp.to_vec()))
            .expect("a readable header");
    }
    out
}

#[test]
fn packed_alp_packets_come_back_whole() {
    let stream = alp_stream();
    for (size, counter) in [(249, false), (1_194, true), (300, true), (6_996, false)] {
        let packets = packed(size, counter, &stream);
        let mut deframer = Deframer::new();
        assert_eq!(
            deframed(&mut deframer, &packets),
            stream,
            "{size} {counter}"
        );
        let report = deframer.report();
        assert_eq!((report.lost, report.broken, report.skipped), (0, 0, 0));
        assert_eq!(report.alp, stream.len() as u64);
    }
}

#[test]
fn a_counter_gap_is_reported_and_the_pointer_resynchronises() {
    let stream = alp_stream();
    let mut packets = packed(300, true, &stream);
    let gone = packets.remove(7);
    let mut deframer = Deframer::new();
    let delivered = deframed(&mut deframer, &packets);
    let report = deframer.report();
    assert_eq!(report.lost, 1);
    assert!(report.broken <= 2);
    assert!(delivered.iter().all(|packet| stream.contains(packet)));
    let held = stream
        .iter()
        .filter(|packet| !delivered.contains(packet))
        .count();
    assert!(held >= 1 && held <= 2 + gone.len() / 300, "{held} lost");
    assert_eq!(delivered.last(), stream.last());
}

#[test]
fn a_reported_loss_without_counter_resynchronises() {
    let stream = alp_stream();
    let mut packets = packed(1_194, false, &stream);
    packets.remove(3);
    let mut deframer = Deframer::new();
    let mut delivered = Vec::new();
    for (index, packet) in packets.iter().enumerate() {
        if index == 3 {
            deframer.lost(1);
        }
        deframer
            .push(packet, &mut |alp: &[u8]| delivered.push(alp.to_vec()))
            .expect("a readable header");
    }
    assert_eq!(deframer.report().lost, 1);
    assert!(delivered.iter().all(|packet| stream.contains(packet)));
    assert_eq!(delivered.last(), stream.last());
}

#[test]
fn deframing_does_not_allocate() {
    let stream = alp_stream();
    let packets = packed(1_194, true, &stream);
    let mut deframer = Deframer::new();
    let mut count = 0;
    sdrmm_test_support::assert_no_alloc("deframing", || {
        for packet in &packets {
            let _ = deframer.push(packet, &mut |_: &[u8]| count += 1);
        }
    });
    assert_eq!(count, stream.len());
}

const NULL: [u8; 4] = [0x47, 0x1F, 0xFF, 0x10];

/// The transport stream `atsc3_link_reference.py` feeds gr-atsc3.
fn reference_stream(count: usize) -> Vec<[u8; PACKET]> {
    let mut state: u64 = 0x2545_F491;
    let mut counters = [0u8; 2];
    (0..count)
        .map(|index| {
            let mut packet = [0xFF; PACKET];
            if matches!(index % 5, 3 | 4) || index % 17 == 0 {
                packet[..4].copy_from_slice(&NULL);
                return packet;
            }
            let pid = 0x100 + index % 2;
            let counter = &mut counters[index % 2];
            packet[..4].copy_from_slice(&[
                0x47,
                0x40 | (pid >> 8) as u8,
                pid as u8,
                0x10 | *counter,
            ]);
            *counter = (*counter + 1) % 16;
            for byte in &mut packet[4..] {
                state = (state * 1_103_515_245 + 12_345) & 0x7FFF_FFFF;
                *byte = (state >> 16) as u8;
            }
            packet
        })
        .collect()
}

#[derive(Default)]
struct Collected {
    transport: Vec<[u8; PACKET]>,
    lls: Vec<Vec<u8>>,
}

impl Sink for Collected {
    fn transport(&mut self, packet: &[u8; PACKET]) {
        self.transport.push(*packet);
    }

    fn datagram(&mut self, datagram: &Datagram<'_>) {
        assert!(datagram.is_lls());
        self.lls.push(datagram.payload.to_vec());
    }
}

fn read_reference(bytes: &[u8], size: usize) -> (Collected, Report, crate::atsc3::alp::Report) {
    let mut deframer = Deframer::new();
    let mut demux = Demux::new(NullPackets::Restore);
    let mut collected = Collected::default();
    for chunk in bytes.chunks_exact(size) {
        let mut packet = chunk.to_vec();
        scramble(&mut packet);
        deframer
            .push(&packet, &mut |alp: &[u8]| {
                demux.push(alp, &mut collected).expect("a valid ALP packet");
            })
            .expect("a readable header");
    }
    (collected, deframer.report(), demux.report())
}

#[test]
fn gr_atsc3_baseband_packets_give_back_the_transport_stream() {
    let fec = FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Long,
    };
    let size = packet_bytes(fec, CodeRate::R13_15);
    let bytes = include_bytes!("../../../../../fixtures/atsc3/link/long_13_15.bb");
    let (collected, report, _) = read_reference(bytes, size);
    let expected = reference_stream(320);
    assert_eq!(report.packets, 5);
    assert_eq!((report.lost, report.broken, report.skipped), (0, 0, 0));
    assert!(collected.transport.len() > 180);
    assert_eq!(
        collected.transport[..],
        expected[..collected.transport.len()]
    );
}

#[test]
fn gr_atsc3_low_level_signalling_and_deleted_nulls_come_through() {
    let fec = FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Short,
    };
    let size = packet_bytes(fec, CodeRate::R9_15);
    let bytes = include_bytes!("../../../../../fixtures/atsc3/link/short_9_15_lls.bb");
    let (collected, report, link) = read_reference(bytes, size);
    let expected = reference_stream(300);
    assert_eq!(report.packets, 36);
    assert_eq!((report.lost, report.broken, report.skipped), (0, 0, 0));
    assert!(collected.transport.len() > 200);
    assert_eq!(
        collected.transport[..],
        expected[..collected.transport.len()]
    );
    assert!(link.nulls > 0, "{link:?}");
    assert!(!collected.lls.is_empty());
    for lls in &collected.lls {
        assert_eq!(lls[..4], [0x01, 0x01, 0x00, 0x00]);
        assert_eq!(lls[4..6], [0x1F, 0x8B]);
    }
}

#[test]
#[ignore = "throughput, run with --release --ignored --nocapture"]
fn throughput() {
    let mut packer = Packer::new(LONGEST, true);
    let mut ts = vec![0xE2];
    ts.extend([0x5A; 187]);
    for _ in 0..40_000 {
        packer.push(&ts);
    }
    let mut packets = Vec::new();
    while packer.pending() > 0 {
        let mut packet = vec![0u8; LONGEST];
        packer.fill(&mut packet).expect("a packet");
        scramble(&mut packet);
        packets.push(packet);
    }
    let mut deframer = Deframer::new();
    let mut demux = Demux::new(NullPackets::Restore);
    let mut sink: Vec<[u8; PACKET]> = Vec::with_capacity(64);
    let start = std::time::Instant::now();
    for packet in &mut packets {
        scramble(packet);
        deframer
            .push(packet, &mut |alp: &[u8]| {
                sink.clear();
                let _ = demux.push(alp, &mut sink);
            })
            .expect("a readable header");
    }
    let bytes = packets.len() * LONGEST;
    let rate = bytes as f64 * 8.0 / start.elapsed().as_secs_f64();
    println!("descramble, deframe, demux: {:.0} Mbit/s", rate / 1e6);
    assert_eq!(demux.report().transport, 40_000);
}
