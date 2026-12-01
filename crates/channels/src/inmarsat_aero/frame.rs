use sdrmm_dsp::{ConvCode, Soft, StreamViterbiK7};
use serde_json::{Value, json};

pub(super) const UW: u32 = 0xE15A_E893;
pub(super) const HEADER_BITS: usize = 16;
pub(super) const CODED_BITS: usize = 1152;
pub(super) const FRAME_BITS: usize = 32 + HEADER_BITS + CODED_BITS;
pub(super) const HIGH_RATE_BPS: u32 = 10_500;
const INTERLEAVER_ROWS: usize = 64;
const MIN_COLUMNS: usize = 6;
const ROW_STEP: usize = 27;
const SCRAMBLER_SEED: [u8; 15] = [1, 1, 0, 1, 0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1];
const POLYNOMIALS: [u16; 2] = [0o133, 0o171];
const MEMORY: usize = 6;
/// Decisions the Viterbi runs past a bit before it settles it: well beyond the five constraint
/// lengths where survivors merge.
const DECISION_DEPTH: usize = 64;
/// Soft symbols span about one unit; this keeps them fine-grained in the integer trellis.
const SOFT_SCALE: f32 = 1024.0;
const SOFT_LIMIT: f32 = 8.0 * SOFT_SCALE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameHeader {
    pub format_id: u8,
    pub superframe: u8,
    pub frame_counter1: u8,
    pub frame_counter2: u8,
}

impl FrameHeader {
    pub(super) fn from_u16(word: u16) -> Self {
        Self {
            format_id: ((word >> 12) & 0x0F) as u8,
            superframe: ((word >> 8) & 0x0F) as u8,
            frame_counter1: ((word >> 4) & 0x0F) as u8,
            frame_counter2: (word & 0x0F) as u8,
        }
    }

    pub(super) fn from_soft_bits(bits: &[f32]) -> Self {
        let word = bits
            .iter()
            .take(HEADER_BITS)
            .fold(0u16, |word, &bit| (word << 1) | u16::from(bit >= 0.0));
        Self::from_u16(word)
    }

    pub(super) fn to_json(self) -> Value {
        json!({
            "format_id": self.format_id,
            "superframe": self.superframe,
            "frame_counter1": self.frame_counter1,
            "frame_counter2": self.frame_counter2,
        })
    }
}

pub(super) struct Scrambler {
    state: [u8; 15],
}

impl Scrambler {
    pub(super) fn new() -> Self {
        Self {
            state: SCRAMBLER_SEED,
        }
    }

    fn next_bit(&mut self) -> u8 {
        let out = self.state[0] ^ self.state[14];
        self.state.rotate_right(1);
        self.state[0] = out;
        out
    }

    pub(super) fn apply(&mut self, bits: &mut [u8]) {
        for bit in bits {
            *bit ^= self.next_bit();
        }
    }
}

pub(super) fn deinterleave(soft: &[f32], columns: usize, out: &mut Vec<f32>) {
    for column in 0..columns {
        for row in 0..INTERLEAVER_ROWS {
            out.push(soft[((ROW_STEP * row) % INTERLEAVER_ROWS) * columns + column]);
        }
    }
}

#[cfg(test)]
pub(super) fn pack_lsb_first(bits: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(bits.len() / 8);
    pack_lsb_first_into(bits, &mut bytes);
    bytes
}

/// Replaces `bytes` with `bits` packed eight to a byte, first bit lowest, reusing its buffer.
pub(super) fn pack_lsb_first_into(bits: &[u8], bytes: &mut Vec<u8>) {
    bytes.clear();
    bytes.extend(bits.as_chunks::<8>().0.iter().map(|chunk| {
        chunk
            .iter()
            .enumerate()
            .fold(0u8, |byte, (index, &bit)| byte | (bit << index))
    }));
}

const fn columns_for(rate_bps: u32) -> usize {
    match rate_bps {
        HIGH_RATE_BPS => 78,
        rate if rate >= 1200 => 9,
        _ => MIN_COLUMNS,
    }
}

