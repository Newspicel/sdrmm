//! The ATSC 3.0 link layer, ALP (A/330): packet headers, MPEG-2 transport stream
//! decapsulation, IPv4 datagrams and link layer signalling.

use std::fmt;

mod demux;
mod ip;
mod lmt;

pub use demux::{Demux, NullPackets, Report, Sink};
pub use ip::{Datagram, LLS_ADDRESS, LLS_PORT, Udp, udp_datagram};
pub use lmt::{LinkMappings, Multicast};

/// The longest ALP packet: a 65535-byte single packet with every optional header.
pub const LONGEST: usize = 3 + 5 + 1 + 2 + 256 + 65_535;
/// Transport stream packets lose their sync byte in ALP (A/330 5.4.2).
pub const TS_BODY: usize = 187;
/// A transport stream packet past a deleted header (A/330 5.4.4).
pub const TS_PAYLOAD: usize = 184;

/// `packet_type` (A/330 Table 5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketType {
    Ipv4,
    CompressedIp,
    Signalling,
    TypeExtension,
    Transport,
    Reserved(u8),
}

impl PacketType {
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code & 0x07 {
            0 => Self::Ipv4,
            2 => Self::CompressedIp,
            4 => Self::Signalling,
            6 => Self::TypeExtension,
            7 => Self::Transport,
            other => Self::Reserved(other),
        }
    }

    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Ipv4 => 0,
            Self::CompressedIp => 2,
            Self::Signalling => 4,
            Self::TypeExtension => 6,
            Self::Transport => 7,
            Self::Reserved(code) => code & 0x07,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlpError {
    /// The bytes end before the packet does.
    Short,
    /// A length is zero where A/330 forbids it, or contradicts the data.
    Length,
    /// A field holds a value A/330 forbids.
    Malformed,
    /// An IPv4 or UDP checksum fails.
    Checksum,
    /// A segment arrived out of order or without its first segment.
    Sequence,
}

impl fmt::Display for AlpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Short => "ALP packet is cut short",
            Self::Length => "ALP length is invalid",
            Self::Malformed => "ALP header is malformed",
            Self::Checksum => "IP checksum fails",
            Self::Sequence => "ALP segment is out of order",
        })
    }
}

impl std::error::Error for AlpError {}

/// How a generic packet's payload holds input packets (A/330 Table 5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payload {
    /// One whole input packet.
    Single,
    /// One segment of an input packet.
    Segment { index: u8, last: bool },
    /// `count` whole input packets, every length but the last listed.
    Concatenated { count: u8, lengths: [u16; 9] },
}

/// `signaling_information_hdr()` (A/330 Table 5.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignallingHeader {
    pub kind: u8,
    pub extension: u16,
    pub version: u8,
    pub format: u8,
    pub encoding: u8,
}

/// The header of a packet that does not carry transport stream packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenericHeader {
    pub kind: PacketType,
    pub payload: Payload,
    pub signalling: Option<SignallingHeader>,
    pub extended_type: Option<u16>,
    pub sub_stream: Option<u8>,
    /// `header_extension()`: its type, and where its bytes lie in the packet.
    pub extension: Option<(u8, usize, usize)>,
}

/// A packet that does not carry transport stream packets, borrowed from the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generic<'a> {
    pub header: GenericHeader,
    pub bytes: &'a [u8],
    pub data: &'a [u8],
}

impl<'a> Generic<'a> {
    /// The input packets of a concatenated payload, or the payload whole.
    pub fn components(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let (count, lengths) = match self.header.payload {
            Payload::Concatenated { count, lengths } => (usize::from(count), lengths),
            _ => (1, [0; 9]),
        };
        let mut rest = self.data;
        (0..count).map(move |index| {
            let length = if index + 1 == count {
                rest.len()
            } else {
                usize::from(lengths[index]).min(rest.len())
            };
            let (component, tail) = rest.split_at(length);
            rest = tail;
            component
        })
    }

    /// The bytes of `header_extension()`, after its type and length.
    #[must_use]
    pub fn header_extension(&self) -> Option<(u8, &'a [u8])> {
        let (kind, from, to) = self.header.extension?;
        Some((kind, &self.bytes[from..to]))
    }
}

/// The header of a packet of transport stream packets (A/330 Table 5.17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TsHeader {
    /// `NUMTS`: 1 to 16 packets.
    pub count: u8,
    /// HDM: packets after the first lost their header, which repeats with a counting CC.
    pub header_deletion: bool,
    /// Null packets deleted before this packet: 0 to 128.
    pub deleted_nulls: u8,
    /// AHF: the second header byte is present.
    pub additional: bool,
}

