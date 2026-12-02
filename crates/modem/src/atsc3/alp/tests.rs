use super::*;
use crate::dvb::{PACKET, SYNC};

const SOURCE: ([u8; 4], u16) = ([10, 0, 0, 1], 5000);
const GROUP: ([u8; 4], u16) = ([239, 1, 2, 3], 30_000);

#[derive(Default)]
struct Collected {
    transport: Vec<[u8; PACKET]>,
    datagrams: Vec<(Vec<u8>, Option<u8>)>,
    signalling: Vec<(SignallingHeader, Vec<u8>)>,
    other: Vec<(GenericHeader, Vec<u8>)>,
}

impl Sink for Collected {
    fn transport(&mut self, packet: &[u8; PACKET]) {
        self.transport.push(*packet);
    }

    fn datagram(&mut self, datagram: &Datagram<'_>) {
        self.datagrams
            .push((datagram.payload.to_vec(), datagram.sub_stream));
    }

    fn signalling(&mut self, header: &SignallingHeader, table: &[u8], _: Option<u8>) {
        self.signalling.push((*header, table.to_vec()));
    }

    fn other(&mut self, header: &GenericHeader, data: &[u8]) {
        self.other.push((*header, data.to_vec()));
    }
}

/// A single packet ALP header for `length` payload bytes, with the additional header when the
/// length or the optional fields need it.
fn single(
    kind: u8,
    length: usize,
    sub_stream: Option<u8>,
    extension: Option<(u8, &[u8])>,
) -> Vec<u8> {
    let mode = length >= 2048 || sub_stream.is_some() || extension.is_some();
    let mut header = vec![
        kind << 5 | u8::from(mode) << 3 | (length >> 8 & 7) as u8,
        length as u8,
    ];
    if mode {
        header.push(
            ((length >> 11) as u8) << 3
                | u8::from(sub_stream.is_some()) << 1
                | u8::from(extension.is_some()),
        );
    }
    optional(&mut header, sub_stream, extension);
    header
}

fn optional(header: &mut Vec<u8>, sub_stream: Option<u8>, extension: Option<(u8, &[u8])>) {
    header.extend(sub_stream);
    if let Some((kind, bytes)) = extension {
        header.extend([kind, (bytes.len() - 1) as u8]);
        header.extend(bytes);
    }
}

fn segments(kind: u8, data: &[u8], size: usize, sub_stream: Option<u8>) -> Vec<Vec<u8>> {
    let count = data.len().div_ceil(size);
    data.chunks(size)
        .enumerate()
        .map(|(index, chunk)| {
            let last = index + 1 == count;
            let mut packet = vec![
                kind << 5 | 0x10 | (chunk.len() >> 8) as u8,
                chunk.len() as u8,
            ];
            packet.push(
                (index as u8) << 3 | u8::from(last) << 2 | u8::from(sub_stream.is_some()) << 1,
            );
            packet.extend(sub_stream);
            packet.extend(chunk);
            packet
        })
        .collect()
}

fn concatenated(kind: u8, components: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = components.iter().map(Vec::len).sum();
    let count = components.len() - 2;
    let mut packet = vec![kind << 5 | 0x18 | (total >> 8 & 7) as u8, total as u8];
    packet.push(((total >> 11) as u8) << 4 | (count as u8) << 1);
    let mut bits = Vec::new();
    for component in &components[..components.len() - 1] {
        bits.extend((0..12).rev().map(|bit| (component.len() >> bit & 1) as u8));
    }
    bits.resize(bits.len().div_ceil(8) * 8, 0);
    packet.extend(
        bits.chunks(8)
            .map(|byte| byte.iter().fold(0, |acc, bit| acc << 1 | bit)),
    );
    for component in components {
        packet.extend(component);
    }
    packet
}

fn ts_packet(pid: u16, counter: u8, fill: u8) -> [u8; PACKET] {
    let mut packet = [fill; PACKET];
    packet[..4].copy_from_slice(&[
        SYNC,
        0x40 | (pid >> 8) as u8,
        pid as u8,
        0x10 | counter & 0x0F,
    ]);
    for (index, byte) in packet[4..].iter_mut().enumerate() {
        *byte = fill.wrapping_add(index as u8);
    }
    packet
}

