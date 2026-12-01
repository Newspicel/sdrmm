//! What an IQ stream carries: packets with a header in front, as the software of a professional
//! receiver sends them, or nothing but samples in a coding the operator names. The header layout
//! was worked out from a real sender's stream.

pub const DEFAULT_PORT: u16 = 12_000;
pub const HEADER_LEN: usize = 36;
pub const MAX_PAIRS: usize = 20_000;
const SCALE_LEN: usize = 4;
/// The largest packet a sender may build: the header and a full load of 32-bit floats.
pub const MAX_PACKET: usize = HEADER_LEN + MAX_PAIRS * 8;
const EIGHT_BIT_FULL_SCALE: f32 = 128.0;

/// How a packet with a header packs each I and each Q.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Packing {
    /// Signed bytes behind a 32-bit float they are divided by.
    Scaled,
    Half,
    Float,
}

impl Packing {
    const fn of(bits: u8) -> Option<Self> {
        match bits {
            8 => Some(Self::Scaled),
            16 => Some(Self::Half),
            32 => Some(Self::Float),
            _ => None,
        }
    }

    const fn pair_bytes(self) -> usize {
        match self {
            Self::Scaled => 2,
            Self::Half => 4,
            Self::Float => 8,
        }
    }

    const fn prefix(self) -> usize {
        match self {
            Self::Scaled => SCALE_LEN,
            Self::Half | Self::Float => 0,
        }
    }
}

/// The 36 bytes in front of every packet, little endian: size, sequence, rate, bandwidth, the
/// low 32 bits of the centre, a 64-bit time, the centre's bits 32 to 47 in the upper half of a
/// word, and the bits per value in the low byte of the last word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub size: usize,
    pub sequence: u32,
    pub rate: u32,
    pub bandwidth: u32,
    pub center: u64,
    pub packing: Packing,
}

fn word(bytes: &[u8; HEADER_LEN], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Header {
    /// `None` for bytes that cannot be the start of a packet.
    #[must_use]
    pub fn parse(bytes: &[u8; HEADER_LEN]) -> Option<Self> {
        let packing = Packing::of(bytes[32])?;
        let header = Self {
            size: usize::try_from(word(bytes, 0)).ok()?,
            sequence: word(bytes, 4),
            rate: word(bytes, 8),
            bandwidth: word(bytes, 12),
            center: u64::from(word(bytes, 16)) | u64::from(word(bytes, 28) >> 16) << 32,
            packing,
        };
        let body = header
            .size
            .checked_sub(HEADER_LEN + packing.prefix())
            .filter(|body| header.size <= MAX_PACKET && body % packing.pair_bytes() == 0)?;
        (header.rate > 0 && body > 0 && body / packing.pair_bytes() <= MAX_PAIRS).then_some(header)
    }

    #[must_use]
    pub const fn pairs(&self) -> usize {
        (self.size - HEADER_LEN - self.packing.prefix()) / self.packing.pair_bytes()
    }

    /// Appends the samples in `body`, everything of the packet behind its header, as
    /// interleaved floats.
    pub fn decode(&self, body: &[u8], out: &mut Vec<f32>) {
        match self.packing {
            Packing::Scaled => {
                let Some((scale, samples)) = body.split_first_chunk::<SCALE_LEN>() else {
                    return;
                };
                let scale = f32::from_le_bytes(*scale);
                let scale = if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    EIGHT_BIT_FULL_SCALE
                };
                out.extend(
                    samples
                        .iter()
                        .map(|&code| f32::from(code.cast_signed()) / scale),
                );
            }
            Packing::Half => out.extend(
                body.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&bits| half(u16::from_le_bytes(bits))),
            ),
            Packing::Float => Coding::Cf32.decode(body, out),
        }
    }
}

/// An IEEE 754 half as the float it stands for.
#[must_use]
pub fn half(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from(bits >> 10) & 0x1f;
    let fraction = u32::from(bits) & 0x3ff;
    let magnitude = match exponent {
        0 => (fraction as f32 * 2f32.powi(-24)).to_bits(),
        0x1f => 0x7f80_0000 | fraction << 13,
        _ => (exponent + 112) << 23 | fraction << 13,
    };
    f32::from_bits(sign | magnitude)
}

