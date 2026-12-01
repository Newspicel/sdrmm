use super::header::{IMAGE, TEXT};
use super::*;
use crate::ccsds::PacketHeader;

const PARAMS: RiceParams = RiceParams {
    flags: 49,
    bits_per_pixel: 8,
    pixels_per_block: 32,
    columns: 200,
};

fn line(seed: u32, columns: usize) -> Vec<u8> {
    (0..columns)
        .map(|x| {
            let x = x as u32;
            match seed % 4 {
                0 => 0,
                1 => (128 + ((x * 7 + seed) % 23)) as u8,
                2 => ((x * x + seed * 31) % 256) as u8,
                _ => {
                    if x < 60 {
                        0
                    } else {
                        (x / 3 + seed) as u8
                    }
                }
            }
        })
        .collect()
}

#[test]
fn rice_lines_round_trip_for_every_block_size_and_mode() {
    for pixels_per_block in [8, 16, 32, 64] {
        for flags in [49, 17, 1] {
            for columns in [200, 5424 / 8, 64] {
                let params = RiceParams {
                    flags,
                    pixels_per_block,
                    columns,
                    ..PARAMS
                };
                let mut decoder = RiceLine::new(params).expect("supported");
                for seed in 0..8 {
                    let sent = line(seed, columns);
                    let coded = rice_encode(params, &sent);
                    let mut got = Vec::new();
                    decoder.decode(&coded, &mut got).expect("decodes");
                    assert_eq!(
                        got, sent,
                        "block {pixels_per_block} flags {flags} seed {seed}"
                    );
                }
            }
        }
    }
}

#[test]
fn zero_runs_code_as_one_word_up_to_each_segment_end() {
    const COLUMNS: usize = 100 * 8;
    for flags in [49, 17] {
        let params = RiceParams {
            flags,
            pixels_per_block: 8,
            columns: COLUMNS,
            ..PARAMS
        };
        let mut gapped = [0u8; COLUMNS];
        gapped[70 * 8..72 * 8].fill(200);
        let mut decoder = RiceLine::new(params).expect("supported");
        for sent in [[0; COLUMNS], [77; COLUMNS], gapped] {
            let mut got = Vec::new();
            decoder
                .decode(&rice_encode(params, &sent), &mut got)
                .expect("decodes");
            assert_eq!(got, sent, "flags {flags}");
        }
        assert!(rice_encode(params, &[0; COLUMNS]).len() <= 4);
    }
    let nn = RiceParams {
        pixels_per_block: 8,
        columns: COLUMNS,
        ..PARAMS
    };
    assert!(rice_encode(nn, &[77; COLUMNS]).len() <= 4);
}

#[test]
fn smooth_lines_compress() {
    let sent: Vec<u8> = (0..2_000).map(|x| (100 + x / 50) as u8).collect();
    let params = RiceParams {
        columns: sent.len(),
        ..PARAMS
    };
    assert!(rice_encode(params, &sent).len() < sent.len() / 4);
}

#[test]
fn a_truncated_rice_line_is_an_error() {
    let sent = line(2, 200);
    let coded = rice_encode(PARAMS, &sent);
    let mut decoder = RiceLine::new(PARAMS).expect("supported");
    let mut got = Vec::new();
    assert_eq!(
        decoder.decode(&coded[..coded.len() / 2], &mut got),
        Err(RiceError::Truncated)
    );
    assert!(
        RiceLine::new(RiceParams {
            bits_per_pixel: 10,
            ..PARAMS
        })
        .is_err()
    );
}

#[test]
fn a_rice_line_decodes_in_the_room_it_is_given() {
    let sent = line(1, 200);
    let coded = rice_encode(PARAMS, &sent);
    let mut room = Vec::with_capacity(PARAMS.padded());
    let held = room.as_ptr();
    let mut decoder = RiceLine::in_room(PARAMS, &mut room).expect("supported");
    let mut got = Vec::new();
    decoder.decode(&coded, &mut got).expect("decodes");
    assert_eq!(got, sent);
    room = decoder.into_room();
    assert_eq!(room.as_ptr(), held);
    let unsupported = RiceParams {
        columns: 0,
        ..PARAMS
    };
    assert!(RiceLine::in_room(unsupported, &mut room).is_err());
    assert_eq!(room.as_ptr(), held);
}

