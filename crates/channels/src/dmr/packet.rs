//! Packet data: the blocks a data header announces, put back together and read.

use sdrmm_dsp::field_msb;
use sdrmm_wire::DvFrame;

pub(crate) const FORMAT_UNCONFIRMED: u8 = 2;
const FORMAT_CONFIRMED: u8 = 3;

pub(crate) const SAP_UDP_IP_COMPRESSED: u8 = 3;
pub(crate) const SAP_IP_PACKET_DATA: u8 = 4;

const PORT_LRRP: u16 = 4001;
const PORT_LOCATION_INTERFACE: u16 = 4004;
const PORT_ARS: u16 = 4005;
pub(crate) const PORT_TMS: u16 = 4007;
const PORT_TEXT_UTF16BE: u16 = 5016;

const PORT_ID_EXTENDED: u8 = 0;
pub(crate) const PORT_ID_TEXT_UTF16BE: u8 = 1;
const PORT_ID_LOCATION_INTERFACE: u8 = 2;

const CONFIRMED_BLOCK_HEADER: usize = 2;
pub(crate) const PACKET_CRC_OCTETS: usize = 4;
const CRC9_POLY: u16 = 0x059;
const DBSN_BITS: u32 = 7;

pub(crate) const IPV4_MIN_HEADER: usize = 20;
pub(crate) const UDP_HEADER: usize = 8;
pub(crate) const PROTOCOL_UDP: u8 = 17;

const COMPRESSED_HEADER: usize = 5;

/// What a data header says about the packet whose blocks follow it.
#[derive(Clone)]
pub(crate) struct Header {
    pub(crate) sap: u8,
    pub(crate) blocks: u8,
    pub(crate) pad_octets: u8,
    pub(crate) confirmed: bool,
    pub(crate) group: bool,
    pub(crate) source: u32,
    pub(crate) destination: u32,
}

impl Header {
    /// Reads a confirmed or unconfirmed packet header; other formats carry no block payload of
    /// this shape and are left alone.
    pub(crate) fn read(payload: &[bool; 96]) -> Option<Self> {
        let format = field_msb(payload, 4, 4) as u8;
        let confirmed = match format {
            FORMAT_CONFIRMED => true,
            FORMAT_UNCONFIRMED => false,
            _ => return None,
        };
        let pad_octets = ((u8::from(payload[3]) << 4) | field_msb(payload, 12, 4) as u8) & 0x1F;
        Some(Self {
            sap: field_msb(payload, 8, 4) as u8,
            blocks: field_msb(payload, 65, 7) as u8,
            pad_octets,
            confirmed,
            group: payload[0],
            destination: field_msb(payload, 16, 24),
            source: field_msb(payload, 40, 24),
        })
    }
}

/// The blocks of one packet as they arrive on a timeslot.
#[derive(Default)]
pub(crate) struct Assembly {
    header: Option<Header>,
    data: Vec<u8>,
    left: u8,
    whole: bool,
}

impl Assembly {
    pub(crate) fn start(&mut self, header: Header) {
        self.left = header.blocks;
        self.whole = true;
        self.data.clear();
        self.header = (header.blocks > 0).then_some(header);
    }

    /// Whether a header has asked for blocks that have not all arrived.
    pub(crate) fn assembling(&self) -> bool {
        self.header.is_some()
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
        let trim = usize::from(header.pad_octets) + PACKET_CRC_OCTETS;
        let keep = self.data.len().checked_sub(trim)?;
        let data = self.data[..keep].to_vec();
        self.data.clear();
        Some(Packet {
            header,
            data,
            whole: self.whole,
        })
    }
}

/// A packet with its blocks back in order and its padding and checksum off.
pub(crate) struct Packet {
    pub(crate) header: Header,
    pub(crate) data: Vec<u8>,
    /// Whether every block of it passed the checksum it carries.
    pub(crate) whole: bool,
}

impl Packet {
    pub(crate) fn content(&self) -> Content {
        match self.header.sap {
            SAP_IP_PACKET_DATA => from_ipv4(&self.data),
            SAP_UDP_IP_COMPRESSED => from_compressed(&self.data),
            _ => Content::Octets(self.data.len()),
        }
    }
}

/// What the octets of a packet turn out to say.
pub(crate) enum Content {
    Registration {
        device: String,
        refresh: bool,
    },
    Deregistration,
    Query,
    Acknowledgement,
    Text {
        text: String,
    },
    Position {
        lat: f64,
        lon: f64,
        radius_m: Option<f64>,
        speed: Option<f64>,
        heading: Option<f64>,
    },
    Datagram {
        source_port: u16,
        destination_port: u16,
        octets: usize,
    },
    Octets(usize),
}

