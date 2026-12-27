use std::f64::consts::{PI, TAU};

use num_complex::Complex;

use super::protocol::{MAX_SYMBOLS, Protocol, SAMPLE_RATE};

const RENORMALISE_EVERY: usize = 1_024;

pub(crate) fn span(protocol: &Protocol) -> usize {
    (protocol.symbols + 2 * protocol.ramp_symbols) * protocol.symbol_samples
}

pub(crate) fn lead_samples(protocol: &Protocol) -> usize {
    protocol.ramp_symbols * protocol.symbol_samples
}

pub(crate) fn waveform(
    protocol: &Protocol,
    tones: &[u8],
    frequency_hz: f64,
    out: &mut Vec<Complex<f32>>,
) {
    let mut keying = Keying::new(protocol, frequency_hz);
    keying.restart(tones);
    out.clear();
    out.reserve(span(protocol));
    out.extend(keying);
}

/// One FT8 or FT4 transmission keyed sample by sample at 12 kHz: Gaussian frequency shift
/// keying with the edges ramped, after WSJT-X `gen_ft8wave` and `gen_ft4wave` (GPL-3). It holds
/// no more than one symbol pulse, so a transmitter can key it without rendering the burst.
pub(crate) struct Keying<'a> {
    protocol: &'a Protocol,
    pulse: Vec<f64>,
    tones: [u8; MAX_SYMBOLS],
    carrier: Complex<f64>,
    phasor: Complex<f64>,
    sent: usize,
    span: usize,
}

impl<'a> Keying<'a> {
    /// A keying with nothing to send, its tones `frequency_hz` and up.
    pub(crate) fn new(protocol: &'a Protocol, frequency_hz: f64) -> Self {
        let span = span(protocol);
        Self {
            protocol,
            pulse: pulse(protocol),
            tones: [0; MAX_SYMBOLS],
            carrier: Complex::from_polar(1.0, TAU * frequency_hz / f64::from(SAMPLE_RATE)),
            phasor: Complex::new(1.0, 0.0),
            sent: span,
            span,
        }
    }

    /// Starts over on `tones`, one for each of the protocol's symbols.
    pub(crate) fn restart(&mut self, tones: &[u8]) {
        let symbols = self.protocol.symbols;
        for (slot, &tone) in self.tones.iter_mut().zip(tones.iter().take(symbols)) {
            *slot = tone;
        }
        self.phasor = Complex::new(1.0, 0.0);
        self.sent = 0;
    }

    /// Ends the transmission where it is.
    pub(crate) const fn stop(&mut self) {
        self.sent = self.span;
    }

    /// Whether some of the transmission is still to come.
    pub(crate) const fn keying(&self) -> bool {
        self.sent < self.span
    }

    /// The tone of symbol `index` with one more before the first and after the last, each
    /// repeating its neighbour so the pulse settles on it.
    fn padded_tone(&self, index: usize) -> f64 {
        let symbols = self.protocol.symbols;
        let tone = self.tones[index.saturating_sub(1).min(symbols - 1)];
        f64::from(tone)
    }

    /// The phase step at `sample` of the padded sequence: three symbols' pulses overlap there.
    fn deviation(&self, sample: usize) -> f64 {
        let samples = self.protocol.symbol_samples;
        let last = self.protocol.symbols + 1;
        let symbol = sample / samples;
        let peak = TAU / samples as f64;
        (symbol.saturating_sub(2)..=symbol.min(last))
            .map(|index| self.pulse[sample - index * samples] * self.padded_tone(index))
            .sum::<f64>()
            * peak
    }

    /// How far the sample `sent` in sits up its ramp, one at full level.
    fn gain(&self, sent: usize) -> f64 {
        let ramp = if self.protocol.ramp_symbols == 0 {
            self.protocol.symbol_samples / 8
        } else {
            self.protocol.symbol_samples
        };
        let edge = sent.min(self.span - 1 - sent);
        if edge >= ramp {
            return 1.0;
        }
        (1.0 - (PI * edge as f64 / ramp as f64).cos()) / 2.0
    }
}

impl Iterator for Keying<'_> {
    type Item = Complex<f32>;

    fn next(&mut self) -> Option<Complex<f32>> {
        if !self.keying() {
            return None;
        }
        let skip = if self.protocol.ramp_symbols == 0 {
            self.protocol.symbol_samples
        } else {
            0
        };
        let sample = self.phasor * self.gain(self.sent);
        let angle = self.deviation(self.sent + skip + self.protocol.symbol_samples);
        self.phasor *= self.carrier * small_rotation(angle);
        if self.sent.is_multiple_of(RENORMALISE_EVERY) {
            self.phasor /= self.phasor.norm();
        }
        self.sent += 1;
        Some(Complex::new(sample.re as f32, sample.im as f32))
    }
}

fn pulse(protocol: &Protocol) -> Vec<f64> {
    let samples = protocol.symbol_samples as f64;
    let scale = PI * (2.0 / 2f64.ln()).sqrt() * f64::from(protocol.bt);
    (1..=3 * protocol.symbol_samples)
        .map(|index| {
            let t = (index as f64 - 1.5 * samples) / samples;
            0.5 * (erf(scale * (t + 0.5)) - erf(scale * (t - 0.5)))
        })
        .collect()
}

fn small_rotation(angle: f64) -> Complex<f64> {
    let square = angle * angle;
    Complex::new(
        1.0 - square / 2.0 + square * square / 24.0,
        angle * (1.0 - square / 6.0 + square * square / 120.0),
    )
}

fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.5 * x.abs());
    let polynomial = -x * x - 1.265_512_23
        + t * (1.000_023_68
            + t * (0.374_091_96
                + t * (0.096_784_18
                    + t * (-0.186_288_06
                        + t * (0.278_868_07
                            + t * (-1.135_203_98
                                + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77))))))));
    let value = 1.0 - t * polynomial.exp();
    if x >= 0.0 { value } else { -value }
}

#[cfg(test)]
mod tests {
    use super::{super::protocol::FT8, *};

    #[test]
    fn a_steady_tone_sits_at_its_frequency() {
        let tones = [2u8; 79];
        let mut wave = Vec::new();
        waveform(&FT8, &tones, 1_000.0, &mut wave);
        assert_eq!(wave.len(), 79 * 1_920);
        let middle = 40 * 1_920;
        let turn = (wave[middle + 1] * wave[middle].conj()).arg();
        let expected = TAU * (1_000.0 + 2.0 * 6.25) / 12_000.0;
        assert!(
            (f64::from(turn) - expected).abs() < 1e-5,
            "{turn} vs {expected}"
        );
        assert!((wave[middle].norm() - 1.0).abs() < 1e-4);
    }
}
