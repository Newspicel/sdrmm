//! L1 signalling fields (A/322 Section 9): L1-Basic and L1-Detail, read into typed structs and
//! written back, both behind the CRC-32 of A/322 6.1.2.2.

use std::fmt;

use sdrmm_dsp::coding::bits::{BitReader, BitWriter};

use super::{FftSize, GuardInterval, PilotPattern};

mod basic;
mod detail;
mod plp;

pub use basic::{BASIC_BYTES, FrameLength, L1Basic, Papr, TimeInfo};
pub use detail::{Bonded, L1Detail, Reserved, Subframe, Time};
pub use plp::{Bonding, Core, Cti, Hti, MimoPlp, Plp, Subslicing};

/// The CRC-32 generator of A/322 6.1.2.2: `x^32 + x^21 + x^16 + x^11 + 1`.
pub const CRC_POLY: u32 = 0x0021_0801;

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc >> 31 == 1 {
                crc << 1 ^ CRC_POLY
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

/// The CRC-32 of A/322 6.1.2.2: preset to all ones, most significant bit first, not inverted.
/// L1 signalling and the CRC outer code of baseband packets share it.
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(u32::MAX, |crc, &byte| {
        crc << 8 ^ CRC_TABLE[usize::from((crc >> 24) as u8 ^ byte)]
    })
}

/// Whether the last four bytes of `bytes` are the CRC-32 of the rest.
#[must_use]
pub fn crc_ok(bytes: &[u8]) -> bool {
    bytes
        .split_last_chunk::<4>()
        .is_some_and(|(body, crc)| crc32(body) == u32::from_be_bytes(*crc))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum L1Error {
    /// The bytes end before the fields do.
    Short,
    /// The CRC-32 does not match.
    Crc,
    /// A field holds a reserved value.
    Reserved { field: &'static str, value: u32 },
    /// A value does not fit its field.
    Range { field: &'static str },
}

impl fmt::Display for L1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("L1 signalling ends early"),
            Self::Crc => f.write_str("L1 signalling CRC fails"),
            Self::Reserved { field, value } => write!(f, "{field} holds reserved value {value}"),
            Self::Range { field } => write!(f, "{field} does not fit its field"),
        }
    }
}

impl std::error::Error for L1Error {}

/// MISO, as `L1D_miso` numbers it (Table 9.9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Miso {
    #[default]
    Off,
    Coefficients64,
    Coefficients256,
}

/// The waveform of one subframe: the fields L1-Basic sends for the first subframe and
/// L1-Detail for every later one, in the same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waveform {
    pub mimo: bool,
    pub miso: Miso,
    pub fft: FftSize,
    pub reduced_carriers: u8,
    pub guard: GuardInterval,
    /// Data payload symbols, subframe boundary symbols included.
    pub symbols: u16,
    pub pilots: PilotPattern,
    pub pilot_boost: u8,
    pub sbs_first: bool,
    pub sbs_last: bool,
}

impl Default for Waveform {
    fn default() -> Self {
        Self {
            mimo: false,
            miso: Miso::Off,
            fft: FftSize::K8,
            reduced_carriers: 0,
            guard: GuardInterval::G1024,
            symbols: 1,
            pilots: PilotPattern::Sp3_2,
            pilot_boost: 0,
            sbs_first: false,
            sbs_last: false,
        }
    }
}

impl Waveform {
    fn read(bits: &mut Reader<'_>) -> Result<Self, L1Error> {
        let mimo = bits.flag()?;
        let miso = match bits.take(2)? {
            0 => Miso::Off,
            1 => Miso::Coefficients64,
            2 => Miso::Coefficients256,
            value => {
                return Err(L1Error::Reserved {
                    field: "miso",
                    value,
                });
            }
        };
        let fft = bits.typed(2, "fft_size", FftSize::from_signalled)?;
        let reduced_carriers = bits.take(3)? as u8;
        let guard = bits.typed(4, "guard_interval", GuardInterval::from_signalled)?;
        let symbols = bits.take(11)? as u16 + 1;
        let pilots = bits.typed(5, "scattered_pilot_pattern", PilotPattern::from_signalled)?;
        Ok(Self {
            mimo,
            miso,
            fft,
            reduced_carriers,
            guard,
            symbols,
            pilots,
            pilot_boost: bits.take(3)? as u8,
            sbs_first: bits.flag()?,
            sbs_last: bits.flag()?,
        })
    }

    fn write(&self, out: &mut Writer) -> Result<(), L1Error> {
        out.flag(self.mimo);
        out.put(self.miso as u32, 2, "miso")?;
        out.put(fft_code(self.fft), 2, "fft_size")?;
        out.put(self.reduced_carriers.into(), 3, "reduced_carriers")?;
        out.put(guard_code(self.guard), 4, "guard_interval")?;
        out.count(self.symbols.into(), 11, "num_ofdm_symbols")?;
        out.put(self.pilots as u32, 5, "scattered_pilot_pattern")?;
        out.put(self.pilot_boost.into(), 3, "scattered_pilot_boost")?;
        out.flag(self.sbs_first);
        out.flag(self.sbs_last);
        Ok(())
    }
}

const fn fft_code(fft: FftSize) -> u32 {
    match fft {
        FftSize::K8 => 0,
        FftSize::K16 => 1,
        FftSize::K32 => 2,
    }
}

const fn guard_code(guard: GuardInterval) -> u32 {
    guard as u32 + 1
}

/// Reads the fields of one L1 structure, most significant bit first.
struct Reader<'a>(BitReader<'a>);

impl Reader<'_> {
    fn take(&mut self, width: u32) -> Result<u32, L1Error> {
        self.0.read(width).ok_or(L1Error::Short)
    }

    fn flag(&mut self) -> Result<bool, L1Error> {
        Ok(self.take(1)? == 1)
    }

    fn typed<T>(
        &mut self,
        width: u32,
        field: &'static str,
        convert: fn(u8) -> Option<T>,
    ) -> Result<T, L1Error> {
        let value = self.take(width)?;
        convert(value as u8).ok_or(L1Error::Reserved { field, value })
    }

    fn position(&self) -> usize {
        self.0.position()
    }
}

/// Writes the fields of one L1 structure, checking that each value fits.
#[derive(Default)]
struct Writer(BitWriter);

impl Writer {
    fn put(&mut self, value: u32, width: u32, field: &'static str) -> Result<(), L1Error> {
        if width < 32 && value >> width != 0 {
            return Err(L1Error::Range { field });
        }
        self.0.put(value, width);
        Ok(())
    }

    /// A count sent as one less than itself.
    fn count(&mut self, value: u32, width: u32, field: &'static str) -> Result<(), L1Error> {
        let sent = value.checked_sub(1).ok_or(L1Error::Range { field })?;
        self.put(sent, width, field)
    }

    fn flag(&mut self, value: bool) {
        self.0.bit(value);
    }

    /// The bytes written and their CRC-32.
    fn finish(mut self) -> Vec<u8> {
        self.0.align();
        let crc = crc32(self.0.bytes());
        self.0.put(crc, 32);
        self.0.into_bytes()
    }
}

#[cfg(test)]
mod tests;
