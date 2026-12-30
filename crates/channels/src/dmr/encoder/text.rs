//! A text message as the packet data a DMR radio shows as one.

use sdrmm_modem::synth::bits;
use sdrmm_wire::labelled;
use serde::{Deserialize, Serialize};

use super::secret::Secret;
use crate::dmr::{
    DATA_HEADER_MASK, DT_DATA_HEADER, DT_RATE_HALF_DATA,
    air::{data_burst, with_crc},
    packet::{
        DEFINED_UTF16_LE, FORMAT_CONFIRMED, FORMAT_DEFINED, FORMAT_UNCONFIRMED, HYTERA_SINGLE,
        IPV4_MIN_HEADER, PACKET_CRC_OCTETS, PORT_TEXT, PORT_TMS, PROTOCOL_UDP, PacketCipher,
        SAP_IP_PACKET_DATA, SAP_PROPRIETARY, SAP_SHORT_DATA, STANDARD_LINE_BREAK, UDP_HEADER,
        basic, block_crc, packet_crc,
    },
    privacy::MOTOROLA,
};

/// UTF-16 units one message holds.
pub(super) const MAX_TEXT: usize = 140;
const BLOCK_OCTETS: usize = 12;
/// What a confirmed block carries beside its number and checksum.
const CONFIRMED_OCTETS: usize = 10;
const RADIO_NETWORK: u8 = 12;
const GROUP_NETWORK: u8 = 225;
const HOPS: u8 = 64;
/// A message with a second header and no acknowledgement asked for.
const TMS_FLAGS: u8 = 0xA0;
const TMS_EXTENSION: u8 = 0x80;
const TMS_UTF16_LE: u8 = 0x04;
const TMS_SEQUENCE: u16 = 0x1F;

/// Which radios' text service a message is written for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    #[default]
    Motorola,
    Hytera,
    Standard,
    Anytone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextDelivery {
    #[default]
    Unconfirmed,
    Confirmed,
}

labelled! {
    TextFormat {
        Motorola => "Motorola": "TMS over UDP 4007, called M-SMS on many radios",
        Hytera => "Hytera": "Short data, called H-SMS on many radios",
        Standard => "DMR standard": "ETSI TS 102 361-3 text",
        Anytone => "AnyTone": "DMR standard with the letters as AnyTone radios read them",
    }
    TextDelivery {
        Unconfirmed => "Unconfirmed",
        Confirmed => "Confirmed": "Asks the other radio to acknowledge every block",
    }
}

/// Where a message goes and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Route {
    pub(super) color_code: u8,
    pub(super) group: bool,
    pub(super) to: u32,
    pub(super) from: u32,
}

/// One text and how it is to be packed.
pub(super) struct TextMessage<'a> {
    pub(super) format: TextFormat,
    pub(super) confirmed: bool,
    pub(super) text: &'a str,
    pub(super) id: u16,
}

/// The data header, the encryption header a secret needs, and the blocks after them.
pub(super) fn text_bursts(
    route: Route,
    message: &TextMessage,
    secret: &Secret,
    mi: u32,
) -> Vec<Vec<bool>> {
    let TextMessage {
        format,
        confirmed,
        text,
        id,
    } = *message;
    let (sap, mut packet) = match format {
        TextFormat::Motorola => (SAP_IP_PACKET_DATA, motorola(route, text, id)),
        TextFormat::Hytera => (SAP_SHORT_DATA, hytera(text)),
        TextFormat::Standard => (SAP_IP_PACKET_DATA, standard(route, text, id)),
        TextFormat::Anytone => (SAP_IP_PACKET_DATA, anytone(route, text, id)),
    };
    let cipher = encipher(&mut packet, secret, mi);
    let capacity = if confirmed {
        CONFIRMED_OCTETS
    } else {
        BLOCK_OCTETS
    };
    let (octets, pad) = sealed(packet, capacity);
    let blocks: Vec<Vec<u8>> = octets
        .chunks(capacity)
        .zip(0..)
        .map(|(block, number)| {
            if confirmed {
                numbered(block, number)
            } else {
                block.to_vec()
            }
        })
        .collect();
    let head = Head {
        format,
        confirmed,
        sap: if cipher.is_some() {
            SAP_PROPRIETARY
        } else {
            sap
        },
        pad,
        blocks: blocks.len() + usize::from(cipher.is_some()),
    };
    let header = |payload: &[bool]| data_burst(route.color_code, DT_DATA_HEADER, payload);
    let mut bursts = vec![header(&data_header(route, &head))];
    bursts.extend(cipher.map(|cipher| {
        let payload = with_crc(octet_bits(&cipher.header(sap)), DATA_HEADER_MASK);
        header(&payload)
    }));
    bursts.extend(
        blocks
            .iter()
            .map(|block| data_burst(route.color_code, DT_RATE_HALF_DATA, &octet_bits(block))),
    );
    bursts
}

