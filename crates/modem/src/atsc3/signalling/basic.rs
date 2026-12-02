use sdrmm_dsp::coding::bits::BitReader;

use super::{L1Error, Reader, Waveform, Writer, crc_ok};

/// L1-Basic is always 200 bits.
pub const BASIC_BYTES: usize = 25;

/// `L1B_time_info_flag` (Table 9.4): how precisely L1-Detail carries the time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum TimeInfo {
    #[default]
    Absent,
    Milliseconds,
    Microseconds,
    Nanoseconds,
}

/// `L1B_papr_reduction` (Table 9.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Papr {
    #[default]
    Off,
    ToneReservation,
    Ace,
    Both,
}

/// How the frame is aligned, with the fields `L1B_frame_length_mode` selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameLength {
    /// Mode 0: `length` in 5 ms units and the excess samples each data symbol's guard takes.
    TimeAligned { length: u16, excess_samples: u16 },
    /// Mode 1: the offset from the millisecond boundary and the samples added at the end.
    SymbolAligned {
        time_offset: u16,
        additional_samples: u8,
    },
}

/// L1-Basic (A/322 Table 9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct L1Basic {
    pub version: u8,
    /// `L1B_mimo_scattered_pilot_encoding`: null pilots instead of Walsh-Hadamard.
    pub mimo_null_pilots: bool,
    pub lls: bool,
    pub time_info: TimeInfo,
    pub return_channel: bool,
    pub papr: Papr,
    pub frame_length: FrameLength,
    /// Subframes in the frame, 1 to 256.
    pub subframes: u16,
    /// Preamble symbols, 1 to 8.
    pub preamble_symbols: u8,
    pub preamble_reduced_carriers: u8,
    pub detail_content_tag: u8,
    pub detail_bytes: u16,
    /// `L1B_L1_Detail_fec_type` as the mode it names, 1 to 7.
    pub detail_fec_mode: u8,
    /// `L1B_L1_Detail_additional_parity_mode`: K, 0 to 2.
    pub detail_parity: u8,
    pub detail_cells: u32,
    pub first: Waveform,
    /// `L1B_reserved`, where later versions put new fields.
    pub reserved: u64,
}

impl Default for L1Basic {
    fn default() -> Self {
        Self {
            version: 0,
            mimo_null_pilots: false,
            lls: false,
            time_info: TimeInfo::Absent,
            return_channel: false,
            papr: Papr::Off,
            frame_length: FrameLength::SymbolAligned {
                time_offset: 0,
                additional_samples: 0,
            },
            subframes: 1,
            preamble_symbols: 1,
            preamble_reduced_carriers: 0,
            detail_content_tag: 0,
            detail_bytes: 25,
            detail_fec_mode: 1,
            detail_parity: 0,
            detail_cells: 0,
            first: Waveform::default(),
            reserved: 0,
        }
    }
}

impl L1Basic {
    /// Reads the 25 bytes of L1-Basic after checking their CRC.
    pub fn parse(bytes: &[u8]) -> Result<Self, L1Error> {
        let bytes = bytes.get(..BASIC_BYTES).ok_or(L1Error::Short)?;
        if !crc_ok(bytes) {
            return Err(L1Error::Crc);
        }
        let mut bits = Reader(BitReader::new(bytes));
        let version = bits.take(3)? as u8;
        let mimo_null_pilots = bits.flag()?;
        let lls = bits.flag()?;
        let time_info = match bits.take(2)? {
            0 => TimeInfo::Absent,
            1 => TimeInfo::Milliseconds,
            2 => TimeInfo::Microseconds,
            _ => TimeInfo::Nanoseconds,
        };
        let return_channel = bits.flag()?;
        let papr = match bits.take(2)? {
            0 => Papr::Off,
            1 => Papr::ToneReservation,
            2 => Papr::Ace,
            _ => Papr::Both,
        };
        let frame_length = read_frame_length(&mut bits)?;
        let subframes = bits.take(8)? as u16 + 1;
        let preamble_symbols = bits.take(3)? as u8 + 1;
        let preamble_reduced_carriers = bits.take(3)? as u8;
        let detail_content_tag = bits.take(2)? as u8;
        let detail_bytes = bits.take(13)? as u16;
        let detail_fec_mode = match bits.take(3)? {
            7 => {
                return Err(L1Error::Reserved {
                    field: "L1B_L1_Detail_fec_type",
                    value: 7,
                });
            }
            code => code as u8 + 1,
        };
        let detail_parity = match bits.take(2)? {
            3 => {
                return Err(L1Error::Reserved {
                    field: "L1B_L1_Detail_additional_parity_mode",
                    value: 3,
                });
            }
            code => code as u8,
        };
        let detail_cells = bits.take(19)?;
        let first = Waveform::read(&mut bits)?;
        let reserved = u64::from(bits.take(16)?) << 32 | u64::from(bits.take(32)?);
        Ok(Self {
            version,
            mimo_null_pilots,
            lls,
            time_info,
            return_channel,
            papr,
            frame_length,
            subframes,
            preamble_symbols,
            preamble_reduced_carriers,
            detail_content_tag,
            detail_bytes,
            detail_fec_mode,
            detail_parity,
            detail_cells,
            first,
            reserved,
        })
    }

