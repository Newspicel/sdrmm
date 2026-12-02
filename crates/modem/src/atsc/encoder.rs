//! The transmit side, transport packets to 8-VSB symbol levels, for tests and synthesis.

use sdrmm_dsp::{ConvolutionalInterleaver, GF256_PRIMITIVE, ReedSolomon};

use super::{
    DATA_SEGMENTS, DATA_SYMBOLS, LEVELS, PACKET, PARITY, SEGMENT, SEGMENT_SYNC,
    decoder::{BRANCH_DEPTH, BRANCHES},
    field_sync::{self, PRECODE_LEN},
    layout::{BLOCK_BYTES, BLOCK_SEGMENTS, LAYOUT, coder},
    randomizer,
    trellis::TrellisEncoder,
};

/// Randomizes, codes, interleaves and trellis codes packets twelve at a time, and frames them
/// in segments and fields. Levels are `±1 ±3 ±5 ±7`; the pilot is the modulator's to add.
#[derive(Clone, Debug)]
pub struct Encoder {
    code: ReedSolomon,
    interleaver: ConvolutionalInterleaver<u8>,
    trellis: TrellisEncoder,
    word: Vec<u8>,
    block: Vec<u8>,
    filled: usize,
    packet: usize,
    inverted: bool,
    precode: [f32; PRECODE_LEN],
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            code: ReedSolomon::new(GF256_PRIMITIVE, 0, PARITY),
            interleaver: ConvolutionalInterleaver::interleaver(BRANCHES, BRANCH_DEPTH),
            trellis: TrellisEncoder::new(),
            word: Vec::with_capacity(PACKET + PARITY),
            block: vec![0; BLOCK_BYTES],
            filled: 0,
            packet: 0,
            inverted: false,
            precode: [-5.0; PRECODE_LEN],
        }
    }

    /// Takes the next packet; every twelfth appends twelve data segments to `out`, after a
    /// field sync segment when they open a field. The packet's first byte is not sent.
    pub fn push(&mut self, packet: &[u8; PACKET], out: &mut Vec<f32>) {
        let mut payload = [0u8; PACKET - 1];
        payload.copy_from_slice(&packet[1..]);
        randomizer::apply(self.packet, &mut payload);
        self.word.clear();
        self.code.encode(&payload, &mut self.word);
        for &byte in &self.word {
            self.block[self.filled] = self.interleaver.push(byte);
            self.filled += 1;
        }
        self.packet += 1;
        if self.filled == BLOCK_BYTES {
            self.filled = 0;
            if self.packet == BLOCK_SEGMENTS {
                self.field_sync(out);
            }
            self.segments(out);
            if self.packet == DATA_SEGMENTS {
                self.packet = 0;
            }
        }
    }

    fn field_sync(&mut self, out: &mut Vec<f32>) {
        let mut segment = [0.0; SEGMENT];
        field_sync::write(self.inverted, &self.precode, &mut segment);
        self.inverted = !self.inverted;
        out.extend_from_slice(&segment);
    }

    fn segments(&mut self, out: &mut Vec<f32>) {
        for (within, layout) in LAYOUT.as_chunks::<DATA_SYMBOLS>().0.iter().enumerate() {
            out.extend_from_slice(&SEGMENT_SYNC);
            for (symbol, &entry) in layout.iter().enumerate() {
                let shift = 6 - 2 * (entry & 3);
                let pair = (self.block[usize::from(entry >> 2)] >> shift) & 3;
                let z = self.trellis.encode(coder(within, symbol), pair);
                out.push(LEVELS[usize::from(z)]);
            }
        }
        let tail = out.len() - PRECODE_LEN;
        self.precode.copy_from_slice(&out[tail..]);
    }
}
