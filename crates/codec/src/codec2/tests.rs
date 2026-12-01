use ::codec2::{Codec2, Codec2Mode};

use super::*;

const SPOKEN_FRAMES: usize = 150;
const ARBITRARY_FRAMES: usize = 3_000;

struct Mode {
    reference: Codec2Mode,
    bytes: usize,
    samples: usize,
    decode: fn(&mut Decoder, &[u8], &mut [i16]),
}

const MODES: [Mode; 3] = [
    Mode {
        reference: Codec2Mode::MODE_3200,
        bytes: 8,
        samples: 160,
        decode: |decoder, frame, speech| {
            decoder.decode_3200(frame.try_into().unwrap(), speech.try_into().unwrap());
        },
    },
    Mode {
        reference: Codec2Mode::MODE_1600,
        bytes: 8,
        samples: 320,
        decode: |decoder, frame, speech| {
            decoder.decode_1600(frame.try_into().unwrap(), speech.try_into().unwrap());
        },
    },
    Mode {
        reference: Codec2Mode::MODE_1300,
        bytes: 7,
        samples: 320,
        decode: |decoder, frame, speech| {
            decoder.decode_1300(frame.try_into().unwrap(), speech.try_into().unwrap());
        },
    },
];

fn words(seed: u32) -> impl FnMut() -> u32 {
    let mut state = seed | 1;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    }
}

/// A voice that swells, falls to hiss and goes quiet, so frames come voiced and unvoiced.
fn spoken(sample: usize, hiss: &mut impl FnMut() -> u32) -> i16 {
    let t = sample as f64 / 8_000.0;
    let pitch = 110.0 + 40.0 * (std::f64::consts::TAU * 0.7 * t).sin();
    let voice: f64 = (1..20)
        .map(|harmonic| {
            (std::f64::consts::TAU * pitch * f64::from(harmonic) * t).sin() / f64::from(harmonic)
        })
        .sum();
    let noise = f64::from(hiss() as i16) / 32_768.0;
    match sample / 4_000 % 3 {
        0 => (9_000.0 * voice) as i16,
        1 => (3_000.0 * noise) as i16,
        _ => (20.0 * noise) as i16,
    }
}

fn frames(mode: &Mode) -> Vec<Vec<u8>> {
    let mut encoder = Codec2::new(mode.reference);
    let mut hiss = words(0xC0DE_C200);
    let mut frames: Vec<Vec<u8>> = (0..SPOKEN_FRAMES)
        .map(|frame| {
            let speech: Vec<i16> = (0..mode.samples)
                .map(|i| spoken(frame * mode.samples + i, &mut hiss))
                .collect();
            let mut bits = vec![0; mode.bytes];
            encoder.encode(&mut bits, &speech);
            bits
        })
        .collect();
    let mut arbitrary = words(0x0BAD_C0DE);
    frames.extend(
        (0..ARBITRARY_FRAMES).map(|_| (0..mode.bytes).map(|_| arbitrary() as u8).collect()),
    );
    frames
}

/// The reference draws its noise from one process-wide stream, so this is the only test that
/// may run its decoder, and each of our decoders takes the stream up where the last left it.
#[test]
fn every_mode_matches_the_reference_sample_for_sample() {
    let mut noise = Decoder::new().synth.noise;
    for mode in &MODES {
        let mut reference = Codec2::new(mode.reference);
        let mut ours = Decoder::new();
        ours.synth.noise = noise;
        let mut expected = vec![0; mode.samples];
        let mut speech = vec![0; mode.samples];
        let mut loudest = 0;
        for (index, frame) in frames(mode).iter().enumerate() {
            reference.decode(&mut expected, frame);
            (mode.decode)(&mut ours, frame, &mut speech);
            assert_eq!(
                speech, expected,
                "{:?} frame {index} {frame:02X?}",
                mode.reference
            );
            if index < SPOKEN_FRAMES {
                loudest = loudest.max(speech.iter().map(|s| s.unsigned_abs()).max().unwrap());
            }
        }
        assert!(loudest > 1_000, "{:?} stayed silent", mode.reference);
        noise = ours.synth.noise;
    }
}

#[test]
fn a_decoder_draws_its_noise_from_no_other() {
    let mut frame = words(0x5EED_0001);
    let frames: Vec<[u8; 8]> = (0..200)
        .map(|_| std::array::from_fn(|_| frame() as u8))
        .collect();
    let alone: Vec<[i16; 160]> = {
        let mut decoder = Decoder::new();
        frames
            .iter()
            .map(|frame| {
                let mut speech = [0; 160];
                decoder.decode_3200(frame, &mut speech);
                speech
            })
            .collect()
    };
    let mut decoder = Decoder::new();
    let mut neighbour = Decoder::new();
    for (frame, expected) in frames.iter().zip(&alone) {
        let mut speech = [0; 160];
        neighbour.decode_3200(frame, &mut [0; 160]);
        decoder.decode_3200(frame, &mut speech);
        assert_eq!(&speech, expected);
    }
}
