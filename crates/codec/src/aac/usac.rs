use super::{AudioConfig, AudioMode, MAX_SPECIFIC_CONFIG, SpecificConfig};
use sdrmm_dsp::coding::bits::BitReader;

const USAC_INDEX: [u32; 8] = [0x1b, 0x09, 0x08, 0x17, 0x06, 0x05, 0x12, 0x03];
const NEAREST_INDEX: [u32; 8] = [10, 9, 8, 7, 6, 5, 4, 3];
const AOT_ESCAPE: u32 = 31;
const AOT_USAC: u32 = 42;
const ELEMENT_SCE: u32 = 0;
const ELEMENT_CPE: u32 = 1;
const ELEMENT_EXTENSION: u32 = 3;
/// The core element config at its longest: both SBR header extras and a residual-coded MPS.
const CORE_BYTES: usize = 8;

/// Writes bits most significant first into zeroed bytes lent to it, and says when they are
/// full.
struct Bits<'a> {
    bytes: &'a mut [u8],
    used: usize,
}

impl<'a> Bits<'a> {
    const fn over(bytes: &'a mut [u8]) -> Self {
        Self { bytes, used: 0 }
    }

    fn put(&mut self, value: u32, width: u32) -> Option<()> {
        for shift in (0..width).rev() {
            let byte = self.bytes.get_mut(self.used / 8)?;
            *byte |= ((value >> shift & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
        Some(())
    }

    fn copy(&mut self, source: &[u8], bits: usize) -> Option<()> {
        let source = BitReader::new(source);
        (0..bits).try_for_each(|at| self.put(u32::from(source.bit_at(at)), 1))
    }
}

fn read_escaped(reader: &mut BitReader<'_>, widths: [u32; 3]) -> Option<u32> {
    let mut value = reader.read(widths[0])?;
    if value == (1 << widths[0]) - 1 {
        let next = reader.read(widths[1])?;
        value += next;
        if next == (1 << widths[1]) - 1 && widths[2] > 0 {
            value += reader.read(widths[2])?;
        }
    }
    Some(value)
}

fn write_escaped(writer: &mut Bits<'_>, value: u32, widths: [u32; 3]) -> Option<()> {
    let first = (1 << widths[0]) - 1;
    if value < first {
        return writer.put(value, widths[0]);
    }
    writer.put(first, widths[0])?;
    let rest = value - first;
    let second = (1 << widths[1]) - 1;
    if rest < second || widths[2] == 0 {
        return writer.put(rest.min(second), widths[1]);
    }
    writer.put(second, widths[1])?;
    writer.put(rest - second, widths[2])
}

fn copy(reader: &mut BitReader<'_>, writer: &mut Bits<'_>, width: u32) -> Option<u32> {
    let value = reader.read(width)?;
    writer.put(value, width)?;
    Some(value)
}

fn copy_sbr(reader: &mut BitReader<'_>, writer: &mut Bits<'_>) -> Option<()> {
    copy(reader, writer, 3)?;
    copy(reader, writer, 8)?;
    let extra_one = copy(reader, writer, 1)?;
    let extra_two = copy(reader, writer, 1)?;
    if extra_one == 1 {
        copy(reader, writer, 5)?;
    }
    if extra_two == 1 {
        copy(reader, writer, 6)?;
    }
    Some(())
}

fn copy_mps(reader: &mut BitReader<'_>, writer: &mut Bits<'_>, stereo_index: u32) -> Option<()> {
    copy(reader, writer, 6)?;
    let shaping = reader.read(1)?;
    writer.put(if shaping == 1 { 3 } else { 0 }, 2)?;
    writer.put(0, 2)?;
    copy(reader, writer, 2)?;
    if copy(reader, writer, 1)? == 1 {
        copy(reader, writer, 5)?;
    }
    if stereo_index > 1 {
        copy(reader, writer, 6)?;
    }
    Some(())
}

fn copy_extension(reader: &mut BitReader<'_>, writer: &mut Bits<'_>) -> Option<()> {
    let kind = read_escaped(reader, [4, 8, 16])?;
    write_escaped(writer, kind, [4, 8, 16])?;
    let length = read_escaped(reader, [4, 8, 16])?;
    write_escaped(writer, length, [4, 8, 16])?;
    if copy(reader, writer, 1)? == 1 {
        let default = read_escaped(reader, [8, 16, 0])?;
        write_escaped(writer, default, [8, 16, 0])?;
    }
    copy(reader, writer, 1)?;
    for _ in 0..length {
        copy(reader, writer, 8)?;
    }
    Some(())
}

fn copy_config_extension(reader: &mut BitReader<'_>, writer: &mut Bits<'_>) -> Option<()> {
    let present = reader.read(1).unwrap_or(0);
    writer.put(present, 1)?;
    if present == 0 {
        return Some(());
    }
    let count = read_escaped(reader, [2, 4, 8])?;
    write_escaped(writer, count, [2, 4, 8])?;
    for _ in 0..=count {
        let kind = read_escaped(reader, [4, 8, 16])?;
        write_escaped(writer, kind, [4, 8, 16])?;
        let length = read_escaped(reader, [4, 8, 16])?;
        write_escaped(writer, length, [4, 8, 16])?;
        for _ in 0..length {
            copy(reader, writer, 8)?;
        }
    }
    Some(())
}

/// Writes the core element config into `core` and returns its length in bits.
fn element(
    reader: &mut BitReader<'_>,
    core: &mut [u8; CORE_BYTES],
    stereo: bool,
    sbr_ratio: u32,
) -> Option<usize> {
    let mut writer = Bits::over(core);
    writer.put(0, 1)?;
    copy(reader, &mut writer, 1)?;
    if sbr_ratio > 0 {
        copy_sbr(reader, &mut writer)?;
        if stereo {
            let stereo_index = copy(reader, &mut writer, 2)?;
            if stereo_index > 0 {
                copy_mps(reader, &mut writer, stereo_index)?;
            }
        }
    }
    Some(writer.used)
}

/// The `AudioSpecificConfig` of an xHE-AAC service, written in room held inline: a station
/// may change its config at any time, and reading the new one allocates nothing.
#[must_use]
pub fn audio_specific_config(config: &AudioConfig) -> Option<SpecificConfig> {
    let code = usize::from(config.rate_code);
    let nearest = *NEAREST_INDEX.get(code)?;
    let stereo = match config.mode {
        AudioMode::Mono => false,
        AudioMode::Stereo => true,
        AudioMode::ParametricStereo => return None,
    };
    let channels = if stereo { 2 } else { 1 };
    let mut reader = BitReader::new(config.codec_config());
    let mut bytes = [0; MAX_SPECIFIC_CONFIG];
    let mut writer = Bits::over(&mut bytes);
    writer.put(AOT_ESCAPE, 5)?;
    writer.put(AOT_USAC - 32, 6)?;
    writer.put(nearest, 4)?;
    writer.put(channels, 4)?;
    writer.put(USAC_INDEX[code], 5)?;
    let frame_length = reader.read(2)? + 1;
    writer.put(frame_length, 3)?;
    writer.put(channels, 5)?;
    let sbr_ratio = match frame_length {
        2 => 2,
        3 => 3,
        4 => 1,
        _ => 0,
    };
    let mut core = [0; CORE_BYTES];
    let core_bits = element(&mut reader, &mut core, stereo, sbr_ratio)?;
    let extensions = read_escaped(&mut reader, [2, 4, 8])?;
    write_escaped(&mut writer, extensions, [4, 8, 16])?;
    writer.put(if stereo { ELEMENT_CPE } else { ELEMENT_SCE }, 2)?;
    writer.copy(&core, core_bits)?;
    for _ in 0..extensions {
        writer.put(ELEMENT_EXTENSION, 2)?;
        copy_extension(&mut reader, &mut writer)?;
    }
    copy_config_extension(&mut reader, &mut writer)?;
    let length = writer.used.div_ceil(8);
    Some(SpecificConfig {
        bytes,
        length: length as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::{Coding, MAX_CONFIG};

    const RATES: [u32; 8] = [
        9_600, 12_000, 16_000, 19_200, 24_000, 32_000, 38_400, 48_000,
    ];

    fn config(mode: AudioMode, rate_code: u8, bytes: &[u8]) -> AudioConfig {
        let mut config = [0; MAX_CONFIG];
        config[..bytes.len()].copy_from_slice(bytes);
        AudioConfig {
            coding: Coding::Xhe,
            sbr: false,
            mode,
            rate_hz: RATES[usize::from(rate_code)],
            rate_code,
            text: false,
            surround: 0,
            config,
            config_length: bytes.len() as u8,
        }
    }

    #[test]
    fn a_mono_static_config_becomes_a_usac_config() {
        let asc = audio_specific_config(&config(AudioMode::Mono, 4, &[0b0010_0000]))
            .expect("a USAC configuration");
        let mut reader = BitReader::new(&asc);
        assert_eq!(reader.read(5), Some(31));
        assert_eq!(reader.read(6), Some(10));
        assert_eq!(reader.read(4), Some(6));
        assert_eq!(reader.read(4), Some(1));
        assert_eq!(reader.read(5), Some(6));
        assert_eq!(reader.read(3), Some(1));
        assert_eq!(reader.read(5), Some(1));
        assert_eq!(reader.read(4), Some(0));
        assert_eq!(reader.read(2), Some(ELEMENT_SCE));
        assert_eq!(reader.read(2), Some(0b01));
    }

    #[test]
    fn odd_rates_use_the_nearest_standard_index() {
        let asc =
            audio_specific_config(&config(AudioMode::Mono, 6, &[0])).expect("a USAC configuration");
        let mut reader = BitReader::new(&asc);
        reader.skip(11);
        assert_eq!(reader.read(4), Some(4));
        assert_eq!(reader.read(4), Some(1));
        assert_eq!(reader.read(5), Some(0x12));
    }

    /// The static config of the conformance stream in `fixtures/drm`: 4:1 SBR with PVC and
    /// a fill extension.
    const CONFORMANCE: [u8; 4] = [0xCD, 0x5C, 0x40, 0x00];
    const CONFORMANCE_ASC: &[u8] = include_bytes!("../../../../fixtures/drm/xhe_4to1_pvc_38k.asc");

    fn bits(bytes: &[u8], range: std::ops::Range<usize>) -> Vec<bool> {
        let reader = BitReader::new(bytes);
        range.map(|at| reader.bit_at(at)).collect()
    }

    #[test]
    fn a_static_config_writes_the_usac_config_of_its_stream() {
        let asc = audio_specific_config(&config(AudioMode::Mono, 6, &CONFORMANCE))
            .expect("a USAC configuration");
        let (ours, theirs) = (19usize, 43);
        let usac = 47;
        assert_eq!(asc.len(), (ours + usac).div_ceil(8));
        assert_eq!(
            bits(&asc, ours..ours + usac),
            bits(CONFORMANCE_ASC, theirs..theirs + usac)
        );
    }

    fn packed(fields: &[(u32, u32)]) -> ([u8; MAX_CONFIG], usize) {
        let mut bytes = [0; MAX_CONFIG];
        let mut writer = Bits::over(&mut bytes);
        for &(value, width) in fields {
            writer.put(value, width).expect("room");
        }
        let used = writer.used;
        (bytes, used)
    }

    /// Stereo with 2:1 SBR, both header extras and residual-coded MPS: the longest core.
    const LONGEST_CORE: [(u32, u32); 17] = [
        (1, 2),
        (1, 1),
        (0b011, 3),
        (0x57, 8),
        (1, 1),
        (1, 1),
        (0x1F, 5),
        (0x3F, 6),
        (3, 2),
        (0x2A, 6),
        (1, 1),
        (2, 2),
        (1, 1),
        (0x15, 5),
        (0x21, 6),
        (0, 2),
        (0, 1),
    ];

    #[test]
    fn the_longest_core_element_fits_its_room() {
        let (bytes, used) = packed(&LONGEST_CORE);
        let asc = audio_specific_config(&config(AudioMode::Stereo, 7, &bytes[..used.div_ceil(8)]))
            .expect("a USAC configuration");
        let core = 52;
        assert!(core <= CORE_BYTES * 8);
        assert_eq!(asc.len(), (32 + 4 + 2 + core + 1usize).div_ceil(8));
    }

    #[test]
    fn the_longest_static_config_fits_its_room() {
        let count_bits = 2 + 4 + 8;
        let extensions = (MAX_CONFIG as u32 * 8 - 3 - count_bits) / 10;
        let (bytes, _) = packed(&[(0, 3), (3, 2), (15, 4), (extensions - 18, 8)]);
        let asc = audio_specific_config(&config(AudioMode::Mono, 4, &bytes))
            .expect("a USAC configuration");
        let written = 32 + 12 + 2 + 2 + extensions as usize * 12 + 1;
        assert_eq!(asc.len(), written.div_ceil(8));
        assert!(asc.len() <= MAX_SPECIFIC_CONFIG);
    }

    #[test]
    fn a_config_is_written_without_allocating() {
        let (stereo, used) = packed(&LONGEST_CORE);
        let stereo = config(AudioMode::Stereo, 7, &stereo[..used.div_ceil(8)]);
        sdrmm_test_support::assert_no_alloc("USAC configs", || {
            assert!(audio_specific_config(&config(AudioMode::Mono, 6, &CONFORMANCE)).is_some());
            assert!(audio_specific_config(&stereo).is_some());
            assert!(audio_specific_config(&config(AudioMode::Mono, 4, &[])).is_none());
            assert!(
                audio_specific_config(&config(AudioMode::Mono, 4, &[0xFF; MAX_CONFIG])).is_none()
            );
        });
    }
}
