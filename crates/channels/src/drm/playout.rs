//! Frames DRM audio the way the media worker's FDK decoder reads it.

use sdrmm_codec::aac::{
    AudioConfig, AudioMode, Coding, MAX_CONFIG, Rewriter, aac_specific_config, usac_config,
};
use sdrmm_media::{Codec, CodecCache, Media};

/// The name xHE-AAC errors carry, so the status tells them from AAC ones.
const XHE: &str = "xHE-AAC";
const UNSUPPORTED_RATE: &str = "Unsupported DRM AAC sampling rate";
const RATES: [u32; 3] = [12_000, 24_000, 48_000];
const MODES: [AudioMode; 3] = [
    AudioMode::Mono,
    AudioMode::ParametricStereo,
    AudioMode::Stereo,
];
/// The AAC configs the SDC can name: a rate, a mode, and SBR or none.
const AAC_CONFIGS: usize = RATES.len() * MODES.len() * 2;
/// Bytes a rewritten frame takes beyond its own.
const RAW_HEADROOM: usize = 64;

/// Plays DRM audio frames under the codec of their config. Every AAC codec is built from the
/// start and frames are rewritten in room held; an xHE-AAC codec carries the config its
/// station sends inline, and is built when that changes. Neither costs the DSP thread an
/// allocation.
pub struct Playout {
    aac: [Result<Codec, &'static str>; AAC_CONFIGS],
    xhe: CodecCache<AudioConfig>,
    rewriter: Rewriter,
    raw: Vec<u8>,
}

impl Default for Playout {
    fn default() -> Self {
        Self::holding(0)
    }
}

impl Playout {
    /// A playout with room for frames of up to `bytes` bytes.
    #[must_use]
    pub fn holding(bytes: usize) -> Self {
        Self {
            aac: std::array::from_fn(|slot| codec(aac_config(slot))),
            xhe: CodecCache::new(codec),
            rewriter: Rewriter::default(),
            raw: Vec::with_capacity(bytes + RAW_HEADROOM),
        }
    }

    /// Hands one audio frame to `media`, or counts it lost there.
    pub fn frame(&mut self, frame: &[u8], config: &AudioConfig, media: &mut Media) {
        let codec = match held(&self.aac, &mut self.xhe, config) {
            Ok(codec) => codec,
            Err(reason) => return media.lose_unplaced(1, reason),
        };
        match config.coding {
            Coding::Aac => match self.rewriter.raw_frame(frame, config, &mut self.raw) {
                Ok(()) => media.push(codec, &self.raw, None),
                Err(reason) => media.lose(codec, 1, reason),
            },
            Coding::Xhe => media.push(codec, frame, None),
        }
    }

    /// Counts `frames` audio frames under `config` lost for `reason`.
    pub fn lose(&mut self, config: &AudioConfig, frames: usize, reason: &str, media: &mut Media) {
        let frames = u32::try_from(frames).unwrap_or(u32::MAX);
        match held(&self.aac, &mut self.xhe, config) {
            Ok(codec) => media.lose(codec, frames, reason),
            Err(_) => media.lose_unplaced(frames, reason),
        }
    }
}

/// The codec `config` decodes under, or why it was refused.
fn held<'a>(
    aac: &'a [Result<Codec, &'static str>; AAC_CONFIGS],
    xhe: &'a mut CodecCache<AudioConfig>,
    config: &AudioConfig,
) -> Result<&'a Codec, &'static str> {
    match config.coding {
        Coding::Aac => aac_slot(config)
            .ok_or(UNSUPPORTED_RATE)
            .and_then(|slot| aac[slot].as_ref().map_err(|reason| *reason)),
        Coding::Xhe => xhe.codec(*config),
    }
}

/// Where the codec of an AAC `config` is held: by its rate, mode and SBR, which are all its
/// codec config reads.
fn aac_slot(config: &AudioConfig) -> Option<usize> {
    let rate = RATES.iter().position(|&rate| rate == config.rate_hz)?;
    let mode = MODES.iter().position(|&mode| mode == config.mode)?;
    Some((rate * MODES.len() + mode) * 2 + usize::from(config.sbr))
}