impl Content {
    pub(crate) fn apply(&self, frame: &mut DvFrame) {
        match self {
            Self::Registration { device, refresh } => {
                frame.opcode = Some(
                    if *refresh {
                        "ARS registration refresh"
                    } else {
                        "ARS registration"
                    }
                    .to_owned(),
                );
                frame.text = Some(device.clone());
            }
            Self::Deregistration => frame.opcode = Some("ARS deregistration".to_owned()),
            Self::Query => frame.opcode = Some("ARS query".to_owned()),
            Self::Acknowledgement => frame.opcode = Some("ARS acknowledgement".to_owned()),
            Self::Text { text } => {
                frame.opcode = Some("text message".to_owned());
                frame.text = Some(text.clone());
            }
            Self::Position {
                lat,
                lon,
                radius_m,
                speed,
                heading,
            } => {
                frame.opcode = Some("location report".to_owned());
                frame.lat = Some(*lat);
                frame.lon = Some(*lon);
                frame.position_error_m = radius_m.map(|radius| radius.round().max(0.0) as u32);
                frame.data = Some(position_readout(*speed, *heading));
            }
            Self::Datagram {
                source_port,
                destination_port,
                octets,
            } => {
                frame.opcode = Some("packet data".to_owned());
                frame.data = Some(format!(
                    "UDP {source_port} to {destination_port}, {octets} octet(s)"
                ));
            }
            Self::Octets(octets) => frame.data = Some(format!("{octets} octet(s)")),
        }
    }
}

fn position_readout(speed: Option<f64>, heading: Option<f64>) -> String {
    match (speed, heading) {
        (Some(speed), Some(heading)) => format!("{speed:.1} m/s, heading {heading:.0}"),
        (Some(speed), None) => format!("{speed:.1} m/s"),
        (None, Some(heading)) => format!("heading {heading:.0}"),
        (None, None) => "position".to_owned(),
    }
}