/// The coded bits of one interleaver block at `rate_bps`.
#[cfg(test)]
pub(super) const fn block_bits_for(rate_bps: u32) -> usize {
    INTERLEAVER_ROWS * columns_for(rate_bps)
}

pub(super) fn coded_bits_for(rate_bps: u32) -> usize {
    if rate_bps == HIGH_RATE_BPS {
        INTERLEAVER_ROWS * columns_for(HIGH_RATE_BPS)
    } else {
        CODED_BITS
    }
}

/// The smallest interleaver block still holds more bits than the decision depth, so the first
/// block of a frame always settles the end of the frame before it.
const _: () = assert!(DECISION_DEPTH < INTERLEAVER_ROWS * MIN_COLUMNS / 2);

/// A frame [`FrameDecoder`] let go: its bytes and the coded bits its Viterbi overruled.
#[derive(Clone, Copy)]
pub(super) struct FrameBytes<'a> {
    pub header: FrameHeader,
    pub bytes: &'a [u8],
    pub fec_corrected: u32,
}

/// Decodes the P-channel's one unbroken convolutional code an interleaver block behind: each
/// frame waits for the first block of the next, so its last signal unit gets the same decision
/// depth as its first.
pub(super) struct FrameDecoder {
    columns: usize,
    info_bits: usize,
    code: ConvCode,
    stream: StreamViterbiK7,
    /// The frame that ended and waits for the next to settle its last bits.
    held: Option<FrameHeader>,
    /// The frame arriving, as far as its blocks came.
    incoming: Vec<f32>,
    /// The held frame.
    received: Vec<f32>,
    quantized: Vec<Soft>,
    settled: Vec<bool>,
    /// The encoder state the frame before left, unknown when a frame starts the stream.
    state: Option<[bool; MEMORY]>,
    recoding: Vec<bool>,
    recoded: Vec<bool>,
    bits: Vec<u8>,
    bytes: Vec<u8>,
}

impl FrameDecoder {
    pub(super) fn new(rate_bps: u32) -> Self {
        let coded = coded_bits_for(rate_bps);
        let code = ConvCode::new(&POLYNOMIALS);
        Self {
            columns: columns_for(rate_bps),
            info_bits: coded / 2,
            stream: StreamViterbiK7::new(code.clone(), DECISION_DEPTH),
            code,
            held: None,
            incoming: Vec::with_capacity(coded),
            received: Vec::with_capacity(coded),
            quantized: Vec::with_capacity(coded),
            settled: Vec::with_capacity(coded),
            state: None,
            recoding: Vec::with_capacity(MEMORY + coded / 2),
            recoded: Vec::with_capacity(coded + 2 * MEMORY),
            bits: Vec::with_capacity(coded / 2),
            bytes: Vec::with_capacity(coded / 16),
        }
    }

    /// The coded bits of one interleaver block.
    pub(super) const fn block_bits(&self) -> usize {
        INTERLEAVER_ROWS * self.columns
    }