/// What the I and Q of a stream without a header are.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Coding {
    Cu8,
    Cs8,
    Cs16,
    Cs16Be,
    Cf32,
    Cf32Be,
}

impl Coding {
    pub const ALL: [Self; 6] = [
        Self::Cu8,
        Self::Cs8,
        Self::Cs16,
        Self::Cs16Be,
        Self::Cf32,
        Self::Cf32Be,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cu8 => "cu8",
            Self::Cs8 => "cs8",
            Self::Cs16 => "cs16",
            Self::Cs16Be => "cs16be",
            Self::Cf32 => "cf32",
            Self::Cf32Be => "cf32be",
        }
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|coding| coding.name() == name)
    }

    #[must_use]
    pub const fn pair_bytes(self) -> usize {
        match self {
            Self::Cu8 | Self::Cs8 => 2,
            Self::Cs16 | Self::Cs16Be => 4,
            Self::Cf32 | Self::Cf32Be => 8,
        }
    }

    /// Appends the whole values in `bytes` as floats, integers scaled to a full scale of one.
    pub fn decode(self, bytes: &[u8], out: &mut Vec<f32>) {
        let words = bytes.as_chunks::<2>().0.iter();
        let floats = bytes.as_chunks::<4>().0.iter();
        match self {
            Self::Cu8 => out.extend(bytes.iter().map(|&code| (f32::from(code) - 127.5) / 127.5)),
            Self::Cs8 => out.extend(
                bytes
                    .iter()
                    .map(|&code| f32::from(code.cast_signed()) / 128.0),
            ),
            Self::Cs16 => out.extend(words.map(|&w| f32::from(i16::from_le_bytes(w)) / 32_768.0)),
            Self::Cs16Be => {
                out.extend(words.map(|&w| f32::from(i16::from_be_bytes(w)) / 32_768.0));
            }
            Self::Cf32 => out.extend(floats.map(|&f| f32::from_le_bytes(f))),
            Self::Cf32Be => out.extend(floats.map(|&f| f32::from_be_bytes(f))),
        }
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// One packet as a sender builds it: the header, the scale an 8-bit packet carries, and
    /// `body`.
    pub fn packet(sequence: u32, rate: u32, center: u64, bits: u8, body: &[u8]) -> Vec<u8> {
        let size = (HEADER_LEN + body.len()) as u32;
        let mut bytes = Vec::with_capacity(size as usize);
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&sequence.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate / 2).to_le_bytes());
        bytes.extend_from_slice(&(center as u32).to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&(((center >> 32) as u32) << 16).to_le_bytes());
        bytes.extend_from_slice(&u32::from(bits).to_le_bytes());
        bytes.extend_from_slice(body);
        bytes
    }

    /// An 8-bit packet whose signed bytes are divided by `scale`.
    pub fn scaled(sequence: u32, rate: u32, center: u64, scale: f32, codes: &[i8]) -> Vec<u8> {
        let mut body = scale.to_le_bytes().to_vec();
        body.extend(codes.iter().map(|code| code.cast_unsigned()));
        packet(sequence, rate, center, 8, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::*, *};

    fn header(bytes: &[u8]) -> Option<Header> {
        Header::parse(bytes.first_chunk::<HEADER_LEN>().expect("a header"))
    }

    #[test]
    fn a_header_says_what_its_packet_carries() {
        let bytes = scaled(7, 200_000, 100_800_000, 64.0, &[64, -64, 32, 0]);
        let header = header(&bytes).expect("a packet");
        assert_eq!(header.size, bytes.len());
        assert_eq!(header.sequence, 7);
        assert_eq!(header.rate, 200_000);
        assert_eq!(header.bandwidth, 100_000);
        assert_eq!(header.center, 100_800_000);
        assert_eq!(header.packing, Packing::Scaled);
        assert_eq!(header.pairs(), 2);
        let mut out = Vec::new();
        header.decode(&bytes[HEADER_LEN..], &mut out);
        assert_eq!(out, [1.0, -1.0, 0.5, 0.0]);
    }

    #[test]
    fn a_centre_above_32_bits_is_put_together_from_both_words() {
        let bytes = scaled(0, 1_000_000, 5_800_000_000, 1.0, &[0, 0]);
        assert_eq!(header(&bytes).expect("a packet").center, 5_800_000_000);
    }

    #[test]
    fn halves_and_floats_are_read_as_they_are() {
        let halves: Vec<u8> = [0x3c00u16, 0xc000, 0x3800, 0x0000]
            .iter()
            .flat_map(|bits| bits.to_le_bytes())
            .collect();
        let packet16 = packet(0, 48_000, 1, 16, &halves);
        let mut out = Vec::new();
        header(&packet16)
            .expect("a packet")
            .decode(&packet16[HEADER_LEN..], &mut out);
        assert_eq!(out, [1.0, -2.0, 0.5, 0.0]);

        let floats: Vec<u8> = [0.25f32, -0.75]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let packet32 = packet(0, 48_000, 1, 32, &floats);
        out.clear();
        header(&packet32)
            .expect("a packet")
            .decode(&packet32[HEADER_LEN..], &mut out);
        assert_eq!(out, [0.25, -0.75]);
    }

    #[test]
    fn a_half_covers_subnormals_infinities_and_the_largest_value() {
        assert_eq!(half(0x0001), 2f32.powi(-24));
        assert_eq!(half(0x7bff), 65_504.0);
        assert_eq!(half(0xfc00), f32::NEG_INFINITY);
        assert!(half(0x7e00).is_nan());
        assert_eq!(half(0x8000).to_bits(), (-0.0f32).to_bits());
    }

    #[test]
    fn bytes_that_are_no_packet_are_refused() {
        let good = scaled(0, 1_000_000, 100, 1.0, &[1, 2]);
        let spoiled = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = good.clone();
            change(&mut bytes);
            header(&bytes)
        };
        assert!(header(&good).is_some());
        assert!(spoiled(&|b| b[32] = 12).is_none(), "12 bits per value");
        assert!(spoiled(&|b| b[8..12].fill(0)).is_none(), "no rate");
        assert!(spoiled(&|b| b[0] += 1).is_none(), "half a pair");
        assert!(spoiled(&|b| b[0..4].copy_from_slice(&40u32.to_le_bytes())).is_none());
        assert!(spoiled(&|b| b[0..4].copy_from_slice(&u32::MAX.to_le_bytes())).is_none());
        let too_many = (HEADER_LEN + SCALE_LEN + (MAX_PAIRS + 1) * 2) as u32;
        assert!(spoiled(&|b| b[0..4].copy_from_slice(&too_many.to_le_bytes())).is_none());
    }

    #[test]
    fn a_broken_scale_falls_back_to_the_byte_range() {
        let bytes = scaled(0, 1_000, 1, 0.0, &[64, -128]);
        let mut out = Vec::new();
        header(&bytes)
            .expect("a packet")
            .decode(&bytes[HEADER_LEN..], &mut out);
        assert_eq!(out, [0.5, -1.0]);
    }

    #[test]
    fn every_bare_coding_reads_its_own_bytes() {
        let read = |coding: Coding, bytes: &[u8]| {
            let mut out = Vec::new();
            coding.decode(bytes, &mut out);
            out
        };
        assert_eq!(read(Coding::Cu8, &[255, 0]), [1.0, -1.0]);
        assert_eq!(read(Coding::Cs8, &[64, 0x80]), [0.5, -1.0]);
        assert_eq!(read(Coding::Cs16, &[0x00, 0x40, 0x00, 0x80]), [0.5, -1.0]);
        assert_eq!(read(Coding::Cs16Be, &[0x40, 0x00, 0x80, 0x00]), [0.5, -1.0]);
        assert_eq!(read(Coding::Cf32, &0.25f32.to_le_bytes()), [0.25]);
        assert_eq!(read(Coding::Cf32Be, &0.25f32.to_be_bytes()), [0.25]);
    }

    #[test]
    fn a_coding_is_found_again_by_its_name() {
        for coding in Coding::ALL {
            assert_eq!(Coding::named(coding.name()), Some(coding));
        }
        assert_eq!(Coding::named("cs24"), None);
    }
}
