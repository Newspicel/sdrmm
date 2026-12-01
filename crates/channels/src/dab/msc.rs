use super::DISPERSAL;
use sdrmm_dsp::{ConvCode, FrameDelay, Prbs, Soft, ViterbiK7, pack_msb_into};

use super::{
    fic::GENERATORS,
    protection::{MOTHER_RATE, MOTHER_TAIL, Protection},
};

pub const CU_BITS: usize = 64;
pub const CUS_PER_CIF: usize = 864;
pub const CIF_BITS: usize = CU_BITS * CUS_PER_CIF;
pub const DEPTH: usize = 16;
pub const PADDING_BITS: usize = 8;
/// Bytes the largest sub-channel's logical frame takes.
pub const LOGICAL_BYTES: usize = CIF_BITS / 8;

const MAP: [usize; DEPTH] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fragment {
    Filling,
    Ready,
    WrongSize { expected: usize, got: usize },
}

pub struct TimeDeinterleaver {
    delay: FrameDelay<Soft>,
    filled: usize,
}

impl TimeDeinterleaver {
    #[cfg(test)]
    #[must_use]
    pub fn new(fragment: usize) -> Self {
        let mut deinterleaver = Self::holding(fragment);
        deinterleaver.set_fragment(fragment);
        deinterleaver
    }

    /// A deinterleaver with room for fragments of up to `longest` bits, idle until
    /// [`Self::set_fragment`].
    #[must_use]
    pub fn holding(longest: usize) -> Self {
        Self {
            delay: FrameDelay::holding(longest, &MAP.map(|lead| DEPTH - lead)),
            filled: 0,
        }
    }

    /// Starts over on fragments of `fragment` bits.
    pub fn set_fragment(&mut self, fragment: usize) {
        self.delay.set_len(fragment);
        self.filled = 0;
    }

    #[must_use]
    pub fn ready(&self) -> bool {
        self.filled > DEPTH
    }

    pub fn push(&mut self, fragment: &[Soft], out: &mut Vec<Soft>) -> Fragment {
        let expected = self.delay.len();
        if fragment.len() != expected {
            return Fragment::WrongSize {
                expected,
                got: fragment.len(),
            };
        }
        out.clear();
        out.resize(expected, 0);
        self.delay.push(fragment, out);
        self.filled = (self.filled + 1).min(DEPTH * 2);
        if self.ready() {
            Fragment::Ready
        } else {
            Fragment::Filling
        }
    }
}

#[cfg(any(test, feature = "synth"))]
pub struct TimeInterleaver(FrameDelay<bool>);

#[cfg(any(test, feature = "synth"))]
impl TimeInterleaver {
    #[must_use]
    pub fn new(fragment: usize) -> Self {
        Self(FrameDelay::new(fragment, &MAP))
    }

    pub fn push(&mut self, fragment: &[bool], out: &mut Vec<bool>) {
        out.clear();
        out.resize(fragment.len(), false);
        self.0.push(fragment, out);
    }
}

pub struct SubChannelDecoder {
    protection: Protection,
    deinterleaver: TimeDeinterleaver,
    viterbi: ViterbiK7,
    aligned: Vec<Soft>,
    mother: Vec<Soft>,
    bits: Vec<bool>,
}

impl SubChannelDecoder {
    #[cfg(test)]
    #[must_use]
    pub fn new(protection: Protection) -> Self {
        let mut decoder = Self::holding();
        decoder.tune(protection);
        decoder
    }

    /// A decoder with room for the largest sub-channel a CIF carries, idle until
    /// [`Self::tune`].
    #[must_use]
    pub fn holding() -> Self {
        let mother = MOTHER_RATE * CIF_BITS + MOTHER_TAIL;
        let steps = mother / GENERATORS.len();
        Self {
            protection: Protection::fic_for_mode(crate::dab::DabTransmissionMode::I),
            deinterleaver: TimeDeinterleaver::holding(CIF_BITS),
            viterbi: ViterbiK7::with_capacity(ConvCode::new(&GENERATORS), steps),
            aligned: Vec::with_capacity(CIF_BITS),
            mother: Vec::with_capacity(mother),
            bits: Vec::with_capacity(steps),
        }
    }

    /// Starts over on a sub-channel under `protection`. One too long for a CIF never fills
    /// a fragment, so none of it is decoded.
    pub fn tune(&mut self, protection: Protection) {
        let coded = protection.coded_bits();
        self.protection = protection;
        self.deinterleaver
            .set_fragment(if coded <= CIF_BITS { coded } else { 0 });
    }

