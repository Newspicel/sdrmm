//! QPSK31 as G3PLX defined it and fldigi sends it (`src/psk/psk.cxx`, GPL): each Varicode bit
//! through a rate 1/2 K=5 code with generators 0x17 and 0x19, each dibit turning the carrier
//! half a cycle plus a quarter per step of its value, counterclockwise on the upper sideband.

use num_complex::Complex;
use sdrmm_dsp::coding::fec::conv::{CONFIDENT, Soft};

pub(crate) const POLYS: [u8; 2] = [0x17, 0x19];

/// The turn dibit `word` gives the carrier, its first generator's parity in bit 0.
pub(crate) fn turn(word: u8) -> Complex<f32> {
    match word & 3 {
        0 => Complex::new(-1.0, 0.0),
        1 => Complex::new(0.0, -1.0),
        2 => Complex::new(1.0, 0.0),
        _ => Complex::new(0.0, 1.0),
    }
}

/// Max-log soft values of the dibit behind a differential `product` of the carrier's turn,
/// positive for a one, full confidence at `level`.
pub(crate) fn soft_dibit(product: Complex<f32>, level: f32) -> [Soft; 2] {
    let q = -product;
    let first = q.im.abs() - q.re.abs();
    let second = (-q.re).max(-q.im) - q.re.max(q.im);
    let scale = if level > 0.0 {
        f32::from(CONFIDENT) / level
    } else {
        0.0
    };
    [soft(first * scale), soft(second * scale)]
}

fn soft(value: f32) -> Soft {
    let limit = f32::from(CONFIDENT);
    value.clamp(-limit, limit).round() as Soft
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_turn_reads_back_as_its_dibit() {
        for word in 0..4u8 {
            let [first, second] = soft_dibit(turn(word) * 0.5, 0.5);
            assert_eq!(first == CONFIDENT, word & 1 == 1, "word {word}");
            assert_eq!(second == CONFIDENT, word & 2 == 2, "word {word}");
            assert_eq!(first.abs(), CONFIDENT);
            assert_eq!(second.abs(), CONFIDENT);
        }
    }

    #[test]
    fn idle_zeros_reverse_the_carrier() {
        assert_eq!(turn(0), Complex::new(-1.0, 0.0));
    }
}
