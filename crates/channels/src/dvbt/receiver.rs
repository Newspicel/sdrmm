use std::sync::{LazyLock, OnceLock};

use num_complex::Complex;
use sdrmm_decoder::SymbolTap;
use sdrmm_dsp::{Nco, Soft, math::fft::Transform};
use sdrmm_modem::constellation::{Constellation, ConstellationError};

use super::{
    acquire::{self, Acquisition, Timing},
    estimate::{ChannelEstimator, Symbol},
    fec::Fec,
    mapping::{self, Mapping},
    tps::{Parameters, Tps},
};
use sdrmm_modem::dvb::{PACKET, dvbs::DvbsMetrics};

static MAPS: LazyLock<[Mapping; 2]> = LazyLock::new(|| [Mapping::new(2048), Mapping::new(8192)]);
static TABLES: OnceLock<Vec<Constellation>> = OnceLock::new();

const LLR_SCALE: f32 = 4.0;
const UNKNOWN_NOISE: f32 = 0.05;
const NOISE_SMOOTHING: f32 = 0.1;
const STEER_GAIN: f32 = 0.5;
const STEER_LIMIT: isize = 8;

pub struct Receiver {
    maps: &'static [Mapping; 2],
    transforms: [Transform; 2],
    cfo_nco: Nco,
    ramp_nco: Nco,
    ramp_turns: f64,
    pending: Vec<Complex<f32>>,
    pending_start: usize,
    spectrum: Vec<Complex<f32>>,
    estimators: [ChannelEstimator; 2],
    noise: f32,
    steer: Option<isize>,
    previous_tps: Vec<Complex<f32>>,
    words: Vec<[Soft; 6]>,
    reordered: Vec<[Soft; 6]>,
    tables: &'static [Constellation],
    tap: Vec<Complex<f32>>,
    tapping: bool,
    tap_table: usize,
    tap_period: usize,
    tps: Tps,
    acquisition: Acquisition,
    timing: Option<Timing>,
    integer_offset: Option<isize>,
    symbol: usize,
    since_tps: usize,
    losses: usize,
    fec: Fec,
    pub parameters: Option<Parameters>,
    pub low_priority: bool,
    pub snr: f32,
    pub frequency: f32,
    bad_symbols: u32,
}

impl Receiver {
    /// `beside` decodes on a thread of its own.
    pub fn new(low_priority: bool, beside: bool) -> Result<Self, ConstellationError> {
        let shared_tables = if let Some(cached) = TABLES.get() {
            cached.as_slice()
        } else {
            let built = tables()?;
            TABLES.get_or_init(|| built).as_slice()
        };
        Ok(Self {
            maps: &MAPS,
            transforms: [Transform::forward(2048), Transform::forward(8192)],
            cfo_nco: Nco::new(0.0, 1.0),
            ramp_nco: Nco::new(0.0, 1.0),
            ramp_turns: 0.0,
            pending: Vec::with_capacity(131_072),
            pending_start: 0,
            spectrum: vec![Complex::new(0.0, 0.0); 8192],
            estimators: [ChannelEstimator::new(1705), ChannelEstimator::new(6817)],
            noise: 0.0,
            steer: None,
            previous_tps: vec![Complex::new(0.0, 0.0); 68],
            words: vec![[0; 6]; 6048],
            reordered: vec![[0; 6]; 6048],
            tables: shared_tables,
            tap: Vec::with_capacity(6048),
            tapping: false,
            tap_table: 0,
            tap_period: 1,
            tps: Tps::default(),
            acquisition: Acquisition::new(),
            timing: None,
            integer_offset: None,
            symbol: 0,
            since_tps: 0,
            losses: 0,
            fec: Fec::new(beside),
            parameters: None,
            low_priority,
            snr: 0.0,
            frequency: 0.0,
            bad_symbols: 0,
        })
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending_start = 0;
        self.timing = None;
        self.integer_offset = None;
        self.parameters = None;
        self.tps = Tps::default();
        self.previous_tps.fill(Complex::new(0.0, 0.0));
        self.fec.reset();
        self.losses = 0;
        self.since_tps = 0;
        self.snr = 0.0;
        self.frequency = 0.0;
        self.noise = 0.0;
        self.steer = None;
        for estimator in &mut self.estimators {
            estimator.reset();
        }
        self.tap.clear();
        self.tapping = false;
    }

