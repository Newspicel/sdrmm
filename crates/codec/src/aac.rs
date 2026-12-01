mod encode;
mod hcr;
pub mod hdc;
mod huffman;
mod syntax;
mod tables;
mod unit;
mod usac;

pub use encode::drm_frame_padded;
pub use unit::{UnitLength, unit_length};

use std::ops::Range;

use self::{
    huffman::spectral,
    syntax::{
        Codeword, IcsInfo, Section, band_offsets, read_sections_into, skip_scalefactors, skip_tns,
    },
};
use sdrmm_dsp::coding::bits::{BitReader, BitWriter, crc_msb_inverted as crc};

pub const MAX_CONFIG: usize = 64;
/// The longest `AudioSpecificConfig` held inline: the USAC one of the longest static config,
/// two bits longer for each extension it lists.
pub const MAX_SPECIFIC_CONFIG: usize = 96;
const SBR_EXTENSION: u32 = 13;
const MAX_FILL_BYTES: usize = 269;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding {
    Aac,
    Xhe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMode {
    Mono,
    ParametricStereo,
    Stereo,
}

/// An `AudioSpecificConfig` held inline, so making or handing one on allocates nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SpecificConfig {
    bytes: [u8; MAX_SPECIFIC_CONFIG],
    length: u8,
}

impl SpecificConfig {
    /// `config` held inline, `None` when it is longer than [`MAX_SPECIFIC_CONFIG`].
    #[must_use]
    pub fn of(config: &[u8]) -> Option<Self> {
        let mut bytes = [0; MAX_SPECIFIC_CONFIG];
        bytes.get_mut(..config.len())?.copy_from_slice(config);
        Some(Self {
            bytes,
            length: config.len() as u8,
        })
    }
}

impl std::ops::Deref for SpecificConfig {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }
}

impl std::fmt::Debug for SpecificConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioConfig {
    pub coding: Coding,
    pub sbr: bool,
    pub mode: AudioMode,
    pub rate_hz: u32,
    pub rate_code: u8,
    pub text: bool,
    pub surround: u8,
    pub config: [u8; MAX_CONFIG],
    pub config_length: u8,
}

impl AudioConfig {
    #[must_use]
    pub fn codec_config(&self) -> &[u8] {
        &self.config[..usize::from(self.config_length)]
    }

    #[must_use]
    pub const fn stereo(&self) -> bool {
        matches!(self.mode, AudioMode::Stereo)
    }

    #[must_use]
    pub const fn output_rate_hz(&self) -> u32 {
        if self.sbr {
            self.rate_hz * 2
        } else {
            self.rate_hz
        }
    }

    #[must_use]
    pub fn describe(&self) -> String {
        let codec = match (self.coding, self.sbr, self.mode) {
            (Coding::Xhe, ..) => "xHE-AAC",
            (Coding::Aac, true, AudioMode::ParametricStereo) => "HE-AAC v2",
            (Coding::Aac, true, _) => "HE-AAC",
            (Coding::Aac, false, _) => "AAC",
        };
        let channels = match self.mode {
            AudioMode::Mono => "mono",
            AudioMode::ParametricStereo => "PS",
            AudioMode::Stereo => "stereo",
        };
        format!("{codec} {} kHz {channels}", self.rate_hz / 1000)
    }
}

/// One frame rewritten by a [`Rewriter`] made for it.
pub fn raw_frame(frame: &[u8], config: &AudioConfig) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    Rewriter::default()
        .raw_frame(frame, config, &mut raw)
        .map_err(str::to_owned)?;
    Ok(raw)
}

pub fn aac_specific_config(config: &AudioConfig) -> Result<Vec<u8>, &'static str> {
    aac_config(config)
        .map(BitWriter::into_bytes)
        .ok_or("Unsupported DRM AAC sampling rate")
}

pub fn usac_config(config: &AudioConfig) -> Result<SpecificConfig, &'static str> {
    usac::audio_specific_config(config).ok_or("Invalid xHE-AAC static configuration")
}

fn sample_index(rate_hz: u32) -> Option<u32> {
    Some(match rate_hz {
        48_000 => 3,
        24_000 => 6,
        16_000 => 8,
        12_000 => 9,
        _ => return None,
    })
}

fn aac_config(config: &AudioConfig) -> Option<BitWriter> {
    let mut writer = BitWriter::with_capacity(4);
    let object = match (config.sbr, config.mode) {
        (true, AudioMode::ParametricStereo) => 29,
        (true, _) => 5,
        (false, _) => 2,
    };
    writer.put(object, 5);
    writer.put(sample_index(config.rate_hz)?, 4);
    writer.put(if config.stereo() { 2 } else { 1 }, 4);
    if config.sbr {
        writer.put(sample_index(config.rate_hz * 2)?, 4);
        writer.put(2, 5);
    }
    writer.put(0b100, 3);
    Some(writer)
}