fn encapsulate(packets: &[[u8; PACKET]], deletion: bool, nulls: u8) -> Vec<u8> {
    let header = TsHeader {
        count: packets.len() as u8,
        header_deletion: deletion,
        deleted_nulls: nulls,
        additional: deletion || nulls > 0,
    };
    let (bytes, size) = header.bytes().expect("a header ALP can carry");
    let mut alp = bytes[..size].to_vec();
    alp.extend(&packets[0][1..]);
    for packet in &packets[1..] {
        alp.extend(if deletion { &packet[4..] } else { &packet[1..] });
    }
    alp
}

fn demux(packets: &[Vec<u8>]) -> (Collected, Report, Vec<Result<(), AlpError>>) {
    let mut demux = Demux::new(NullPackets::Restore);
    let mut collected = Collected::default();
    let outcomes = packets
        .iter()
        .map(|packet| demux.push(packet, &mut collected))
        .collect();
    (collected, demux.report(), outcomes)
}

#[test]
fn transport_headers_read_every_count_and_flag() {
    for count in 1..=16u8 {
        for (deletion, nulls) in [
            (false, 0),
            (false, 1),
            (false, 127),
            (false, 128),
            (true, 0),
            (true, 127),
        ] {
            let header = TsHeader {
                count,
                header_deletion: deletion,
                deleted_nulls: nulls,
                additional: deletion || nulls > 0,
            };
            let (bytes, size) = header.bytes().expect("a header ALP can carry");
            let mut alp = bytes[..size].to_vec();
            alp.resize(size + header.data_bytes(), 0);
            assert_eq!(packet_length(&alp), Ok(Some(alp.len())));
            let Ok(Packet::Transport(read)) = Packet::parse(&alp) else {
                panic!("{header:?} did not parse");
            };
            assert_eq!(read.header, header);
        }
    }
    assert_eq!(packet_length(&[0xE0]), Ok(Some(1 + 16 * TS_BODY)));
    assert_eq!(packet_length(&[0xE3]), Ok(None));
    let impossible = TsHeader {
        count: 2,
        header_deletion: true,
        deleted_nulls: 128,
        additional: true,
    };
    assert_eq!(impossible.bytes(), None);
}

#[test]
fn deleted_headers_and_null_packets_are_restored() {
    let run: Vec<_> = (0..5u8)
        .map(|index| ts_packet(0x123, 14 + index, 3 * index))
        .collect();
    let other = [ts_packet(0x456, 0, 9), ts_packet(0x789, 4, 7)];
    let stream = [
        encapsulate(&run, true, 0),
        encapsulate(&other, false, 128),
        encapsulate(&other[..1], true, 3),
    ];
    let (collected, report, outcomes) = demux(&stream);
    assert!(outcomes.iter().all(Result::is_ok));
    let null = |packet: &[u8; PACKET]| packet[1..3] == [0x1F, 0xFF];
    let mut expected = run;
    expected.extend(std::iter::repeat_n([0u8; PACKET], 128));
    expected.extend(other);
    expected.extend(std::iter::repeat_n([0u8; PACKET], 3));
    expected.push(other[0]);
    assert_eq!(collected.transport.len(), expected.len());
    for (got, want) in collected.transport.iter().zip(&expected) {
        if want[0] == 0 {
            assert!(null(got) && got[3] == 0x10 && got[4..].iter().all(|&byte| byte == 0xFF));
        } else {
            assert_eq!(got, want);
        }
    }
    assert_eq!(
        (report.transport, report.nulls),
        (expected.len() as u64, 131)
    );
    let mut counting = Demux::new(NullPackets::Count);
    let mut only_real: Vec<[u8; PACKET]> = Vec::new();
    for packet in &stream {
        counting
            .push(packet, &mut only_real)
            .expect("a valid packet");
    }
    assert_eq!(only_real.len(), 8);
    assert_eq!(counting.report().nulls, 131);
}

