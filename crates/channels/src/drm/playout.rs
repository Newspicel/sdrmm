//! Frames DRM audio the way the media worker's FDK decoder reads it.

use sdrmm_codec::aac::{AudioConfig, Coding, aac_specific_config, raw_frame, usac_config};
use sdrmm_media::{Codec, CodecCache, Media};

/// The name xHE-AAC errors carry, so the status tells them from AAC ones.
const XHE: &str = "xHE-AAC";

/// Plays DRM audio frames under the codec of their config, kept while the config holds.
pub struct Playout {
    codecs: CodecCache<AudioConfig>,
}

impl Default for Playout {
    fn default() -> Self {
        Self {
            codecs: CodecCache::new(codec),
        }
    }
}

impl Playout {
    /// Hands one audio frame to `media`, or counts it lost there.
    pub fn frame(&mut self, frame: &[u8], config: &AudioConfig, media: &mut Media) {
        let codec = match self.codecs.codec(*config) {
            Ok(codec) => codec,
            Err(reason) => return media.lose_unplaced(1, reason),
        };
        match config.coding {
            Coding::Aac => match raw_frame(frame, config) {
                Ok(raw) => media.push(codec, &raw, None),
                Err(reason) => media.lose(codec, 1, &reason),
            },
            Coding::Xhe => media.push(codec, frame, None),
        }
    }

    /// Counts `frames` audio frames under `config` lost for `reason`.
    pub fn lose(&mut self, config: &AudioConfig, frames: usize, reason: &str, media: &mut Media) {
        let frames = u32::try_from(frames).unwrap_or(u32::MAX);
        self.codecs.lose(media, *config, frames, reason);
    }
}

fn codec(config: AudioConfig) -> Result<Codec, String> {
    match config.coding {
        Coding::Aac => aac_specific_config(&config)
            .map_err(str::to_owned)
            .and_then(|asc| Codec::fdk(&asc, None)),
        Coding::Xhe => usac_config(&config)
            .map_err(|reason| format!("{XHE}: {reason}"))
            .and_then(|asc| Codec::fdk(&asc, Some(XHE))),
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_codec::aac::{AudioMode, MAX_CONFIG};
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
    fn frames_lost_under_a_refused_config_are_counted_without_a_time() {
        let mut media = Media::new().expect("worker");
        Playout::default().lose(&config(Coding::Aac, 44_100, 0), 3, "lost", &mut media);
        assert_eq!(media.audio_errors, 3);
        assert!(media.input_idle());
    }

    #[test]
    fn xhe_aac_reports_its_codec_on_failure() {
        let mut media = Media::new().expect("worker");
        Playout::default().frame(
            &[0x80, 0x11, 0x22, 0x33],
            &config(Coding::Xhe, 24_000, 4),
            &mut media,
        );
        settle(&mut media, |media| media.audio_errors > 0);
        let error = media.audio_error.expect("an error");
        assert!(error.starts_with("xHE-AAC: "), "{error}");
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
