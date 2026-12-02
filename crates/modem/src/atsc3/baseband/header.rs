use super::{BasebandError, COUNTER, NO_START};

/// One extension of the field that follows the optional field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extension {
    pub kind: u8,
    pub length: u16,
}

/// The optional field, as OFI selects it (Table 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Optional {
    Absent,
    /// One byte: `EXT_TYPE` and a 5-bit `EXT_LEN`.
    Short(Extension),
    /// Two bytes: `EXT_TYPE` and a 13-bit `EXT_LEN`.
    Long(Extension),
    /// `NUM_EXT` extensions of `length` bytes in all, headers first, then payloads, then padding.
    Mixed {
        length: u16,
        count: u8,
        extensions: [Extension; 7],
    },
}

impl Optional {
    const fn bytes(self) -> usize {
        match self {
            Self::Absent => 0,
            Self::Short(_) => 1,
            Self::Long(_) | Self::Mixed { .. } => 2,
        }
    }

    const fn field(self) -> usize {
        match self {
            Self::Absent => 0,
            Self::Short(extension) | Self::Long(extension) => extension.length as usize,
            Self::Mixed { length, .. } => length as usize,
        }
    }

    const fn ofi(self) -> u8 {
        match self {
            Self::Absent => 0,
            Self::Short(_) => 1,
            Self::Long(_) => 2,
            Self::Mixed { .. } => 3,
        }
    }
}

/// A baseband packet header (A/322 5.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Bytes from the payload start to the first ALP packet that begins there, or [`NO_START`].
    pub pointer: u16,
    /// MODE 1: a two-byte base field, needed for long pointers and any optional field.
    pub wide: bool,
    pub optional: Optional,
    /// The counter extension, when one is present.
    pub counter: Option<u16>,
}

impl Header {
    /// The shortest header for `pointer` and `optional`.
    #[must_use]
    pub const fn new(pointer: u16, optional: Optional, counter: Option<u16>) -> Self {
        Self {
            pointer,
            wide: pointer >= 128 || !matches!(optional, Optional::Absent),
            optional,
            counter,
        }
    }

    /// Bytes from the packet start to the payload.
    #[must_use]
    pub const fn size(&self) -> usize {
        1 + self.wide as usize + self.optional.bytes() + self.optional.field()
    }

    /// The header `packet` starts with, checked against the packet's length.
    pub fn parse(packet: &[u8]) -> Result<Self, BasebandError> {
        let first = *packet.first().ok_or(BasebandError::Short)?;
        let wide = first >> 7 == 1;
        let mut pointer = u16::from(first & 0x7F);
        let mut optional = Optional::Absent;
        if wide {
            let second = *packet.get(1).ok_or(BasebandError::Short)?;
            pointer |= u16::from(second >> 2) << 7;
            optional = read_optional(second & 0x03, &packet[2..])?;
        }
        let mut header = Self {
            pointer,
            wide,
            optional,
            counter: None,
        };
        let length = header.size();
        if length > packet.len() {
            return Err(BasebandError::Short);
        }
        if pointer != NO_START && usize::from(pointer) >= packet.len() - length {
            return Err(BasebandError::Pointer);
        }
        let start = 1 + usize::from(wide) + optional.bytes();
        header.counter = read_counter(optional, &packet[start..length])?;
        Ok(header)
    }

    /// Writes the header into the start of `packet`, padding with zeros, and returns its length.
    pub fn write(&self, packet: &mut [u8]) -> Result<usize, BasebandError> {
        let length = self.size();
        if length > packet.len()
            || (!self.wide && (self.pointer >= 128 || self.optional != Optional::Absent))
            || self.pointer > NO_START
        {
            return Err(BasebandError::Room);
        }
        let out = &mut packet[..length];
        out.fill(0);
        out[0] = u8::from(self.wide) << 7 | (self.pointer & 0x7F) as u8;
        if self.wide {
            out[1] = ((self.pointer >> 7) as u8) << 2 | self.optional.ofi();
        }
        let start = 1 + usize::from(self.wide);
        write_optional(self.optional, &mut out[start..]);
        let field = &mut out[start + self.optional.bytes()..];
        write_counter(self.optional, self.counter, field)?;
        Ok(length)
    }
}

