use sdrmm_codec::voice::AMBE_3600_INTERLEAVE;
use sdrmm_dsp::{CyclicCode, Soft, crc_msb_bits};

use super::FRAMES_PER_BURST;

const BURSTS: usize = 6;
const DATA_BURSTS: usize = 3;
const FRAGMENT_BITS: u32 = 4;
const WORD_BITS: u32 = 12;
const WORD: usize = WORD_BITS as usize;
const CRC_POLY: u32 = 0x3;
const CRC_INVERT: u32 = 0xF;
const STREAM_BITS: usize = 36;
const UNPROTECTED_VECTOR: u8 = 3;

/// One frame's share of the message indicator, soft and first bit first.
pub(crate) type Fragment = [Soft; FRAGMENT_BITS as usize];

/// Where u3's low four bits sit in a 72 bit frame, lowest first. u3 is sent as it is.
const FRAGMENT_PLACES: [usize; FRAGMENT_BITS as usize] = fragment_places();

const fn fragment_places() -> [usize; FRAGMENT_BITS as usize] {
    let mut places = [0; FRAGMENT_BITS as usize];
    let mut dibit = 0;
    while dibit < AMBE_3600_INTERLEAVE.len() {
        let mut half = 0;
        while half < 2 {
            let (vector, column) = AMBE_3600_INTERLEAVE[dibit][half];
            if vector == UNPROTECTED_VECTOR && (column as u32) < FRAGMENT_BITS {
                places[column as usize] = dibit * 2 + half;
            }
            half += 1;
        }
        dibit += 1;
    }
    places
}

/// Four bits of the late-entry message indicator ride in the low end of each voice frame's
/// unprotected u3, lowest bit first.
pub(crate) fn fragment(frame: &[Soft; 72]) -> Fragment {
    FRAGMENT_PLACES.map(|place| frame[place])
}

#[cfg(any(test, feature = "synth"))]
pub(crate) fn with_fragment(u3: u16, fragment: u8) -> u16 {
    (0..FRAGMENT_BITS).fold(u3 & !0xF, |acc, bit| {
        acc | u16::from(fragment >> (FRAGMENT_BITS - 1 - bit) & 1) << bit
    })
}

fn crc4(mi: u32) -> u32 {
    crc_msb_bits(CRC_POLY, 4, 0, (0..32).rev().map(|bit| mi >> bit & 1 == 1)) ^ CRC_INVERT
}

/// Reads the 36 bits three bursts carry: each frame in turn takes four bits from each burst.
fn gather(fragments: &[[Fragment; FRAMES_PER_BURST]]) -> [Soft; STREAM_BITS] {
    let mut stream = [0; STREAM_BITS];
    let bits = (0..FRAMES_PER_BURST)
        .flat_map(|frame| fragments.iter().flat_map(move |burst| burst[frame]));
    for (slot, bit) in stream.iter_mut().zip(bits) {
        *slot = bit;
    }
    stream
}

#[cfg(any(test, feature = "synth"))]
fn scatter(bits: u64, fragments: &mut [[u8; FRAMES_PER_BURST]]) {
    let mut shift = 36;
    for frame in 0..FRAMES_PER_BURST {
        for burst in fragments.iter_mut() {
            shift -= FRAGMENT_BITS;
            burst[frame] = (bits >> shift & 0xF) as u8;
        }
    }
}

/// The DMRA late-entry message indicator, spread over a superframe so a receiver that missed the
/// PI header learns the next superframe's MI: 32 bits and a CRC-4 in bursts A to C, their Golay
/// (24,12) parity in D to F.
#[derive(Default)]
pub(crate) struct LateEntry {
    fragments: [[Fragment; FRAMES_PER_BURST]; BURSTS],
    seen: u32,
}

impl LateEntry {
    pub(crate) fn push(&mut self, burst: usize, frame: usize, fragment: Fragment) {
        if burst < BURSTS && frame < FRAMES_PER_BURST {
            self.fragments[burst][frame] = fragment;
            self.seen |= 1 << (burst * FRAMES_PER_BURST + frame);
        }
    }

    /// The MI once a whole superframe's fragments are in and they decode; starts over either way.
    pub(crate) fn take(&mut self) -> Option<u32> {
        let complete = self.seen == (1 << (BURSTS * FRAMES_PER_BURST)) - 1;
        self.seen = 0;
        if !complete {
            return None;
        }
        let data = gather(&self.fragments[..DATA_BURSTS]);
        let parity = gather(&self.fragments[DATA_BURSTS..]);
        let mut corrected = 0u64;
        let words = data.as_chunks::<WORD>().0;
        for (data, parity) in words.iter().zip(parity.as_chunks::<WORD>().0) {
            let mut received = [0; 2 * WORD];
            received[..WORD].copy_from_slice(data);
            received[WORD..].copy_from_slice(parity);
            let (info, _) = CyclicCode::GOLAY_24_12.decode_soft(&received)?;
            corrected = corrected << WORD_BITS | u64::from(info);
        }
        let mi = (corrected >> FRAGMENT_BITS) as u32;
        (corrected as u32 & 0xF == crc4(mi)).then_some(mi)
    }
}

