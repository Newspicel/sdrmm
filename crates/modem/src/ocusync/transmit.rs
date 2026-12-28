use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::{
    CARRIERS, DATA_SYMBOLS, FFT, FIRST_REFERENCE, FIRST_ROOT, LONG_PREFIX, PAYLOAD_BYTES, PREFIX,
    SECOND_REFERENCE, SECOND_ROOT, SYMBOL_STARTS, bin, carrier, coding, reference,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Older drones: an extra symbol first.
    Nine,
    Eight,
}

/// One burst at [`super::RATE_HZ`] with a mean power of one.
#[must_use]
pub fn burst(payload: &[u8; PAYLOAD_BYTES], layout: Layout) -> Vec<Complex<f32>> {
    let bits = coding::encode(payload);
    let mut symbols = vec![Vec::new(); SYMBOL_STARTS.len()];
    for (&symbol, bits) in DATA_SYMBOLS.iter().zip(bits.chunks(2 * CARRIERS)) {
        symbols[symbol] = bits.as_chunks::<2>().0.iter().copied().map(qpsk).collect();
    }
    symbols[FIRST_REFERENCE] = reference(FIRST_ROOT);
    symbols[SECOND_REFERENCE] = reference(SECOND_ROOT);
    if layout == Layout::Nine {
        symbols.insert(0, vec![qpsk([false, false]); CARRIERS]);
    }
    let mut inverse = Transform::inverse(FFT);
    let last = symbols.len() - 1;
    let mut out = Vec::new();
    for (index, carriers) in symbols.iter().enumerate() {
        let long = index == 0 || index == last;
        let prefix = if long { LONG_PREFIX } else { PREFIX };
        let mut time = vec![Complex::new(0.0, 0.0); FFT];
        for (at, &value) in carriers.iter().enumerate() {
            time[bin(carrier(at))] = value / (CARRIERS as f32).sqrt();
        }
        inverse.process(&mut time);
        out.extend_from_slice(&time[FFT - prefix..]);
        out.append(&mut time);
    }
    out
}

fn qpsk([re, im]: [bool; 2]) -> Complex<f32> {
    let level = |bit: bool| {
        if bit {
            -std::f32::consts::FRAC_1_SQRT_2
        } else {
            std::f32::consts::FRAC_1_SQRT_2
        }
    };
    Complex::new(level(re), level(im))
}