/// The sections of the longest frame: eight groups of fifteen bands, a section a band.
const MOST_SECTIONS: usize = 8 * 15;
const DAMAGED: &str = "Damaged DRM AAC frame";
const UNSUPPORTED_RATE: &str = "Unsupported AAC rate";

struct Channel {
    tns: Option<Range<usize>>,
    gain: u8,
    sections: Vec<Section>,
    scalefactors: Range<usize>,
    reordered: usize,
    longest: usize,
    words: Vec<Codeword>,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            tns: None,
            gain: 0,
            sections: Vec::with_capacity(MOST_SECTIONS),
            scalefactors: 0..0,
            reordered: 0,
            longest: 0,
            words: Vec::with_capacity(hcr::MOST_CODEWORDS),
        }
    }
}

impl Channel {
    /// Reads the side information of one channel, and whether TNS data follows for it.
    fn read_side(&mut self, reader: &mut BitReader<'_>, info: IcsInfo) -> Option<bool> {
        let tns = reader.flag()?;
        if reader.flag()? {
            return None;
        }
        self.tns = None;
        self.gain = reader.read(8)? as u8;
        read_sections_into(reader, info, true, &mut self.sections)?;
        self.scalefactors = skip_scalefactors(reader, info, &self.sections)?;
        self.reordered = reader.read(14)? as usize;
        self.longest = reader.read(6)? as usize;
        Some(tns)
    }
}

/// Where the parts of one frame lie, the channels aside.
struct Parsed {
    info: IcsInfo,
    ms_present: u8,
    ms_used: Range<usize>,
    channels: usize,
    sbr: Range<usize>,
}

/// Rewrites DRM AAC frames as raw data blocks in room held from the start, so a frame costs
/// the DSP thread no allocation.
pub struct Rewriter {
    channels: [Channel; 2],
    slots: Vec<hcr::Slot>,
    spectrum: hcr::Decoder,
}

impl Default for Rewriter {
    fn default() -> Self {
        huffman::build();
        Self {
            channels: [Channel::default(), Channel::default()],
            slots: Vec::with_capacity(hcr::MOST_CODEWORDS),
            spectrum: hcr::Decoder::default(),
        }
    }
}

impl Rewriter {
    /// Rewrites one DRM AAC frame as a raw data block into `out`, whose room it reuses. `out`
    /// is left empty for a frame it refuses.
    pub fn raw_frame(
        &mut self,
        frame: &[u8],
        config: &AudioConfig,
        out: &mut Vec<u8>,
    ) -> Result<(), &'static str> {
        out.clear();
        if config.coding == Coding::Xhe {
            return Err("xHE-AAC has no AAC raw data block");
        }
        let (&stored_crc, body) = frame.split_first().ok_or("Empty DRM AAC frame")?;
        let parsed = self.parse(body, stored_crc, config)?;
        let mut writer = BitWriter::reusing(std::mem::take(out));
        let written = self.write(&mut writer, body, &parsed, config);
        *out = writer.into_bytes();
        if written.is_err() {
            out.clear();
        }
        written
    }

    fn parse(
        &mut self,
        body: &[u8],
        stored_crc: u8,
        config: &AudioConfig,
    ) -> Result<Parsed, &'static str> {
        let mut reader = BitReader::new(body);
        if reader.flag().ok_or(DAMAGED)? {
            return Err(DAMAGED);
        }
        let info = IcsInfo::read_header(&mut reader).ok_or(DAMAGED)?;
        let offsets = band_offsets(config.rate_hz, info.short()).ok_or(UNSUPPORTED_RATE)?;
        if usize::from(info.max_sfb) + 1 > offsets.len() {
            return Err(DAMAGED);
        }
        let (ms_present, ms_used) = read_ms(&mut reader, info, config.stereo()).ok_or(DAMAGED)?;
        let count = if config.stereo() { 2 } else { 1 };
        let mut tns = [false; 2];
        for (channel, present) in self.channels[..count].iter_mut().zip(&mut tns) {
            *present = channel.read_side(&mut reader, info).ok_or(DAMAGED)?;
        }
        for (channel, present) in self.channels[..count].iter_mut().zip(tns) {
            if present {
                channel.tns = Some(skip_tns(&mut reader, info).ok_or(DAMAGED)?);
            }
        }
        let protected = reader.position();
        if crc(0x1D, 8, (0..protected).map(|at| reader.bit_at(at))) != u32::from(stored_crc) {
            return Err("DRM AAC frame CRC failure");
        }
        for channel in &mut self.channels[..count] {
            hcr::order_into(info, &channel.sections, offsets, &mut self.slots);
            self.spectrum
                .decode(
                    &reader,
                    reader.position(),
                    channel.reordered,
                    channel.longest,
                    &self.slots,
                    &mut channel.words,
                )
                .ok_or("DRM AAC spectral data damaged")?;
            reader.skip(channel.reordered).ok_or(DAMAGED)?;
        }
        let end = reader.position() + reader.remaining();
        let sbr = if config.sbr && reader.remaining() > 8 {
            reader.position()..end - 8
        } else {
            end..end
        };
        Ok(Parsed {
            info,
            ms_present,
            ms_used,
            channels: count,
            sbr,
        })
    }

    fn write(
        &mut self,
        writer: &mut BitWriter,
        body: &[u8],
        parsed: &Parsed,
        config: &AudioConfig,
    ) -> Result<(), &'static str> {
        let reader = BitReader::new(body);
        let offsets = band_offsets(config.rate_hz, parsed.info.short()).ok_or(UNSUPPORTED_RATE)?;
        if config.stereo() {
            writer.put(1, 3);
            writer.put(0, 4);
            writer.bit(true);
            write_info(writer, parsed.info);
            writer.put(u32::from(parsed.ms_present), 2);
            writer.copy(&reader, parsed.ms_used.start, parsed.ms_used.end);
        } else {
            writer.put(0, 3);
            writer.put(0, 4);
        }
        for channel in &mut self.channels[..parsed.channels] {
            write_channel(
                writer,
                &reader,
                channel,
                parsed.info,
                config.stereo(),
                offsets,
            )?;
        }
        write_sbr(writer, &reader, parsed.sbr.clone());
        writer.put(7, 3);
        writer.align();
        Ok(())
    }
}

