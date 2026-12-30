use super::{service::PORT_ARS, *};

/// Three blocks of a registration a radio sent to the fleet's server, off the air.
const REGISTRATION: [&str; 3] = [
    "002145010028f65d000040110d060c005dfe",
    "02cf0d0000630fa50fa50014095c000af020",
    "05ea053234303632000000000000d2640c95",
];

/// The same shape, from a radio that was refreshing a registration it already held.
const REFRESH: [&str; 3] = [
    "0122450100288b730000401177d00c005e1e",
    "026c0d0000630fa50fa50014061a000af040",
    "04be05323430393400000000000031b8c3f0",
];

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).expect("hex"), 16).expect("hex digit")
        })
        .collect()
}

fn header(sap: u8, blocks: u8, pad_octets: usize, confirmed: bool) -> Header {
    Header {
        sap,
        blocks,
        pad_bits: pad_octets * 8,
        confirmed,
        group: false,
        source: 24_062,
        destination: 99,
        shape: Shape::Service,
    }
}

fn assembled(blocks: &[&str], header: Header) -> Packet {
    let mut assembly = Assembly::default();
    assembly.start(header);
    let mut packet = None;
    for block in blocks {
        packet = packet.or(assembly.block(&bytes(block)));
    }
    packet.expect("the last block closes the packet")
}