    pub fn frame(&mut self, fragment: &[Soft], out: &mut Vec<u8>) -> Fragment {
        let coded = self.protection.coded_bits();
        let Some(fragment) = without_padding(fragment, coded) else {
            return Fragment::WrongSize {
                expected: coded,
                got: fragment.len(),
            };
        };
        let mut aligned = std::mem::take(&mut self.aligned);
        let state = self.deinterleaver.push(fragment, &mut aligned);
        self.aligned = aligned;
        if state != Fragment::Ready {
            return state;
        }
        self.mother.clear();
        self.protection.depuncture(&self.aligned, &mut self.mother);
        self.bits.clear();
        self.viterbi.decode_tailed(&self.mother, &mut self.bits);
        self.bits.truncate(self.protection.frame_bits());
        Prbs::new(DISPERSAL).apply_bits(&mut self.bits);
        pack_msb_into(&self.bits, out);
        Fragment::Ready
    }
}

fn without_padding(fragment: &[Soft], coded: usize) -> Option<&[Soft]> {
    (fragment.len().checked_sub(coded)? <= PADDING_BITS).then(|| &fragment[..coded])
}

#[cfg(any(test, feature = "synth"))]
pub struct SubChannelEncoder {
    protection: Protection,
    interleaver: TimeInterleaver,
    code: ConvCode,
    bits: Vec<bool>,
    coded: Vec<bool>,
    punctured: Vec<bool>,
}

#[cfg(any(test, feature = "synth"))]
impl SubChannelEncoder {
    #[must_use]
    pub fn new(protection: Protection) -> Self {
        let fragment = protection.coded_bits();
        Self {
            protection,
            interleaver: TimeInterleaver::new(fragment),
            code: ConvCode::new(&GENERATORS),
            bits: Vec::new(),
            coded: Vec::new(),
            punctured: Vec::new(),
        }
    }

    pub fn frame(&mut self, payload: &[u8], out: &mut Vec<bool>) {
        self.bits.clear();
        for &byte in payload {
            for shift in (0..8).rev() {
                self.bits.push(byte >> shift & 1 == 1);
            }
        }
        self.bits.resize(self.protection.frame_bits(), false);
        Prbs::new(DISPERSAL).apply_bits(&mut self.bits);
        self.bits.extend([false; 6]);
        self.coded.clear();
        self.code.encode(&self.bits, &mut self.coded);
        self.punctured.clear();
        self.protection.puncture(&self.coded, &mut self.punctured);
        let punctured = std::mem::take(&mut self.punctured);
        self.interleaver.push(&punctured, out);
        self.punctured = punctured;
    }
}

