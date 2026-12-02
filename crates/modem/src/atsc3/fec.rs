//! The FEC chain of a PLP, A/322 6.1: a Baseband Packet, its outer BCH code or CRC-32 and
//! the LDPC inner code.

use sdrmm_dsp::coding::bits::pack_msb_slice;

use super::ldpc::{Code, Decoder, LengthError, Order, Outcome, same_length};
use super::{CodeRate, FecFrame, FecType, OuterCode, signalling::crc32};
use crate::dvb::bch::Bch;
use crate::dvb::ldpc::Frame;

/// The Table 6.3 BCH codes correct 12 errors, the same codes as DVB-S2's.
const BCH_ERRORS: usize = 12;

fn sent_crc(bits: &[bool]) -> u32 {
    bits.iter().fold(0, |crc, &bit| crc << 1 | u32::from(bit))
}

/// `M_outer`, Tables 6.1 and 6.2.
#[must_use]
pub const fn outer_parity(fec: FecType) -> usize {
    match (fec.outer, fec.frame) {
        (OuterCode::Bch, FecFrame::Long) => 192,
        (OuterCode::Bch, FecFrame::Short) => 168,
        (OuterCode::Crc, _) => 32,
        (OuterCode::None, _) => 0,
    }
}

/// `K_payload`, the bits of one Baseband Packet, Tables 6.1 and 6.2.
#[must_use]
pub const fn payload_bits(fec: FecType, rate: CodeRate) -> usize {
    rate.information(fec.frame) - outer_parity(fec)
}

/// What the outer code says of a decoded Baseband Packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OuterStatus {
    /// No outer code: only the LDPC checks vouch for the packet.
    Unprotected,
    /// The BCH code held after flipping this many bits.
    Corrected(usize),
    /// The CRC matched.
    Passed,
    /// The BCH code could not repair the packet, or the CRC did not match.
    Failed,
}

/// How one FEC Frame decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub ldpc: Outcome,
    pub outer: OuterStatus,
}

impl Report {
    /// Whether the packet can be used: its outer code holds, or without one its LDPC checks.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        match self.outer {
            OuterStatus::Unprotected => self.ldpc.converged,
            OuterStatus::Corrected(_) | OuterStatus::Passed => true,
            OuterStatus::Failed => false,
        }
    }
}

/// The FEC of one PLP: Baseband Packets in, FEC Frames out, and back. One made for any
/// configuration moves to any other without allocating.
pub struct PlpFec {
    fec: FecType,
    code: &'static Code,
    decoder: Decoder,
    long: Bch,
    short: Bch,
    bits: Vec<bool>,
    coded: Vec<bool>,
}

impl PlpFec {
    /// `None` only if an LDPC table were inconsistent, which the tests rule out.
    #[must_use]
    pub fn new(fec: FecType, rate: CodeRate) -> Option<Self> {
        let longest = FecFrame::Long.bits();
        Some(Self {
            fec,
            code: Code::shared(rate, fec.frame)?,
            decoder: Decoder::for_every_code()?,
            long: Bch::new(Frame::Normal, BCH_ERRORS, longest),
            short: Bch::new(Frame::Short, BCH_ERRORS, FecFrame::Short.bits()),
            bits: vec![false; longest],
            coded: Vec::with_capacity(longest),
        })
    }

    /// Switches to another FEC type and code rate.
    pub fn configure(&mut self, fec: FecType, rate: CodeRate) -> Option<()> {
        self.code = Code::shared(rate, fec.frame)?;
        self.fec = fec;
        Some(())
    }

    #[must_use]
    pub const fn fec(&self) -> FecType {
        self.fec
    }

    #[must_use]
    pub const fn rate(&self) -> CodeRate {
        self.code.rate()
    }

    /// `K_payload`.
    #[must_use]
    pub const fn payload_bits(&self) -> usize {
        payload_bits(self.fec, self.code.rate())
    }

    /// `N_inner`.
    #[must_use]
    pub const fn length(&self) -> usize {
        self.code.length()
    }

    /// Bounds the LDPC sweeps a frame gets.
    pub const fn set_limit(&mut self, sweeps: usize) {
        self.decoder.set_limit(sweeps);
    }

    /// Decodes one FEC Frame of log-likelihood ratios in `order`, positive for a zero, into
    /// the bytes of its Baseband Packet, which hold the decisions even when the report says
    /// they failed.
    ///
    /// # Errors
    /// When `llrs` is not [`Self::length`] long or `packet` not a payload of bytes.
    pub fn decode(
        &mut self,
        llrs: &[f32],
        order: Order,
        packet: &mut [u8],
    ) -> Result<Report, LengthError> {
        let payload = self.payload_bits();
        same_length(payload / 8, packet.len())?;
        let word = &mut self.bits[..self.code.information()];
        let ldpc = self.decoder.decode(self.code, llrs, order, word)?;
        let corrected = match (self.fec.outer, self.fec.frame) {
            (OuterCode::Bch, FecFrame::Long) => self.long.decode(word),
            (OuterCode::Bch, FecFrame::Short) => self.short.decode(word),
            _ => None,
        };
        packet.fill(0);
        pack_msb_slice(&word[..payload], packet);
        let outer = match self.fec.outer {
            OuterCode::None => OuterStatus::Unprotected,
            OuterCode::Bch => corrected.map_or(OuterStatus::Failed, OuterStatus::Corrected),
            OuterCode::Crc if crc32(packet) == sent_crc(&word[payload..]) => OuterStatus::Passed,
            OuterCode::Crc => OuterStatus::Failed,
        };
        Ok(Report { ldpc, outer })
    }

    /// Encodes one Baseband Packet into a FEC Frame of bits in `order`.
    ///
    /// # Errors
    /// When `packet` is not a payload of bytes or `frame` not [`Self::length`] bits.
    pub fn encode(
        &mut self,
        packet: &[u8],
        order: Order,
        frame: &mut [bool],
    ) -> Result<(), LengthError> {
        let payload = self.payload_bits();
        same_length(payload / 8, packet.len())?;
        self.coded.clear();
        let bits = packet
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |shift| byte >> shift & 1 == 1));
        match self.fec.outer {
            OuterCode::Bch => {
                self.bits.clear();
                self.bits.extend(bits);
                let bch = match self.fec.frame {
                    FecFrame::Long => &self.long,
                    FecFrame::Short => &self.short,
                };
                bch.encode(&self.bits, &mut self.coded);
                self.bits.resize(FecFrame::Long.bits(), false);
            }
            OuterCode::Crc => {
                self.coded.extend(bits);
                let crc = crc32(packet);
                self.coded
                    .extend((0..32).rev().map(|shift| crc >> shift & 1 == 1));
            }
            OuterCode::None => self.coded.extend(bits),
        }
        self.code.encode(&self.coded, order, frame)
    }
}

#[cfg(test)]
mod tests;