#[test]
fn ipv4_datagrams_come_out_with_checked_sums() {
    let mut datagram = udp_datagram(SOURCE, GROUP, b"three bytes and more");
    let mut lls = udp_datagram(SOURCE, (LLS_ADDRESS, LLS_PORT), &[1, 1, 0, 0]);
    let packet = |bytes: &[u8], sub_stream| {
        [single(0, bytes.len(), sub_stream, None), bytes.to_vec()].concat()
    };
    let good = [packet(&datagram, None), packet(&lls, Some(7))];
    let parsed = Datagram::parse(&lls, None).expect("a valid datagram");
    assert!(parsed.is_lls());
    assert_eq!(parsed.packet, &lls[..]);
    assert_eq!(parsed.udp.map(|udp| udp.source_port), Some(5000));
    datagram[30] ^= 1;
    lls[3] ^= 1;
    let bad = [packet(&datagram, None), packet(&lls, None)];
    let (collected, report, outcomes) = demux(&[good.as_slice(), bad.as_slice()].concat());
    assert_eq!(
        collected.datagrams[0],
        (b"three bytes and more".to_vec(), None)
    );
    assert_eq!(collected.datagrams[1], (vec![1, 1, 0, 0], Some(7)));
    assert_eq!(outcomes[2], Err(AlpError::Checksum));
    assert_eq!(outcomes[3], Err(AlpError::Length));
    assert_eq!(
        (report.datagrams, report.checksum, report.malformed),
        (2, 1, 1)
    );
}

#[test]
fn long_and_extended_single_packets_parse() {
    let payload: Vec<u8> = (0..3000u16).map(|byte| byte as u8).collect();
    let mut alp = single(0b110, payload.len(), Some(42), Some((0x05, &[9, 8, 7])));
    alp.splice(3..3, [0xAB, 0xCD]);
    alp.extend(&payload);
    let Ok(Packet::Generic(generic)) = Packet::parse(&alp) else {
        panic!("did not parse");
    };
    assert_eq!(generic.header.kind, PacketType::TypeExtension);
    assert_eq!(generic.header.extended_type, Some(0xABCD));
    assert_eq!(generic.header.sub_stream, Some(42));
    assert_eq!(generic.header_extension(), Some((0x05, &[9u8, 8, 7][..])));
    assert_eq!(generic.data, payload);
    assert_eq!(packet_length(&alp[..4]), Ok(None));
    assert_eq!(packet_length(&alp), Ok(Some(alp.len())));
    assert_eq!(Packet::parse(&alp[..alp.len() - 1]), Err(AlpError::Length));
}

#[test]
fn segments_reassemble_and_a_missing_one_is_reported() {
    let datagram = udp_datagram(SOURCE, GROUP, &[0x5A; 5000]);
    let pieces = segments(0, &datagram, 2000, Some(3));
    assert_eq!(pieces.len(), 3);
    let (collected, report, outcomes) = demux(&pieces);
    assert!(outcomes.iter().all(Result::is_ok));
    assert_eq!(collected.datagrams, vec![(vec![0x5A; 5000], Some(3))]);
    assert_eq!(report.segments_lost, 0);
    let gapped = [
        pieces[0].clone(),
        pieces[2].clone(),
        pieces[0].clone(),
        pieces[0].clone(),
    ];
    let (collected, report, outcomes) = demux(&gapped);
    assert!(collected.datagrams.is_empty());
    assert_eq!(outcomes[1], Err(AlpError::Sequence));
    assert_eq!(report.segments_lost, 2);
    let first_and_last = [0x10, 0x01, 0b0000_0100, 0];
    assert_eq!(Packet::parse(&first_and_last), Err(AlpError::Malformed));
}