/// The AAC config held at `slot`.
fn aac_config(slot: usize) -> AudioConfig {
    AudioConfig {
        coding: Coding::Aac,
        sbr: slot % 2 == 1,
        mode: MODES[slot / 2 % MODES.len()],
        rate_hz: RATES[slot / 2 / MODES.len() % RATES.len()],
        rate_code: 0,
        text: false,
        surround: 0,
        config: [0; MAX_CONFIG],
        config_length: 0,
    }
}

fn codec(config: AudioConfig) -> Result<Codec, &'static str> {
    match config.coding {
        Coding::Aac => Codec::fdk(&aac_specific_config(&config)?, None),
        Coding::Xhe => Codec::fdk(&usac_config(&config)?, Some(XHE)),
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_decoder::ChannelOutputs;
    use sdrmm_media::length_prefixed;

    use super::*;

    fn config(coding: Coding, rate_hz: u32, rate_code: u8) -> AudioConfig {
        AudioConfig {
            coding,
            sbr: false,
            mode: AudioMode::Mono,
            rate_hz,
            rate_code,
            text: false,
            surround: 0,
            config: [0; MAX_CONFIG],
            config_length: 0,
        }
    }

    fn settle(media: &mut Media, done: impl Fn(&Media) -> bool) -> ChannelOutputs {
        let mut out = ChannelOutputs::default();
        for _ in 0..2000 {
            media.drain(&mut out);
            if done(media) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        out
    }

    const LC_48K: &[u8] = include_bytes!("../../../../fixtures/drm/drm_lc_mono_48k.drm");

    #[test]
    fn a_frame_failing_its_crc_is_counted_lost_and_the_rest_play() {
        let mut media = Media::new().expect("worker");
        let mut playout = Playout::default();
        let frames = length_prefixed(LC_48K);
        let config = config(Coding::Aac, 48_000, 0);
        let mut damaged = frames[5].to_vec();
        damaged[2] ^= 0x01;
        for frame in &frames[..5] {
            playout.frame(frame, &config, &mut media);
        }
        playout.frame(&damaged, &config, &mut media);
        settle(&mut media, |media| {
            media.audio_errors > 0 && media.audio_frames >= 4
        });
        assert!(media.audio_frames >= 4);
        assert_eq!(media.audio_errors, 1);
        assert_eq!(
            media.audio_error.as_deref(),
            Some("DRM AAC frame CRC failure")
        );
    }

    #[test]
    fn a_drm_aac_frame_that_cannot_play_keeps_its_place_in_the_timeline() {
        let frames = length_prefixed(LC_48K);
        let config = config(Coding::Aac, 48_000, 0);
        let played = |broken: bool| {
            let mut media = Media::new().expect("worker");
            let mut playout = Playout::default();
            for (index, frame) in frames[..12].iter().enumerate() {
                if broken && index == 6 {
                    let mut damaged = frame.to_vec();
                    damaged[2] ^= 0x01;
                    playout.frame(&damaged, &config, &mut media);
                }
                playout.frame(frame, &config, &mut media);
            }
            let out = settle(&mut media, |media| media.audio_frames >= 12);
            assert_eq!(media.audio_frames, 12, "{:?}", media.audio_error);
            assert_eq!(media.audio_errors, u32::from(broken));
            out.audio_pcm.len()
        };
        assert_eq!(played(true), played(false) + 960 * 2);
    }

    #[test]
    fn every_aac_config_finds_the_codec_built_for_it() {
        let mut playout = Playout::default();
        for slot in 0..AAC_CONFIGS {
            let named = AudioConfig {
                rate_code: 5,
                text: true,
                surround: 1,
                ..aac_config(slot)
            };
            assert_eq!(aac_slot(&named), Some(slot));
            assert_eq!(
                held(&playout.aac, &mut playout.xhe, &named).ok(),
                codec(named).as_ref().ok(),
                "{named:?}"
            );
        }
        let odd = config(Coding::Aac, 44_100, 0);
        assert_eq!(
            held(&playout.aac, &mut playout.xhe, &odd),
            Err(UNSUPPORTED_RATE)
        );
        assert_eq!(codec(odd), Err(UNSUPPORTED_RATE));
    }

    #[test]
    fn recorded_frames_are_played_without_allocating() {
        let mut media = Media::new().expect("worker");
        let frames = length_prefixed(LC_48K);
        let longest = frames.iter().map(|frame| frame.len()).max().unwrap_or(0);
        let mut playout = Playout::holding(longest);
        let config = config(Coding::Aac, 48_000, 0);
        let mut damaged = frames[5].to_vec();
        damaged[2] ^= 0x01;
        sdrmm_test_support::assert_no_alloc("DRM AAC frames", || {
            for frame in &frames[..12] {
                playout.frame(frame, &config, &mut media);
            }
            playout.frame(&damaged, &config, &mut media);
            playout.lose(&config, 2, "lost", &mut media);
        });
        assert_eq!(media.audio_errors, 3);
    }

    #[test]
    fn frames_lost_under_a_refused_config_are_counted_without_a_time() {
        let mut media = Media::new().expect("worker");
        Playout::default().lose(&config(Coding::Aac, 44_100, 0), 3, "lost", &mut media);
        assert_eq!(media.audio_errors, 3);
        assert!(media.input_idle());
    }

    #[test]
    fn xhe_aac_reports_its_codec_on_failure() {
        let mut media = Media::new().expect("worker");
        let config = AudioConfig {
            config_length: 1,
            ..config(Coding::Xhe, 24_000, 4)
        };
        Playout::default().frame(&[0xFF; 24], &config, &mut media);
        settle(&mut media, |media| media.audio_errors > 0);
        let error = media.audio_error.expect("an error");
        assert!(error.starts_with("xHE-AAC: "), "{error}");
    }

    #[test]
    fn an_xhe_aac_frame_under_a_refused_config_is_counted_without_a_time() {
        let mut media = Media::new().expect("worker");
        let refused = config(Coding::Xhe, 24_000, 4);
        Playout::default().frame(&[0x80, 0x11, 0x22, 0x33], &refused, &mut media);
        assert_eq!(media.audio_errors, 1);
        assert_eq!(
            media.audio_error.as_deref(),
            Some("Invalid xHE-AAC static configuration")
        );
        assert!(media.input_idle());
    }

    #[test]
    fn xhe_aac_configs_change_without_allocating() {
        let mut media = Media::new().expect("worker");
        let mut playout = Playout::default();
        let units = length_prefixed(include_bytes!(
            "../../../../fixtures/drm/xhe_4to1_pvc_38k.aus"
        ));
        let stream = crate::drm::synth::Source::Xhe.config(false);
        let other = AudioConfig {
            config_length: 1,
            ..config(Coding::Xhe, 38_400, 6)
        };
        let refused = config(Coding::Xhe, 24_000, 4);
        sdrmm_test_support::assert_no_alloc("xHE-AAC config changes", || {
            for config in [&stream, &other, &refused, &stream] {
                playout.frame(units[0], config, &mut media);
                playout.lose(config, 1, "lost", &mut media);
            }
        });
        assert_eq!(media.audio_errors, 5);
        settle(&mut media, |media| media.audio_frames >= 2);
        assert!(media.audio_frames >= 2, "{:?}", media.audio_error);
    }

    #[test]
    fn xhe_aac_frames_at_an_odd_rate_decode_to_audio() {
        let mut media = Media::new().expect("worker");
        let mut playout = Playout::default();
        let config = AudioConfig {
            config_length: 1,
            ..config(Coding::Xhe, 38_400, 6)
        };
        for _ in 0..8 {
            playout.frame(&[0x8C, 0x80, 0x00], &config, &mut media);
        }
        settle(&mut media, |media| {
            media.audio_frames >= 4 || media.audio_errors > 0
        });
        assert_eq!(media.audio_error, None);
        assert!(media.audio_frames >= 4, "{}", media.audio_frames);
    }
}
