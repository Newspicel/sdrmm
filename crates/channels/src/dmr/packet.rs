//! Packet data: the blocks a data header announces, put back together and read.

use sdrmm_dsp::{crc32_mpeg_update, field_msb, pack_msb_slice};

use super::dmr_crc16;

mod cipher;
mod service;

pub(crate) use cipher::{PacketCipher, basic};
pub(crate) use service::{
    Content, DEFINED_UTF16_LE, HYTERA_SINGLE, PORT_TEXT, STANDARD_LINE_BREAK,
};

pub(crate) const FORMAT_UNIFIED: u8 = 0;
const FORMAT_RESPONSE: u8 = 1;
pub(crate) const FORMAT_UNCONFIRMED: u8 = 2;
pub(crate) const FORMAT_CONFIRMED: u8 = 3;
pub(crate) const FORMAT_DEFINED: u8 = 13;
const FORMAT_SHORT: u8 = 14;
pub(crate) const FORMAT_PROPRIETARY: u8 = 15;

pub(crate) const SAP_NETWORK_INTERFACE: u8 = 1;
pub(crate) const SAP_UDP_IP_COMPRESSED: u8 = 3;
pub(crate) const SAP_IP_PACKET_DATA: u8 = 4;
/// A second, proprietary header follows and names the service itself.
pub(crate) const SAP_PROPRIETARY: u8 = 9;
pub(crate) const SAP_SHORT_DATA: u8 = 10;

pub(crate) const PORT_TMS: u16 = 4007;
pub(crate) const PORT_ID_TEXT_UTF16BE: u8 = 1;

const CONFIRMED_BLOCK_HEADER: usize = 2;
pub(crate) const PACKET_CRC_OCTETS: usize = 4;
const UNIFIED_CRC_OCTETS: usize = 2;
const CRC9_POLY: u16 = 0x059;
const DBSN_BITS: u32 = 7;
const RATE_HALF_OCTETS: usize = 12;
const RATE_ONE_OCTETS: usize = 24;

/// What a proprietary header adds ahead of the first block when it opens network interface data.
const NETWORK_HEAD: usize = 10;
/// The part of that head neither its cipher nor its checksum covers.
const NETWORK_CLEAR: usize = 3;

pub(crate) const IPV4_MIN_HEADER: usize = 20;
pub(crate) const UDP_HEADER: usize = 8;
pub(crate) const PROTOCOL_UDP: u8 = 17;

/// How the octets of a packet are to be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// What its service access point says.
    Service,
    /// Defined short data, with its data format.
    Defined(u8),
    Raw,
    /// Unified data transport, with its format.
    Unified(u8),
}

/// What a data header says about the packet whose blocks follow it.
#[derive(Clone)]
pub(crate) struct Header {
    pub(crate) sap: u8,
    pub(crate) blocks: u8,
    pub(crate) pad_bits: usize,
    pub(crate) confirmed: bool,
    pub(crate) group: bool,
    pub(crate) source: u32,
    pub(crate) destination: u32,
    pub(crate) shape: Shape,
}

impl Header {
    /// Reads a header that announces blocks; the others are left alone.
    pub(crate) fn read(payload: &[bool; 96]) -> Option<Self> {
        let format = field_msb(payload, 4, 4) as u8;
        let wants_receipt = payload[1];
        let pad_octets = usize::from(payload[3]) << 4 | field_msb(payload, 12, 4) as usize;
        let (shape, blocks, pad_bits, confirmed) = match format {
            FORMAT_UNIFIED => (
                Shape::Unified(field_msb(payload, 12, 4) as u8),
                field_msb(payload, 70, 2) as u8 + 1,
                field_msb(payload, 64, 5) as usize * 4,
                false,
            ),
            FORMAT_UNCONFIRMED | FORMAT_CONFIRMED => (
                Shape::Service,
                field_msb(payload, 65, 7) as u8,
                pad_octets * 8,
                format == FORMAT_CONFIRMED,
            ),
            FORMAT_DEFINED | FORMAT_SHORT => (
                if format == FORMAT_DEFINED {
                    Shape::Defined(field_msb(payload, 64, 6) as u8)
                } else {
                    Shape::Raw
                },
                appended_blocks(payload),
                field_msb(payload, 72, 8) as usize,
                wants_receipt,
            ),
            _ => return None,
        };
        Some(Self {
            sap: field_msb(payload, 8, 4) as u8,
            blocks,
            pad_bits,
            confirmed,
            group: payload[0],
            destination: field_msb(payload, 16, 24),
            source: field_msb(payload, 40, 24),
            shape,
        })
        .filter(|header| header.blocks > 0)
    }
}