#[test]
fn concatenated_packets_split_into_their_components() {
    for count in [2, 3, 9] {
        let components: Vec<Vec<u8>> = (0..count)
            .map(|index| udp_datagram(SOURCE, GROUP, &vec![index as u8; 10 + 31 * index]))
            .collect();
        let alp = concatenated(0, &components);
        assert_eq!(packet_length(&alp), Ok(Some(alp.len())));
        let (collected, report, outcomes) = demux(&[alp]);
        assert_eq!(outcomes, vec![Ok(())]);
        assert_eq!(report.datagrams, count as u64);
        for (index, (payload, _)) in collected.datagrams.iter().enumerate() {
            assert_eq!(payload, &vec![index as u8; 10 + 31 * index]);
        }
    }
}

#[test]
fn the_link_mapping_table_lists_its_multicasts() {
    let mut table = vec![1 << 2];
    table.extend([3 << 2, 1]);
    table.extend([10, 0, 0, 1, 239, 1, 2, 3, 0x13, 0x88, 0x75, 0x30, 0x80, 5]);
    table.extend([7 << 2, 2]);
    table.extend([10, 0, 0, 2, 239, 1, 2, 4, 0, 1, 0, 2, 0xC0, 6, 9]);
    table.extend([10, 0, 0, 3, 239, 1, 2, 5, 0, 3, 0, 4, 0x00]);
    let header = [0x01, 0xFF, 0xFF, 2, 0b0000_1111];
    let mut alp = single(0b100, table.len(), None, None);
    alp.extend(header);
    alp.extend(&table);
    let (collected, report, _) = demux(&[alp]);
    assert_eq!(report.signalling, 1);
    let (signalling, read) = &collected.signalling[0];
    assert_eq!(
        (signalling.kind, signalling.extension, signalling.version),
        (1, 0xFFFF, 2)
    );
    assert_eq!((signalling.format, signalling.encoding), (0, 0));
    let multicasts: Vec<_> = LinkMappings::new(read)
        .expect("a table")
        .collect::<Result<_, _>>()
        .expect("whole");
    assert_eq!(multicasts.len(), 3);
    assert_eq!(multicasts[0].plp, 3);
    assert_eq!(
        (multicasts[0].source_port, multicasts[0].destination_port),
        (5000, 30_000)
    );
    assert_eq!(
        (multicasts[0].sub_stream, multicasts[0].context),
        (Some(5), None)
    );
    assert_eq!(
        (
            multicasts[1].plp,
            multicasts[1].sub_stream,
            multicasts[1].context
        ),
        (7, Some(6), Some(9))
    );
    assert_eq!(multicasts[2].destination, [239, 1, 2, 5]);
    let cut = LinkMappings::new(&read[..20])
        .expect("a table")
        .collect::<Vec<_>>();
    assert_eq!(cut.last(), Some(&Err(AlpError::Short)));
}

#[test]
fn malformed_packets_are_counted() {
    let stream = [
        vec![0x00, 0x00],
        vec![0x00, 0x05, 1, 2],
        vec![0xE2, 0, 0],
        vec![0x50, 0x00, 0x00],
    ];
    let (_, report, outcomes) = demux(&stream);
    assert_eq!(outcomes[0], Err(AlpError::Length));
    assert_eq!(outcomes[1], Err(AlpError::Length));
    assert_eq!(outcomes[2], Err(AlpError::Length));
    assert!(outcomes[3].is_err());
    assert_eq!(report.malformed, 4);
}

#[test]
fn reading_does_not_allocate() {
    let run: Vec<_> = (0..16u8)
        .map(|index| ts_packet(0x100, index, index))
        .collect();
    let datagram = udp_datagram(SOURCE, GROUP, &[1; 4000]);
    let mut stream = vec![
        encapsulate(&run, true, 20),
        encapsulate(&run[..3], false, 0),
    ];
    stream.extend(segments(0, &datagram, 1500, None));
    let mut demux = Demux::new(NullPackets::Restore);
    let mut sink = Vec::with_capacity(64);
    sdrmm_test_support::assert_no_alloc("ALP demux", || {
        for packet in &stream {
            let _ = demux.push(packet, &mut sink);
        }
    });
    assert_eq!(sink.len(), 16 + 20 + 3);
    assert_eq!(demux.report().datagrams, 1);
}
