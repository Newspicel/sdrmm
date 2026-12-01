mod channelizer;
mod detect;
#[cfg(test)]
mod tests;

use num_complex::Complex;
use sdrmm_decoder::Tally;

use self::channelizer::{BIN_HZ, Channelizer, HOP_OUT, KEEP_FROM};
use self::detect::{DEPTH, Detector};
use super::CHANNEL_RATE;
use super::decode::Reassembly;
use super::demod::Bursts;
use super::ira::IridiumFrame;
use super::receiver::{Heard, Shown, WindowDemod, reassemble};
use sdrmm_decoder::ChannelError;

pub const USABLE_FRACTION: f64 = 0.4;
const LEAD: u64 = 12;
const POST: u64 = 12;
const MAX_FRAMES: u64 = 196;
/// The samples the longest burst collects, its lead-in included.
const BURST_SAMPLES: usize = (MAX_FRAMES + LEAD + 1) as usize * HOP_OUT;
/// Iridium carriers sit 41.667 kHz apart and carry one burst at a time.
const CARRIER_SPACING_HZ: f64 = 125_000.0 / 3.0;

struct Burst {
    bin: usize,
    start: u64,
    first: u64,
    last_hot: u64,
    /// None for a burst found while every carrier's room was taken: followed so it is counted
    /// once, never collected.
    samples: Option<Vec<Complex<f32>>>,
}

/// The most bursts a radio at `input_rate` hears at once: one on each carrier of its usable
/// span.
fn most_bursts(input_rate: f64) -> usize {
    (2.0 * USABLE_FRACTION * input_rate / CARRIER_SPACING_HZ).ceil() as usize + 1
}

pub struct WidebandDecoder {
    channelizer: Channelizer,
    detector: Detector,
    window: WindowDemod,
    reassembly: Reassembly,
    active: Vec<Burst>,
    spare: Vec<Vec<Complex<f32>>>,
    found: Vec<usize>,
    demodulated: Bursts,
    pub(crate) lost: Tally,
    pub shown: Shown,
}

pub fn decimation(input_rate: f64) -> Result<usize, ChannelError> {
    let ratio = input_rate / CHANNEL_RATE;
    let rounded = ratio.round();
    if rounded >= 2.0 && (ratio - rounded).abs() < 1e-9 {
        Ok(rounded as usize)
    } else {
        Err(ChannelError::InvalidSettings(format!(
            "Iridium span needs a multiple of {CHANNEL_RATE} Hz, got {input_rate} Hz"
        )))
    }
}

fn unshifted(bin: usize, size: usize) -> usize {
    (bin + size / 2) % size
}

impl WidebandDecoder {
    pub fn new(input_rate: f64) -> Result<Self, ChannelError> {
        let channelizer = Channelizer::new(decimation(input_rate)?);
        let usable_bins = (USABLE_FRACTION * input_rate / BIN_HZ) as usize;
        let detector = Detector::new(channelizer.size(), usable_bins);
        let most = detector.most_found();
        let spare = (0..most_bursts(input_rate))
            .map(|_| Vec::with_capacity(BURST_SAMPLES))
            .collect();
        Ok(Self {
            detector,
            channelizer,
            window: WindowDemod::new(BURST_SAMPLES),
            reassembly: Reassembly::new(),
            active: Vec::with_capacity(most),
            spare,
            found: Vec::with_capacity(most),
            demodulated: Bursts::new(),
            lost: Tally::default(),
            shown: Shown::new(),
        })
    }

    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.channelizer.hold(block);
        self
    }

    /// Hands the frames `input` completes to `out`.
    pub fn process(&mut self, input: &[Complex<f32>], out: &mut dyn FnMut(IridiumFrame)) {
        self.shown.points.clear();
        self.channelizer.push(input);
        while let Some(frame) = self.channelizer.next_frame() {
            self.step(frame, out);
        }
        self.channelizer.compact();
    }

    fn step(&mut self, frame: u64, out: &mut dyn FnMut(IridiumFrame)) {
        self.detector.measure(self.channelizer.spectrum(frame));
        if !self.detector.ready() {
            return;
        }
        self.detector.begin();
        for burst in &mut self.active {
            if self.detector.holds(burst.bin) {
                burst.last_hot = frame;
            }
            self.detector.mask(burst.bin);
        }
        self.found.clear();
        self.detector.claim(&mut self.found);
        self.detector.settle();
        self.start_bursts(frame);
        let size = self.channelizer.size();
        for burst in &mut self.active {
            if let Some(samples) = &mut burst.samples {
                self.channelizer
                    .extract(frame, unshifted(burst.bin, size), samples);
            }
        }
        self.finish_bursts(frame, out);
    }

    /// Follows each burst the detector found, collecting it into room held from the start. A
    /// burst found with all of that room taken is booked as skipped.
    fn start_bursts(&mut self, frame: u64) {
        for index in 0..self.found.len() {
            let bin = self.found[index];
            let first = frame.saturating_sub(LEAD).max(self.channelizer.oldest());
            let mut samples = self.spare.pop();
            match &mut samples {
                Some(samples) => {
                    samples.clear();
                    let wide_bin = unshifted(bin, self.channelizer.size());
                    for past in first..frame {
                        self.channelizer.extract(past, wide_bin, samples);
                    }
                }
                None => self.lost.skip(1),
            }
            self.active.push(Burst {
                bin,
                start: frame,
                first,
                last_hot: frame,
                samples,
            });
        }
    }

    fn finish_bursts(&mut self, frame: u64, out: &mut dyn FnMut(IridiumFrame)) {
        let mut index = 0;
        while index < self.active.len() {
            let burst = &self.active[index];
            if frame - burst.last_hot >= POST || frame - burst.start >= MAX_FRAMES {
                let mut burst = self.active.swap_remove(index);
                if let Some(samples) = burst.samples.take() {
                    self.decode(&burst, &samples, frame, out);
                    self.spare.push(samples);
                }
            } else {
                index += 1;
            }
        }
    }

    fn decode(
        &mut self,
        burst: &Burst,
        samples: &[Complex<f32>],
        frame: u64,
        out: &mut dyn FnMut(IridiumFrame),
    ) {
        let onset_abs = HOP_OUT as u64 * (burst.start + 1).saturating_sub(DEPTH as u64);
        let window_abs = HOP_OUT as u64 * burst.first + KEEP_FROM as u64;
        let onset = onset_abs.saturating_sub(window_abs) as f64;
        let center_hz = (burst.bin as f64 - (self.channelizer.size() / 2) as f64) * BIN_HZ;
        let time = (frame * HOP_OUT as u64) as f64 / CHANNEL_RATE;
        self.window.bursts(samples, onset, &mut self.demodulated);
        for found in self.demodulated.iter() {
            let heard = Heard {
                time,
                freq: center_hz + found.cfo_hz,
                center_hz,
            };
            if reassemble(&mut self.reassembly, found, &heard, out, &mut self.lost) {
                self.shown.keep(found, &heard);
            } else {
                self.lost.reject(1);
            }
        }
    }
}
