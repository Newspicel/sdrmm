use super::*;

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

fn header(sap: u8, blocks: u8, pad_octets: u8, confirmed: bool) -> Header {
    Header {
        sap,
        blocks,
        pad_octets,
        confirmed,
        group: false,
        source: 24_062,
        destination: 99,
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
    let mut report = vec![0x0D, 12, 0x66];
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
    assert!(!assembly.assembling(), "nothing is under way yet");
    assembly.start(header(SAP_IP_PACKET_DATA, 3, 20, true));
    assert!(assembly.assembling());
    assembly.block(&bytes(REGISTRATION[0]));
    assert!(assembly.assembling(), "two blocks are still to come");
    assembly.block(&bytes(REGISTRATION[1]));
    assembly.block(&bytes(REGISTRATION[2]));
    assert!(!assembly.assembling(), "the last block closed it");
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
        (
            header.sap,
            header.blocks,
            header.pad_octets,
            header.confirmed
        ),
        (4, 3, 4, true)
    );
}
