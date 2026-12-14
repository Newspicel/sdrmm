use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_dsp::coding::fec::conv::Soft;
use sdrmm_dsp::coding::fec::conv7::ViterbiK7;
use sdrmm_dsp::coding::fec::crc32_ieee;
use sdrmm_dsp::math::fft::Transform;

use super::frame::{
    BLOCK, CP, CRC_BYTES, DATA, FFT, HEADER_BITS, HEADER_SYMBOLS, LONG_SYMBOLS, PILOT_CARRIERS,
    PILOT_STREAMS, PILOT_VALUES, SHORT, SHORT_PERIOD, SYMBOL, USED, Whitener, bin, block_bits,
    code, coded_bits, cover, data_carriers, data_symbols, interleaved, long, nearest, read_header,
    soften, used_carriers,
};
use super::{LinkError, MAX_ANTENNAS, MAX_PAYLOAD, Mapping, Mode, Order, RATE_HZ, STREAMS};
use crate::mimo::{Equalizer, Mat, SvdSolver, alamouti, estimate};

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);
/// The stretch the short training is looked for over.
const WINDOW: usize = 64;
/// How much of that stretch must repeat for it to count as a burst.
const THRESHOLD: f32 = 0.6;
const SILENCE: f32 = 1e-12;
/// How much of a stretch must repeat for it to be short training and not long.
const STILL_SHORT: f32 = 0.5;
/// How much of what is heard where the long training should stand must be that training. A
/// narrow signal of someone else repeats like a short training and fits the long one hardly.
const TRAINED: f32 = 0.2;
/// How far inside the short training its frequency offset is read from, clear of both ends.
const MARGIN: usize = 8;
/// The stretches a long training symbol is matched in when its frequency offset is not known
/// yet: each is short enough that the offset hardly turns it.
const PART: usize = 16;
const SEARCH_FROM: usize = 100;
const SEARCH: usize = 200;
/// How far into the guard each symbol is read, so a late echo stays inside it.
const BACKOFF: usize = 3;
const HEAD: usize = SEARCH_FROM + SEARCH + (LONG_SYMBOLS + HEADER_SYMBOLS) * SYMBOL + FFT;
const LONGEST: Mode = Mode {
    mapping: Mapping::Diversity,
    order: Order::Qpsk,
};
const MAX_BURST: usize = HEAD + data_symbols(LONGEST, MAX_PAYLOAD) * SYMBOL;
const CHUNK: usize = 4_096;
const CAPACITY: usize = MAX_BURST + 2 * CHUNK;
const RANK_SPAN_DB: f32 = 20.0;
const SOFT_LEVEL: f32 = 48.0;
const SOFT_LIMIT: f32 = 127.0;
const BEST_SNR_DB: f32 = 60.0;

fn turn(cycles: f64) -> Complex<f32> {
    let (sin, cos) = (TAU * cycles).sin_cos();
    Complex::new(cos as f32, sin as f32)
}

/// One burst as it came in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Received<'a> {
    /// What it carried, or nothing when its check failed.
    pub payload: Option<&'a [u8]>,
    pub mode: Mode,
    /// How far off the sender's carrier stood.
    pub offset_hz: f64,
    /// Each stream over the noise and the other stream, after separation.
    pub snr_db: [f32; STREAMS],
    /// The channel averaged over the band: receive antennas down, streams across.
    pub channel: Mat,
    /// The gain of the channel's two paths, strongest first.
    pub paths: [f32; STREAMS],
    /// The strong path over the weak one. Two streams need this small.
    pub condition_db: f32,
    /// The streams the channel carries.
    pub rank: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Short trainings seen.
    pub detected: u64,
    /// Bursts whose payload came through.
    pub decoded: u64,
    /// Bursts whose header came through and whose payload did not.
    pub failed: u64,
}

#[derive(Clone, Copy)]
struct Pending {
    origin: usize,
    /// Where the first long training symbol starts, past its guard.
    first: usize,
    /// The sender's offset in cycles a sample.
    offset: f64,
    mode: Mode,
    len: usize,
}