fn read_optional(ofi: u8, bytes: &[u8]) -> Result<Optional, BasebandError> {
    let byte = |index: usize| bytes.get(index).copied().ok_or(BasebandError::Short);
    Ok(match ofi {
        0 => Optional::Absent,
        1 => {
            let first = byte(0)?;
            Optional::Short(Extension {
                kind: first >> 5,
                length: u16::from(first & 0x1F),
            })
        }
        2 => Optional::Long(long_extension(byte(0)?, byte(1)?)),
        _ => {
            let total = long_extension(byte(0)?, byte(1)?);
            mixed(total.kind, total.length, bytes.get(2..).unwrap_or_default())?
        }
    })
}

/// `EXT_TYPE` and the 13-bit `EXT_LEN`, its five low bits first.
fn long_extension(first: u8, second: u8) -> Extension {
    Extension {
        kind: first >> 5,
        length: u16::from(first & 0x1F) | u16::from(second) << 5,
    }
}

fn mixed(count: u8, length: u16, field: &[u8]) -> Result<Optional, BasebandError> {
    if !(2..=7).contains(&count) {
        return Err(BasebandError::Extension);
    }
    let count_bytes = 2 * usize::from(count);
    let field = field
        .get(..usize::from(length))
        .ok_or(BasebandError::Short)?;
    let headers = field.get(..count_bytes).ok_or(BasebandError::Extension)?;
    let mut extensions = [Extension::default(); 7];
    for (extension, pair) in extensions.iter_mut().zip(headers.as_chunks::<2>().0) {
        *extension = long_extension(pair[0], pair[1]);
    }
    let payloads: usize = extensions.iter().map(|e| usize::from(e.length)).sum();
    if count_bytes + payloads > field.len() {
        return Err(BasebandError::Extension);
    }
    Ok(Optional::Mixed {
        length,
        count,
        extensions,
    })
}

/// The counter, from the extension field that follows the optional field.
fn read_counter(optional: Optional, field: &[u8]) -> Result<Option<u16>, BasebandError> {
    let Some(at) = counter_offset(optional)? else {
        return Ok(None);
    };
    let pair = field.get(at..at + 2).ok_or(BasebandError::Extension)?;
    Ok(Some(u16::from_be_bytes([pair[0], pair[1]])))
}

/// Where the counter sits in the extension field, if the optional field announces one.
fn counter_offset(optional: Optional) -> Result<Option<usize>, BasebandError> {
    match optional {
        Optional::Absent => Ok(None),
        Optional::Short(extension) | Optional::Long(extension) => {
            if extension.kind != COUNTER {
                Ok(None)
            } else if extension.length < 2 {
                Err(BasebandError::Extension)
            } else {
                Ok(Some(0))
            }
        }
        Optional::Mixed {
            count, extensions, ..
        } => {
            let listed = &extensions[..usize::from(count)];
            let mut at = listed.len() * 2;
            for extension in listed {
                if extension.kind == COUNTER {
                    return if extension.length < 2 {
                        Err(BasebandError::Extension)
                    } else {
                        Ok(Some(at))
                    };
                }
                at += usize::from(extension.length);
            }
            Ok(None)
        }
    }
}

fn write_optional(optional: Optional, out: &mut [u8]) {
    let long = |out: &mut [u8], kind: u8, length: u16| {
        out[0] = kind << 5 | (length & 0x1F) as u8;
        out[1] = (length >> 5) as u8;
    };
    match optional {
        Optional::Absent => {}
        Optional::Short(extension) => {
            out[0] = extension.kind << 5 | (extension.length & 0x1F) as u8;
        }
        Optional::Long(extension) => long(out, extension.kind, extension.length),
        Optional::Mixed {
            length,
            count,
            extensions,
        } => {
            long(out, count, length);
            for (index, extension) in extensions[..usize::from(count)].iter().enumerate() {
                long(&mut out[2 + 2 * index..], extension.kind, extension.length);
            }
        }
    }
}

fn write_counter(
    optional: Optional,
    counter: Option<u16>,
    field: &mut [u8],
) -> Result<(), BasebandError> {
    let offset = counter_offset(optional)?;
    match (offset, counter) {
        (Some(at), Some(value)) => {
            field[at..at + 2].copy_from_slice(&value.to_be_bytes());
            Ok(())
        }
        (None, None) => Ok(()),
        _ => Err(BasebandError::Extension),
    }
}
