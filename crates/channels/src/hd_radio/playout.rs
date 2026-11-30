//! Hands HDC packets to the media worker's FDK decoder as standard AAC.

use sdrmm_codec::aac::hdc;
use sdrmm_media::{Codec, CodecCache, Media};

/// The name HDC errors carry in the status.
const HDC: &str = "HDC";

/// Plays HDC packets under the codec of their channel layout.
pub struct Playout {
    codecs: CodecCache<bool>,
    stereo: bool,
    raw: Vec<u8>,
}

impl Default for Playout {
    fn default() -> Self {
        Self {
            codecs: CodecCache::new(codec),
            stereo: false,
            raw: Vec::new(),
        }
    }
}

impl Playout {
    /// Queues one packet, or counts it lost.
    pub fn packet(&mut self, packet: &[u8], media: &mut Media) {
        let stereo = match hdc::stereo(packet) {
            Ok(stereo) => stereo,
            Err(reason) => return self.lose(1, reason, media),
        };
        self.stereo = stereo;
        let codec = match self.codecs.codec(stereo) {
            Ok(codec) => codec,
            Err(reason) => return media.lose_unplaced(1, reason),
        };
        match hdc::raw_frame(packet, &mut self.raw) {
            Ok(()) => media.push(codec, &self.raw, None),
            Err(reason) => media.lose(codec, 1, reason),
        }
    }

    /// Counts `packets` lost for `reason`, in the layout of the last one heard.
    pub fn lose(&mut self, packets: u32, reason: &str, media: &mut Media) {
        self.codecs.lose(media, self.stereo, packets, reason);
    }
}

fn codec(stereo: bool) -> Result<Codec, String> {
    Codec::fdk(&hdc::audio_specific_config(stereo), Some(HDC))
}