    /// Takes whole interleaver blocks of the frame arriving. The first lets go the frame
    /// before, whose end it has now settled.
    pub(super) fn push(&mut self, blocks: &[f32]) -> Option<FrameBytes<'_>> {
        let from = self.incoming.len();
        for block in blocks.chunks_exact(self.block_bits()) {
            deinterleave(block, self.columns, &mut self.incoming);
        }
        self.quantized.clear();
        self.quantized
            .extend(self.incoming[from..].iter().map(|&soft| quantize(soft)));
        self.stream.push(&self.quantized, &mut self.settled);
        let previous = self.held?;
        self.stream.settle(&mut self.settled);
        let fec_corrected = self.release()?;
        self.held = None;
        Some(self.bytes_of(previous, fec_corrected))
    }

    /// Ends the frame arriving, which now waits for the first block of the next.
    pub(super) fn end(&mut self, header: FrameHeader) {
        self.held = Some(header);
        std::mem::swap(&mut self.incoming, &mut self.received);
        self.incoming.clear();
    }

    /// Lets go the held frame with its end decided at the trellis edge, since no frame came to
    /// continue it, and drops a frame cut short. The next frame starts a new stream.
    pub(super) fn finish(&mut self) -> Option<FrameBytes<'_>> {
        let held = self.held.take();
        let fec_corrected = held.and_then(|_| {
            self.stream.flush(&mut self.settled);
            self.release()
        });
        self.stream.reset();
        self.settled.clear();
        self.incoming.clear();
        self.state = None;
        Some(self.bytes_of(held?, fec_corrected?))
    }

    /// Takes the frame in `received` off the front of the settled bits into `bytes`, returning
    /// the coded bits its decoding overruled. Where a stream starts, the pairs the unknown
    /// encoder state shapes are left out of that count.
    fn release(&mut self) -> Option<u32> {
        let frame = self.settled.get(..self.info_bits)?;
        self.recoding.clear();
        self.recoding
            .extend_from_slice(&self.state.unwrap_or([false; MEMORY]));
        self.recoding.extend_from_slice(frame);
        self.recoded.clear();
        self.code.encode(&self.recoding, &mut self.recoded);
        let unknown = if self.state.is_some() { 0 } else { 2 * MEMORY };
        let overruled = self.recoded[2 * MEMORY..]
            .iter()
            .zip(&self.received)
            .skip(unknown)
            .filter(|&(&bit, &soft)| bit != (soft >= 0.0))
            .count();
        self.bits.clear();
        self.bits.extend(frame.iter().map(|&bit| u8::from(bit)));
        let mut state = [false; MEMORY];
        state.copy_from_slice(&frame[frame.len() - MEMORY..]);
        self.state = Some(state);
        self.settled.drain(..self.info_bits);
        Scrambler::new().apply(&mut self.bits);
        pack_lsb_first_into(&self.bits, &mut self.bytes);
        Some(u32::try_from(overruled).unwrap_or(u32::MAX))
    }

    fn bytes_of(&self, header: FrameHeader, fec_corrected: u32) -> FrameBytes<'_> {
        FrameBytes {
            header,
            bytes: &self.bytes,
            fec_corrected,
        }
    }
}

fn quantize(soft: f32) -> Soft {
    (soft * SOFT_SCALE).round().clamp(-SOFT_LIMIT, SOFT_LIMIT) as Soft
}

#[cfg(test)]
pub(super) use encoder::{FrameEncoder, frame_bytes_for, interleave};

#[cfg(test)]
mod encoder {
    use super::*;

    pub fn frame_bytes_for(rate_bps: u32) -> usize {
        coded_bits_for(rate_bps) / 16
    }

    pub fn interleave(bits: &[u8], columns: usize, out: &mut Vec<u8>) {
        let mut block = vec![0u8; INTERLEAVER_ROWS * columns];
        for (index, &bit) in bits.iter().enumerate() {
            let row = index % INTERLEAVER_ROWS;
            block[((ROW_STEP * row) % INTERLEAVER_ROWS) * columns + index / INTERLEAVER_ROWS] = bit;
        }
        out.extend_from_slice(&block);
    }

    impl FrameHeader {
        pub fn to_u16(self) -> u16 {
            (u16::from(self.format_id & 0x0F) << 12)
                | (u16::from(self.superframe & 0x0F) << 8)
                | (u16::from(self.frame_counter1 & 0x0F) << 4)
                | u16::from(self.frame_counter2 & 0x0F)
        }
    }

    pub struct FrameEncoder {
        rate_bps: u32,
        code: ConvCode,
        state_bits: Vec<u8>,
    }

    impl FrameEncoder {
        pub fn new(rate_bps: u32) -> Self {
            Self {
                rate_bps,
                code: ConvCode::new(&POLYNOMIALS),
                state_bits: vec![0; MEMORY],
            }
        }

