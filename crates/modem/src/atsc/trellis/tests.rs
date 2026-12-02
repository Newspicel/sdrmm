use sdrmm_dsp::math::rng::Rng;

use super::*;

fn coded(segments: usize, seed: u64) -> (Vec<u8>, Vec<f32>) {
    let mut rng = Rng::mixed(seed);
    let mut encoder = TrellisEncoder::new();
    let mut pairs = Vec::new();
    let mut levels = Vec::new();
    for segment in 0..segments {
        for symbol in 0..DATA_SYMBOLS {
            let pair = (rng.bits() & 3) as u8;
            pairs.push(pair);
            levels.push(LEVELS[usize::from(encoder.encode(coder(segment, symbol), pair))]);
        }
    }
    (pairs, levels)
}

fn decode(levels: &[f32]) -> Vec<u8> {
    let mut decoder = TrellisDecoder::new();
    let mut pairs = [0u8; DATA_SYMBOLS];
    let mut out = Vec::new();
    for (segment, symbols) in levels.as_chunks::<DATA_SYMBOLS>().0.iter().enumerate() {
        decoder.begin(segment % 312);
        for &value in symbols {
            decoder.push(value);
        }
        if decoder.finish(&mut pairs) {
            out.extend_from_slice(&pairs);
        }
    }
    out
}

#[test]
fn the_coder_follows_figure_5_6() {
    let mut encoder = TrellisEncoder::new();
    assert_eq!(encoder.encode(0, 0b01), 0b010);
    assert_eq!(encoder.encode(0, 0b00), 0b001);
    assert_eq!(encoder.encode(0, 0b00), 0b000);
    assert_eq!(encoder.encode(0, 0b10), 0b101);
    assert_eq!(encoder.encode(0, 0b00), 0b100);
    assert_eq!(encoder.encode(1, 0b00), 0b000);
}

#[test]
fn clean_symbols_decode_one_segment_late() {
    let (pairs, levels) = coded(6, 1);
    let decoded = decode(&levels);
    assert_eq!(decoded.len(), 5 * DATA_SYMBOLS);
    assert_eq!(decoded[CODERS..], pairs[CODERS..decoded.len()]);
}

#[test]
fn soft_decoding_repairs_noisy_symbols() {
    let (pairs, mut levels) = coded(40, 2);
    let mut rng = Rng::mixed(3);
    let sigma = 1.0;
    let mut sliced = 0;
    for value in &mut levels {
        let clean = *value;
        *value += sigma * rng.complex_normal().re as f32;
        let nearest = LEVELS
            .iter()
            .min_by(|a, b| (*a - *value).abs().total_cmp(&(*b - *value).abs()))
            .copied()
            .unwrap_or(0.0);
        sliced += usize::from(nearest != clean);
    }
    let decoded = decode(&levels);
    let errors = decoded[CODERS..]
        .iter()
        .zip(&pairs[CODERS..])
        .filter(|(a, b)| a != b)
        .count();
    assert!(sliced > levels.len() / 10, "{sliced} slicer errors");
    assert!(
        errors * 20 < sliced,
        "{errors} decoded against {sliced} sliced"
    );
}

#[test]
fn the_tentative_decision_is_a_level() {
    let (_, levels) = coded(1, 4);
    let mut decoder = TrellisDecoder::new();
    decoder.begin(0);
    let agree = levels.iter().filter(|&&v| decoder.push(v) == v).count();
    assert!(agree > DATA_SYMBOLS * 9 / 10, "{agree}");
}