    /// The 25 bytes of L1-Basic, CRC included.
    pub fn bytes(&self) -> Result<[u8; BASIC_BYTES], L1Error> {
        let mut out = Writer::default();
        out.put(self.version.into(), 3, "L1B_version")?;
        out.flag(self.mimo_null_pilots);
        out.flag(self.lls);
        out.put(self.time_info as u32, 2, "L1B_time_info_flag")?;
        out.flag(self.return_channel);
        out.put(self.papr as u32, 2, "L1B_papr_reduction")?;
        write_frame_length(self.frame_length, &mut out)?;
        out.count(self.subframes.into(), 8, "L1B_num_subframes")?;
        out.count(self.preamble_symbols.into(), 3, "L1B_preamble_num_symbols")?;
        out.put(
            self.preamble_reduced_carriers.into(),
            3,
            "L1B_preamble_reduced_carriers",
        )?;
        out.put(
            self.detail_content_tag.into(),
            2,
            "L1B_L1_Detail_content_tag",
        )?;
        out.put(self.detail_bytes.into(), 13, "L1B_L1_Detail_size_bytes")?;
        out.count(self.detail_fec_mode.into(), 3, "L1B_L1_Detail_fec_type")?;
        out.put(
            self.detail_parity.into(),
            2,
            "L1B_L1_Detail_additional_parity_mode",
        )?;
        out.put(self.detail_cells, 19, "L1B_L1_Detail_total_cells")?;
        self.first.write(&mut out)?;
        out.put((self.reserved >> 32) as u32, 16, "L1B_reserved")?;
        out.put(self.reserved as u32, 32, "L1B_reserved")?;
        let bytes = out.finish();
        bytes.try_into().map_err(|_| L1Error::Short)
    }
}

fn read_frame_length(bits: &mut Reader<'_>) -> Result<FrameLength, L1Error> {
    Ok(if bits.flag()? {
        FrameLength::SymbolAligned {
            time_offset: bits.take(16)? as u16,
            additional_samples: bits.take(7)? as u8,
        }
    } else {
        FrameLength::TimeAligned {
            length: bits.take(10)? as u16,
            excess_samples: bits.take(13)? as u16,
        }
    })
}

fn write_frame_length(frame_length: FrameLength, out: &mut Writer) -> Result<(), L1Error> {
    match frame_length {
        FrameLength::TimeAligned {
            length,
            excess_samples,
        } => {
            out.flag(false);
            out.put(length.into(), 10, "L1B_frame_length")?;
            out.put(excess_samples.into(), 13, "L1B_excess_samples_per_symbol")
        }
        FrameLength::SymbolAligned {
            time_offset,
            additional_samples,
        } => {
            out.flag(true);
            out.put(time_offset.into(), 16, "L1B_time_offset")?;
            out.put(additional_samples.into(), 7, "L1B_additional_samples")
        }
    }
}
