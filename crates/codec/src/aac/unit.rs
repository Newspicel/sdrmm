//! The time one access unit holds, read from its `AudioSpecificConfig` (ISO/IEC 14496-3 1.6.2.1).

use sdrmm_dsp::coding::bits::BitReader;

const AOT_ESCAPE: u32 = 31;
const AOT_SBR: u32 = 5;
const AOT_PS: u32 = 29;
const AOT_USAC: u32 = 42;
const GENERAL_AUDIO: std::ops::RangeInclusive<u32> = 1..=4;
const EXPLICIT_RATE: u32 = 0xF;
const USAC_EXPLICIT_RATE: u32 = 0x1F;
const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
/// The rates of `usacSamplingFrequencyIndex` (ISO/IEC 23003-3 table 69), zero where reserved.
const USAC_RATES: [u32; 31] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350, 0, 0, 57_600, 51_200, 40_000, 38_400, 34_150, 28_800, 25_600, 20_000, 19_200, 17_075,
    14_400, 12_800, 9_600, 0, 0, 0,
];
/// Output samples per frame by `coreSbrFrameLengthIndex`.
const USAC_FRAME: [u32; 5] = [768, 1024, 2048, 2048, 4096];

/// The time one access unit plays: `samples` at `rate_hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitLength {
    pub samples: u32,
    pub rate_hz: u32,
}

/// The time each access unit under `config` holds, `None` for an object type whose frame
/// length this does not know. SBR doubles samples and rate alike, so the core frame at the
/// core rate gives the time.
#[must_use]
pub fn unit_length(config: &[u8]) -> Option<UnitLength> {
    let mut reader = BitReader::new(config);
    let object = object_type(&mut reader)?;
    let rate_hz = rate(&mut reader, EXPLICIT_RATE, 4, &RATES)?;
    reader.skip(4)?;
    match object {
        AOT_USAC => usac(&mut reader),
        AOT_SBR | AOT_PS => {
            rate(&mut reader, EXPLICIT_RATE, 4, &RATES)?;
            let core = object_type(&mut reader)?;
            general_audio(&mut reader, core, rate_hz)
        }
        _ => general_audio(&mut reader, object, rate_hz),
    }
}

fn object_type(reader: &mut BitReader<'_>) -> Option<u32> {
    match reader.read(5)? {
        AOT_ESCAPE => Some(32 + reader.read(6)?),
        object => Some(object),
    }
}

fn rate(reader: &mut BitReader<'_>, explicit: u32, width: u32, table: &[u32]) -> Option<u32> {
    let index = reader.read(width)?;
    let rate_hz = if index == explicit {
        reader.read(24)?
    } else {
        *table.get(index as usize)?
    };
    (rate_hz > 0).then_some(rate_hz)
}

fn general_audio(reader: &mut BitReader<'_>, object: u32, rate_hz: u32) -> Option<UnitLength> {
    if !GENERAL_AUDIO.contains(&object) {
        return None;
    }
    let samples = if reader.flag()? { 960 } else { 1024 };
    Some(UnitLength { samples, rate_hz })
}

fn usac(reader: &mut BitReader<'_>) -> Option<UnitLength> {
    let rate_hz = rate(reader, USAC_EXPLICIT_RATE, 5, &USAC_RATES)?;
    let samples = *USAC_FRAME.get(reader.read(3)? as usize)?;
    Some(UnitLength { samples, rate_hz })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::{AudioConfig, AudioMode, Coding, MAX_CONFIG, aac_specific_config, hdc};

    fn drm(sbr: bool, rate_hz: u32) -> AudioConfig {
        AudioConfig {
            coding: Coding::Aac,
            sbr,
            mode: AudioMode::Stereo,
            rate_hz,
            rate_code: 0,
            text: false,
            surround: 0,
            config: [0; MAX_CONFIG],
            config_length: 0,
        }
    }

    const fn length(samples: u32, rate_hz: u32) -> UnitLength {
        UnitLength { samples, rate_hz }
    }

    #[test]
    fn drm_aac_holds_960_core_samples_with_or_without_sbr() {
        for (sbr, rate_hz) in [
            (false, 12_000),
            (false, 24_000),
            (false, 48_000),
            (true, 12_000),
            (true, 24_000),
        ] {
            let config = aac_specific_config(&drm(sbr, rate_hz)).expect("config");
            assert_eq!(
                unit_length(&config),
                Some(length(960, rate_hz)),
                "{sbr} {rate_hz}"
            );
        }
    }

    #[test]
    fn hdc_holds_1024_core_samples_at_22050_hz() {
        for stereo in [false, true] {
            assert_eq!(
                unit_length(&hdc::audio_specific_config(stereo)),
                Some(length(1024, hdc::CORE_RATE_HZ))
            );
        }
    }

    #[test]
    fn usac_reads_its_frame_length_and_an_explicit_rate() {
        assert_eq!(
            unit_length(include_bytes!(
                "../../../../fixtures/drm/xhe_4to1_pvc_38k.asc"
            )),
            Some(length(4096, 38_400))
        );
        assert_eq!(
            unit_length(&[0xF9, 0x46, 0x32, 0x60]),
            Some(length(2048, 38_400))
        );
    }

    #[test]
    fn an_unknown_or_truncated_config_has_no_length() {
        assert_eq!(unit_length(&[]), None);
        assert_eq!(unit_length(&[0x11]), None);
        assert_eq!(unit_length(&[0x39, 0x88]), None);
    }
}