fn image_headers(name: &str, columns: u16, lines: u16) -> Vec<u8> {
    packed_image_headers(name, columns, lines, 1)
}

fn packed_image_headers(name: &str, columns: u16, lines: u16, lines_per_packet: u8) -> Vec<u8> {
    let writer = HeaderWriter::new()
        .image(ImageStructure {
            bits_per_pixel: 8,
            columns,
            lines,
            compression: 1,
        })
        .annotation(name)
        .time(CdsTime {
            days: 24_646,
            millis: 81_000_000,
        })
        .segment(SegmentId {
            image: 43_643,
            sequence: 1,
            start_column: 0,
            start_line: 339,
            max_segment: 16,
            max_column: 5_424,
            max_line: 5_424,
        })
        .noaa(Noaa {
            agency: *b"NOAA",
            product: 19,
            subproduct: 13,
            parameter: 0,
            compression: 1,
        })
        .rice(Rice {
            flags: 49,
            pixels_per_block: 32,
            lines_per_packet,
        });
    let mut file = writer.file(IMAGE, &[]);
    let data_bits = u64::from(columns) * u64::from(lines) * 8;
    file[8..16].copy_from_slice(&data_bits.to_be_bytes());
    file
}

#[test]
fn headers_read_back() {
    let file = image_headers("OR_ABI-L2-CMIPF-M6C13_G19.lrit", 200, 5);
    let headers = Headers::parse(&file).expect("headers");
    assert_eq!(headers.primary.file_type, IMAGE);
    assert_eq!(headers.primary.data_len(), 1_000);
    assert_eq!(headers.annotation(), Some("OR_ABI-L2-CMIPF-M6C13_G19.lrit"));
    assert_eq!(headers.image().map(|image| image.columns), Some(200));
    assert_eq!(
        headers.segment().map(|segment| segment.start_line),
        Some(339)
    );
    assert_eq!(headers.noaa().map(|noaa| noaa.subproduct), Some(13));
    assert_eq!(headers.rice().map(|rice| rice.pixels_per_block), Some(32));
    assert_eq!(headers.key(), None);
    let time = headers.time().expect("time");
    assert_eq!(time.unix_seconds(), 1_750_804_200);
    let keyed = HeaderWriter::new().key(0x0102).file(TEXT, b"x");
    assert_eq!(Headers::parse(&keyed).and_then(Headers::key), Some(0x0102));
}

fn image_lines(count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|index| line(index as u32 + 1, 200))
        .collect()
}

fn rice_file(apid: u16, sequence: u16, lines: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let headers = image_headers("IMG", 200, lines.len() as u16);
    let coded: Vec<Vec<u8>> = lines.iter().map(|line| rice_encode(PARAMS, line)).collect();
    rice_image_packets(apid, sequence, 7, &headers, &coded)
}

fn collect(assembler: &mut SessionAssembler, vcid: u8, packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    packets
        .iter()
        .filter_map(|packet| assembler.push(vcid, packet).map(|file| file.bytes.to_vec()))
        .collect()
}

#[test]
fn a_rice_image_comes_back_line_for_line() {
    let lines = image_lines(5);
    let mut assembler = SessionAssembler::new(4, LONGEST, ROOM);
    let files = collect(&mut assembler, 13, &rice_file(420, 16_380, &lines));
    assert_eq!(files.len(), 1);
    let headers = Headers::parse(&files[0]).expect("headers");
    assert_eq!(&files[0][headers.primary.header_len..], lines.concat());
    assert_eq!(assembler.stats().files, 1);
}

#[test]
fn a_lost_rice_line_is_filled_and_counted() {
    let lines = image_lines(6);
    let mut packets = rice_file(420, 0, &lines);
    packets.remove(3);
    let mut assembler = SessionAssembler::new(4, LONGEST, ROOM);
    let mut missing = 0;
    let mut file = Vec::new();
    for packet in &packets {
        if let Some(done) = assembler.push(13, packet) {
            missing = done.lines_missing;
            file = done.bytes.to_vec();
        }
    }
    assert_eq!(missing, 1);
    let data = &file[Headers::parse(&file).expect("headers").primary.header_len..];
    assert_eq!(data.len(), 6 * 200);
    assert!(data[400..600].iter().all(|&value| value == 0));
    assert_eq!(&data[600..], lines[3..].concat());
}

