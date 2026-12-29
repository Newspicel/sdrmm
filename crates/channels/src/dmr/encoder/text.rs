//! A text message as the packet data a DMR radio shows as one.

use sdrmm_dsp::crc32_mpeg_update;
use sdrmm_modem::synth::bits;
use sdrmm_wire::labelled;
use serde::{Deserialize, Serialize};

use crate::dmr::{
    DATA_HEADER_MASK, DT_DATA_HEADER, DT_RATE_HALF_DATA,
    air::{data_burst, with_crc},
    packet::{
        FORMAT_UNCONFIRMED, IPV4_MIN_HEADER, PACKET_CRC_OCTETS, PORT_ID_TEXT_UTF16BE, PORT_TMS,
        PROTOCOL_UDP, SAP_IP_PACKET_DATA, SAP_UDP_IP_COMPRESSED, UDP_HEADER,
    },
};

/// UTF-16 units one message holds.
pub(super) const MAX_TEXT: usize = 140;
const BLOCK_OCTETS: usize = 12;
const RADIO_NETWORK: u8 = 12;
const GROUP_NETWORK: u8 = 225;
const GROUP_NETWORK_ID: u8 = 2;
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
    Standard,
}

labelled! {
    TextFormat {
        Motorola => "Motorola": "TMS over UDP 4007, called M-SMS on many radios",
        Standard => "DMR standard": "ETSI TS 102 361-3 text",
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

/// The data header and the blocks after it.
pub(super) fn text_bursts(route: Route, format: TextFormat, text: &str, id: u16) -> Vec<Vec<bool>> {
    let (sap, packet) = match format {
        TextFormat::Motorola => (SAP_IP_PACKET_DATA, motorola(route, text, id)),
        TextFormat::Standard => (SAP_UDP_IP_COMPRESSED, standard(route, text, id)),
    };
    let (octets, pad) = sealed(packet);
    let blocks = octets.as_chunks::<BLOCK_OCTETS>().0;
    let mut bursts = vec![data_burst(
        route.color_code,
        DT_DATA_HEADER,
        &data_header(route, sap, pad, blocks.len()),
    )];
    bursts.extend(blocks.iter().map(|block| {
        let payload: Vec<bool> = block.iter().flat_map(|&b| bits(u64::from(b), 8)).collect();
        data_burst(route.color_code, DT_RATE_HALF_DATA, &payload)
    }));
    bursts
}

fn data_header(route: Route, sap: u8, pad: usize, blocks: usize) -> Vec<bool> {
    const FULL_MESSAGE: u64 = 0x80;
    let mut head = bits(u64::from(route.group), 1);
    head.extend(bits(0, 2));
    head.extend(bits(pad as u64 >> 4, 1));
    head.extend(bits(u64::from(FORMAT_UNCONFIRMED), 4));
    head.extend(bits(u64::from(sap), 4));
    head.extend(bits(pad as u64 & 0xF, 4));
    head.extend(bits(u64::from(route.to), 24));
    head.extend(bits(u64::from(route.from), 24));
    head.extend(bits(FULL_MESSAGE | blocks as u64, 8));
    head.extend(bits(0, 8));
    with_crc(head, DATA_HEADER_MASK)
}

/// The packet padded to whole blocks with its checksum last, and how many octets are padding.
fn sealed(mut packet: Vec<u8>) -> (Vec<u8>, usize) {
    let whole = (packet.len() + PACKET_CRC_OCTETS).next_multiple_of(BLOCK_OCTETS);
    let pad = whole - PACKET_CRC_OCTETS - packet.len();
    packet.resize(whole - PACKET_CRC_OCTETS, 0);
    let crc = packet_crc(&packet);
    packet.extend_from_slice(&crc);
    (packet, pad)
}

/// The packet checksum, run over 16-bit words low octet first and sent low octet first.
fn packet_crc(octets: &[u8]) -> [u8; PACKET_CRC_OCTETS] {
    octets
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0, |crc, &[high, low]| crc32_mpeg_update(crc, &[low, high]))
        .to_le_bytes()
}

fn motorola(route: Route, text: &str, id: u16) -> Vec<u8> {
    let sequence = TMS_EXTENSION | (id & TMS_SEQUENCE) as u8;
    let mut message = vec![TMS_FLAGS, 0, sequence, TMS_UTF16_LE];
    message.extend("\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    message.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let mut body = (message.len() as u16).to_be_bytes().to_vec();
    body.extend(message);
    datagram(route, id, &body)
}

fn network_address(network: u8, id: u32) -> [u8; 4] {
    let [_, high, middle, low] = id.to_be_bytes();
    [network, high, middle, low]
}

fn datagram(route: Route, id: u16, body: &[u8]) -> Vec<u8> {
    let network = if route.group {
        GROUP_NETWORK
    } else {
        RADIO_NETWORK
    };
    let source = network_address(RADIO_NETWORK, route.from);
    let destination = network_address(network, route.to);
    let udp_length = (UDP_HEADER + body.len()) as u16;

    let mut udp = Vec::with_capacity(UDP_HEADER + body.len());
    udp.extend(PORT_TMS.to_be_bytes());
    udp.extend(PORT_TMS.to_be_bytes());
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
    let mut packet = id.to_be_bytes().to_vec();
    packet.push(if route.group { GROUP_NETWORK_ID } else { 0 });
    packet.extend([PORT_ID_TEXT_UTF16BE; 2]);
    packet.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    packet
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
