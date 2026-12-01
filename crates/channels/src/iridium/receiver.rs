use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::design_rrc_unit_energy;

use super::CHANNEL_RATE;
use super::burst::{BurstDetector, Window};
use super::decode::{Reassembly, is_valid};
use super::demod::{DemodBurst, IridiumDemod, SYMBOL_RATE};
use super::ira::IridiumFrame;

const MF_TAPS: usize = 51;
const MF_ALPHA: f64 = 0.4;
const QUIET_GUARD: usize = 300;
const SHOWN_MAX: usize = 4_096;

pub fn matched_filter(x: &[Complex<f32>], taps: &[f32], out: &mut Vec<Complex<f32>>) {
    let half = taps.len() / 2;
    out.clear();
    out.extend((0..x.len()).map(|i| {
        let first = half.saturating_sub(i);
        let last = taps.len().min(x.len() + half - i);
        taps[first..last]
            .iter()
            .enumerate()
            .map(|(k, &tap)| x[i + first + k - half] * tap)
            .sum::<Complex<f32>>()
    }));
}

fn demod_window(
    demod: &mut IridiumDemod,
    chan: &[Complex<f32>],
    onset: f64,
    out: &mut Vec<DemodBurst>,
) {
    let quiet = (onset as usize).saturating_sub(QUIET_GUARD).min(chan.len());
    let noise = if quiet > 0 {
        chan[..quiet]
            .iter()
            .map(num_complex::Complex::norm_sqr)
            .sum::<f32>()
            / quiet as f32
    } else {
        1.0
    };
    demod.acquire(chan, onset, noise, out);
}

pub struct WindowDemod {
    demod: IridiumDemod,
    taps: Vec<f32>,
    filtered: Vec<Complex<f32>>,
}

impl WindowDemod {
    pub fn new() -> Self {
        Self {
            demod: IridiumDemod::new(CHANNEL_RATE),
            taps: design_rrc_unit_energy(CHANNEL_RATE / SYMBOL_RATE, MF_ALPHA, MF_TAPS),
            filtered: Vec::new(),
        }
    }

    /// Adds the bursts in `window` to `out`: matched filtered, else raw when filtering found
    /// nothing valid.
    pub fn bursts(&mut self, window: &[Complex<f32>], onset: f64, out: &mut Vec<DemodBurst>) {
        let first = out.len();
        matched_filter(window, &self.taps, &mut self.filtered);
        demod_window(&mut self.demod, &self.filtered, onset, out);
        if out[first..].iter().any(|b| is_valid(&b.bits)) {
            return;
        }
        out.truncate(first);
        demod_window(&mut self.demod, window, onset, out);
    }
}

/// The symbols of the bursts one block decoded into frames, for the scope.
#[derive(Default)]
pub struct Shown {
    pub points: Vec<Complex<f32>>,
    pub offset_hz: f64,
}

impl Shown {
    pub fn keep(&mut self, burst: &DemodBurst, heard: &Heard) {
        let room = SHOWN_MAX.saturating_sub(self.points.len());
        self.points
            .extend_from_slice(&burst.points[..burst.points.len().min(room)]);
        self.offset_hz = heard.center_hz + burst.cfo_hz;
    }
}

pub struct Heard {
    pub time: f64,
    pub freq: f64,
    pub center_hz: f64,
}

/// Decodes one burst into `out`, booking in `lost` what its reassembly lost. Tells whether the
/// burst decoded at all.
pub fn reassemble(
    reassembly: &mut Reassembly,
    burst: &DemodBurst,
    heard: &Heard,
    out: &mut Vec<IridiumFrame>,
    lost: &mut Tally,
) -> bool {
    let first = out.len();
    reassembly.handle(&burst.bits, &burst.reliability, heard.time, heard.freq, out);
    *lost += reassembly.take_lost();
    let offset = Some((heard.center_hz + burst.cfo_hz) as f32);
    for frame in &mut out[first..] {
        frame.offset_hz = offset;
    }
    out.len() > first
}

pub struct ChannelDecoder {
    detector: BurstDetector,
    window: WindowDemod,
    buf: Vec<Complex<f32>>,
    start_abs: u64,
    windows: Vec<Window>,
    reassembly: Reassembly,
    bursts: Vec<DemodBurst>,
    pub(crate) lost: Tally,
    pub shown: Shown,
}

impl ChannelDecoder {
    pub fn new() -> Self {
        Self {
            detector: BurstDetector::new(),
            window: WindowDemod::new(),
            buf: Vec::new(),
            start_abs: 0,
            windows: Vec::new(),
            reassembly: Reassembly::new(),
            bursts: Vec::new(),
            lost: Tally::default(),
            shown: Shown::default(),
        }
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<IridiumFrame>) {
        let time =
            (self.start_abs + self.buf.len() as u64 + input.len() as u64) as f64 / CHANNEL_RATE;
        self.shown.points.clear();
        let mut bursts = std::mem::take(&mut self.bursts);
        bursts.clear();
        self.demodulate(input, &mut bursts);
        let heard = Heard {
            time,
            freq: 0.0,
            center_hz: 0.0,
        };
        for burst in &bursts {
            if reassemble(&mut self.reassembly, burst, &heard, out, &mut self.lost) {
                self.shown.keep(burst, &heard);
            } else {
                self.lost.reject(1);
            }
        }
        self.bursts = bursts;
    }

    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.buf.reserve(block + BurstDetector::REACH);
        self
    }

    pub fn demodulate(&mut self, input: &[Complex<f32>], out: &mut Vec<DemodBurst>) {
        self.buf.extend_from_slice(input);
        self.windows.clear();
        self.detector.push(input, &mut self.windows);
        let now = self.start_abs + self.buf.len() as u64;
        for window in &self.windows {
            let first = window.start.max(self.start_abs);
            let from = (first - self.start_abs) as usize;
            let to = (window.end.min(now) - self.start_abs) as usize;
            let onset = window.onset.saturating_sub(first) as f64;
            self.window.bursts(&self.buf[from..to], onset, out);
        }
        let keep_from = self.detector.earliest_needed().max(self.start_abs);
        let drop = ((keep_from - self.start_abs) as usize).min(self.buf.len());
        self.buf.drain(..drop);
        self.start_abs += drop as u64;
    }
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;
    use sdrmm_decoder::{ChannelCtx, ChannelOutputs, NativeChannel};
    use sdrmm_wire::ChannelParams;

    use super::super::{CHANNEL_RATE, Decoder, IridiumChannel, IridiumParams};

    #[test]
    fn a_retune_forgets_the_old_noise_floor() {
        let open = || {
            IridiumChannel::new(
                ChannelCtx::at(CHANNEL_RATE),
                sdrmm_decoder_test_support::settings(
                    ChannelParams::new("iridium", &IridiumParams::default())
                        .expect("iridium settings"),
                ),
            )
            .expect("channel")
        };
        let mut channel = open();
        let mut bursts = Vec::new();
        let Decoder::Channel(decoder) = &mut channel.decoder else {
            panic!("a channel decoder");
        };
        decoder.demodulate(&vec![Complex::new(0.1, 0.0); 20_000], &mut bursts);
        sdrmm_decoder_test_support::retune(&mut channel, &mut ChannelOutputs::default(), open);
        let Decoder::Channel(decoder) = &mut channel.decoder else {
            panic!("a channel decoder");
        };
        decoder.demodulate(&vec![Complex::new(1.0, 0.0); 40_000], &mut bursts);
        assert!(decoder.windows.is_empty());
    }
}