/// The longest file the assemblers of these tests take: two pages of room and part of a third.
const LONGEST: usize = 150_000;
/// The room they hold for all their files.
const ROOM: usize = 2 * LONGEST;

/// A text file of `total` bytes, headers and all.
fn text_file(name: &str, total: usize) -> Vec<u8> {
    let headers = HeaderWriter::new().annotation(name);
    let header_len = headers.file(TEXT, &[]).len();
    let data: Vec<u8> = (0..total - header_len).map(|at| (at % 251) as u8).collect();
    headers.file(TEXT, &data)
}

fn text_packets(apid: u16, file: &[u8]) -> Vec<Vec<u8>> {
    file_packets(apid, 0, 1, file, 40, 8_000)
}

fn refused(headers: &[u8]) -> SessionStats {
    let coded = [rice_encode(PARAMS, &line(1, 200))];
    let packets = rice_image_packets(420, 0, 7, headers, &coded);
    let mut assembler = SessionAssembler::new(4, LONGEST, ROOM);
    assert!(collect(&mut assembler, 13, &packets).is_empty());
    assembler.stats()
}

#[test]
fn a_rice_image_too_large_to_expand_is_lost_and_counted() {
    let stats = refused(&image_headers("IMG", 8_000, 8_000));
    assert_eq!((stats.files, stats.files_lost), (0, 1));
}

#[test]
fn files_past_the_longest_are_lost_and_counted_and_nothing_grows() {
    let long = text_packets(641, &text_file("LONG.lrit", 3 * LONGEST));
    let whole = text_packets(643, &text_file("WHOLE.lrit", LONGEST));
    let short = HeaderWriter::new()
        .annotation("SHORT.lrit")
        .file(TEXT, b"OK");
    let image = rice_image_packets(
        420,
        0,
        7,
        &image_headers("IMG", 200, 800),
        &[rice_encode(PARAMS, &line(1, 200))],
    );
    let short = file_packets(642, 0, 2, &short, short.len(), 8_000);
    let mut assembler = SessionAssembler::new(2, LONGEST, ROOM);
    let free = assembler.room_free();
    let mut files = 0;
    let grown = sdrmm_test_support::measure_growth(|| {
        for round in 0..3 {
            for packet in long.iter().chain(&image).chain(&whole).chain(&short) {
                files += usize::from(assembler.push(20 + round, packet).is_some());
            }
        }
    });
    assert_eq!(grown, 0);
    let stats = assembler.stats();
    assert_eq!((files, stats.files, stats.files_lost), (6, 6, 6));
    assert_eq!(assembler.room_free(), free);
}

#[test]
fn the_longest_file_is_taken_and_a_byte_more_is_refused_at_its_header() {
    let mut assembler = SessionAssembler::new(2, LONGEST, ROOM);
    let free = assembler.room_free();
    let longest = text_file("LONGEST.lrit", LONGEST);
    let files = collect(&mut assembler, 20, &text_packets(641, &longest));
    assert_eq!(files, vec![longest]);
    assert_eq!(assembler.room_free(), free);
    let over = text_packets(641, &text_file("OVER.lrit", LONGEST + 1));
    assert!(assembler.push(20, &over[0]).is_none());
    assert_eq!(assembler.stats().files_lost, 1);
    assert_eq!(assembler.room_free(), free);
    assert!(collect(&mut assembler, 20, &over[1..]).is_empty());
    let stats = assembler.stats();
    assert_eq!((stats.files, stats.files_lost), (1, 1));
    assert_eq!(assembler.room_free(), free);
}