fn block_crc_holds(block: &[u8]) -> bool {
    let sent = (u16::from(block[0] & 1) << 8) | u16::from(block[1]);
    crc9(&block[CONFIRMED_BLOCK_HEADER..], block[0] >> 1) == sent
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

fn from_ipv4(data: &[u8]) -> Content {
    let Some(&first) = data.first() else {
        return Content::Octets(0);
    };
    let header = usize::from(first & 0x0F) * 4;
    if first >> 4 != 4 || header < IPV4_MIN_HEADER || data.len() < header + UDP_HEADER {
        return Content::Octets(data.len());
    }
    if data[9] != PROTOCOL_UDP {
        return Content::Octets(data.len());
    }
    let source = be16(&data[header..]);
    let destination = be16(&data[header + 2..]);
    datagram(source, destination, &data[header + UDP_HEADER..])
}

/// The compressed UDP/IPv4 header of ETSI TS 102 361-3, table 7.14.
fn from_compressed(data: &[u8]) -> Content {
    if data.len() < COMPRESSED_HEADER {
        return Content::Octets(data.len());
    }
    let mut at = COMPRESSED_HEADER;
    let port = |id: u8, at: &mut usize| -> Option<u16> {
        match id {
            PORT_ID_EXTENDED => {
                let port = data.get(*at..*at + 2).map(be16)?;
                *at += 2;
                Some(port)
            }
            PORT_ID_TEXT_UTF16BE => Some(PORT_TEXT_UTF16BE),
            PORT_ID_LOCATION_INTERFACE => Some(PORT_LOCATION_INTERFACE),
            _ => None,
        }
    };
    let source = port(data[3] & 0x7F, &mut at);
    let destination = port(data[4] & 0x7F, &mut at);
    let (Some(source), Some(destination)) = (source, destination) else {
        return Content::Octets(data.len());
    };
    datagram(source, destination, data.get(at..).unwrap_or_default())
}

fn datagram(source_port: u16, destination_port: u16, body: &[u8]) -> Content {
    let ports = [source_port, destination_port];
    let known = if ports.contains(&PORT_ARS) {
        from_ars(body)
    } else if ports.contains(&PORT_TMS) {
        from_tms(body)
    } else if ports.contains(&PORT_LRRP) {
        from_lrrp(body)
    } else if ports.contains(&PORT_TEXT_UTF16BE) {
        utf16(body, true).map(|text| Content::Text { text })
    } else {
        None
    };
    known.unwrap_or(Content::Datagram {
        source_port,
        destination_port,
        octets: body.len(),
    })
}

/// The registration service a radio reports to when it comes up.
fn from_ars(body: &[u8]) -> Option<Content> {
    let head = *body.get(2)?;
    let extended = head & 0x80 != 0;
    let mut at = 3;
    let refresh = if extended {
        let header = *body.get(at)?;
        at += 1;
        header >> 5 & 0x03 == 2
    } else {
        false
    };
    match head & 0x0F {
        0 => {
            let len = usize::from(*body.get(at)?);
            at += 1;
            let device = String::from_utf8(body.get(at..at + len)?.to_vec()).ok()?;
            Some(Content::Registration { device, refresh })
        }
        1 => Some(Content::Deregistration),
        4 => Some(Content::Query),
        0x0F => Some(Content::Acknowledgement),
        _ => None,
    }
}

/// The text messaging service, whose messages are UTF-16 after an address.
fn from_tms(body: &[u8]) -> Option<Content> {
    let head = *body.get(2)?;
    let mut at = 3;
    let address = usize::from(*body.get(at)?);
    at += 1 + address;
    if head & 0x80 != 0 {
        let header = *body.get(at)?;
        at += 1;
        if header & 0x80 != 0 {
            at += 1;
        }
    }
    let text = utf16(body.get(at..)?, false)?;
    Some(Content::Text { text })
}

/// The location protocol Motorola radios answer with, as binary XML tokens.
fn from_lrrp(body: &[u8]) -> Option<Content> {
    let mut at = 1;
    while at < body.len() && body[at] & 0x80 != 0 {
        at += 1;
    }
    at += 1;
    let mut position = None;
    let mut radius_m = None;
    let mut speed = None;
    let mut heading = None;
    while let Some(&token) = body.get(at) {
        at += 1;
        let rest = body.get(at..)?;
        match token {
            0x66 | 0x69 => position = Some(point(rest)?),
            0x51 | 0x55 => {
                position = Some(point(rest)?);
                radius_m = Some(f64::from(be16(rest.get(8..10)?)) / 100.0);
            }
            0x6C => speed = Some(f64::from(be16(rest.get(0..2)?)) / 100.0),
            0x56 => heading = Some(f64::from(*rest.first()?) * 2.0),
            _ => {}
        }
        at += lrrp_token_length(token, rest)?;
    }
    let (lat, lon) = position?;
    Some(Content::Position {
        lat,
        lon,
        radius_m,
        speed,
        heading,
    })
}

/// How many octets a location token's value takes, the variable length ones counting their own
/// length octet.
fn lrrp_token_length(token: u8, rest: &[u8]) -> Option<usize> {
    Some(match token {
        0x22 | 0x37 => 1 + usize::from(*rest.first()?),
        0x23 | 0x36 | 0x56 | 0x61 | 0x73 | 0x4A => 1,
        0x6C => 2,
        0x34 => 5,
        0x66 => 8,
        0x51 => 10,
        0x69 => 11,
        0x55 => 15,
        0x38 | 0x3A | 0x50 | 0x52 | 0x54 | 0x57 | 0x62 | 0x64 => 0,
        _ => return None,
    })
}

/// Latitude keeps a hemisphere flag over 31 bits; longitude is signed over all 32.
fn point(rest: &[u8]) -> Option<(f64, f64)> {
    let lat = be32(rest.get(0..4)?);
    let lon = be32(rest.get(4..8)?) as i32;
    let south = lat & 0x8000_0000 != 0;
    let degrees = f64::from(lat & 0x7FFF_FFFF) * 180.0 / f64::from(u32::MAX);
    Some((
        if south { -degrees } else { degrees },
        f64::from(lon) * 360.0 / f64::from(u32::MAX),
    ))
}

fn utf16(body: &[u8], big_endian: bool) -> Option<String> {
    if body.is_empty() || !body.len().is_multiple_of(2) {
        return None;
    }
    let units = body.as_chunks::<2>().0.iter().map(|pair| {
        if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        }
    });
    let text: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .take_while(|unit| *unit != '\0')
        .collect();
    let printable = text
        .chars()
        .all(|unit| !unit.is_control() || unit == '\n' || unit == '\r');
    (printable && !text.is_empty()).then_some(text)
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests;