    /// Resets for another signal, dropping what the last one still had in decoding.
    pub fn restart(&mut self) {
        self.reset();
        self.fec.restart();
    }

    /// Hands out what is still in decoding, as the input ends.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.fec.finish(packets);
    }

    /// Asks the next decoded symbol to keep its equalised data carriers for the scope.
    pub fn request_tap(&mut self) {
        self.tapping = true;
        self.tap.clear();
    }

    /// Hands the kept symbol to the scope once, at `rate` samples a second.
    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64) {
        if self.tapping || self.tap.is_empty() {
            return;
        }
        out.carriers(
            &self.tap,
            &self.tables[self.tap_table],
            self.tap.len() as f64 * rate / self.tap_period as f64,
            f64::from(self.frequency) * rate / std::f64::consts::TAU,
        );
        self.tap.clear();
    }

    fn compact_pending(&mut self) {
        if self.pending_start > 0 {
            self.pending.copy_within(self.pending_start.., 0);
            self.pending
                .truncate(self.pending.len() - self.pending_start);
            self.pending_start = 0;
        }
    }

    fn pending_slice(&self) -> &[Complex<f32>] {
        &self.pending[self.pending_start..]
    }

    pub fn metrics(&self) -> DvbsMetrics {
        self.fec.metrics()
    }
    pub fn locked(&self) -> bool {
        self.parameters.is_some() && self.fec.running() && self.since_tps < 136
    }

    /// Symbols that brought nothing: out of step, or lost in the decoder.
    pub const fn bad_symbols(&self) -> u32 {
        self.bad_symbols.saturating_add(self.fec.lost())
    }

    pub fn push(&mut self, iq: &[Complex<f32>], packets: &mut Vec<[u8; PACKET]>) {
        self.fec.collect(packets);
        for block in iq.chunks(4096) {
            if self.pending_start >= 65_536
                || (self.pending_start > 0
                    && self.pending.len() + block.len() > self.pending.capacity())
            {
                self.compact_pending();
            }
            self.pending.extend_from_slice(block);
            if self.timing.is_none() {
                if self.pending_slice().len() < 51200 {
                    continue;
                }
                if let Some(timing) = self
                    .acquisition
                    .acquire(&self.pending[self.pending_start..])
                {
                    if timing.at >= 16 {
                        self.pending_start += timing.at - 16;
                    } else {
                        self.compact_pending();
                        self.pending.splice(
                            ..0,
                            std::iter::repeat_n(Complex::new(0.0, 0.0), 16 - timing.at),
                        );
                    }
                    self.timing = Some(Timing { at: 16, ..timing });
                } else {
                    self.pending_start += 16384;
                    continue;
                }
            }
            while let Some(timing) = self.timing {
                if self.pending_slice().len() < timing.fft + timing.guard + 48 {
                    break;
                }
                self.demodulate(timing, packets);
            }
        }
    }

    fn demodulate(&mut self, mut timing: Timing, packets: &mut Vec<[u8; PACKET]>) {
        let index = usize::from(timing.fft == 8192);
        let (quality, frequency, at) = match self.steer {
            Some(steer) => {
                let at = (16 + steer).clamp(16 - STEER_LIMIT, 16 + STEER_LIMIT) as usize;
                let (quality, frequency) =
                    acquire::correlation(self.pending_slice(), timing.fft, timing.guard, at);
                (quality, frequency, at)
            }
            None => self.best_correlation(timing),
        };
        if quality < 0.5 {
            self.losses += 1;
            self.bad_symbols = self.bad_symbols.saturating_add(1);
        } else {
            self.losses = 0;
        }
        if self.losses >= 4 || self.since_tps > 272 {
            self.reset();
            return;
        }
        timing.offset += 0.1 * (frequency - timing.offset);
        self.snr = (-10.0 * ((1.0 - quality) / quality.max(1e-6)).max(1e-6).log10()).max(0.0);
        let early = timing.guard / 4;
        let window = self.pending_start + at + timing.guard - early;
        self.cfo_nco
            .set_turns(-f64::from(timing.offset) / std::f64::consts::TAU);
        self.cfo_nco.reset();
        self.cfo_nco.mix_into(
            &self.pending[window..window + timing.fft],
            &mut self.spectrum[..timing.fft],
        );
        self.transforms[index].process(&mut self.spectrum[..timing.fft]);
        if early > 0 {
            let turns = early as f64 / timing.fft as f64;
            if turns != self.ramp_turns {
                self.ramp_nco.set_turns(turns);
                self.ramp_turns = turns;
            }
            self.ramp_nco.reset();
            self.ramp_nco.mix(&mut self.spectrum[..timing.fft]);
        }
        if self.integer_offset.is_none() {
            self.integer_offset = Some(self.carrier_offset(index));
        }
        let offset = self.integer_offset.unwrap_or(0);
        self.frequency = timing.offset + offset as f32 * std::f32::consts::TAU / timing.fft as f32;
        let phase = self.pilot_phase(index, offset);
        self.equalize(
            index,
            Symbol {
                phase,
                offset,
                shift: at as isize - 16,
                guard: timing.guard,
                noise: self.noise,
            },
        );
        self.steer = self.estimators[index]
            .first_path()
            .map(|delay| ((delay * STEER_GAIN).round() as isize).clamp(-STEER_LIMIT, STEER_LIMIT));
        self.read_tps(index, offset, timing);
        if let Some(params) = self.parameters {
            if self.symbol % 4 == phase {
                self.decode(index, phase, offset, params, packets);
            } else {
                self.fec.reset();
                self.bad_symbols = self.bad_symbols.saturating_add(1);
            }
        }
        self.symbol = (self.symbol + 1) % 68;
        self.since_tps += 1;
        let period = timing.fft + timing.guard;
        self.pending_start += period + at - 16;
        self.timing = Some(timing);
    }

    fn best_correlation(&self, timing: Timing) -> (f32, f32, usize) {
        let pending = self.pending_slice();
        let mut best = (0.0, 0.0, 16);
        for at in 8..=24 {
            let (quality, frequency) = acquire::correlation(pending, timing.fft, timing.guard, at);
            if quality > best.0 {
                best = (quality, frequency, at);
            }
        }
        best
    }

    fn carrier_offset(&self, index: usize) -> isize {
        let map = &self.maps[index];
        let mut best = (f32::NEG_INFINITY, 0);
        for offset in -64..=64 {
            let mut score = 0.0;
            for pair in map
                .continual
                .windows(2)
                .filter(|pair| pair[1] - pair[0] < 50)
            {
                let a = self.spectrum[map.bin(pair[0], offset)] * map.reference[pair[0]];
                let b = self.spectrum[map.bin(pair[1], offset)] * map.reference[pair[1]];
                score += (b * a.conj()).re;
            }
            if score > best.0 {
                best = (score, offset);
            }
        }
        best.1
    }

    fn pilot_phase(&self, index: usize, offset: isize) -> usize {
        let map = &self.maps[index];
        let mut best = (f32::NEG_INFINITY, 0);
        for phase in 0..4 {
            let mut score = 0.0f32;
            let first = 3 * phase;
            let mut a = self.spectrum[map.bin(first, offset)] * map.reference[first];
            for k in (first + 12..map.carriers).step_by(12) {
                let b = self.spectrum[map.bin(k, offset)] * map.reference[k];
                score += b.re * a.re + b.im * a.im;
                a = b;
            }
            if score > best.0 {
                best = (score, phase);
            }
        }
        best.1
    }

    fn equalize(&mut self, index: usize, symbol: Symbol) {
        self.estimators[index].update(&self.maps[index], &self.spectrum, symbol);
    }

    fn read_tps(&mut self, index: usize, offset: isize, timing: Timing) {
        let map = &self.maps[index];
        let mut differential = 0.0;
        let estimates = self.estimators[index].estimates();
        for (i, &k) in map.tps.iter().enumerate() {
            let h = estimates[k];
            let point = self.spectrum[map.bin(k, offset)] * h.conj() / h.norm_sqr().max(1e-12);
            differential += (point * self.previous_tps[i].conj()).re;
            self.previous_tps[i] = point;
        }
        if let Some(params) = self.tps.push(differential < 0.0) {
            if params.fft != timing.fft || params.guard != timing.guard {
                return;
            }
            if self
                .parameters
                .is_none_or(|current| !current.same_modulation(params))
            {
                self.fec.reset();
            }
            self.parameters = Some(params);
            self.symbol = 67;
            self.since_tps = 0;
        }
    }

    fn decode(
        &mut self,
        index: usize,
        phase: usize,
        offset: isize,
        params: Parameters,
        packets: &mut Vec<[u8; PACKET]>,
    ) {
        let map = &self.maps[index];
        let table_index = (params.bits / 2 - 1) * 3 + params.alpha.ilog2() as usize;
        let table = self.tables[table_index].points();
        let estimates = self.estimators[index].estimates();
        let carriers = map.data[phase].len().max(1) as f32;
        let reference = if self.noise > 0.0 {
            self.noise
        } else {
            map.data[phase]
                .iter()
                .map(|&k| estimates[k].norm_sqr())
                .sum::<f32>()
                / carriers
                * UNKNOWN_NOISE
        };
        let inv_ref = LLR_SCALE / reference.max(1e-12);
        let noise = if self.tapping {
            let mut noise = 0.0;
            for (i, &k) in map.data[phase].iter().enumerate() {
                let h = estimates[k];
                let gain = h.norm_sqr().max(1e-12);
                let inv_gain = gain.recip();
                let s = self.spectrum[map.bin(k, offset)];
                let point = Complex::new(
                    (s.re * h.re + s.im * h.im) * inv_gain,
                    (s.im * h.re - s.re * h.im) * inv_gain,
                );
                let scale = gain * inv_ref;
                let (soft, nearest) = mapping::soften(point, table, params.bits, scale);
                self.words[i] = soft;
                noise += nearest * gain;
                self.tap.push(point);
            }
            self.tapping = false;
            self.tap_table = table_index;
            self.tap_period = params.fft + params.guard;
            noise
        } else {
            mapping::soften_carriers(
                map,
                &mapping::CarrierSoften {
                    phase,
                    offset,
                    spectrum: &self.spectrum,
                    estimates,
                    table,
                    bits: params.bits,
                    inv_ref,
                },
                &mut self.words,
            )
        };
        let noise = noise / carriers;
        if noise.is_finite() {
            self.noise = if self.noise > 0.0 {
                self.noise + NOISE_SMOOTHING * (noise - self.noise)
            } else {
                noise
            };
        }
        if self.symbol.is_multiple_of(2) {
            for (i, &p) in map.permutation.iter().enumerate() {
                self.reordered[i] = self.words[p];
            }
        } else {
            for (i, &p) in map.permutation.iter().enumerate() {
                self.reordered[p] = self.words[i];
            }
        }
        let rate = if params.hierarchical && self.low_priority {
            params.low_rate
        } else {
            params.high_rate
        };
        let words = &self.reordered[..map.permutation.len()];
        let low = self.low_priority;
        self.fec.push(
            rate,
            |soft| mapping::deinterleave(words, params.bits, params.hierarchical, low, soft),
            packets,
        );
    }
}

/// The QPSK, 16-QAM and 64-QAM grids at each hierarchy alpha, indexed by bits then alpha.
fn tables() -> Result<Vec<Constellation>, ConstellationError> {
    let mut tables = Vec::with_capacity(9);
    for i in 0..9 {
        let bits = 2 + 2 * (i / 3);
        let alpha = 1 << (i % 3);
        let points = (0..1 << bits)
            .map(|w| mapping::point(w, bits, alpha))
            .collect();
        tables.push(Constellation::from_points(
            points,
            (0..1 << bits).collect(),
        )?);
    }
    Ok(tables)
}