#[test]
fn a_rice_image_expands_to_the_longest_file_and_a_line_more_is_refused_at_its_header() {
    let header_len = image_headers("IMG", 200, 1).len();
    let lines = (LONGEST - header_len) / 200;
    let sent = line(1, 200);
    let coded = vec![rice_encode(PARAMS, &sent); lines];
    let mut assembler = SessionAssembler::new(2, LONGEST, ROOM);
    let free = assembler.room_free();
    let headers = image_headers("IMG", 200, lines as u16);
    let files = collect(
        &mut assembler,
        13,
        &rice_image_packets(420, 0, 7, &headers, &coded),
    );
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].len(), header_len + lines * 200);
    assert!(files[0][header_len..].chunks(200).all(|row| row == sent));
    let over = image_headers("IMG", 200, lines as u16 + 1);
    let packets = rice_image_packets(420, 0, 8, &over, &coded);
    assert!(assembler.push(13, &packets[0]).is_none());
    assert_eq!(assembler.stats().files_lost, 1);
    assert_eq!(assembler.room_free(), free);
    assert!(collect(&mut assembler, 13, &packets[1..]).is_empty());
    let stats = assembler.stats();
    assert_eq!((stats.files, stats.files_lost), (1, 1));
}

#[test]
fn a_file_takes_the_room_it_announces_and_one_with_none_left_is_refused_at_its_header() {
    let mut assembler = SessionAssembler::new(4, LONGEST, LONGEST);
    let free = assembler.room_free();
    let first = text_file("FIRST.lrit", 100_000);
    let second = text_file("SECOND.lrit", 100_000);
    let (a, b) = (text_packets(641, &first), text_packets(642, &second));
    assert!(assembler.push(20, &a[0]).is_none());
    assert!(free - assembler.room_free() >= first.len());
    assert!(assembler.push(21, &b[0]).is_none());
    assert_eq!(assembler.stats().files_lost, 1);
    assert_eq!(collect(&mut assembler, 20, &a[1..]), vec![first]);
    assert!(collect(&mut assembler, 21, &b[1..]).is_empty());
    assert_eq!(assembler.room_free(), free);
    assert_eq!(collect(&mut assembler, 21, &b), vec![second]);
    let stats = assembler.stats();
    assert_eq!((stats.files, stats.files_lost), (2, 1));
}

#[test]
fn a_file_longer_than_it_announces_comes_whole_up_to_the_longest() {
    let mut assembler = SessionAssembler::new(2, LONGEST, ROOM);
    let free = assembler.room_free();
    let mut shy = text_file("SHY.lrit", 100_000);
    shy[8..16].copy_from_slice(&64u64.to_be_bytes());
    assert_eq!(
        collect(&mut assembler, 20, &text_packets(641, &shy)),
        vec![shy]
    );
    let mut endless = text_file("ENDLESS.lrit", LONGEST + 9_000);
    endless[8..16].copy_from_slice(&64u64.to_be_bytes());
    assert!(collect(&mut assembler, 20, &text_packets(641, &endless)).is_empty());
    let stats = assembler.stats();
    assert_eq!((stats.files, stats.files_lost), (1, 1));
    assert_eq!(assembler.room_free(), free);
}

#[test]
fn a_file_cut_short_gives_its_room_back() {
    let mut assembler = SessionAssembler::new(1, LONGEST, ROOM);
    let free = assembler.room_free();
    let cut = text_packets(641, &text_file("CUT.lrit", 100_000));
    let whole = text_file("WHOLE.lrit", 20_000);
    assert!(assembler.push(20, &cut[0]).is_none());
    assert!(assembler.room_free() < free);
    assert_eq!(
        collect(&mut assembler, 21, &text_packets(642, &whole)),
        vec![whole]
    );
    assert_eq!(assembler.room_free(), free);
    assert!(assembler.push(20, &cut[0]).is_none());
    assembler.reset();
    assert_eq!(assembler.room_free(), free);
    let stats = assembler.stats();
    assert_eq!((stats.files, stats.files_lost), (1, 2));
}

#[test]
fn a_rice_image_of_several_lines_a_packet_is_lost_and_counted() {
    let stats = refused(&packed_image_headers("IMG", 200, 4, 2));
    assert_eq!((stats.files, stats.files_lost), (0, 1));
}

#[test]
fn a_damaged_text_file_is_lost_and_counted() {
    let text: Vec<u8> = (0..3_000).map(|index| b'A' + (index % 26) as u8).collect();
    let file = HeaderWriter::new()
        .annotation("A_TEXT.lrit")
        .file(TEXT, &text);
    let mut packets = file_packets(641, 5, 9, &file, file.len() - text.len(), 1_000);
    assert_eq!(packets.len(), 4);
    let last = packets[2].len() - 1;
    packets[2][last] ^= 0xFF;
    let mut assembler = SessionAssembler::new(4, LONGEST, ROOM);
    assert!(collect(&mut assembler, 20, &packets).is_empty());
    let stats = assembler.stats();
    assert_eq!(stats.packets_failed, 1);
    assert_eq!(stats.files_lost, 1);
    let whole = file_packets(641, 9, 10, &file, 50, 1_000);
    let files = collect(&mut assembler, 20, &whole);
    assert_eq!(files, vec![file]);
}