#[must_use]
pub fn subchannel_range(start_cu: u16, size_cu: u16) -> Option<(usize, usize)> {
    let start = usize::from(start_cu) * CU_BITS;
    let end = start + usize::from(size_cu) * CU_BITS;
    (end <= CIF_BITS).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use sdrmm_dsp::soft;

    use super::*;
    use crate::dab::protection::{Eep, uep_size_cu};

    fn payload(len: usize, seed: u32) -> Vec<u8> {
        let mut state = seed | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    #[test]
    fn the_interleaver_pair_restores_the_bits_after_sixteen_frames() {
        let fragment = 64;
        let mut interleaver = TimeInterleaver::new(fragment);
        let mut deinterleaver = TimeDeinterleaver::new(fragment);
        let frames: Vec<Vec<bool>> = (0..40)
            .map(|frame| {
                (0..fragment)
                    .map(|index| (index + frame) % 3 == 0)
                    .collect()
            })
            .collect();
        let mut restored = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            let mut sent = Vec::new();
            interleaver.push(frame, &mut sent);
            let softs: Vec<Soft> = sent.iter().copied().map(soft).collect();
            let mut out = Vec::new();
            if deinterleaver.push(&softs, &mut out) == Fragment::Ready && index >= DEPTH {
                restored.push(out.iter().map(|&value| value > 0).collect::<Vec<bool>>());
            }
        }
        assert!(!restored.is_empty());
        for (index, frame) in restored.iter().enumerate() {
            assert_eq!(*frame, frames[index], "frame {index}");
        }
    }

    #[test]
    fn a_subchannel_logical_frame_round_trips() {
        let protection = Protection::eep(64, Eep::A, 3).expect("EEP-A 3 at 64 kbit/s");
        assert_eq!(protection.coded_bits(), 48 * CU_BITS);
        let mut encoder = SubChannelEncoder::new(protection);
        let mut decoder = SubChannelDecoder::new(protection);
        let frames: Vec<Vec<u8>> = (0..30).map(|index| payload(192, 7 + index)).collect();
        let mut decoded = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            let mut sent = Vec::new();
            encoder.frame(frame, &mut sent);
            let softs: Vec<Soft> = sent.iter().copied().map(soft).collect();
            let mut out = Vec::new();
            if decoder.frame(&softs, &mut out) == Fragment::Ready && index >= DEPTH {
                decoded.push(out);
            }
        }
        assert!(decoded.len() >= 10);
        for (index, frame) in decoded.iter().enumerate() {
            assert_eq!(*frame, frames[index], "logical frame {index}");
        }
    }

    #[test]
    fn a_decoder_holding_room_tunes_to_any_subchannel_without_growing() {
        let mut decoder = SubChannelDecoder::holding();
        let mut out = Vec::with_capacity(LOGICAL_BYTES);
        let room = (
            decoder.aligned.capacity(),
            decoder.mother.capacity(),
            decoder.bits.capacity(),
            out.capacity(),
        );
        for protection in [
            Protection::eep(1728, Eep::A, 4).expect("the largest EEP-A sub-channel"),
            Protection::eep(64, Eep::A, 3).expect("EEP-A 3 at 64 kbit/s"),
        ] {
            decoder.tune(protection);
            let fragment = vec![0; protection.coded_bits()];
            for _ in 0..=DEPTH {
                decoder.frame(&fragment, &mut out);
            }
            assert_eq!(out.len(), protection.frame_bits() / 8);
        }
        assert_eq!(
            room,
            (
                decoder.aligned.capacity(),
                decoder.mother.capacity(),
                decoder.bits.capacity(),
                out.capacity(),
            )
        );
    }

    #[test]
    fn a_fragment_of_the_wrong_length_is_rejected_with_both_sizes() {
        let protection = Protection::eep(64, Eep::A, 3).expect("EEP-A 3 at 64 kbit/s");
        let coded = protection.coded_bits();
        let mut decoder = SubChannelDecoder::new(protection);
        let mut out = Vec::new();
        for length in [coded - CU_BITS, coded + CU_BITS, coded + PADDING_BITS + 4] {
            assert_eq!(
                decoder.frame(&vec![0; length], &mut out),
                Fragment::WrongSize {
                    expected: coded,
                    got: length,
                }
            );
        }
        for length in [coded, coded + 4, coded + PADDING_BITS] {
            assert_eq!(decoder.frame(&vec![0; length], &mut out), Fragment::Filling);
        }
    }

    #[test]
    fn the_padding_of_an_unequal_error_subchannel_is_not_decoded() {
        let table_index = 4;
        let protection = Protection::uep(table_index).expect("UEP index 4");
        let capacity = CU_BITS * usize::from(uep_size_cu(table_index).unwrap_or(0));
        let padding = capacity - protection.coded_bits();
        assert!(padding > 0);
        let mut encoder = SubChannelEncoder::new(protection);
        let mut decoder = SubChannelDecoder::new(protection);
        let frames: Vec<Vec<u8>> = (0..30)
            .map(|index| payload(protection.frame_bits() / 8, 11 + index))
            .collect();
        let mut decoded = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            let mut sent = Vec::new();
            encoder.frame(frame, &mut sent);
            let mut softs: Vec<Soft> = sent.iter().copied().map(soft).collect();
            softs.resize(capacity, 0);
            let mut out = Vec::new();
            if decoder.frame(&softs, &mut out) == Fragment::Ready && index >= DEPTH {
                decoded.push(out);
            }
        }
        assert!(decoded.len() >= 10);
        for (index, frame) in decoded.iter().enumerate() {
            assert_eq!(*frame, frames[index], "logical frame {index}");
        }
    }

    #[test]
    fn a_subchannel_range_stays_inside_the_common_interleaved_frame() {
        assert_eq!(subchannel_range(0, 864), Some((0, CIF_BITS)));
        assert_eq!(subchannel_range(84, 48), Some((5_376, 8_448)));
        assert_eq!(subchannel_range(860, 48), None);
    }
}