/// Puts a payload where a packet's own IPv4 and UDP headers would have it.
fn datagram_of(source_port: u16, destination_port: u16, body: &[u8]) -> Vec<u8> {
    let total = (IPV4_MIN_HEADER + UDP_HEADER + body.len()) as u16;
    let mut out = vec![0x45, 0x01];
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&[
        0,
        0,
        0,
        0,
        64,
        PROTOCOL_UDP,
        0,
        0,
        12,
        0,
        0,
        1,
        12,
        0,
        0,
        99,
    ]);
    out.extend_from_slice(&source_port.to_be_bytes());
    out.extend_from_slice(&destination_port.to_be_bytes());
    out.extend_from_slice(&((UDP_HEADER + body.len()) as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(body);
    out
}

fn content_of(sap: u8, data: Vec<u8>) -> Content {
    Packet {
        header: header(sap, 1, 0, false),
        data,
        whole: true,
        network: false,
        cipher: None,
        undone: None,
    }
    .content()
}

#[test]
fn a_registration_off_the_air_names_the_radio_that_sent_it() {
    let packet = assembled(&REGISTRATION, header(4, 3, 4, true));

    assert!(packet.whole, "a block checksum did not come out");
    let Content::Registration { device, refresh } = packet.content() else {
        panic!("not read as a registration")
    };
    assert_eq!(device, "24062");
    assert!(!refresh);
}

#[test]
fn a_registration_refresh_is_told_from_a_first_registration() {
    let packet = assembled(&REFRESH, header(4, 3, 4, true));

    let Content::Registration { device, refresh } = packet.content() else {
        panic!("not read as a registration")
    };
    assert_eq!(device, "24094");
    assert!(refresh, "a refresh was read as a first registration");
}

#[test]
fn a_block_the_checksum_rejects_marks_the_packet() {
    let mut blocks = REGISTRATION.map(bytes);
    blocks[1][7] ^= 0x01;
    let mut assembly = Assembly::default();
    assembly.start(header(4, 3, 4, true));
    let packet = blocks
        .iter()
        .find_map(|block| assembly.block(block))
        .expect("the packet still arrives");

    assert!(!packet.whole, "a bad block left the packet called whole");
}

#[test]
fn padding_and_the_packet_checksum_are_not_user_data() {
    let packet = assembled(&REGISTRATION, header(4, 3, 4, true));

    assert_eq!(packet.data.len(), 40, "the IPv4 packet is 40 octets");
    assert_eq!(packet.data[9], PROTOCOL_UDP);
}

#[test]
fn a_location_report_reads_its_position() {
    let mut report = vec![0x0D, 14, 0x66];
    report.extend_from_slice(&0x493e_93e9u32.to_be_bytes());
    report.extend_from_slice(&0x0527_d27du32.to_be_bytes());
    report.extend_from_slice(&[0x6C, 0x04, 0xB0, 0x56, 0x5A]);

    let Content::Position {
        lat,
        lon,
        speed,
        heading,
        ..
    } = content_of(4, datagram_of(4001, 4001, &report))
    else {
        panic!("not read as a position")
    };

    assert!((lat - 51.5).abs() < 1e-4, "latitude came out {lat}");
    assert!((lon - 7.25).abs() < 1e-4, "longitude came out {lon}");
    assert!((speed.expect("speed") - 12.0).abs() < 1e-6);
    assert_eq!(heading, Some(180.0));
}

#[test]
fn a_southern_position_keeps_its_hemisphere() {
    let mut report = vec![0x0D, 9, 0x66];
    report.extend_from_slice(&(0x8000_0000u32 | 0x493e_93e9).to_be_bytes());
    report.extend_from_slice(&0x0527_d27du32.to_be_bytes());

    let Content::Position { lat, .. } = content_of(4, datagram_of(4001, 4001, &report)) else {
        panic!("not read as a position")
    };

    assert!((lat + 51.5).abs() < 1e-4, "latitude came out {lat}");
}

#[test]
fn a_text_message_comes_out_as_text() {
    let text = bytes("54006f0072002000330020006f006600660065006e00");
    let mut message = vec![0x00, (text.len() + 4) as u8, 0x04, 0x02, 0x31, 0x32];
    message.extend_from_slice(&text);

    let Content::Text { text } = content_of(4, datagram_of(4007, 4007, &message)) else {
        panic!("not read as text")
    };

    assert_eq!(text, "Tor 3 offen");
}

#[test]
fn a_compressed_header_finds_the_ports_it_leaves_out() {
    let mut message = vec![0x00, 0x09, 0xF0, 0x20, 0x05];
    message.extend_from_slice(b"24062");
    message.extend_from_slice(&[0, 0]);
    let mut packet = vec![0x00, 0x01, 0x00, 0x00, 0x00];
    packet.extend_from_slice(&PORT_ARS.to_be_bytes());
    packet.extend_from_slice(&PORT_ARS.to_be_bytes());
    packet.extend_from_slice(&message);

    let Content::Registration { device, .. } = content_of(3, packet) else {
        panic!("not read as a registration")
    };

    assert_eq!(device, "24062");
}

#[test]
fn a_port_nobody_decodes_is_still_reported() {
    let Content::Datagram {
        source_port,
        destination_port,
        octets,
    } = content_of(4, datagram_of(1234, 4321, &[1, 2, 3, 4]))
    else {
        panic!("not read as a datagram")
    };

    assert_eq!((source_port, destination_port, octets), (1234, 4321, 4));
}

#[test]
fn a_packet_under_way_says_so_until_its_last_block() {
    let mut assembly = Assembly::default();
    assert!(assembly.under_way().is_none(), "nothing is under way yet");
    assembly.start(header(SAP_IP_PACKET_DATA, 3, 20, true));
    assert!(assembly.under_way().is_some());
    assembly.block(&bytes(REGISTRATION[0]));
    assert!(
        assembly.under_way().is_some(),
        "two blocks are still to come"
    );
    assembly.block(&bytes(REGISTRATION[1]));
    assembly.block(&bytes(REGISTRATION[2]));
    assert!(assembly.under_way().is_none(), "the last block closed it");
}

#[test]
fn a_header_reads_its_blocks_padding_and_service() {
    let mut payload = [false; 96];
    for (at, width, value) in [(4, 4, 3u64), (8, 4, 4), (12, 4, 4), (65, 7, 3)] {
        for bit in 0..width {
            payload[at + bit] = value >> (width - 1 - bit) & 1 == 1;
        }
    }

    let header = Header::read(&payload).expect("a confirmed header");

    assert_eq!(
        (header.sap, header.blocks, header.pad_bits, header.confirmed),
        (4, 3, 32, true)
    );
}

fn text_of(content: Content) -> String {
    let Content::Text { text } = content else {
        panic!("not read as text")
    };
    text
}

#[test]
fn texts_two_motorola_radios_sent_are_read() {
    for (packet, said) in [
        (
            "4500002e000c0000401158280c2110dd0c20f96d0fa70fa7001a0fca\
             0010e00099040d000a00420045005200",
            "BER",
        ),
        (
            "4500003e6ecb00004011e9580c20f96d0c2110dd0fa70fa7002a9f97\
             0020e00083040d000a0045006c006a0065006e0020006100200053004f0052002100",
            "Eljen a SOR!",
        ),
    ] {
        assert_eq!(text_of(content_of(SAP_IP_PACKET_DATA, bytes(packet))), said);
    }
}

#[test]
fn a_motorola_text_says_so_when_it_only_acknowledges() {
    let packet = datagram_of(4007, 4007, &bytes("0003bf0003"));
    assert!(matches!(
        content_of(SAP_IP_PACKET_DATA, packet),
        Content::Notice("text message acknowledgement")
    ));
}

#[test]
fn a_text_to_a_hytera_dispatcher_is_read() {
    let body = bytes(
        "0980a10022000000010a01b2070a03640e\
         4f004c004900560045005200200054004500530054007a03",
    );
    let packet = datagram_of(3004, 3004, &body);
    assert_eq!(
        text_of(content_of(SAP_IP_PACKET_DATA, packet)),
        "OLIVER TEST"
    );
}

/// The blocks an `AnyTone` AT-D890UV sent as a DMR standard text.
#[test]
fn a_standard_text_from_an_anytone_is_read() {
    let packet = assembled(
        &[
            "4500002e000000000111808d",
            "0c0005da0c001b5913981398",
            "001a8a3e000d000a48006500",
            "6c006c006f00210000000000",
            "00000000000000004c3dbb29",
        ],
        header(SAP_IP_PACKET_DATA, 5, 10, false),
    );
    assert!(packet.whole, "the checksum did not come out");
    assert_eq!(text_of(packet.content()), "Hello!");
}

#[test]
fn a_command_from_an_anytone_is_told_from_a_text() {
    for (body, said) in [
        ("000d000a515820434d442030303400", "QX CMD 004"),
        (
            "000d000a515820434d44203030390a4e6f2047505320506f736974696f6e00",
            "QX CMD 009\nNo GPS Position",
        ),
    ] {
        let packet = datagram_of(5016, 5016, &bytes(body));
        let Content::Command(command) = content_of(SAP_IP_PACKET_DATA, packet) else {
            panic!("not read as a command")
        };
        assert_eq!(command, said);
    }
}

#[test]
fn a_standard_text_is_read_big_endian() {
    for (body, said) in [
        ("00480069", "Hi"),
        ("000d000a00480069", "Hi"),
        ("4f60597d", "你好"),
    ] {
        let packet = datagram_of(5016, 5016, &bytes(body));
        assert_eq!(text_of(content_of(SAP_IP_PACKET_DATA, packet)), said);
    }
}

/// A confirmed rate 3/4 block a Hytera radio sent, checksums and all.
#[test]
fn a_hytera_short_text_off_the_air_is_read() {
    let mut header = header(SAP_SHORT_DATA, 1, 2, true);
    header.shape = Shape::Defined(DEFINED_UTF16_LE);
    let packet = assembled(&["01bf0001410048004f004a000000a197ccb4"], header);
    assert!(packet.whole, "a checksum did not come out");
    assert_eq!(text_of(packet.content()), "AHOJ");
}

/// The blocks an `AnyTone` AT-D890UV sent, which call its UTF-16 text decimal digits.
#[test]
fn a_hytera_text_from_an_anytone_is_read() {
    let mut header = header(SAP_SHORT_DATA, 3, 4, false);
    header.shape = Shape::Defined(service::DEFINED_BCD);
    let packet = assembled(
        &[
            "00004c0054004d0044004100",
            "2e00470050004a0050004700",
            "4a0000000000000098547f9f",
        ],
        header,
    );
    assert!(packet.whole, "the checksum did not come out");
    assert_eq!(text_of(packet.content()), "LTMDA.GPJPGJ");
}

#[test]
fn a_block_checksum_wears_the_mask_of_its_rate() {
    assert_eq!(block_crc(&bytes("747ea34235ccc44a774b"), 1), 69);
}

#[test]
fn a_status_message_is_whole_in_its_header() {
    let mut payload = [false; 96];
    for (at, width, value) in [(4, 4, 14u64), (8, 4, 10), (70, 10, 517)] {
        for bit in 0..width {
            payload[at + bit] = value >> (width - 1 - bit) & 1 == 1;
        }
    }
    assert!(Header::read(&payload).is_none());
    assert_eq!(
        header_readout(&payload),
        ("status message", "status 517".to_owned())
    );
}

#[test]
fn short_data_is_read_in_the_format_its_header_names() {
    for (format, data, said) in [
        (0x01, "12a4", "12*4"),
        (0x01, "00001234", "00001234"),
        (0x01, "0001310032000000", "12"),
        (0x02, "9197c8", "Hey"),
        (0x03, "48656c6c6f", "Hello"),
        (0x12, "4bc3b66c6e", "Köln"),
        (0x14, "004b00f6006c006e", "Köln"),
        (0x15, "4b00f6006c006e00", "Köln"),
        (0x17, "0000004b000000f6", "Kö"),
        (0x18, "4b000000f6000000", "Kö"),
    ] {
        assert_eq!(
            text_of(service::defined(format, &bytes(data))),
            said,
            "{format}"
        );
    }
}

#[test]
fn unified_data_is_read_up_to_its_padding() {
    assert_eq!(text_of(service::unified(2, &bytes("01729f"), 4)), "01729");
    assert_eq!(
        text_of(service::unified(7, &bytes("00480069ffff"), 16)),
        "Hi"
    );
    let mut address = bytes("00000001");
    address.extend(bytes("00480069"));
    assert_eq!(text_of(service::unified(10, &address, 0)), "Hi");
}

/// The layout is the one dsd-neo reads: an encryption header, a network interface header whose
/// first three octets stay clear, and a checksum that skips them.
#[test]
fn an_encrypted_network_interface_registration_is_undone() {
    const KEY: [u8; 5] = [0x3C, 0x91, 0x07, 0xE2, 0x5A];
    let key = crate::dmr::privacy::CipherKey::Arc4(KEY);
    let mut packet = bytes("1f100201330001");
    packet.extend(bytes("0008f020043132333400"));
    packet.resize(10 + 2 * 12 - PACKET_CRC_OCTETS, 0);
    key.apply(0x1122_3344, &mut packet[NETWORK_CLEAR..]);
    let crc = packet_crc(&packet[NETWORK_CLEAR..packet.len() - 1]);
    packet.extend(crc);

    let bits_of = |octets: &[u8]| {
        let mut payload = [false; 96];
        for (bit, slot) in payload.iter_mut().enumerate().take(octets.len() * 8) {
            *slot = octets[bit / 8] >> (7 - bit % 8) & 1 == 1;
        }
        payload
    };
    let mut assembly = Assembly::default();
    assembly.start(header(SAP_PROPRIETARY, 4, 0, false));
    let encryption = assembly.extend(&bits_of(&bytes("9f10112a000011223344")));
    assert!(matches!(encryption, Extension::Cipher(_)));
    let network = assembly.extend(&bits_of(&packet[..10]));
    assert!(matches!(network, Extension::Network));
    assert!(assembly.block(&packet[10..22]).is_none());
    let mut packet = assembly.block(&packet[22..]).expect("the last block");
    assert!(packet.whole);
    assert!(matches!(packet.content(), Content::Locked(_)));
    packet.decipher(&[(0x2A, key)]);
    let Content::Registration { device, .. } = packet.content() else {
        panic!("not read as a registration")
    };
    assert_eq!(device, "1234");
}
