use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::dvb::PunctureRate;
use sdrmm_modem::synth::{Render, Signal, ts::Multiplex};

use crate::dvbt::{
    mapping::{self, Mapping},
    tps::{self, Parameters},
};
use sdrmm_modem::dvb::dvbs::DvbsEncoder;

/// The sample rate of an 8 MHz channel.
pub const RATE_HZ: f64 = 64_000_000.0 / 7.0;

pub fn defaults() -> Parameters {
    Parameters {
        fft: 2048,
        guard: 256,
        bits: 4,
        alpha: 1,
        hierarchical: false,
        high_rate: PunctureRate::ThreeQuarters,
        low_rate: PunctureRate::Half,
        frame: 0,
        cell: 0x12,
    }
}

/// Symbols of a recording that loops cleanly: whole superframes, so lock holds over the seam,
/// and one programme batch of [`live`], so the seam cuts no picture.
pub const LOOP_SYMBOLS: usize = 1904;

/// A transmission whose packets follow each other with no gaps, for tests of the receiver.
pub fn waveform(params: Parameters, symbols: usize) -> Vec<Complex<f32>> {
    render(params, symbols, false)
}

/// A transmission sending its programme in real time, as a broadcaster does, so a player
/// pacing pictures to their timestamps shows them.
pub fn live(params: Parameters, symbols: usize) -> Vec<Complex<f32>> {
    render(params, symbols, true)
}

fn render(mut params: Parameters, symbols: usize, paced: bool) -> Vec<Complex<f32>> {
    let map = Mapping::new(params.fft);
    let mut inverse = Transform::inverse(params.fft);
    let mut high = Stream::new(params.high_rate);
    let mut low = Stream::new(params.low_rate);
    let mut iq = Vec::with_capacity(symbols * (params.fft + params.guard));
    let mut tps_bits = tps::encode(params);
    let mut tps_phase = 1.0;
    for symbol in 0..symbols {
        if symbol % 68 == 0 {
            params.frame = ((symbol / 68) % 4) as u8;
            tps_bits = tps::encode(params);
            tps_phase = 1.0;
        } else if tps_bits[symbol % 68] {
            tps_phase = -tps_phase;
        }
        let seconds = paced.then(|| (symbol * (params.fft + params.guard)) as f64 / RATE_HZ);
        let words = interleave(seconds, &mut high, &mut low, params);
        let mut spectrum = vec![Complex::new(0.0, 0.0); params.fft];
        let mut symbols = vec![0usize; map.permutation.len()];
        for (i, &p) in map.permutation.iter().enumerate() {
            if symbol % 2 == 0 {
                symbols[p] = words[i];
            } else {
                symbols[i] = words[p];
            }
        }
        for (i, &k) in map.data[symbol % 4].iter().enumerate() {
            spectrum[map.bin(k, 0)] = mapping::point(symbols[i], params.bits, params.alpha);
        }
        let pilot =
            |k: &usize| k % 12 == 3 * (symbol % 4) || map.continual.binary_search(k).is_ok();
        for k in (0..map.carriers).filter(pilot) {
            spectrum[map.bin(k, 0)] = Complex::new(map.reference[k] * 4.0 / 3.0, 0.0);
        }
        for &k in &map.tps {
            spectrum[map.bin(k, 0)] = Complex::new(map.reference[k] * tps_phase, 0.0);
        }
        inverse.process_unitary(&mut spectrum);
        iq.extend_from_slice(&spectrum[params.fft - params.guard..]);
        iq.extend_from_slice(&spectrum);
    }
    iq
}

/// One priority's transport stream, coded into the bits its constellation lanes take.
struct Stream {
    bits: std::collections::VecDeque<bool>,
    encoder: DvbsEncoder,
    multiplex: Multiplex,
}

impl Stream {
    fn new(rate: PunctureRate) -> Self {
        Self {
            bits: std::collections::VecDeque::new(),
            encoder: DvbsEncoder::new(rate),
            multiplex: Multiplex::new(),
        }
    }

    fn fill(&mut self, seconds: Option<f64>, count: usize) {
        let mut symbols = Vec::new();
        while self.bits.len() < count {
            symbols.clear();
            let packet = match seconds {
                Some(at) => self.multiplex.packet_at(at),
                None => self.multiplex.packet(),
            };
            self.encoder.packet(&packet, &mut symbols);
            for point in &symbols {
                self.bits.extend([point.re < 0.0, point.im < 0.0]);
            }
        }
    }
}

fn interleave(
    seconds: Option<f64>,
    high: &mut Stream,
    low: &mut Stream,
    params: Parameters,
) -> Vec<usize> {
    let count = params.fft * 189 / 256;
    let mut words = vec![0usize; count];
    high.fill(seconds, count * params.bits);
    low.fill(seconds, count * params.bits);
    let high_lanes: &[usize] = match (params.bits, params.hierarchical) {
        (_, true) => &[0, 1],
        (2, _) => &[0, 1],
        (4, _) => &[0, 2, 1, 3],
        _ => &[0, 2, 4, 1, 3, 5],
    };
    let low_lanes: &[usize] = if !params.hierarchical {
        &[]
    } else if params.bits == 4 {
        &[2, 3]
    } else {
        &[2, 4, 3, 5]
    };
    let shifts = [0, 63, 105, 42, 21, 84];
    for block in words.as_chunks_mut::<126>().0 {
        let mut lanes = [[false; 6]; 126];
        for row in &mut lanes {
            for &lane in high_lanes {
                row[lane] = high.bits.pop_front().unwrap_or(false);
            }
            for &lane in low_lanes {
                row[lane] = low.bits.pop_front().unwrap_or(false);
            }
        }
        for (i, word) in block.iter_mut().enumerate() {
            for bit in 0..params.bits {
                *word = (*word << 1) | usize::from(lanes[(i + shifts[bit]) % 126][bit]);
            }
        }
    }
    words
}

/// The signals a generator offers for this decoder.
pub(crate) static SIGNALS: &[Signal] = &[Signal {
    id: "dvbt",
    label: "DVB-T",
    rate_hz: RATE_HZ,
    render: Render::Always(dvbt),
}];

fn dvbt() -> Vec<Complex<f32>> {
    live(defaults(), 544)
}
