use sdrmm_dsp::coding::bits::BitReader;

use super::{L1Basic, L1Error, Plp, Reader, TimeInfo, Waveform, Writer, crc_ok};

/// A channel bonded with this one: its BSID and the three reserved bits after it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bonded {
    pub bsid: u16,
    pub reserved: u8,
}

/// When the first sample of the last bootstrap was sent, to the precision L1-Basic names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Time {
    pub seconds: u32,
    pub milliseconds: u16,
    pub microseconds: Option<u16>,
    pub nanoseconds: Option<u16>,
}

/// `L1D_reserved`: the bits past every field this version knows, most significant first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reserved {
    pub bits: usize,
    pub bytes: Vec<u8>,
}

/// One subframe of L1-Detail.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subframe {
    /// For the first subframe, the waveform L1-Basic sent.
    pub waveform: Waveform,
    pub multiplex: bool,
    pub frequency_interleaver: bool,
    pub sbs_null_cells: Option<u16>,
    pub plps: Vec<Plp>,
}

/// Bonded channels `L1D_num_rf` can signal.
const MOST_BONDED: usize = 7;
/// Reserved bytes past the fields any L1-Detail this crate reads carries.
const MOST_RESERVED_BYTES: usize = 1_024;

/// L1-Detail (A/322 Table 9.8).
#[derive(Clone, Debug, Default)]
pub struct L1Detail {
    pub version: u8,
    pub bonded: Vec<Bonded>,
    pub time: Option<Time>,
    pub subframes: Vec<Subframe>,
    /// `L1D_bsid`, defined from `L1D_version` 1 on.
    pub bsid: Option<u16>,
    pub reserved: Reserved,
    /// Subframes a shorter frame let go, kept with their PLP storage for the next longer one.
    pub(super) spare: Vec<Subframe>,
}

impl PartialEq for L1Detail {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.bonded == other.bonded
            && self.time == other.time
            && self.subframes == other.subframes
            && self.bsid == other.bsid
            && self.reserved == other.reserved
    }
}

impl Eq for L1Detail {}

impl L1Detail {
    /// Reads L1-Detail after checking its CRC, as `basic` sizes and shapes it.
    pub fn parse(bytes: &[u8], basic: &L1Basic) -> Result<Self, L1Error> {
        let mut detail = Self::default();
        detail.read(bytes, basic)?;
        Ok(detail)
    }

    /// Room for `subframes` subframes of `plps` PLPs each, so [`Self::read`] allocates
    /// nothing for a frame within those bounds.
    pub fn reserve(&mut self, subframes: usize, plps: usize) {
        let held = self.subframes.len() + self.spare.len();
        self.spare.reserve(subframes);
        self.subframes.reserve(subframes);
        for _ in held..subframes {
            self.spare.push(Subframe {
                plps: Vec::with_capacity(plps),
                ..Subframe::default()
            });
        }
        for subframe in self.subframes.iter_mut().chain(&mut self.spare) {
            subframe
                .plps
                .reserve(plps.saturating_sub(subframe.plps.len()));
        }
        self.bonded.reserve(MOST_BONDED);
        self.reserved.bytes.reserve(MOST_RESERVED_BYTES);
    }

    /// [`Self::parse`] into `self`, keeping its storage, so a receiver reads frame after
    /// frame without allocating once its vectors have grown or [`Self::reserve`] made room.
    pub fn read(&mut self, bytes: &[u8], basic: &L1Basic) -> Result<(), L1Error> {
        let bytes = bytes
            .get(..usize::from(basic.detail_bytes))
            .ok_or(L1Error::Short)?;
        if !crc_ok(bytes) {
            return Err(L1Error::Crc);
        }
        let end = bytes.len() * 8 - 32;
        let mut reader = BitReader::new(bytes);
        reader.limit(end);
        let mut bits = Reader(reader);
        self.version = bits.take(4)? as u8;
        let rf = bits.take(3)? as usize;
        self.bonded.clear();
        for _ in 0..rf {
            self.bonded.push(Bonded {
                bsid: bits.take(16)? as u16,
                reserved: bits.take(3)? as u8,
            });
        }
        self.time = read_time(&mut bits, basic.time_info)?;
        self.read_subframes(&mut bits, basic)?;
        self.bsid = if self.version >= 1 {
            Some(bits.take(16)? as u16)
        } else {
            None
        };
        self.read_reserved(&mut bits, end)
    }

    fn read_subframes(&mut self, bits: &mut Reader<'_>, basic: &L1Basic) -> Result<(), L1Error> {
        let count = usize::from(basic.subframes);
        while self.subframes.len() > count {
            if let Some(subframe) = self.subframes.pop() {
                self.spare.push(subframe);
            }
        }
        while self.subframes.len() < count {
            self.subframes.push(self.spare.pop().unwrap_or_default());
        }
        let bonded = !self.bonded.is_empty();
        for (index, subframe) in self.subframes.iter_mut().enumerate() {
            subframe.waveform = if index == 0 {
                basic.first
            } else {
                Waveform::read(bits)?
            };
            subframe.multiplex = count > 1 && bits.flag()?;
            subframe.frequency_interleaver = bits.flag()?;
            subframe.sbs_null_cells = if subframe.waveform.sbs_first || subframe.waveform.sbs_last {
                Some(bits.take(13)? as u16)
            } else {
                None
            };
            let plps = bits.take(6)? as usize + 1;
            subframe.plps.resize_with(plps, Plp::default);
            for plp in &mut subframe.plps {
                plp.read(bits, bonded, subframe.waveform.mimo)?;
            }
        }
        Ok(())
    }