impl TsHeader {
    #[must_use]
    pub const fn size(&self) -> usize {
        1 + self.additional as usize
    }

    #[must_use]
    pub const fn data_bytes(&self) -> usize {
        let count = self.count as usize;
        if self.header_deletion {
            TS_BODY + (count - 1) * TS_PAYLOAD
        } else {
            count * TS_BODY
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self, AlpError> {
        let first = *bytes.first().ok_or(AlpError::Short)?;
        let count = match first >> 1 & 0x0F {
            0 => 16,
            count => count,
        };
        let additional = first & 1 == 1;
        let (header_deletion, deleted_nulls) = if additional {
            let second = *bytes.get(1).ok_or(AlpError::Short)?;
            let hdm = second >> 7 == 1;
            match second & 0x7F {
                0 if !hdm => (false, 128),
                nulls => (hdm, nulls),
            }
        } else {
            (false, 0)
        };
        Ok(Self {
            count,
            header_deletion,
            deleted_nulls,
            additional,
        })
    }

    /// The header bytes, or `None` for counts no header can carry.
    #[must_use]
    pub fn bytes(&self) -> Option<([u8; 2], usize)> {
        if !(1..=16).contains(&self.count)
            || self.deleted_nulls > 128
            || (self.header_deletion && self.deleted_nulls == 128)
            || (self.additional && !self.header_deletion && self.deleted_nulls == 0)
            || (!self.additional && (self.header_deletion || self.deleted_nulls > 0))
        {
            return None;
        }
        let first = 0xE0 | (self.count & 0x0F) << 1 | u8::from(self.additional);
        let second = u8::from(self.header_deletion) << 7 | self.deleted_nulls & 0x7F;
        Some(([first, second], self.size()))
    }
}

/// A packet of transport stream packets, borrowed from the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transport<'a> {
    pub header: TsHeader,
    pub data: &'a [u8],
}

/// One ALP packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packet<'a> {
    Transport(Transport<'a>),
    Generic(Generic<'a>),
}

impl<'a> Packet<'a> {
    /// Reads the one packet `bytes` holds, which must end where the packet does.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, AlpError> {
        let first = *bytes.first().ok_or(AlpError::Short)?;
        if PacketType::from_code(first >> 5) == PacketType::Transport {
            let header = TsHeader::parse(bytes)?;
            let data = &bytes[header.size()..];
            if data.len() != header.data_bytes() {
                return Err(AlpError::Length);
            }
            return Ok(Self::Transport(Transport { header, data }));
        }
        let Layout {
            header,
            start,
            data,
        } = generic_layout(bytes)?.ok_or(AlpError::Short)?;
        if start + data != bytes.len() {
            return Err(AlpError::Length);
        }
        Ok(Self::Generic(Generic {
            header,
            bytes,
            data: &bytes[start..],
        }))
    }
}

/// The length of the ALP packet `bytes` starts with, or `None` while its header is cut short.
pub fn packet_length(bytes: &[u8]) -> Result<Option<usize>, AlpError> {
    let Some(&first) = bytes.first() else {
        return Ok(None);
    };
    if PacketType::from_code(first >> 5) == PacketType::Transport {
        return match TsHeader::parse(bytes) {
            Ok(header) => Ok(Some(header.size() + header.data_bytes())),
            Err(AlpError::Short) => Ok(None),
            Err(error) => Err(error),
        };
    }
    Ok(generic_layout(bytes)?.map(|layout| layout.start + layout.data))
}

struct Layout {
    header: GenericHeader,
    start: usize,
    data: usize,
}

/// The flags after the additional header: `SIF` and `HEF`.
struct Flags {
    sub_stream: bool,
    extension: bool,
}

fn generic_layout(bytes: &[u8]) -> Result<Option<Layout>, AlpError> {
    let (Some(&first), Some(&second)) = (bytes.first(), bytes.get(1)) else {
        return Ok(None);
    };
    let kind = PacketType::from_code(first >> 5);
    let length = usize::from(first & 0x07) << 8 | usize::from(second);
    let Some((payload, data, flags, mut at)) = additional_header(first, length, bytes)? else {
        return Ok(None);
    };
    let mut header = GenericHeader {
        kind,
        payload,
        signalling: None,
        extended_type: None,
        sub_stream: None,
        extension: None,
    };
    let Some(next) = type_header(&mut header, bytes, at) else {
        return Ok(None);
    };
    at = next;
    let Some(next) = extension_header(&mut header, &flags, bytes, at) else {
        return Ok(None);
    };
    Ok(Some(Layout {
        header,
        start: next,
        data,
    }))
}

type Additional = Option<(Payload, usize, Flags, usize)>;

/// The payload configuration, the payload length, the flags and where the header goes on.
fn additional_header(first: u8, length: usize, bytes: &[u8]) -> Result<Additional, AlpError> {
    let configuration = first >> 4 & 1 == 1;
    let mode = first >> 3 & 1 == 1;
    if !configuration && !mode {
        if length == 0 {
            return Err(AlpError::Length);
        }
        let flags = Flags {
            sub_stream: false,
            extension: false,
        };
        return Ok(Some((Payload::Single, length, flags, 2)));
    }
    let Some(&third) = bytes.get(2) else {
        return Ok(None);
    };
    if !configuration {
        let data = usize::from(third >> 3) << 11 | length;
        if data == 0 {
            return Err(AlpError::Length);
        }
        return Ok(Some((Payload::Single, data, flags_of(third), 3)));
    }
    if !mode {
        let index = third >> 3;
        let last = third >> 2 & 1 == 1;
        if (index == 0 && last) || length == 0 {
            return Err(AlpError::Malformed);
        }
        return Ok(Some((
            Payload::Segment { index, last },
            length,
            flags_of(third),
            3,
        )));
    }
    concatenation(third, length, bytes)
}

fn flags_of(byte: u8) -> Flags {
    Flags {
        sub_stream: byte >> 1 & 1 == 1,
        extension: byte & 1 == 1,
    }
}

fn concatenation(third: u8, length: usize, bytes: &[u8]) -> Result<Additional, AlpError> {
    let data = usize::from(third >> 4) << 11 | length;
    let listed = usize::from(third >> 1 & 0x07) + 1;
    let end = 3 + (listed * 12).div_ceil(8);
    let Some(field) = bytes.get(3..end) else {
        return Ok(None);
    };
    let mut lengths = [0u16; 9];
    let mut sum = 0;
    for (index, slot) in lengths.iter_mut().take(listed).enumerate() {
        let bit = index * 12;
        let pair =
            u16::from(field[bit / 8]) << 8 | u16::from(*field.get(bit / 8 + 1).unwrap_or(&0));
        *slot = if bit % 8 == 0 {
            pair >> 4
        } else {
            pair & 0x0FFF
        };
        if *slot == 0 {
            return Err(AlpError::Length);
        }
        sum += usize::from(*slot);
    }
    if sum >= data {
        return Err(AlpError::Length);
    }
    let payload = Payload::Concatenated {
        count: listed as u8 + 1,
        lengths,
    };
    let flags = Flags {
        sub_stream: third & 1 == 1,
        extension: false,
    };
    Ok(Some((payload, data, flags, end)))
}

/// The signalling or type extension header, which comes before the extension header.
fn type_header(header: &mut GenericHeader, bytes: &[u8], at: usize) -> Option<usize> {
    match header.kind {
        PacketType::Signalling => {
            let field = bytes.get(at..at + 5)?;
            header.signalling = Some(SignallingHeader {
                kind: field[0],
                extension: u16::from_be_bytes([field[1], field[2]]),
                version: field[3],
                format: field[4] >> 6,
                encoding: field[4] >> 4 & 0x03,
            });
            Some(at + 5)
        }
        PacketType::TypeExtension => {
            let field = bytes.get(at..at + 2)?;
            header.extended_type = Some(u16::from_be_bytes([field[0], field[1]]));
            Some(at + 2)
        }
        _ => Some(at),
    }
}

fn extension_header(
    header: &mut GenericHeader,
    flags: &Flags,
    bytes: &[u8],
    mut at: usize,
) -> Option<usize> {
    if flags.sub_stream {
        header.sub_stream = Some(*bytes.get(at)?);
        at += 1;
    }
    if flags.extension {
        let kind = *bytes.get(at)?;
        let length = usize::from(*bytes.get(at + 1)?) + 1;
        header.extension = Some((kind, at + 2, at + 2 + length));
        at += 2 + length;
        if bytes.len() < at {
            return None;
        }
    }
    Some(at)
}

#[cfg(test)]
mod tests;
