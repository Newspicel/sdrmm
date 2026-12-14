//! Hands HDC packets to the media worker's FDK decoder as standard AAC.

use sdrmm_codec::aac::hdc;
use sdrmm_media::{Codec, Media};

use super::frame::MAX_PACKET;

/// The name HDC errors carry in the status.
const HDC: &str = "HDC";
/// Bytes a rewritten packet takes beyond its own.
const RAW_HEADROOM: usize = 16;
/// A silent mono frame of one band, one scalefactor and one codeword. Rewriting it when the
/// channel is made has the codec build its Huffman tables then, not at the first packet.
pub(super) const PRIMER: [u8; 5] = [0x00, 0x08, 0x00, 0x42, 0x00];

/// Plays HDC packets under the codec of their channel layout, both built from the start.
pub struct Playout {
    codecs: [Result<Codec, &'static str>; 2],
    stereo: bool,
    rewriter: hdc::Rewriter,
    raw: Vec<u8>,
}

impl Default for Playout {
    fn default() -> Self {
        let mut rewriter = hdc::Rewriter::default();
        let mut raw = Vec::with_capacity(MAX_PACKET + RAW_HEADROOM);
        let primed = rewriter.raw_frame(&PRIMER, &mut raw);
        debug_assert!(primed.is_ok(), "{primed:?}");
        Self {
            codecs: [codec(false), codec(true)],
            stereo: false,
            rewriter,
            raw,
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
        let codec = match &self.codecs[usize::from(stereo)] {
            Ok(codec) => codec,
            Err(reason) => return media.lose_unplaced(1, reason),
        };
        match self.rewriter.raw_frame(packet, &mut self.raw) {
            Ok(()) => media.push(codec, &self.raw, None),
            Err(reason) => media.lose(codec, 1, reason),
        }
    }

    /// Counts `packets` lost for `reason`, in the layout of the last one heard.
    pub fn lose(&mut self, packets: u32, reason: &str, media: &mut Media) {
        match &self.codecs[usize::from(self.stereo)] {
            Ok(codec) => media.lose(codec, packets, reason),
            Err(_) => media.lose_unplaced(packets, reason),
        }
    }
}

fn codec(stereo: bool) -> Result<Codec, &'static str> {
    Codec::fdk(&hdc::audio_specific_config(stereo), Some(HDC))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primer_is_a_frame_the_codec_rewrites() {
        let mut raw = Vec::new();
        assert_eq!(hdc::stereo(&PRIMER), Ok(false));
        assert_eq!(
            hdc::Rewriter::default().raw_frame(&PRIMER, &mut raw),
            Ok(())
        );
        assert!(!raw.is_empty());
    }

    #[test]
    fn a_recorded_packet_is_rewritten_without_allocating() {
        let mut playout = Playout::default();
        let mut rest: &[u8] = include_bytes!("../../../../fixtures/hd_radio/kut_hd1_hdc.aus");
        let mut rewritten = 0;
        while let [high, low, tail @ ..] = rest {
            let (packet, after) = tail.split_at(usize::from(u16::from_be_bytes([*high, *low])));
            sdrmm_test_support::assert_no_alloc("an HDC packet", || {
                let written = playout.rewriter.raw_frame(packet, &mut playout.raw);
                assert_eq!(written, Ok(()));
            });
            rest = after;
            rewritten += 1;
        }
        assert_eq!(rewritten, 12);
    }

    #[test]
    fn a_packet_is_rewritten_in_the_room_held_for_it() {
        let playout = Playout::default();
        assert!(playout.raw.capacity() >= MAX_PACKET + RAW_HEADROOM);
        assert!(playout.codecs.iter().all(Result::is_ok));
    }
}
