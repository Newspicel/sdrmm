use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::frame::{
    AMPLITUDE, BLOCK, CP, Coder, DATA, FFT, HEADER_SYMBOLS, LONG_SYMBOLS, PILOT_CARRIERS,
    PILOT_STREAMS, PILOT_VALUES, SHORT, SHORT_CARRIERS, SHORT_SHIFT, SYMBOL, USED, bin, block_bits,
    cover, data_carriers, data_symbols, header, long, point, used_carriers,
};
use super::{LinkError, MAX_PAYLOAD, Mapping, Mode, STREAMS};

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);

/// Turns payloads into bursts, one run of samples for each transmit antenna.
pub struct Modulator {
    ifft: Transform<f32>,
    coder: Coder,
    coded: Vec<bool>,
    points: Vec<Complex<f32>>,
    spectrum: [[Complex<f32>; FFT]; STREAMS],
    carriers: [i32; DATA],
}

impl Default for Modulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Modulator {
    #[must_use]
    pub fn new() -> Self {
        Self {
            ifft: Transform::inverse(FFT),
            coder: Coder::new(),
            coded: Vec::new(),
            points: Vec::new(),
            spectrum: [[ZERO; FFT]; STREAMS],
            carriers: data_carriers(),
        }
    }

    /// The samples a burst of `len` bytes takes on each stream.
    #[must_use]
    pub const fn burst_len(mode: Mode, len: usize) -> usize {
        SHORT + (LONG_SYMBOLS + HEADER_SYMBOLS + data_symbols(mode, len)) * SYMBOL
    }

    /// Appends one burst carrying `payload` to each stream.
    pub fn burst(
        &mut self,
        payload: &[u8],
        mode: Mode,
        out: &mut [Vec<Complex<f32>>; STREAMS],
    ) -> Result<(), LinkError> {
        if payload.is_empty() || payload.len() > MAX_PAYLOAD {
            return Err(LinkError::Length(payload.len()));
        }
        self.short(out);
        for symbol in 0..LONG_SYMBOLS {
            self.long(symbol, out);
        }
        self.header(mode, payload.len(), out);
        self.coder.encode(payload, mode, &mut self.coded);
        self.points.clear();
        self.points.extend(
            self.coded
                .chunks_exact(mode.order.bits())
                .map(|bits| point(mode.order, bits)),
        );
        for symbol in 0..data_symbols(mode, payload.len()) {
            self.data(mode, symbol);
            self.pilots();
            self.emit(out);
        }
        debug_assert_eq!(self.points.len() * mode.order.bits() % block_bits(mode), 0);
        Ok(())
    }

    fn short(&mut self, out: &mut [Vec<Complex<f32>>; STREAMS]) {
        let mut period = [ZERO; FFT];
        let level = (13.0_f32 / 6.0).sqrt();
        for (carrier, sign) in SHORT_CARRIERS {
            period[bin(carrier)] = Complex::new(sign * level, sign * level);
        }
        self.ifft.process(&mut period);
        let scale = AMPLITUDE / (USED as f32).sqrt();
        for (stream, out) in out.iter_mut().enumerate() {
            let turned = stream * (FFT - SHORT_SHIFT);
            out.extend((0..SHORT).map(|n| period[(n + turned) % FFT] * scale));
        }
    }

    fn long(&mut self, symbol: usize, out: &mut [Vec<Complex<f32>>; STREAMS]) {
        self.clear();
        for (stream, spectrum) in self.spectrum.iter_mut().enumerate() {
            for carrier in used_carriers() {
                spectrum[bin(carrier)] = Complex::new(cover(stream, symbol) * long(carrier), 0.0);
            }
        }
        self.emit(out);
    }

    fn header(&mut self, mode: Mode, len: usize, out: &mut [Vec<Complex<f32>>; STREAMS]) {
        let bits = header(mode, len);
        for symbol in 0..HEADER_SYMBOLS {
            self.clear();
            for (stream, spectrum) in self.spectrum.iter_mut().enumerate() {
                for (index, &carrier) in self.carriers.iter().enumerate() {
                    let value = if bits[index % bits.len()] { -1.0 } else { 1.0 };
                    spectrum[bin(carrier)] = Complex::new(cover(stream, symbol) * value, 0.0);
                }
            }
            self.pilots();
            self.emit(out);
        }
    }

    fn data(&mut self, mode: Mode, symbol: usize) {
        self.clear();
        let (block, second) = match mode.mapping {
            Mapping::Multiplex => (symbol, false),
            Mapping::Diversity => (symbol / 2, symbol % 2 == 1),
        };
        let points = &self.points[block * BLOCK..(block + 1) * BLOCK];
        for (pair, &carrier) in points.as_chunks::<STREAMS>().0.iter().zip(&self.carriers) {
            let sent = if second {
                [-pair[1].conj(), pair[0].conj()]
            } else {
                [pair[0], pair[1]]
            };
            for (spectrum, value) in self.spectrum.iter_mut().zip(sent) {
                spectrum[bin(carrier)] = value;
            }
        }
    }

    fn pilots(&mut self) {
        for (stream, spectrum) in self.spectrum.iter_mut().enumerate() {
            for (index, carrier) in PILOT_CARRIERS.into_iter().enumerate() {
                let sends = PILOT_STREAMS[index] == stream;
                spectrum[bin(carrier)] = if sends {
                    Complex::new(PILOT_VALUES[index], 0.0)
                } else {
                    ZERO
                };
            }
        }
    }

    fn clear(&mut self) {
        self.spectrum = [[ZERO; FFT]; STREAMS];
    }

    fn emit(&mut self, out: &mut [Vec<Complex<f32>>; STREAMS]) {
        let scale = AMPLITUDE / (USED as f32).sqrt();
        for (spectrum, out) in self.spectrum.iter_mut().zip(out.iter_mut()) {
            self.ifft.process(spectrum);
            out.extend(spectrum[FFT - CP..].iter().map(|sample| sample * scale));
            out.extend(spectrum.iter().map(|sample| sample * scale));
        }
    }
}