/// Which bands are coded mid and side: the two-bit mask kind and where its flags lie.
fn read_ms(reader: &mut BitReader<'_>, info: IcsInfo, stereo: bool) -> Option<(u8, Range<usize>)> {
    let start = reader.position();
    if !stereo {
        return Some((0, start..start));
    }
    let present = reader.read(2)? as u8;
    let start = reader.position();
    if present == 1 {
        reader.skip(info.groups().len() * usize::from(info.max_sfb))?;
    }
    (present != 3).then(|| (present, start..reader.position()))
}

fn write_info(writer: &mut BitWriter, info: IcsInfo) {
    writer.bit(false);
    info.write_header(writer);
    if !info.short() {
        writer.bit(false);
    }
}

fn write_channel(
    writer: &mut BitWriter,
    reader: &BitReader<'_>,
    channel: &mut Channel,
    info: IcsInfo,
    common: bool,
    offsets: &[u16],
) -> Result<(), &'static str> {
    writer.put(u32::from(channel.gain), 8);
    if !common {
        write_info(writer, info);
    }
    syntax::write_sections(writer, info, &channel.sections, false);
    writer.copy(reader, channel.scalefactors.start, channel.scalefactors.end);
    writer.bit(false);
    writer.bit(channel.tns.is_some());
    if let Some(tns) = &channel.tns {
        writer.copy(reader, tns.start, tns.end);
    }
    writer.bit(false);
    let words = &mut channel.words;
    words.sort_unstable_by_key(|word| (word.window, word.line));
    for (codebook, window, line) in syntax::standard_positions(info, &channel.sections, offsets) {
        let word = words
            .binary_search_by_key(&(window, line), |word| (word.window, word.line))
            .map_err(|_| "DRM AAC codeword missing")?;
        if !spectral(codebook) {
            return Err("DRM AAC codeword missing");
        }
        words[word].write(writer);
    }
    Ok(())
}

/// Writes the SBR data, which a DRM frame carries last bit first at `sbr`, as a fill element.
fn write_sbr(writer: &mut BitWriter, reader: &BitReader<'_>, sbr: Range<usize>) {
    if sbr.is_empty() {
        return;
    }
    let bits = sbr.len().min(MAX_FILL_BYTES * 8 - 4);
    let bytes = (bits + 4).div_ceil(8);
    writer.put(6, 3);
    if bytes < 15 {
        writer.put(bytes as u32, 4);
    } else {
        writer.put(15, 4);
        writer.put((bytes - 14) as u32, 8);
    }
    writer.put(SBR_EXTENSION, 4);
    for at in sbr.rev().take(bits) {
        writer.bit(reader.bit_at(at));
    }
    for _ in bits + 4..bytes * 8 {
        writer.bit(false);
    }
}

#[cfg(test)]
mod tests;
