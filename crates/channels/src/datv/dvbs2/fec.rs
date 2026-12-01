use sdrmm_modem::dvb::bb::{BaseBandData, BaseBandHeader};

use super::ldpc::{Code, Decoder, NORMAL};

/// Soft bits of the longest frame: the 64 800 of a normal one, padded to whole slots.
const LONGEST_SOFT: usize = 65_536;

fn hold<T>(buffer: &mut Vec<T>, room: usize) {
    buffer.reserve(room.saturating_sub(buffer.len()));
}

/// The working memory a frame's code is decoded in, whatever the code: one for all the
/// codecs of a receiver, since it decodes one frame at a time.
pub struct Scratch {
    decoder: Option<Decoder>,
    /// A soft bit for each coded bit, in the order the symbols carry them.
    pub llrs: Vec<f32>,
    /// The soft bits of one word in the order its code takes them.
    pub ordered: Vec<f32>,
    pub bits: Vec<bool>,
    /// The base band frame last read.
    pub data: BaseBandData,
}

impl Scratch {
    #[must_use]
    pub fn new() -> Self {
        Self {
            decoder: None,
            llrs: Vec::new(),
            ordered: Vec::new(),
            bits: Vec::new(),
            data: BaseBandData {
                header: BaseBandHeader::default(),
                field: Vec::new(),
            },
        }
    }

    /// Makes room for a frame of `code`, so decoding one later allocates nothing.
    pub fn fit(&mut self, code: &Code) {
        match &mut self.decoder {
            Some(decoder) => decoder.fit(code),
            None => self.decoder = Some(Decoder::new(code)),
        }
        hold(&mut self.llrs, LONGEST_SOFT);
        hold(&mut self.ordered, NORMAL);
        hold(&mut self.bits, NORMAL);
        hold(&mut self.data.field, NORMAL / 8);
    }

    /// Decodes the word of `code` in `self.ordered` into `self.bits` and returns the sweeps it
    /// took; `None` when it did not converge.
    pub fn decode(&mut self, code: &Code) -> Option<usize> {
        self.bits.clear();
        self.decoder
            .get_or_insert_with(|| Decoder::new(code))
            .decode(code, &self.ordered, &mut self.bits)
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}
