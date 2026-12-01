use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::design_rrc_unit_energy;

use super::CHANNEL_RATE;
use super::burst::{BurstDetector, Window};
use super::decode::{Reassembly, is_valid};
use super::demod::{Bursts, DemodBurst, IridiumDemod, SYMBOL_RATE};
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

fn demod_window(demod: &mut IridiumDemod, chan: &[Complex<f32>], onset: f64, out: &mut Bursts) {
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
    /// A demodulator holding room for windows of up to `longest` samples.
    pub fn new(longest: usize) -> Self {
        Self {
            demod: IridiumDemod::new(CHANNEL_RATE, longest),
            taps: design_rrc_unit_energy(CHANNEL_RATE / SYMBOL_RATE, MF_ALPHA, MF_TAPS),
            filtered: Vec::with_capacity(longest),
        }
    }

    /// Fills `out` with the bursts in `window`: matched filtered, else raw when filtering found
    /// nothing valid.
    pub fn bursts(&mut self, window: &[Complex<f32>], onset: f64, out: &mut Bursts) {
        matched_filter(window, &self.taps, &mut self.filtered);
        demod_window(&mut self.demod, &self.filtered, onset, out);
        if out.iter().any(|burst| is_valid(burst.bits())) {
            return;
        }
        demod_window(&mut self.demod, window, onset, out);
    }
}

/// The symbols of the bursts one block decoded into frames, for the scope.
pub struct Shown {
    pub points: Vec<Complex<f32>>,
    pub offset_hz: f64,
}

impl Shown {
    pub fn new() -> Self {
        Self {
            points: Vec::with_capacity(SHOWN_MAX),
            offset_hz: 0.0,
        }
    }

    pub fn keep(&mut self, burst: &DemodBurst, heard: &Heard) {
        let room = SHOWN_MAX.saturating_sub(self.points.len());
        let points = burst.points();
        self.points
            .extend_from_slice(&points[..points.len().min(room)]);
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
    out: &mut dyn FnMut(IridiumFrame),
    lost: &mut Tally,
) -> bool {
    let offset = Some((heard.center_hz + burst.cfo_hz) as f32);
    let mut decoded = false;
    let mut placed = |frame: IridiumFrame| {
        decoded = true;
        out(IridiumFrame {
            offset_hz: offset,
            ..frame
        });
    };
    reassembly.handle(
        burst.bits(),
        burst.reliability(),
        heard.time,
        heard.freq,
        &mut placed,
    );
    *lost += reassembly.take_lost();
    decoded
}

/// Cuts the stream into the windows its bursts fill and demodulates each.
pub struct Cutter {
    detector: BurstDetector,
    window: WindowDemod,
    buf: Vec<Complex<f32>>,
    start_abs: u64,
    windows: Vec<Window>,
    bursts: Bursts,
}

impl Cutter {
    fn new() -> Self {
        Self {
            detector: BurstDetector::new(),
            window: WindowDemod::new(BurstDetector::WINDOW),
            buf: Vec::new(),
            start_abs: 0,
            windows: Vec::new(),
            bursts: Bursts::new(),
        }
    }

    fn hold(&mut self, block: usize) {
        self.buf.reserve(block + BurstDetector::REACH);
        self.windows.reserve(block / BurstDetector::SPACING + 1);
    }

    /// The stream time, in samples, once `more` samples are taken in.
    fn after(&self, more: usize) -> u64 {
        self.start_abs + self.buf.len() as u64 + more as u64
    }

    /// Takes in `input` and hands the bursts of each window it completes to `each`.
    pub fn demodulate(&mut self, input: &[Complex<f32>], mut each: impl FnMut(&[DemodBurst])) {
        self.buf.extend_from_slice(input);
        self.windows.clear();
        self.detector.push(input, &mut self.windows);
        let now = self.after(0);
        for window in &self.windows {
            let first = window.start.max(self.start_abs);
            let from = (first - self.start_abs) as usize;
            let to = (window.end.min(now) - self.start_abs) as usize;
            let onset = window.onset.saturating_sub(first) as f64;
            self.window
                .bursts(&self.buf[from..to], onset, &mut self.bursts);
            each(&self.bursts);
        }
        let keep_from = self.detector.earliest_needed().max(self.start_abs);
        let drop = ((keep_from - self.start_abs) as usize).min(self.buf.len());
        self.buf.drain(..drop);
        self.start_abs += drop as u64;
    }
}

pub struct ChannelDecoder {
    pub cutter: Cutter,
    reassembly: Reassembly,
    pub(crate) lost: Tally,
    pub shown: Shown,
}

impl ChannelDecoder {
    pub fn new() -> Self {
        Self {
            cutter: Cutter::new(),
            reassembly: Reassembly::new(),
            lost: Tally::default(),
            shown: Shown::new(),
        }
    }

    /// Hands the frames `input` completes to `out`.
    pub fn process(&mut self, input: &[Complex<f32>], out: &mut dyn FnMut(IridiumFrame)) {
        let Self {
            cutter,
            reassembly,
            lost,
            shown,
        } = self;
        let heard = Heard {
            time: cutter.after(input.len()) as f64 / CHANNEL_RATE,
            freq: 0.0,
            center_hz: 0.0,
        };
        shown.points.clear();
        cutter.demodulate(input, |bursts| {
            for burst in bursts {
                if reassemble(reassembly, burst, &heard, out, lost) {
                    shown.keep(burst, &heard);
                } else {
                    lost.reject(1);
                }
            }
        });
    }

    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.cutter.hold(block);
        self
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
        let Decoder::Channel(decoder) = &mut channel.decoder else {
            panic!("a channel decoder");
        };
        let quiet = vec![Complex::new(0.1, 0.0); 20_000];
        decoder.cutter.demodulate(&quiet, |_| ());
        sdrmm_decoder_test_support::retune(&mut channel, &mut ChannelOutputs::default(), open);
        let Decoder::Channel(decoder) = &mut channel.decoder else {
            panic!("a channel decoder");
        };
        let loud = vec![Complex::new(1.0, 0.0); 40_000];
        decoder.cutter.demodulate(&loud, |_| ());
        assert!(decoder.cutter.windows.is_empty());
    }
}
