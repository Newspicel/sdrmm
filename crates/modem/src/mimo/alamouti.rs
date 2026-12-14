//! Alamouti's code: two symbols over two antennas and two slots, so each symbol travels both
//! paths and a receiver with one antenna already gets the diversity of two.

use num_complex::Complex;

use super::Mat;

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);

/// What the two antennas send in the two slots, as `[slot][antenna]`.
#[must_use]
pub fn encode(pair: [Complex<f32>; 2]) -> [[Complex<f32>; 2]; 2] {
    [[pair[0], pair[1]], [-pair[1].conj(), pair[0].conj()]]
}

/// The pair from what every antenna heard in the two slots, and the gain it came through
/// with: the power of every path summed. Nothing over a channel that carries nothing.
#[must_use]
pub fn decode(
    channel: &Mat,
    first: &[Complex<f32>],
    second: &[Complex<f32>],
) -> Option<([Complex<f32>; 2], f32)> {
    if channel.cols() != 2 {
        return None;
    }
    let mut pair = [ZERO; 2];
    for (antenna, (a, b)) in first.iter().zip(second).enumerate().take(channel.rows()) {
        let (h0, h1) = (channel[(antenna, 0)], channel[(antenna, 1)]);
        pair[0] += h0.conj() * a + h1 * b.conj();
        pair[1] += h1.conj() * a - h0 * b.conj();
    }
    let gain = channel.power();
    (gain > 0.0).then(|| (pair.map(|symbol| symbol / gain), gain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_comes_back_through_any_channel_with_every_path_gain() {
        let channel = Mat::from_rows([
            [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
            [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
        ]);
        let pair = [Complex::new(0.7, -0.7), Complex::new(-0.7, 0.3)];
        let slots = encode(pair);
        let mut heard = [[ZERO; 2]; 2];
        for (slot, heard) in slots.iter().zip(&mut heard) {
            channel.apply(slot, heard);
        }
        let (found, gain) = decode(&channel, &heard[0], &heard[1]).expect("a channel");
        assert!((found[0] - pair[0]).norm() < 1e-5);
        assert!((found[1] - pair[1]).norm() < 1e-5);
        assert!((gain - channel.power()).abs() < 1e-6);
    }

    #[test]
    fn one_antenna_is_enough_and_a_dead_channel_is_not() {
        let channel = Mat::from_rows([[Complex::new(0.4, 0.2), Complex::new(0.0, -0.9)]]);
        let pair = [Complex::new(1.0, 0.0), Complex::new(0.0, 1.0)];
        let slots = encode(pair);
        let mut heard = [[ZERO; 1]; 2];
        for (slot, heard) in slots.iter().zip(&mut heard) {
            channel.apply(slot, heard);
        }
        let (found, _) = decode(&channel, &heard[0], &heard[1]).expect("a channel");
        assert!((found[0] - pair[0]).norm() < 1e-5 && (found[1] - pair[1]).norm() < 1e-5);
        assert_eq!(decode(&Mat::zeros(2, 2), &[ZERO; 2], &[ZERO; 2]), None);
        assert_eq!(decode(&Mat::zeros(2, 3), &[ZERO; 2], &[ZERO; 2]), None);
    }
}