    fn read_reserved(&mut self, bits: &mut Reader<'_>, end: usize) -> Result<(), L1Error> {
        self.reserved.bits = end - bits.position();
        self.reserved.bytes.clear();
        let mut left = self.reserved.bits;
        while left > 0 {
            let width = left.min(8);
            let value = bits.take(width as u32)? as u8;
            self.reserved.bytes.push(value << (8 - width));
            left -= width;
        }
        Ok(())
    }

    /// L1-Detail as bytes, CRC included. Reserved bits come back as read; a new structure
    /// is padded with zeros to whole bytes. L1-Basic must give the length that results.
    pub fn bytes(&self, basic: &L1Basic) -> Result<Vec<u8>, L1Error> {
        let mut out = Writer::default();
        out.put(self.version.into(), 4, "L1D_version")?;
        out.put(self.bonded.len() as u32, 3, "L1D_num_rf")?;
        for bonded in &self.bonded {
            out.put(bonded.bsid.into(), 16, "L1D_bonded_bsid")?;
            out.put(bonded.reserved.into(), 3, "reserved")?;
        }
        write_time(self.time, basic.time_info, &mut out)?;
        if self.subframes.len() != usize::from(basic.subframes) {
            return Err(L1Error::Range {
                field: "L1B_num_subframes",
            });
        }
        let bonded = !self.bonded.is_empty();
        for (index, subframe) in self.subframes.iter().enumerate() {
            write_subframe(subframe, index, self.subframes.len(), bonded, &mut out)?;
        }
        match (self.version >= 1, self.bsid) {
            (true, Some(bsid)) => out.put(bsid.into(), 16, "L1D_bsid")?,
            (false, None) => {}
            _ => return Err(L1Error::Range { field: "L1D_bsid" }),
        }
        write_reserved(&self.reserved, &mut out);
        Ok(out.finish())
    }
}

fn write_subframe(
    subframe: &Subframe,
    index: usize,
    count: usize,
    bonded: bool,
    out: &mut Writer,
) -> Result<(), L1Error> {
    if index > 0 {
        subframe.waveform.write(out)?;
    }
    if count > 1 {
        out.flag(subframe.multiplex);
    }
    out.flag(subframe.frequency_interleaver);
    let boundary = subframe.waveform.sbs_first || subframe.waveform.sbs_last;
    match (boundary, subframe.sbs_null_cells) {
        (true, Some(cells)) => out.put(cells.into(), 13, "L1D_sbs_null_cells")?,
        (false, None) => {}
        _ => {
            return Err(L1Error::Range {
                field: "L1D_sbs_null_cells",
            });
        }
    }
    out.count(subframe.plps.len() as u32, 6, "L1D_num_plp")?;
    for plp in &subframe.plps {
        plp.write(out, bonded, subframe.waveform.mimo)?;
    }
    Ok(())
}

fn write_reserved(reserved: &Reserved, out: &mut Writer) {
    let mut left = reserved.bits;
    for &byte in &reserved.bytes {
        if left == 0 {
            break;
        }
        let width = left.min(8);
        out.0.put(u32::from(byte >> (8 - width)), width as u32);
        left -= width;
    }
    for _ in 0..left {
        out.flag(false);
    }
}

fn read_time(bits: &mut Reader<'_>, info: TimeInfo) -> Result<Option<Time>, L1Error> {
    if info == TimeInfo::Absent {
        return Ok(None);
    }
    let seconds = bits.take(32)?;
    let milliseconds = bits.take(10)? as u16;
    let microseconds = if info >= TimeInfo::Microseconds {
        Some(bits.take(10)? as u16)
    } else {
        None
    };
    let nanoseconds = if info == TimeInfo::Nanoseconds {
        Some(bits.take(10)? as u16)
    } else {
        None
    };
    Ok(Some(Time {
        seconds,
        milliseconds,
        microseconds,
        nanoseconds,
    }))
}

fn write_time(time: Option<Time>, info: TimeInfo, out: &mut Writer) -> Result<(), L1Error> {
    let mismatch = L1Error::Range { field: "L1D_time" };
    let Some(time) = time else {
        return if info == TimeInfo::Absent {
            Ok(())
        } else {
            Err(mismatch)
        };
    };
    if info == TimeInfo::Absent
        || time.microseconds.is_some() != (info >= TimeInfo::Microseconds)
        || time.nanoseconds.is_some() != (info == TimeInfo::Nanoseconds)
    {
        return Err(mismatch);
    }
    out.put(time.seconds, 32, "L1D_time_sec")?;
    out.put(time.milliseconds.into(), 10, "L1D_time_msec")?;
    if let Some(microseconds) = time.microseconds {
        out.put(microseconds.into(), 10, "L1D_time_usec")?;
    }
    if let Some(nanoseconds) = time.nanoseconds {
        out.put(nanoseconds.into(), 10, "L1D_time_nsec")?;
    }
    Ok(())
}