fn appended_blocks(payload: &[bool; 96]) -> u8 {
    (field_msb(payload, 2, 2) << 4 | field_msb(payload, 12, 4)) as u8
}

/// What a data header is called and what it says for itself.
pub(crate) fn header_readout(payload: &[bool; 96]) -> (&'static str, String) {
    let sap = field_msb(payload, 8, 4);
    let blocks = |count: u8| format!("SAP {sap:X}, {count} block(s)");
    match field_msb(payload, 4, 4) as u8 {
        FORMAT_UNIFIED => (
            "unified data transport header",
            blocks(field_msb(payload, 70, 2) as u8 + 1),
        ),
        FORMAT_RESPONSE => ("response header", response(payload).to_owned()),
        FORMAT_UNCONFIRMED => (
            "unconfirmed data header",
            blocks(field_msb(payload, 65, 7) as u8),
        ),
        FORMAT_CONFIRMED => (
            "confirmed data header",
            blocks(field_msb(payload, 65, 7) as u8),
        ),
        FORMAT_DEFINED => ("defined data header", blocks(appended_blocks(payload))),
        FORMAT_SHORT if appended_blocks(payload) == 0 => (
            "status message",
            format!("status {}", field_msb(payload, 70, 10)),
        ),
        FORMAT_SHORT => ("raw data header", blocks(appended_blocks(payload))),
        _ => ("data header", blocks(field_msb(payload, 65, 7) as u8)),
    }
}

/// ETSI TS 102 361-1, table 8.3.
fn response(payload: &[bool; 96]) -> &'static str {
    match (field_msb(payload, 72, 2), field_msb(payload, 74, 3)) {
        (0, 1) => "all blocks received",
        (1, 0) => "illegal format",
        (1, 1) => "packet checksum failed",
        (1, 2) => "memory full",
        (1, 3) => "out of sequence",
        (1, 4) => "undeliverable",
        (1, 5) => "packet out of sequence",
        (1, 6) => "invalid user disallowed",
        (2, 0) => "some blocks to be repeated",
        _ => "reserved response",
    }
}

/// What a proprietary header adds to the packet it belongs to.
pub(crate) enum Extension {
    /// Motorola network interface data, whose first octets are in the header.
    Network,
    Cipher(PacketCipher),
    Unknown,
}

impl Extension {
    fn read(octets: &[u8; NETWORK_HEAD]) -> Self {
        if octets[1] == super::privacy::MOTOROLA && octets[0] >> 4 == SAP_NETWORK_INTERFACE {
            Self::Network
        } else {
            PacketCipher::read(octets).map_or(Self::Unknown, Self::Cipher)
        }
    }
}

/// The blocks of one packet as they arrive on a timeslot.
#[derive(Default)]
pub(crate) struct Assembly {
    header: Option<Header>,
    cipher: Option<PacketCipher>,
    network: bool,
    data: Vec<u8>,
    left: u8,
    whole: bool,
}

impl Assembly {
    pub(crate) fn start(&mut self, header: Header) {
        self.left = header.blocks;
        self.whole = true;
        self.cipher = None;
        self.network = false;
        self.data.clear();
        self.header = Some(header);
    }

    /// The packet whose blocks have not all arrived.
    pub(crate) fn under_way(&self) -> Option<&Header> {
        self.header.as_ref()
    }

    /// Takes a proprietary header, which counts as one of the blocks to follow.
    pub(crate) fn extend(&mut self, payload: &[bool; 96]) -> Extension {
        let mut octets = [0; NETWORK_HEAD];
        pack_msb_slice(&payload[..NETWORK_HEAD * 8], &mut octets);
        let extension = Extension::read(&octets);
        let Some(header) = self.header.as_mut().filter(|_| self.data.is_empty()) else {
            return extension;
        };
        if header.sap == SAP_PROPRIETARY {
            header.sap = octets[0] >> 4;
        }
        match extension {
            Extension::Network => {
                self.network = true;
                self.data.extend_from_slice(&octets);
            }
            Extension::Cipher(cipher) => self.cipher = Some(cipher),
            Extension::Unknown => {}
        }
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            self.header = None;
        }
        extension
    }

    /// Takes one data block; hands back the packet once its last block is in.
    pub(crate) fn block(&mut self, block: &[u8]) -> Option<Packet> {
        let header = self.header.as_ref()?;
        let payload = if header.confirmed {
            if block.len() <= CONFIRMED_BLOCK_HEADER {
                return None;
            }
            self.whole &= block_crc_holds(block);
            &block[CONFIRMED_BLOCK_HEADER..]
        } else {
            block
        };
        self.data.extend_from_slice(payload);
        self.left = self.left.saturating_sub(1);
        if self.left == 0 { self.take() } else { None }
    }

    fn take(&mut self) -> Option<Packet> {
        let header = self.header.take()?;
        let mut data = std::mem::take(&mut self.data);
        let (verified, trim) = if let Shape::Unified(_) = header.shape {
            (unified_crc_holds(&data), UNIFIED_CRC_OCTETS)
        } else {
            (
                packet_crc_holds(&data, self.network),
                header.pad_bits / 8 + PACKET_CRC_OCTETS,
            )
        };
        data.truncate(data.len().checked_sub(trim)?);
        Some(Packet {
            header,
            data,
            whole: self.whole && verified,
            network: self.network,
            cipher: self.cipher.take(),
            undone: None,
        })
    }
}

