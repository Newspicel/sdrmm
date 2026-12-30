//! What the octets of a packet say, by the service that sent them.

use sdrmm_wire::DvFrame;

use super::{IPV4_MIN_HEADER, PORT_ID_TEXT_UTF16BE, PORT_TMS, PROTOCOL_UDP, UDP_HEADER};

const PORT_HYTERA_TEXT: u16 = 3004;
const PORT_LRRP: u16 = 4001;
const PORT_LOCATION_INTERFACE: u16 = 4004;
pub(super) const PORT_ARS: u16 = 4005;
const PORT_VERTEX_TEXT: u16 = 5007;
pub(crate) const PORT_TEXT: u16 = 5016;

const PORT_ID_EXTENDED: u8 = 0;
const PORT_ID_LOCATION_INTERFACE: u8 = 2;

const COMPRESSED_HEADER: usize = 5;
const VERTEX_TEXT_AT: usize = 21;

pub(super) const DEFINED_BCD: u8 = 0x01;
const DEFINED_UTF8: u8 = 0x12;
pub(crate) const DEFINED_UTF16_LE: u8 = 0x15;
/// The unit Hytera radios put ahead of a text.
pub(crate) const HYTERA_SINGLE: [u8; 2] = [0, 1];
const HYTERA_PART: [u8; 2] = [1, 0];
const HYTERA_BLANK: [u8; 2] = [0, 0];
/// The highest value a decimal digit, `*` or `#` is stored as.
const LAST_DIGIT: u8 = 11;

/// What `AnyTone` radios put ahead of a text by the DMR standard.
pub(crate) const STANDARD_LINE_BREAK: [u8; 4] = [0, b'\r', 0, b'\n'];