impl Pending {
    const fn end(&self) -> usize {
        let symbols = LONG_SYMBOLS + HEADER_SYMBOLS + data_symbols(self.mode, self.len);
        self.first + symbols * SYMBOL - CP
    }
}

/// Finds bursts in what one to four antennas hear and takes them apart.
pub struct Demodulator {
    antennas: usize,
    buffers: Vec<Vec<Complex<f32>>>,
    cursor: usize,
    pending: Option<Pending>,
    fft: Transform<f32>,
    long_time: [Complex<f32>; FFT],
    carriers: [i32; DATA],
    heard: [[Complex<f32>; FFT]; MAX_ANTENNAS],
    held: [[Complex<f32>; FFT]; MAX_ANTENNAS],
    training: Box<[[[Complex<f32>; FFT]; MAX_ANTENNAS]; LONG_SYMBOLS]>,
    channel: Box<[Mat; FFT]>,
    noise: f32,
    equalizers: [Option<Equalizer>; DATA],
    soft: Vec<f32>,
    llr: Vec<Soft>,
    bits: Vec<bool>,
    payload: Vec<u8>,
    viterbi: ViterbiK7,
    svd: SvdSolver,
    tally: Tally,
}

impl Demodulator {
    pub fn new(antennas: usize) -> Result<Self, LinkError> {
        if antennas == 0 || antennas > MAX_ANTENNAS {
            return Err(LinkError::Antennas(antennas));
        }
        let mut long_time = [ZERO; FFT];
        for carrier in used_carriers() {
            long_time[bin(carrier)] = Complex::new(long(carrier), 0.0);
        }
        Transform::inverse(FFT).process(&mut long_time);
        let most = coded_bits(MAX_PAYLOAD) + block_bits(LONGEST) * 2;
        Ok(Self {
            antennas,
            buffers: vec![Vec::with_capacity(CAPACITY); antennas],
            cursor: 0,
            pending: None,
            fft: Transform::forward(FFT),
            long_time,
            carriers: data_carriers(),
            heard: [[ZERO; FFT]; MAX_ANTENNAS],
            held: [[ZERO; FFT]; MAX_ANTENNAS],
            training: Box::new([[[ZERO; FFT]; MAX_ANTENNAS]; LONG_SYMBOLS]),
            channel: Box::new([Mat::zeros(antennas, STREAMS); FFT]),
            noise: 0.0,
            equalizers: [None; DATA],
            soft: Vec::with_capacity(most),
            llr: Vec::with_capacity(most),
            bits: Vec::with_capacity(most / 2),
            payload: Vec::with_capacity(MAX_PAYLOAD + CRC_BYTES),
            viterbi: ViterbiK7::with_capacity(code(), most / 2),
            svd: SvdSolver::new(STREAMS).map_err(|_| LinkError::Antennas(antennas))?,
            tally: Tally::default(),
        })
    }