fn octet_bits(octets: &[u8]) -> Vec<bool> {
    octets
        .iter()
        .flat_map(|&octet| bits(u64::from(octet), 8))
        .collect()
}

/// Hides a packet and says how; its padding and checksum stay in the clear.
fn encipher(packet: &mut [u8], secret: &Secret, mi: u32) -> Option<PacketCipher> {
    let (algorithm, key_id, mi) = match secret {
        Secret::None | Secret::Scrambled(_) => return None,
        Secret::Basic(key) => {
            basic(packet, *key);
            (0, 0, 0)
        }
        Secret::Keyed(key_id, key) => {
            key.apply(mi, packet);
            (key.algorithm(), *key_id, mi)
        }
    };
    Some(PacketCipher {
        vendor: MOTOROLA,
        algorithm,
        key_id,
        mi: mi.into(),
    })
}

fn numbered(block: &[u8], number: u8) -> Vec<u8> {
    let [high, low] = block_crc(block, number).to_be_bytes();
    let mut octets = vec![number << 1 | high, low];
    octets.extend_from_slice(block);
    octets
}

struct Head {
    format: TextFormat,
    confirmed: bool,
    sap: u8,
    pad: usize,
    blocks: usize,
}

fn data_header(route: Route, head: &Head) -> Vec<bool> {
    let (pad, blocks) = (head.pad as u64, head.blocks as u64);
    let defined = head.format == TextFormat::Hytera;
    let format = match (defined, head.confirmed) {
        (true, _) => FORMAT_DEFINED,
        (false, true) => FORMAT_CONFIRMED,
        (false, false) => FORMAT_UNCONFIRMED,
    };
    let (high, low) = if defined {
        (blocks >> 4, blocks & 0xF)
    } else {
        (pad >> 4, pad & 0xF)
    };
    let mut payload = bits(u64::from(route.group), 1);
    payload.extend(bits(u64::from(head.confirmed), 1));
    payload.extend(bits(high, 2));
    payload.extend(bits(u64::from(format), 4));
    payload.extend(bits(u64::from(head.sap), 4));
    payload.extend(bits(low, 4));
    payload.extend(bits(u64::from(route.to), 24));
    payload.extend(bits(u64::from(route.from), 24));
    if defined {
        payload.extend(bits(u64::from(DEFINED_UTF16_LE), 6));
        payload.extend(bits(u64::from(head.confirmed), 1));
        payload.extend(bits(1, 1));
        payload.extend(bits(pad * 8, 8));
    } else {
        const FULL_MESSAGE: u64 = 0x80;
        const RESYNCHRONIZED_AND_WHOLE: u64 = 0x88;
        payload.extend(bits(FULL_MESSAGE | blocks, 8));
        payload.extend(bits(
            u64::from(head.confirmed) * RESYNCHRONIZED_AND_WHOLE,
            8,
        ));
    }
    with_crc(payload, DATA_HEADER_MASK)
}

/// The packet padded to whole blocks with its checksum last, and how many octets are padding.
fn sealed(mut packet: Vec<u8>, block: usize) -> (Vec<u8>, usize) {
    let whole = (packet.len() + PACKET_CRC_OCTETS).next_multiple_of(block);
    let pad = whole - PACKET_CRC_OCTETS - packet.len();
    packet.resize(whole - PACKET_CRC_OCTETS, 0);
    let crc = packet_crc(&packet);
    packet.extend_from_slice(&crc);
    (packet, pad)
}

fn hytera(text: &str) -> Vec<u8> {
    let mut packet = HYTERA_SINGLE.to_vec();
    packet.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    packet
}