        pub fn encode(&mut self, su_bytes: &[u8], frame_counter: u8) -> Vec<u8> {
            let mut bits: Vec<u8> = su_bytes
                .iter()
                .flat_map(|&byte| (0..8).map(move |index| (byte >> index) & 1))
                .collect();
            Scrambler::new().apply(&mut bits);
            let input: Vec<bool> = self
                .state_bits
                .iter()
                .chain(&bits)
                .map(|&bit| bit == 1)
                .collect();
            self.state_bits = bits[bits.len() - MEMORY..].to_vec();
            let mut coded_all = Vec::new();
            self.code.encode(&input, &mut coded_all);
            let coded: Vec<u8> = coded_all[2 * MEMORY..]
                .iter()
                .map(|&bit| u8::from(bit))
                .collect();
            let columns = columns_for(self.rate_bps);
            let mut out = Vec::with_capacity(FRAME_BITS);
            out.extend((0..32).rev().map(|index| ((UW >> index) & 1) as u8));
            let header = FrameHeader {
                format_id: 1,
                superframe: 0,
                frame_counter1: frame_counter & 0x0F,
                frame_counter2: frame_counter & 0x0F,
            }
            .to_u16();
            out.extend((0..16).rev().map(|index| ((header >> index) & 1) as u8));
            for chunk in coded.chunks_exact(INTERLEAVER_ROWS * columns) {
                interleave(chunk, columns, &mut out);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inmarsat_aero::{
        state::{CarrierState, SuperframeLockStateMachine},
        su,
    };
    use sdrmm_dsp::math::rng::Rng;

    fn antipodal(bits: &[u8]) -> Vec<f32> {
        bits.iter()
            .map(|&bit| if bit == 1 { 1.0 } else { -1.0 })
            .collect()
    }

    fn header_soft(superframe: u8, counter: u8) -> Vec<f32> {
        let word = FrameHeader {
            format_id: 1,
            superframe: superframe & 0xF,
            frame_counter1: counter & 0xF,
            frame_counter2: counter & 0xF,
        }
        .to_u16();
        (0..HEADER_BITS)
            .rev()
            .map(|index| if (word >> index) & 1 == 1 { 1.0 } else { -1.0 })
            .collect()
    }

    #[test]
    fn scrambler_keystream_matches_the_spec() {
        let expected = "000100110001101111000100001001010000111110001100";
        let mut scrambler = Scrambler::new();
        let got: String = (0..48)
            .map(|_| char::from(b'0' + scrambler.next_bit()))
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn superframe_lock_acquires_then_loses_on_synthetic_sequence() {
        let mut machine = SuperframeLockStateMachine::with_thresholds(3, 4);
        let mut acquired_at = None;
        for counter in 0..=5u8 {
            let status = machine.update(FrameHeader::from_soft_bits(&header_soft(0, counter)));
            if status.superframe_lock && acquired_at.is_none() {
                acquired_at = Some(counter);
            }
        }
        assert_eq!(acquired_at, Some(3));
        let locked = machine.status();
        assert!(locked.superframe_lock && locked.dcd && locked.afc_locked);
        assert_eq!(locked.carrier_state, CarrierState::Locked);
        let held: Vec<bool> = [11u8, 3, 14, 7]
            .iter()
            .map(|&counter| {
                machine
                    .update(FrameHeader::from_soft_bits(&header_soft(0, counter)))
                    .superframe_lock
            })
            .collect();
        assert_eq!(held, [true, true, true, false]);
        let after = machine.status();
        assert!(!after.superframe_lock && !after.afc_locked);
        assert_eq!(after.carrier_state, CarrierState::Searching);
    }

    fn header(counter: u8) -> FrameHeader {
        FrameHeader::from_u16(0x1000 | u16::from(counter))
    }

    fn released(frame: Option<FrameBytes<'_>>) -> Option<(u8, Vec<u8>, u32)> {
        frame.map(|frame| {
            (
                frame.header.frame_counter2,
                frame.bytes.to_vec(),
                frame.fec_corrected,
            )
        })
    }

    /// Feeds a whole frame a block at a time, returning the frame its blocks let go.
    fn pushed(
        decoder: &mut FrameDecoder,
        header: FrameHeader,
        coded: &[f32],
    ) -> Option<(u8, Vec<u8>, u32)> {
        let mut let_go = None;
        for block in coded.chunks_exact(decoder.block_bits()) {
            let_go = let_go.or(released(decoder.push(block)));
        }
        decoder.end(header);
        let_go
    }

    #[test]
    fn frame_roundtrip_both_rates() {
        for rate in [600u32, 1200] {
            let mut encoder = FrameEncoder::new(rate);
            let mut decoder = FrameDecoder::new(rate);
            let (mut sent, mut got) = (Vec::new(), Vec::new());
            for frame in 0..4u8 {
                let bytes: Vec<u8> = (0..72)
                    .map(|index| (index as u8).wrapping_mul(7) ^ frame.wrapping_mul(31))
                    .collect();
                let bits = encoder.encode(&bytes, frame);
                assert_eq!(bits.len(), FRAME_BITS);
                got.extend(pushed(&mut decoder, header(frame), &antipodal(&bits[48..])));
                sent.push((frame, bytes, 0));
            }
            got.extend(released(decoder.finish()));
            assert_eq!(got, sent);
        }
    }

    #[test]
    fn a_frame_goes_on_the_first_block_of_the_next_or_when_the_stream_breaks() {
        for rate in [600, 1200] {
            let mut encoder = FrameEncoder::new(rate);
            let mut decoder = FrameDecoder::new(rate);
            let bytes = vec![0x5A; frame_bytes_for(rate)];
            let mut frame = |counter| antipodal(&encoder.encode(&bytes, counter)[48..]);
            let (first, second) = (frame(0), frame(1));
            let (block, rest) = second.split_at(block_bits_for(rate));
            assert!(pushed(&mut decoder, header(0), &first).is_none());
            assert_eq!(released(decoder.push(block)), Some((0, bytes.clone(), 0)));
            assert!(decoder.push(rest).is_none());
            decoder.end(header(1));
            assert_eq!(released(decoder.finish()), Some((1, bytes.clone(), 0)));
            assert!(decoder.finish().is_none());
            assert!(pushed(&mut decoder, header(2), &frame(2)).is_none());
            assert_eq!(released(decoder.finish()).map(|frame| frame.1), Some(bytes));
        }
    }

    #[test]
    fn a_frame_cut_short_is_dropped_and_the_next_starts_a_new_stream() {
        let mut encoder = FrameEncoder::new(600);
        let mut decoder = FrameDecoder::new(600);
        let first = antipodal(&encoder.encode(&[0xC3; 72], 0)[48..]);
        let second = antipodal(&encoder.encode(&[0x5A; 72], 1)[48..]);
        assert!(decoder.push(&first[..block_bits_for(600)]).is_none());
        assert!(decoder.finish().is_none());
        assert!(pushed(&mut decoder, header(1), &second).is_none());
        assert_eq!(released(decoder.finish()), Some((1, vec![0x5A; 72], 0)));
    }

    /// Flips both coded bits of a frame's last pair, which an edge decode takes as the last bit
    /// itself flipped.
    fn with_last_pair_flipped(rate: u32, frame: &[u8]) -> Vec<f32> {
        let columns = columns_for(rate);
        let mut deinterleaved = Vec::new();
        for chunk in antipodal(frame).chunks_exact(INTERLEAVER_ROWS * columns) {
            deinterleave(chunk, columns, &mut deinterleaved);
        }
        let len = deinterleaved.len();
        for soft in &mut deinterleaved[len - 2..] {
            *soft = -*soft;
        }
        let bits: Vec<u8> = deinterleaved
            .iter()
            .map(|&soft| u8::from(soft > 0.0))
            .collect();
        let mut interleaved = Vec::new();
        for chunk in bits.chunks_exact(INTERLEAVER_ROWS * columns) {
            interleave(chunk, columns, &mut interleaved);
        }
        antipodal(&interleaved)
    }

    #[test]
    fn a_clean_frame_starting_a_stream_counts_no_corrections() {
        let mut encoder = FrameEncoder::new(600);
        let _ = encoder.encode(&[0xC3; 72], 0);
        let second = antipodal(&encoder.encode(&[0x5A; 72], 1)[48..]);
        let mut decoder = FrameDecoder::new(600);
        assert!(pushed(&mut decoder, header(1), &second).is_none());
        assert_eq!(released(decoder.finish()), Some((1, vec![0x5A; 72], 0)));
    }

    #[test]
    fn the_next_frame_settles_the_last_bits_an_edge_leaves_open() {
        let mut encoder = FrameEncoder::new(1200);
        let first_bytes: Vec<u8> = (0..72)
            .map(|index| (index as u8).wrapping_mul(29))
            .collect();
        let first = with_last_pair_flipped(1200, &encoder.encode(&first_bytes, 0)[48..]);
        let second = antipodal(&encoder.encode(&[0x3C; 72], 1)[48..]);
        let mut streamed = FrameDecoder::new(1200);
        assert!(pushed(&mut streamed, header(0), &first).is_none());
        assert_eq!(
            pushed(&mut streamed, header(1), &second).map(|frame| frame.1),
            Some(first_bytes.clone())
        );
        let mut edge = FrameDecoder::new(1200);
        assert!(pushed(&mut edge, header(0), &first).is_none());
        let at_edge = released(edge.finish()).map_or_default(|frame| frame.1);
        assert_eq!(at_edge[..71], first_bytes[..71]);
        assert_ne!(at_edge[71], first_bytes[71]);
    }

    /// Frames of six fresh signal units each as received soft symbols at `eb_n0_db`, where the
    /// rate one half code puts the noise variance at N0 / Eb.
    fn noisy_frames(
        rate: u32,
        frames: usize,
        eb_n0_db: f64,
        seed: u64,
    ) -> Vec<(Vec<u8>, Vec<f32>)> {
        let mut rng = Rng::mixed(seed);
        let mut encoder = FrameEncoder::new(rate);
        let sigma = 10f64.powf(-eb_n0_db / 20.0);
        (0..frames)
            .map(|counter| {
                let bytes: Vec<u8> = (0..6)
                    .flat_map(|_| {
                        su::su_with_crc((0..10).map(|_| (rng.uniform() * 256.0) as u8).collect())
                    })
                    .collect();
                let soft = encoder.encode(&bytes, counter as u8)[48..]
                    .iter()
                    .map(|&bit| f32::from(bit) * 2.0 - 1.0 + (rng.normal() * sigma) as f32)
                    .collect();
                (bytes, soft)
            })
            .collect()
    }

    fn count_failures(failures: &mut [u32; 6], sent: &[u8], got: Option<(u8, Vec<u8>, u32)>) {
        let got = got.map_or_default(|frame| frame.1);
        for (index, failed) in failures.iter_mut().enumerate() {
            let range = index * 12..index * 12 + 12;
            *failed += u32::from(got.get(range.clone()) != sent.get(range));
        }
    }

    #[test]
    fn the_last_signal_unit_decodes_as_well_as_the_others_at_low_eb_n0() {
        let frames = noisy_frames(1200, 400, 3.0, 17);
        let mut streamed = FrameDecoder::new(1200);
        let mut stream_failures = [0u32; 6];
        for (index, (_, soft)) in frames.iter().enumerate() {
            let previous = index
                .checked_sub(1)
                .map(|previous| frames[previous].0.as_slice());
            let got = pushed(&mut streamed, header(index as u8), soft);
            if let Some(sent) = previous {
                count_failures(&mut stream_failures, sent, got);
            }
        }
        let mut edge = FrameDecoder::new(1200);
        let mut edge_failures = [0u32; 6];
        for (index, (sent, soft)) in frames.iter().enumerate() {
            let _ = pushed(&mut edge, header(index as u8), soft);
            count_failures(&mut edge_failures, sent, released(edge.finish()));
        }
        let worst_other = stream_failures[..5].iter().copied().max().unwrap_or(0);
        assert!(
            stream_failures[5] <= worst_other + 2,
            "streamed {stream_failures:?}"
        );
        assert!(
            stream_failures[5] * 4 <= edge_failures[5],
            "streamed {stream_failures:?}, at the edge {edge_failures:?}"
        );
    }

    #[test]
    fn frame_header_splits_nibbles() {
        let header = FrameHeader::from_u16(0x1234);
        assert_eq!(
            (
                header.format_id,
                header.superframe,
                header.frame_counter1,
                header.frame_counter2
            ),
            (1, 2, 3, 4)
        );
        assert_eq!(header.to_u16(), 0x1234);
        let bits: Vec<f32> = (0..16)
            .rev()
            .map(|index| {
                if (0xABCDu16 >> index) & 1 == 1 {
                    0.9
                } else {
                    -0.9
                }
            })
            .collect();
        let json = FrameHeader::from_soft_bits(&bits).to_json();
        assert_eq!(json["format_id"], 0xA);
        assert_eq!(json["superframe"], 0xB);
        assert_eq!(json["frame_counter1"], 0xC);
        assert_eq!(json["frame_counter2"], 0xD);
    }

    #[test]
    fn frame_header_roundtrips_through_encoder() {
        let mut encoder = FrameEncoder::new(600);
        for counter in [0u8, 3, 9, 15] {
            let bits = encoder.encode(&vec![0u8; frame_bytes_for(600)], counter);
            let header = FrameHeader::from_soft_bits(&antipodal(&bits[32..48]));
            assert_eq!(header.format_id, 1);
            assert_eq!(header.superframe, 0);
            assert_eq!(header.frame_counter1, counter);
            assert_eq!(header.frame_counter2, counter);
        }
    }

    #[test]
    fn packing_into_a_buffer_matches_packing_and_keeps_it() {
        let bits: Vec<u8> = (0..83).map(|index| u8::from(index % 3 == 0)).collect();
        let mut bytes = Vec::new();
        pack_lsb_first_into(&bits, &mut bytes);
        assert_eq!(bytes, pack_lsb_first(&bits));
        assert_eq!(bytes.len(), 10);
        assert_eq!(bytes[0], 0b0100_1001);
        let buffer = bytes.as_ptr();
        pack_lsb_first_into(&bits[..40], &mut bytes);
        assert_eq!(bytes, pack_lsb_first(&bits[..40]));
        assert_eq!(bytes.as_ptr(), buffer);
    }

    #[test]
    fn survives_sparse_coded_errors() {
        let mut encoder = FrameEncoder::new(1200);
        let mut decoder = FrameDecoder::new(1200);
        let bytes: Vec<u8> = (0..72).map(|index| index as u8 ^ 0x5A).collect();
        assert!(pushed(&mut decoder, header(0), &[-1.0; CODED_BITS]).is_none());
        let mut soft = antipodal(&encoder.encode(&bytes, 0)[48..]);
        for index in (5..soft.len()).step_by(40) {
            soft[index] = -soft[index];
        }
        assert!(pushed(&mut decoder, header(1), &soft).is_some());
        assert_eq!(released(decoder.finish()).map(|frame| frame.1), Some(bytes));
    }

    #[test]
    fn fec_corrected_counts_real_corrections() {
        for rate in [600u32, 1200] {
            let mut encoder = FrameEncoder::new(rate);
            let mut decoder = FrameDecoder::new(rate);
            let bytes: Vec<u8> = (0..frame_bytes_for(rate))
                .map(|index| (index as u8).wrapping_mul(13) ^ 0xA5)
                .collect();
            let clean = antipodal(&encoder.encode(&bytes, 0)[48..]);
            assert!(pushed(&mut decoder, header(0), &clean).is_none());
            let mut noisy = antipodal(&encoder.encode(&bytes, 1)[48..]);
            let flips: Vec<usize> = (37..coded_bits_for(rate)).step_by(97).collect();
            for &index in &flips {
                noisy[index] = -noisy[index];
            }
            assert_eq!(
                pushed(&mut decoder, header(1), &noisy),
                Some((0, bytes.clone(), 0))
            );
            assert_eq!(
                released(decoder.finish()),
                Some((1, bytes.clone(), flips.len() as u32))
            );
        }
    }
}