const ANYTONE_COMMAND: &[u8] = b"QX CMD ";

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
    /// What `AnyTone` radios ask each other for over the text service, and the answers.
    Command(String),
    /// A message that is all in its name.
    Notice(&'static str),
    /// Encrypted, with no key for it.
    Locked(usize),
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
            Self::Command(command) => {
                frame.opcode = Some("AnyTone command".to_owned());
                frame.text = Some(command.clone());
            }
            Self::Notice(name) => frame.opcode = Some((*name).to_owned()),
            Self::Locked(octets) => {
                frame.opcode = Some("encrypted data".to_owned());
                frame.data = Some(format!("{octets} octet(s)"));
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

pub(super) fn ipv4(data: &[u8]) -> Content {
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
pub(super) fn compressed(data: &[u8]) -> Content {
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
            PORT_ID_TEXT_UTF16BE => Some(PORT_TEXT),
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
    } else if ports.contains(&PORT_TEXT) {
        from_standard_text(body)
    } else if ports.contains(&PORT_HYTERA_TEXT) {
        from_hytera_text(body)
    } else if ports.contains(&PORT_VERTEX_TEXT) {
        text(utf16(body.get(VERTEX_TEXT_AT..).unwrap_or_default(), true))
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

/// Motorola's text messaging service. The octets after the address go on while their top bit is
/// set; text is what follows, in whole UTF-16 units.
fn from_tms(body: &[u8]) -> Option<Content> {
    const EXTENDED: u8 = 0x80;
    const SYSTEM: u8 = 0x10;
    let length = usize::from(be16(body.get(..2)?));
    let message = &body[2..];
    let message = message.get(..length).unwrap_or(message);
    let (&head, rest) = message.split_first()?;
    let (&address, rest) = rest.split_first()?;
    let mut rest = rest.get(usize::from(address)..)?;
    match head & 0x1F {
        0x1F => return Some(Content::Notice("text message acknowledgement")),
        kind if kind & SYSTEM != 0 => return Some(Content::Notice("text service announcement")),
        _ => {}
    }
    if head & EXTENDED != 0 {
        while let Some((&octet, after)) = rest.split_first() {
            rest = after;
            if octet & EXTENDED == 0 {
                break;
            }
        }
        rest = &rest[rest.len() % 2..];
    }
    text(utf16(rest, false))
}

/// A text by the DMR standard, which is big endian; `AnyTone` radios send its letters low octet
/// first after a big endian line break.
fn from_standard_text(body: &[u8]) -> Option<Content> {
    let body = body.strip_prefix(&STANDARD_LINE_BREAK).unwrap_or(body);
    if body.starts_with(ANYTONE_COMMAND) {
        return eight_bit(body).map(Content::Command);
    }
    let blank = |octet: usize| {
        body.as_chunks::<2>()
            .0
            .iter()
            .filter(|unit| unit[octet] == 0 && unit[1 - octet] != 0)
            .count()
    };
    text(utf16(body, blank(0) >= blank(1)))
}

/// Hytera's text service between radios and a dispatcher: a frame around a request number, two
/// addresses and UTF-16LE text.
fn from_hytera_text(body: &[u8]) -> Option<Content> {
    const START: u8 = 0x09;
    const OPTION: u8 = 0x40;
    const HEAD: usize = 5;
    const ADDRESSES: usize = 12;
    let (&[start, flags, opcode, high, low], message) = body.split_first_chunk::<HEAD>()?;
    if start != START || flags & OPTION != 0 {
        return None;
    }
    let message = message.get(..usize::from(be16(&[high, low])))?;
    match opcode {
        0xA1 | 0xB1 => text(utf16(message.get(ADDRESSES..)?, false)),
        0xA2 | 0xB2 => Some(Content::Notice("text message acknowledgement")),
        _ => None,
    }
}

/// The location protocol Motorola radios answer with, as binary XML tokens.
fn from_lrrp(body: &[u8]) -> Option<Content> {
    let length = usize::from(*body.get(1)?);
    let body = body.get(..2 + length).unwrap_or(body);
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

/// Motorola data whose head left its IP and UDP headers out: the service, then its own octets.
pub(super) fn network_interface(data: &[u8]) -> Content {
    const SERVICE_AT: usize = 4;
    const BODY_AT: usize = 7;
    let (Some(&service), Some(body)) = (data.get(SERVICE_AT), data.get(BODY_AT..)) else {
        return Content::Octets(data.len());
    };
    match service {
        0x11 => from_lrrp(body),
        0x33 => from_ars(body),
        _ => None,
    }
    .unwrap_or(Content::Octets(body.len()))
}

/// Defined short data, by the formats of ETSI TS 102 361-1, table 9.50.
pub(super) fn defined(format: u8, data: &[u8]) -> Content {
    let read = match format {
        DEFINED_BCD => hytera_latin(data).or_else(|| Some(digits(data, data.len() * 2))),
        0x02 => Some(seven_bit(data, data.len() * 8 / 7)),
        0x03..=0x11 => eight_bit(data),
        DEFINED_UTF8 => std::str::from_utf8(data).ok().and_then(printable),
        0x13 | 0x14 => utf16(data, true),
        DEFINED_UTF16_LE => utf16(after_hytera_prefix(data), false),
        0x16 | 0x17 => utf32(data, u32::from_be_bytes),
        0x18 => utf32(data, u32::from_le_bytes),
        _ => None,
    };
    text(read).unwrap_or(Content::Octets(data.len()))
}

/// Hytera puts a head of a few small units ahead of its text.
fn after_hytera_prefix(mut data: &[u8]) -> &[u8] {
    while let Some((&(HYTERA_SINGLE | HYTERA_BLANK | HYTERA_PART), rest)) =
        data.split_first_chunk::<2>()
    {
        data = rest;
    }
    data
}

/// The UTF-16LE text some radios send in Hytera's layout under the name of decimal digits.
fn hytera_latin(data: &[u8]) -> Option<String> {
    let units = after_hytera_prefix(data);
    let headed = units.len() < data.len();
    let latin = units.as_chunks::<2>().0.iter().all(|unit| unit[1] == 0);
    let no_digits = units
        .iter()
        .any(|octet| octet >> 4 > LAST_DIGIT || octet & 0xF > LAST_DIGIT);
    (headed && (latin || no_digits))
        .then(|| utf16(units, false))
        .flatten()
}

/// Unified data transport, by the formats of ETSI TS 102 361-1, table 9.51.
pub(super) fn unified(format: u8, data: &[u8], pad_bits: usize) -> Content {
    const ADDRESS: usize = 4;
    let bits = (data.len() * 8).saturating_sub(pad_bits);
    let data = &data[..bits.div_ceil(8)];
    let read = match format {
        2 => Some(digits(data, bits / 4)),
        3 => Some(seven_bit(data, bits / 7)),
        4 => eight_bit(data),
        7 => utf16(data, true),
        10 => data.get(ADDRESS..).and_then(|data| utf16(data, true)),
        _ => None,
    };
    text(read).unwrap_or(Content::Octets(data.len()))
}

fn text(read: Option<String>) -> Option<Content> {
    read.filter(|text| !text.trim().is_empty())
        .map(|text| Content::Text {
            text: text.trim().to_owned(),
        })
}

fn digits(data: &[u8], count: usize) -> String {
    data.iter()
        .flat_map(|octet| [octet >> 4, octet & 0xF])
        .take(count)
        .filter_map(|digit| match digit {
            0..=9 => Some(char::from(b'0' + digit)),
            10 => Some('*'),
            LAST_DIGIT => Some('#'),
            _ => None,
        })
        .collect()
}

fn seven_bit(data: &[u8], count: usize) -> String {
    (0..count)
        .map_while(|index| {
            let at = index * 7;
            let pair = [
                *data.get(at / 8)?,
                data.get(at / 8 + 1).copied().unwrap_or(0),
            ];
            let unit = (be16(&pair) >> (9 - at % 8) & 0x7F) as u8;
            (unit != 0).then_some(char::from(unit))
        })
        .filter(|unit| !unit.is_control())
        .collect()
}

/// The parts of ISO/IEC 8859 differ above ASCII only; those characters are shown as unknown
/// rather than as another alphabet's.
fn eight_bit(data: &[u8]) -> Option<String> {
    let units: String = data
        .iter()
        .take_while(|octet| **octet != 0)
        .map(|octet| {
            if octet.is_ascii() {
                char::from(*octet)
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect();
    printable(&units)
}

fn utf32(data: &[u8], unit: fn([u8; 4]) -> u32) -> Option<String> {
    let units: String = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|octets| char::from_u32(unit(*octets)).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    printable(&units)
}

/// The text up to its first null, unless control characters show it is none.
fn printable(text: &str) -> Option<String> {
    let text = text.split('\0').next()?;
    let fits = text
        .chars()
        .all(|unit| !unit.is_control() || matches!(unit, '\n' | '\r' | '\t'));
    (fits && !text.is_empty()).then(|| text.to_owned())
}

/// Whether `data` starts with an IPv4 header whose own checksum holds.
pub(super) fn ipv4_header_holds(data: &[u8]) -> bool {
    let Some(header) = data
        .first()
        .filter(|first| **first >> 4 == 4)
        .and_then(|first| data.get(..usize::from(first & 0xF) * 4))
        .filter(|header| header.len() >= IPV4_MIN_HEADER)
    else {
        return false;
    };
    let sum: u32 = header
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u32::from(be16(pair)))
        .sum();
    (sum & 0xFFFF) + (sum >> 16) == 0xFFFF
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
        .collect();
    printable(&text)
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