    #[must_use]
    pub const fn antennas(&self) -> usize {
        self.antennas
    }

    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.tally
    }

    /// Forgets what it holds of a burst still coming in.
    pub fn reset(&mut self) {
        for buffer in &mut self.buffers {
            buffer.clear();
        }
        self.cursor = 0;
        self.pending = None;
    }

    /// Takes the same stretch of every antenna, one slice each, and hands every burst that
    /// ends in it to `on_burst`. Slices of another count than its antennas are left alone.
    pub fn push(&mut self, lanes: &[&[Complex<f32>]], on_burst: &mut dyn FnMut(&Received<'_>)) {
        if lanes.len() != self.antennas {
            return;
        }
        let len = lanes.iter().map(|lane| lane.len()).min().unwrap_or(0);
        let mut at = 0;
        while at < len {
            let take = (len - at).min(CHUNK);
            for (buffer, lane) in self.buffers.iter_mut().zip(lanes) {
                buffer.extend_from_slice(&lane[at..at + take]);
            }
            at += take;
            while self.advance(on_burst) {}
            self.trim();
        }
    }

    /// True while there may be more to do with what is held.
    fn advance(&mut self, on_burst: &mut dyn FnMut(&Received<'_>)) -> bool {
        let len = self.buffers[0].len();
        if let Some(pending) = self.pending {
            if len < pending.end() {
                return false;
            }
            self.pending = None;
            self.cursor = pending.end();
            self.data(&pending, on_burst);
            return true;
        }
        let Some(origin) = self.detect() else {
            return false;
        };
        if len < origin + HEAD {
            self.cursor = origin;
            return false;
        }
        self.tally.detected += 1;
        self.pending = self.head(origin);
        if self.pending.is_none() {
            self.cursor = origin + SHORT;
        }
        true
    }

    fn trim(&mut self) {
        let len = self.buffers[0].len();
        let keep = self
            .pending
            .map_or(self.cursor, |pending| pending.origin)
            .min(len);
        for buffer in &mut self.buffers {
            buffer.drain(..keep);
        }
        self.cursor = self.cursor.saturating_sub(keep);
        if let Some(pending) = &mut self.pending {
            pending.origin -= keep;
            pending.first -= keep;
        }
    }

    /// Whether the stretch at `at` is still short training. Two paths that cancel leave every
    /// other long training symbol empty, and the long training then fits a symbol early as
    /// well as it fits in place; a symbol early is where the short training still runs.
    fn repeats(&self, at: usize) -> bool {
        let repeat = Repeat::over(&self.buffers, at, WINDOW);
        repeat.alike().norm() > STILL_SHORT * repeat.power()
    }

    /// Where a short training shows from the cursor on, moving the cursor past what holds none.
    fn detect(&mut self) -> Option<usize> {
        let len = self.buffers[0].len();
        let span = WINDOW + SHORT_PERIOD;
        if self.cursor + span > len {
            return None;
        }
        let mut at = self.cursor;
        let mut repeat = Repeat::over(&self.buffers, at, WINDOW);
        loop {
            let power = repeat.power();
            if power > SILENCE && repeat.alike().norm() > THRESHOLD * power {
                return Some(at);
            }
            if at + span >= len {
                self.cursor = at;
                return None;
            }
            repeat.slide(&self.buffers, at);
            at += 1;
        }
    }

    /// How well the long training fits when its first symbol is taken to start at `first`,
    /// matched in stretches of `part`.
    fn fit(&self, first: usize, reference: &[Complex<f32>; FFT], part: usize) -> f32 {
        let mut total = 0.0;
        for lane in &self.buffers {
            for symbol in 0..LONG_SYMBOLS {
                let from = first + symbol * SYMBOL;
                for (heard, known) in lane[from..from + FFT]
                    .chunks(part)
                    .zip(reference.chunks(part))
                {
                    let matched: Complex<f32> = heard.iter().zip(known).map(|(a, b)| a * b).sum();
                    total += matched.norm_sqr();
                }
            }
        }
        total
    }

    /// The frequency offset, read off the short training that ends a guard before `first`.
    /// Where the burst first showed says little: a radio's idle noise repeats now and then,
    /// and a stretch read there is not the burst's.
    fn offset(&self, first: usize) -> Option<f64> {
        let end = first.checked_sub(CP + MARGIN)?;
        let start = first.saturating_sub(SHORT + CP - MARGIN);
        let span = end.checked_sub(start + SHORT_PERIOD)?;
        if span < WINDOW / 2 {
            return None;
        }
        let alike = Repeat::over(&self.buffers, start, span).alike();
        Some(-f64::from(alike.arg()) / (TAU * SHORT_PERIOD as f64))
    }

    /// What is heard over the long training whose first symbol starts at `first`.
    fn heard_over_training(&self, first: usize) -> f32 {
        self.buffers
            .iter()
            .flat_map(|lane| {
                (0..LONG_SYMBOLS).flat_map(move |symbol| {
                    let from = first + symbol * SYMBOL;
                    &lane[from..from + FFT]
                })
            })
            .map(Complex::norm_sqr)
            .sum()
    }

    /// Reads the training and header of the burst whose short training shows at `origin`.
    fn head(&mut self, origin: usize) -> Option<Pending> {
        let mut reference = self.long_time.map(|sample| sample.conj());
        let from = origin + SEARCH_FROM;
        let first = (from..from + SEARCH)
            .filter(|&first| !self.repeats(first))
            .map(|first| (first, self.fit(first, &reference, PART)))
            .max_by(|a, b| a.1.total_cmp(&b.1))?
            .0;
        let offset = self.offset(first)?;
        for (index, slot) in reference.iter_mut().enumerate() {
            *slot *= turn(-offset * index as f64);
        }
        let known: f32 = reference.iter().map(Complex::norm_sqr).sum();
        if self.fit(first, &reference, FFT) < TRAINED * known * self.heard_over_training(first) {
            return None;
        }
        let found = Pending {
            origin,
            first,
            offset,
            mode: Mode::default(),
            len: 0,
        };
        self.train(&found);
        let (mode, len) = self.header(&found)?;
        Some(Pending { mode, len, ..found })
    }

    /// Every antenna's spectrum of symbol `symbol`, counted from the first long training.
    fn transform(&mut self, at: &Pending, symbol: usize) {
        let start = at.first + symbol * SYMBOL - BACKOFF;
        let step = turn(-at.offset);
        let lead = turn(-at.offset * (start as f64 - at.first as f64));
        for (lane, heard) in self.buffers.iter().zip(&mut self.heard) {
            let mut phasor = lead;
            for (slot, sample) in heard.iter_mut().zip(&lane[start..start + FFT]) {
                *slot = sample * phasor;
                phasor *= step;
            }
            self.fft.process(heard);
        }
    }

    fn train(&mut self, at: &Pending) {
        for symbol in 0..LONG_SYMBOLS {
            self.transform(at, symbol);
            self.training[symbol] = self.heard;
        }
        let mut spread = 0.0;
        for carrier in used_carriers() {
            let bin = bin(carrier);
            let mut received = Mat::zeros(self.antennas, STREAMS);
            for antenna in 0..self.antennas {
                for symbol in 0..STREAMS {
                    let first = self.training[symbol][antenna][bin];
                    let again = self.training[symbol + STREAMS][antenna][bin];
                    received[(antenna, symbol)] = (first + again) * (0.5 * long(carrier));
                    spread += (first - again).norm_sqr();
                }
            }
            self.channel[bin] = estimate(&received, STREAMS);
        }
        self.noise = spread / (2 * STREAMS * self.antennas * USED) as f32;
    }

    /// What antenna `antenna` hears on `bin` of a symbol both streams send alike, but for the
    /// cover of training symbol `symbol`.
    fn alike(&self, bin: usize, antenna: usize, symbol: usize) -> Complex<f32> {
        let channel = &self.channel[bin];
        channel[(antenna, 0)] + channel[(antenna, 1)] * cover(1, symbol)
    }

    /// Turns the symbol just transformed back by the phase its pilots came in at.
    fn level(&mut self) {
        let mut seen = ZERO;
        for (index, carrier) in PILOT_CARRIERS.into_iter().enumerate() {
            let bin = bin(carrier);
            for antenna in 0..self.antennas {
                let expected =
                    self.channel[bin][(antenna, PILOT_STREAMS[index])] * PILOT_VALUES[index];
                seen += self.heard[antenna][bin] * expected.conj();
            }
        }
        let size = seen.norm();
        if size > 0.0 {
            let back = seen.conj() / size;
            for heard in &mut self.heard[..self.antennas] {
                for cell in heard {
                    *cell *= back;
                }
            }
        }
    }

    fn header(&mut self, at: &Pending) -> Option<(Mode, usize)> {
        let mut soft = [0.0_f32; HEADER_BITS];
        for symbol in 0..HEADER_SYMBOLS {
            self.transform(at, LONG_SYMBOLS + symbol);
            self.level();
            for (index, &carrier) in self.carriers.iter().enumerate() {
                let bin = bin(carrier);
                let combined: Complex<f32> = (0..self.antennas)
                    .map(|antenna| {
                        self.alike(bin, antenna, symbol).conj() * self.heard[antenna][bin]
                    })
                    .sum();
                soft[index % HEADER_BITS] += combined.re;
            }
        }
        read_header(&soft.map(|value| value < 0.0))
    }

    fn data(&mut self, at: &Pending, on_burst: &mut dyn FnMut(&Received<'_>)) {
        let mode = at.mode;
        for (slot, &carrier) in self.equalizers.iter_mut().zip(&self.carriers) {
            *slot = Equalizer::mmse(&self.channel[bin(carrier)], self.noise);
        }
        self.soft.clear();
        let mut quality = Quality::default();
        for symbol in 0..data_symbols(mode, at.len) {
            self.transform(at, LONG_SYMBOLS + HEADER_SYMBOLS + symbol);
            self.level();
            match mode.mapping {
                Mapping::Multiplex => self.separate(mode.order, &mut quality),
                Mapping::Diversity if symbol % 2 == 0 => self.held = self.heard,
                Mapping::Diversity => self.combine(mode.order, &mut quality),
            }
        }
        let sound = self.decode(mode, at.len);
        if sound {
            self.tally.decoded += 1;
        } else {
            self.tally.failed += 1;
        }
        let (channel, paths) = self.sounding();
        on_burst(&Received {
            payload: sound.then(|| &self.payload[..at.len]),
            mode,
            offset_hz: at.offset * RATE_HZ,
            snr_db: quality.snr_db(),
            channel,
            paths,
            condition_db: 20.0 * (paths[0] / paths[1]).log10(),
            rank: paths
                .iter()
                .filter(|&&path| path > 0.0 && path >= paths[0] * 10f32.powf(-RANK_SPAN_DB / 20.0))
                .count(),
        });
    }

    fn column(
        cells: &[[Complex<f32>; FFT]; MAX_ANTENNAS],
        bin: usize,
    ) -> [Complex<f32>; MAX_ANTENNAS] {
        cells.map(|antenna| antenna[bin])
    }

    fn separate(&mut self, order: Order, quality: &mut Quality) {
        for (index, &carrier) in self.carriers.iter().enumerate() {
            let received = Self::column(&self.heard, bin(carrier));
            let Some(equalizer) = &self.equalizers[index] else {
                self.soft
                    .extend([0.0; STREAMS * 4].iter().take(STREAMS * order.bits()));
                continue;
            };
            let mut streams = [ZERO; STREAMS];
            equalizer.separate(&received[..self.antennas], &mut streams);
            for (stream, symbol) in streams.into_iter().enumerate() {
                soften(order, symbol, equalizer.gain(stream), &mut self.soft);
                quality.add(order, stream, symbol);
            }
        }
    }

    fn combine(&mut self, order: Order, quality: &mut Quality) {
        for &carrier in &self.carriers {
            let bin = bin(carrier);
            let (first, second) = (
                Self::column(&self.held, bin),
                Self::column(&self.heard, bin),
            );
            let n = self.antennas;
            let Some((pair, gain)) =
                alamouti::decode(&self.channel[bin], &first[..n], &second[..n])
            else {
                self.soft
                    .extend([0.0; STREAMS * 4].iter().take(STREAMS * order.bits()));
                continue;
            };
            for (stream, symbol) in pair.into_iter().enumerate() {
                soften(order, symbol, gain, &mut self.soft);
                quality.add(order, stream, symbol);
            }
        }
    }

    /// Decodes what the symbols said into the payload. False when its check fails.
    fn decode(&mut self, mode: Mode, len: usize) -> bool {
        let bits = block_bits(mode);
        let mean =
            self.soft.iter().map(|soft| soft.abs()).sum::<f32>() / self.soft.len().max(1) as f32;
        let scale = if mean > 0.0 { SOFT_LEVEL / mean } else { 0.0 };
        self.llr.clear();
        for block in self.soft.chunks_exact(bits) {
            self.llr.extend((0..bits).map(|index| {
                (block[interleaved(index, bits)] * scale).clamp(-SOFT_LIMIT, SOFT_LIMIT) as Soft
            }));
        }
        let coded = coded_bits(len).min(self.llr.len());
        self.bits.clear();
        self.viterbi
            .decode_tailed(&self.llr[..coded], &mut self.bits);
        let carried = 8 * (len + CRC_BYTES);
        if self.bits.len() < carried {
            return false;
        }
        self.payload.clear();
        let mut whitener = Whitener::new();
        for byte in self.bits[..carried].as_chunks::<8>().0 {
            let value = byte.iter().fold(0_u8, |value, &bit| {
                value << 1 | u8::from(bit ^ whitener.next())
            });
            self.payload.push(value);
        }
        let (body, check) = self.payload.split_at(len);
        crc32_ieee(body).to_be_bytes() == check
    }

    /// The channel averaged over the band, and the gain of its two paths.
    fn sounding(&mut self) -> (Mat, [f32; STREAMS]) {
        let mut mean = Mat::zeros(self.antennas, STREAMS);
        let mut paths = [0.0; STREAMS];
        for carrier in used_carriers() {
            let channel = &self.channel[bin(carrier)];
            let forward = turn(f64::from(carrier) * BACKOFF as f64 / FFT as f64);
            for antenna in 0..self.antennas {
                for stream in 0..STREAMS {
                    mean[(antenna, stream)] += channel[(antenna, stream)] * forward / USED as f32;
                }
            }
            if let Ok(svd) = self.svd.solve(channel) {
                for (path, value) in paths.iter_mut().zip(svd.values) {
                    *path += value * value / USED as f32;
                }
            }
        }
        (mean, paths.map(f32::sqrt))
    }
}

/// How alike a stretch and the one a short period on are, with what stands still taken out of
/// both. A radio's own carrier leaks in at the centre and repeats like no training does; the
/// short training has nothing there.
struct Repeat {
    span: usize,
    alike: Complex<f32>,
    power: f32,
    now: [Complex<f32>; MAX_ANTENNAS],
    later: [Complex<f32>; MAX_ANTENNAS],
}

impl Repeat {
    fn over(lanes: &[Vec<Complex<f32>>], at: usize, span: usize) -> Self {
        let mut repeat = Self {
            span,
            alike: ZERO,
            power: 0.0,
            now: [ZERO; MAX_ANTENNAS],
            later: [ZERO; MAX_ANTENNAS],
        };
        for (index, lane) in lanes.iter().enumerate() {
            let (now, later) = (&lane[at..at + span], &lane[at + SHORT_PERIOD..]);
            for (a, b) in now.iter().zip(later) {
                repeat.alike += a * b.conj();
                repeat.power += b.norm_sqr();
                repeat.now[index] += a;
                repeat.later[index] += b;
            }
        }
        repeat
    }

    /// Moves the stretch that starts at `at` one sample on.
    fn slide(&mut self, lanes: &[Vec<Complex<f32>>], at: usize) {
        for (index, lane) in lanes.iter().enumerate() {
            let (old, new) = (lane[at], lane[at + self.span]);
            let (old_later, new_later) =
                (lane[at + SHORT_PERIOD], lane[at + self.span + SHORT_PERIOD]);
            self.alike += new * new_later.conj() - old * old_later.conj();
            self.power += new_later.norm_sqr() - old_later.norm_sqr();
            self.now[index] += new - old;
            self.later[index] += new_later - old_later;
        }
    }

    fn alike(&self) -> Complex<f32> {
        let still: Complex<f32> = self
            .now
            .iter()
            .zip(&self.later)
            .map(|(now, later)| now * later.conj())
            .sum();
        self.alike - still / self.span as f32
    }

    fn power(&self) -> f32 {
        let still: f32 = self.later.iter().map(Complex::norm_sqr).sum();
        self.power - still / self.span as f32
    }
}

/// How far the separated symbols stand from the points they were taken for.
#[derive(Default)]
struct Quality {
    power: [f32; STREAMS],
    error: [f32; STREAMS],
}

impl Quality {
    fn add(&mut self, order: Order, stream: usize, symbol: Complex<f32>) {
        let point = nearest(order, symbol);
        self.power[stream] += point.norm_sqr();
        self.error[stream] += (symbol - point).norm_sqr();
    }

    fn snr_db(&self) -> [f32; STREAMS] {
        let mut out = [0.0; STREAMS];
        for (out, (power, error)) in out.iter_mut().zip(self.power.iter().zip(&self.error)) {
            *out = if *power <= 0.0 {
                0.0
            } else {
                (10.0 * (power / error.max(f32::MIN_POSITIVE)).log10()).min(BEST_SNR_DB)
            };
        }
        out
    }
}

const _: () = assert!(BLOCK == DATA * STREAMS);