/// The fragments a transmitter spreads `mi` over, burst by burst, frame by frame.
#[cfg(any(test, feature = "synth"))]
pub(crate) fn fragments(mi: u32) -> [[u8; FRAMES_PER_BURST]; BURSTS] {
    let data = u64::from(mi) << FRAGMENT_BITS | u64::from(crc4(mi));
    let mut parity = 0u64;
    for word in 0..3 {
        let info = (data >> (WORD_BITS * (2 - word)) & 0xFFF) as u32;
        let coded = CyclicCode::GOLAY_24_12.encode(info);
        parity = parity << WORD_BITS | coded & 0xFFF;
    }
    let mut out = [[0; FRAMES_PER_BURST]; BURSTS];
    scatter(data, &mut out[..DATA_BURSTS]);
    scatter(parity, &mut out[DATA_BURSTS..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_dsp::soft;

    fn received(mi: u32) -> LateEntry {
        let mut late = LateEntry::default();
        for (burst, frames) in fragments(mi).iter().enumerate() {
            for (frame, &fragment) in frames.iter().enumerate() {
                late.push(
                    burst,
                    frame,
                    std::array::from_fn(|bit| soft(fragment >> (3 - bit) & 1 == 1)),
                );
            }
        }
        late
    }

    fn flip(late: &mut LateEntry, burst: usize, frame: usize, strength: Soft) {
        for value in &mut late.fragments[burst][frame] {
            *value = -value.signum() * strength;
        }
    }

    #[test]
    fn a_whole_superframe_gives_its_message_indicator() {
        assert_eq!(received(0xDEAD_BEEF).take(), Some(0xDEAD_BEEF));
    }

    #[test]
    fn golay_repairs_a_damaged_fragment() {
        let mut late = received(0x1234_5678);
        late.fragments[1][2][1] = -late.fragments[1][2][1];
        late.fragments[1][2][3] = -late.fragments[1][2][3];
        assert_eq!(late.take(), Some(0x1234_5678));
    }

    #[test]
    fn four_weak_errors_in_one_word_are_repaired_soft() {
        let mut late = received(0x1234_5678);
        flip(&mut late, 1, 2, sdrmm_dsp::CONFIDENT);
        assert_eq!(late.take(), None);
        let mut late = received(0x1234_5678);
        flip(&mut late, 1, 2, sdrmm_dsp::CONFIDENT / 4);
        assert_eq!(late.take(), Some(0x1234_5678));
    }

    #[test]
    fn a_missed_frame_gives_nothing() {
        let mut late = received(0x1234_5678);
        late.seen &= !(1 << 7);
        assert_eq!(late.take(), None);
    }

    #[test]
    fn the_fragment_rides_in_the_low_four_bits() {
        assert_eq!(with_fragment(0x3FF0, 0b1000), 0x3FF1);
        let code = [
            0x0F_FFFF,
            0x7F_FFFF,
            0x7FF,
            u32::from(with_fragment(0x3FF0, 0b1011)),
        ];
        let mut frame = [0; 72];
        for (dibit, places) in AMBE_3600_INTERLEAVE.iter().enumerate() {
            for (half, &(vector, column)) in places.iter().enumerate() {
                frame[dibit * 2 + half] = soft(code[usize::from(vector)] >> column & 1 == 1);
            }
        }
        assert_eq!(
            fragment(&frame).map(|value| value > 0),
            [true, false, true, true]
        );
    }

    #[test]
    #[ignore = "needs KNOWN_KEY_SAMPLES=<known-key-mbe-samples checkout>"]
    fn known_key_samples_carry_the_next_message_indicator() {
        use sdrmm_decoder_test_support::known_keys::samples;

        let Some(all) = samples("dmr_") else {
            return;
        };
        assert!(!all.is_empty(), "no dmr samples");
        for sample in &all {
            let markers: Vec<(usize, u32)> = sample
                .frames
                .iter()
                .enumerate()
                .filter_map(|(index, frame)| frame.mi.map(|mi| (index, mi as u32)))
                .collect();
            let start = markers[0].0 % 18;
            let mut late = LateEntry::default();
            let (mut matched, mut decoded) = (0, 0);
            for (index, frame) in sample.frames.iter().enumerate().skip(start) {
                let position = (index - start) % 18;
                let bits: [bool; 72] =
                    std::array::from_fn(|i| frame.bytes[i / 8] >> (7 - i % 8) & 1 == 1);
                late.push(position / 3, position % 3, fragment(&bits.map(soft)));
                if position == 17
                    && let Some(mi) = late.take()
                {
                    decoded += 1;
                    let next = markers.iter().find(|(at, _)| *at == index + 1);
                    matched += usize::from(next.is_some_and(|(_, marked)| *marked == mi));
                }
            }
            println!(
                "{}: {decoded} decoded, {matched} match the next marker",
                sample.name
            );
            assert!(matched + 1 >= markers.len(), "{}", sample.name);
        }
    }
}