/// A packet with its blocks back in order and its padding and checksum off.
pub(crate) struct Packet {
    pub(crate) header: Header,
    pub(crate) data: Vec<u8>,
    /// Whether every block of it passed the checksum it carries, and so did the packet.
    pub(crate) whole: bool,
    network: bool,
    pub(crate) cipher: Option<PacketCipher>,
    /// The cipher taken off the packet, by name.
    pub(crate) undone: Option<String>,
}

impl Packet {
    pub(crate) fn content(&self) -> Content {
        if self.cipher.is_some() && self.undone.is_none() {
            return Content::Locked(self.data.len());
        }
        self.read(&self.data)
    }

    fn read(&self, data: &[u8]) -> Content {
        match self.header.shape {
            Shape::Defined(format) => service::defined(format, data),
            Shape::Unified(format) => service::unified(format, data, self.header.pad_bits),
            Shape::Raw => Content::Octets(data.len()),
            Shape::Service if self.network => service::network_interface(data),
            Shape::Service => match self.header.sap {
                SAP_IP_PACKET_DATA => service::ipv4(data),
                SAP_UDP_IP_COMPRESSED => service::compressed(data),
                _ => Content::Octets(data.len()),
            },
        }
    }

    fn clear_octets(&self) -> usize {
        if self.network { NETWORK_CLEAR } else { 0 }
    }
}

/// The packet checksum, run over 16-bit words low octet first and sent low octet first.
pub(crate) fn packet_crc(octets: &[u8]) -> [u8; PACKET_CRC_OCTETS] {
    octets
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0, |crc, &[high, low]| crc32_mpeg_update(crc, &[low, high]))
        .to_le_bytes()
}

/// Network interface data leaves its clear octets and the one before the checksum out of it.
fn packet_crc_holds(data: &[u8], network: bool) -> bool {
    let (from, spared) = if network { (NETWORK_CLEAR, 1) } else { (0, 0) };
    data.split_last_chunk::<PACKET_CRC_OCTETS>()
        .and_then(|(covered, sent)| {
            let end = covered.len().checked_sub(spared)?;
            Some(packet_crc(covered.get(from..end)?) == *sent)
        })
        .unwrap_or(false)
}

fn unified_crc_holds(data: &[u8]) -> bool {
    data.split_last_chunk::<UNIFIED_CRC_OCTETS>()
        .is_some_and(|(covered, sent)| dmr_crc16(covered) == u16::from_be_bytes(*sent))
}

fn block_crc_holds(block: &[u8]) -> bool {
    let sent = (u16::from(block[0] & 1) << 8) | u16::from(block[1]);
    block_crc(&block[CONFIRMED_BLOCK_HEADER..], block[0] >> 1) == sent
}

/// The checksum a confirmed block carries, under the mask of the rate its length tells.
pub(crate) fn block_crc(data: &[u8], dbsn: u8) -> u16 {
    let mask = match data.len() + CONFIRMED_BLOCK_HEADER {
        RATE_HALF_OCTETS => 0x10F,
        RATE_ONE_OCTETS => 0x0F0,
        _ => 0,
    };
    crc9(data, dbsn) ^ mask
}

/// The checksum a confirmed data block carries: its payload, then the block number, then nine
/// zeroes shifted through the generator.
fn crc9(data: &[u8], dbsn: u8) -> u16 {
    let mut rest = 0u16;
    let feed = |bit: bool, rest: &mut u16| {
        *rest = (*rest << 1) | u16::from(bit);
        if *rest & 0x200 != 0 {
            *rest ^= 0x200 | CRC9_POLY;
        }
    };
    for byte in data {
        for shift in (0..8).rev() {
            feed(byte >> shift & 1 == 1, &mut rest);
        }
    }
    for shift in (0..DBSN_BITS).rev() {
        feed(dbsn >> shift & 1 == 1, &mut rest);
    }
    for _ in 0..9 {
        feed(false, &mut rest);
    }
    rest & 0x1FF
}

#[cfg(test)]
mod tests;
