//! The receive back end: equalized data segments to transport packets. Trellis decoding,
//! byte deinterleaving (52 branches of 4-byte steps, synchronized to the field), RS(207,187)
//! and derandomizing, with no allocation per segment.

use sdrmm_dsp::{ConvolutionalInterleaver, GF256_PRIMITIVE, ReedSolomon};

use super::{
    CODEWORD, DATA_SEGMENTS, DATA_SYMBOLS, FIELD_BYTES, PACKET, PARITY, PAYLOAD,
    layout::{BLOCK_BYTES, BLOCK_SEGMENTS, LAYOUT, bytes_done},
    randomizer,
    trellis::TrellisDecoder,
};

pub const BRANCHES: usize = 52;
pub const BRANCH_DEPTH: usize = 4;
/// Bytes between a byte entering the interleaver and leaving the deinterleaver.
pub const LATENCY: usize = (BRANCHES - 1) * BRANCH_DEPTH * BRANCHES;
const SYNC: u8 = 0x47;
const TRANSPORT_ERROR: u8 = 0x80;

/// What the Reed-Solomon decoder made of the packets so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub packets_ok: u32,
    pub packets_bad: u32,
    pub corrected_bytes: u32,
}

impl Statistics {
    /// Corrected bytes, and half the parity of each refused word, per byte received.
    #[must_use]
    pub fn byte_error_rate(&self) -> Option<f32> {
        let seen = (self.packets_ok + self.packets_bad) as f32 * CODEWORD as f32;
        (seen > 0.0).then(|| {
            (self.corrected_bytes as f32 + self.packets_bad as f32 * (PARITY / 2) as f32) / seen
        })
    }
}

/// Feeds on data segments in order, each tagged with its place in the field, and emits a
/// packet per data segment once the deinterleaver has filled. A packet the code could not
/// repair is emitted with its transport error indicator set. A segment out of order restarts
/// the pipeline.
#[derive(Clone, Debug)]
pub struct Decoder {
    trellis: TrellisDecoder,
    pairs: [u8; DATA_SYMBOLS],
    block: Vec<u8>,
    fed: usize,
    current: usize,
    expected: Option<usize>,
    assembling: bool,
    deinterleaver: ConvolutionalInterleaver<u8>,
    code: ReedSolomon,
    word: [u8; CODEWORD],
    position: usize,
    warmup: usize,
    stale: bool,
    statistics: Statistics,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            trellis: TrellisDecoder::new(),
            pairs: [0; DATA_SYMBOLS],
            block: vec![0; BLOCK_BYTES],
            fed: 0,
            current: 0,
            expected: None,
            assembling: false,
            deinterleaver: ConvolutionalInterleaver::deinterleaver(BRANCHES, BRANCH_DEPTH),
            code: ReedSolomon::new(GF256_PRIMITIVE, 0, PARITY),
            word: [0; CODEWORD],
            position: 0,
            warmup: 0,
            stale: false,
            statistics: Statistics::default(),
        }
    }

    /// Forgets the stream but keeps the statistics.
    pub fn reset(&mut self) {
        self.trellis.reset();
        self.expected = None;
        self.assembling = false;
    }

    #[must_use]
    pub fn statistics(&self) -> Statistics {
        self.statistics
    }

    pub fn clear_statistics(&mut self) {
        self.statistics = Statistics::default();
    }

    /// Starts data segment `index` (0 to 311 after the field sync).
    pub fn begin(&mut self, index: usize) {
        if self.expected != Some(index) {
            self.reset();
        }
        self.current = index;
        self.trellis.begin(index);
    }

    /// Adds the next data symbol at the nominal levels, pilot removed, and returns the trellis
    /// decoder's decision for it.
    pub fn push(&mut self, value: f32) -> f32 {
        self.trellis.push(value)
    }

    /// Ends the segment begun last and emits the packets it completes.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.expected = Some((self.current + 1) % DATA_SEGMENTS);
        if self.trellis.finish(&mut self.pairs) {
            let decoded = (self.current + DATA_SEGMENTS - 1) % DATA_SEGMENTS;
            self.place(decoded, packets);
        }
    }

    /// Decodes a whole data segment of 828 symbols.
    pub fn push_segment(&mut self, index: usize, symbols: &[f32], packets: &mut Vec<[u8; PACKET]>) {
        self.begin(index);
        for &value in symbols.iter().take(DATA_SYMBOLS) {
            self.trellis.push(value);
        }
        self.finish(packets);
    }

    fn place(&mut self, segment: usize, packets: &mut Vec<[u8; PACKET]>) {
        let within = segment % BLOCK_SEGMENTS;
        if !self.assembling {
            if within != 0 {
                return;
            }
            self.start(segment * CODEWORD);
        }
        let layout = &LAYOUT[within * DATA_SYMBOLS..(within + 1) * DATA_SYMBOLS];
        for (&entry, &pair) in layout.iter().zip(&self.pairs) {
            let byte = usize::from(entry >> 2);
            let shift = 6 - 2 * (entry & 3);
            self.block[byte] = self.block[byte] & !(3 << shift) | pair << shift;
        }
        let done = bytes_done(within + 1);
        for index in self.fed..done {
            let byte = self.deinterleaver.push(self.block[index]);
            self.take(byte, packets);
        }
        self.fed = if done == BLOCK_BYTES { 0 } else { done };
    }

    /// Restarts byte assembly at field byte `first`, the first of a block.
    fn start(&mut self, first: usize) {
        self.assembling = true;
        self.fed = 0;
        self.deinterleaver.reset();
        for _ in 0..first % BRANCHES {
            self.deinterleaver.push(0);
        }
        self.position = (first + FIELD_BYTES - LATENCY % FIELD_BYTES) % FIELD_BYTES;
        self.warmup = LATENCY;
        self.stale = true;
    }

    fn take(&mut self, byte: u8, packets: &mut Vec<[u8; PACKET]>) {
        let offset = self.position % CODEWORD;
        if offset == 0 {
            self.stale = self.warmup > 0;
        }
        self.warmup = self.warmup.saturating_sub(1);
        self.word[offset] = byte;
        if offset == CODEWORD - 1 && !self.stale {
            self.emit(self.position / CODEWORD, packets);
        }
        self.position = if self.position + 1 == FIELD_BYTES {
            0
        } else {
            self.position + 1
        };
    }

    fn emit(&mut self, index: usize, packets: &mut Vec<[u8; PACKET]>) {
        let repaired = self.code.decode(&mut self.word);
        let mut packet = [0u8; PACKET];
        packet[0] = SYNC;
        packet[1..].copy_from_slice(&self.word[..PAYLOAD]);
        randomizer::apply(index, &mut packet[1..]);
        if let Some(corrected) = repaired {
            self.statistics.packets_ok += 1;
            self.statistics.corrected_bytes += corrected;
        } else {
            self.statistics.packets_bad += 1;
            packet[1] |= TRANSPORT_ERROR;
        }
        packets.push(packet);
    }
}

#[cfg(test)]
mod tests;