#[test]
fn interleaved_channels_and_apids_stay_apart() {
    let a = HeaderWriter::new().annotation("A").file(TEXT, &[1; 2_500]);
    let b = HeaderWriter::new().annotation("B").file(TEXT, &[2; 1_700]);
    let first = file_packets(641, 0, 1, &a, 20, 800);
    let second = file_packets(642, 0, 2, &b, 20, 800);
    let mut assembler = SessionAssembler::new(2, LONGEST, ROOM);
    let mut files = Vec::new();
    for index in 0..first.len().max(second.len()) {
        for (packets, vcid) in [(&first, 20u8), (&second, 22u8)] {
            if let Some(packet) = packets.get(index)
                && let Some(done) = assembler.push(vcid, packet)
            {
                files.push((done.vcid, done.apid, done.counter, done.bytes.to_vec()));
            }
        }
    }
    files.sort();
    assert_eq!(files, vec![(20, 641, 1, a), (22, 642, 2, b)]);
    assert_eq!(
        PacketHeader::parse(&first[0]).map(|header| header.segment),
        Some(crate::ccsds::Segment::First)
    );
}

fn transmission(files: &[Vec<Vec<u8>>], vcid: u8) -> Vec<num_complex::Complex<f32>> {
    use crate::ccsds::{Basis, CaduWriter, MpduLayout};
    let writer = CaduWriter::new(7, MpduLayout { insert_zone: 0 }, Basis::Dual);
    let mut cadus = vec![writer.fill(0), writer.fill(1)];
    cadus.extend(writer.channel(vcid, 100, &files.concat()));
    cadus.extend((2..5).map(|counter| writer.fill(counter)));
    modulate(&cadus, crate::ccsds::Precoding::Nrzm, 2, 0.3)
}

#[test]
fn the_link_brings_files_through_noise_and_offset() {
    let lines = image_lines(12);
    let text = HeaderWriter::new()
        .annotation("A_TEST.lrit")
        .file(TEXT, b"HELLO FROM ORBIT");
    let files = vec![
        rice_file(420, 0, &lines),
        file_packets(641, 0, 3, &text, text.len(), 8_000),
    ];
    let mut iq = transmission(&files, 13);
    for (index, sample) in iq.iter_mut().enumerate() {
        let phase = 0.004 * std::f32::consts::TAU * index as f32;
        *sample *= num_complex::Complex::from_polar(1.0, phase + 0.7);
    }
    let power = iq.iter().map(num_complex::Complex::norm_sqr).sum::<f32>() / iq.len() as f32;
    let amp = (1.5 * power / 10f32.powf(0.6)).sqrt();
    let noise = sdrmm_modem_test_support::noise::complex_noise(3, amp, iq.len());
    let noisy: Vec<_> = iq.iter().zip(&noise).map(|(a, b)| a + b).collect();
    let mut link = XritLink::new(LinkConfig {
        sps: 2,
        roll_off: 0.3,
        basis: crate::ccsds::Basis::Dual,
        precoding: crate::ccsds::Precoding::Nrzm,
        sessions: 4,
        longest_file: LONGEST,
        file_room: ROOM,
    })
    .expect("link");
    let mut got = Vec::new();
    for chunk in noisy.chunks(4_096) {
        link.process(chunk, &mut |file| {
            got.push((
                file.vcid,
                file.apid,
                file.lines_missing,
                file.bytes.to_vec(),
            ));
        });
    }
    assert_eq!(got.len(), 2, "{:?}", link.stats());
    let image = &got[0].3;
    let header_len = Headers::parse(image).expect("headers").primary.header_len;
    assert_eq!(&image[header_len..], lines.concat());
    assert_eq!(got[1].3, text);
    assert_eq!(link.stats().lost(), 0);
}