fn motorola(route: Route, text: &str, id: u16) -> Vec<u8> {
    let sequence = TMS_EXTENSION | (id & TMS_SEQUENCE) as u8;
    let mut message = vec![TMS_FLAGS, 0, sequence, TMS_UTF16_LE];
    message.extend("\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    message.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let mut body = (message.len() as u16).to_be_bytes().to_vec();
    body.extend(message);
    datagram(route, id, PORT_TMS, &body)
}

fn network_address(network: u8, id: u32) -> [u8; 4] {
    let [_, high, middle, low] = id.to_be_bytes();
    [network, high, middle, low]
}

fn datagram(route: Route, id: u16, port: u16, body: &[u8]) -> Vec<u8> {
    let network = if route.group {
        GROUP_NETWORK
    } else {
        RADIO_NETWORK
    };
    let source = network_address(RADIO_NETWORK, route.from);
    let destination = network_address(network, route.to);
    let udp_length = (UDP_HEADER + body.len()) as u16;

    let mut udp = Vec::with_capacity(UDP_HEADER + body.len());
    udp.extend(port.to_be_bytes());
    udp.extend(port.to_be_bytes());
    udp.extend(udp_length.to_be_bytes());
    udp.extend([0, 0]);
    udp.extend_from_slice(body);
    let [high, low] = udp_length.to_be_bytes();
    let pseudo = [0, PROTOCOL_UDP, high, low];
    let sum = internet_checksum(&[&source, &destination, &pseudo, &udp]);
    udp[6..8].copy_from_slice(&if sum == 0 { u16::MAX } else { sum }.to_be_bytes());

    let mut ip = vec![0x45, 0];
    ip.extend((IPV4_MIN_HEADER as u16 + udp_length).to_be_bytes());
    ip.extend(id.to_be_bytes());
    ip.extend([0, 0, HOPS, PROTOCOL_UDP, 0, 0]);
    ip.extend(source);
    ip.extend(destination);
    let sum = internet_checksum(&[&ip]);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    ip.extend(udp);
    ip
}

/// The checksum of IPv4 and UDP over `parts`, all but the last of even length.
fn internet_checksum(parts: &[&[u8]]) -> u16 {
    let sum: u32 = parts
        .iter()
        .flat_map(|part| part.chunks(2))
        .map(|pair| u32::from(pair[0]) << 8 | u32::from(pair.get(1).copied().unwrap_or(0)))
        .sum();
    let folded = (sum & 0xFFFF) + (sum >> 16);
    !((folded & 0xFFFF) + (folded >> 16)) as u16
}

fn standard(route: Route, text: &str, id: u16) -> Vec<u8> {
    let body: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    datagram(route, id, PORT_TEXT, &body)
}

/// A line break high octet first, then the text and a null low octet first.
fn anytone(route: Route, text: &str, id: u16) -> Vec<u8> {
    let mut body = STANDARD_LINE_BREAK.to_vec();
    body.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    datagram(route, id, PORT_TEXT, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The IPv4 packet, padding and checksum of a registration a radio sent, off the air.
    const REGISTRATION: [u8; 48] = [
        0x45, 0x01, 0x00, 0x28, 0xF6, 0x5D, 0x00, 0x00, 0x40, 0x11, 0x0D, 0x06, 0x0C, 0x00, 0x5D,
        0xFE, 0x0D, 0x00, 0x00, 0x63, 0x0F, 0xA5, 0x0F, 0xA5, 0x00, 0x14, 0x09, 0x5C, 0x00, 0x0A,
        0xF0, 0x20, 0x05, 0x32, 0x34, 0x30, 0x36, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xD2,
        0x64, 0x0C, 0x95,
    ];

    #[test]
    fn the_packet_checksum_is_the_one_a_radio_sent() {
        assert_eq!(packet_crc(&REGISTRATION[..44]), REGISTRATION[44..]);
    }

    #[test]
    fn the_header_checksums_are_the_ones_a_radio_sent() {
        let ip = &REGISTRATION[..20];
        assert_eq!(internet_checksum(&[ip]), 0);
        let udp = &REGISTRATION[20..40];
        let pseudo = [0, PROTOCOL_UDP, 0, 20];
        assert_eq!(internet_checksum(&[&ip[12..20], &pseudo, udp]), 0);
    }

    /// The IPv4 packet of a text an `AnyTone` AT-D890UV sent, but for the parts an identifier,
    /// a lifetime and their checksums differ in.
    #[test]
    fn a_text_for_an_anytone_is_laid_out_as_it_sends_its_own() {
        const HELLO: [u8; 18] = [
            0x00, 0x0D, 0x00, 0x0A, 0x48, 0x00, 0x65, 0x00, 0x6C, 0x00, 0x6C, 0x00, 0x6F, 0x00,
            0x21, 0x00, 0x00, 0x00,
        ];
        let route = Route {
            color_code: 5,
            group: false,
            to: 7001,
            from: 1498,
        };
        let packet = anytone(route, "Hello!", 0);
        assert_eq!(packet.len(), 46);
        assert_eq!(packet[12..20], [0x0C, 0, 0x05, 0xDA, 0x0C, 0, 0x1B, 0x59]);
        assert_eq!(packet[20..24], [0x13, 0x98, 0x13, 0x98]);
        assert_eq!(packet[28..], HELLO);
    }

    #[test]
    fn our_own_datagram_sums_up() {
        let route = Route {
            color_code: 1,
            group: true,
            to: 9,
            from: 2_621_001,
        };
        let packet = motorola(route, "odd", 7);
        assert_eq!(internet_checksum(&[&packet[..20]]), 0);
        assert_eq!(packet[16], GROUP_NETWORK);
    }
}
