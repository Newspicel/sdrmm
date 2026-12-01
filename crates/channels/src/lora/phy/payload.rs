use crate::lora::LoraCodingRate;
use crate::lora::LoraIntegrity;
use sdrmm_modem::spread::css::Slope;

use super::{
    Frame,
    code::{
        HEADER_NIBBLES, HEADER_PARITY_BITS, HEADER_SYMBOLS, Header, Shape, block_symbol, dewhiten,
        low_data_rate, payload_crc, received_crc,
    },
    filter::Window,
    receiver::{Settings, Tools},
    ring::Ring,
    soft::{MAX_BITS, Statistics},
};
use sdrmm_dsp::coding::{
    fec::hamming::{codeword_len, decode_nibble_soft, encode_nibble},
    interleave::diagonal,
};

const TRACK_RATIO: f32 = 10.0;
const CFO_GAIN: f64 = 0.05;
const TIMING_GAIN: f64 = 0.3;
const RATE_GAIN: f64 = 0.02;
/// Neither side of the wrap may be shorter than this share of the symbol for its phase to count.
const WRAP_MARGIN: usize = 8;
const ABSENT_SHARE: f32 = 0.25;
const ABSENT_LIMIT: usize = 2;
pub(crate) const MAX_COLUMNS: usize = 8;

#[must_use]
pub(crate) fn max_symbols(spreading_factor: u8) -> usize {
    let shape = Shape {
        spreading_factor,
        coding_rate: LoraCodingRate::Cr48,
        low_data_rate: true,
    };
    shape.symbols_for(HEADER_NIBBLES + 2 * super::code::MAX_PAYLOAD + super::code::CRC_NIBBLES)
}

/// Where the first payload symbol starts, in chips, its frequency offset in bins, and how many
/// chips later each symbol arrives than the one before.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    pub origin: f64,
    pub cfo_bins: f64,
    pub drift: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Timing {
    offset: f64,
    rate: f64,
}

impl Timing {
    fn advance(&mut self) {
        self.offset += self.rate;
    }

    /// A second-order loop on the measured lateness in chips: the rate term follows a sample
    /// clock that differs from the sender's, so a long frame keeps its windows on the symbols.
    fn observe(&mut self, late: f64) {
        self.offset += TIMING_GAIN * late;
        self.rate += RATE_GAIN * late;
    }
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    header: Header,
    shape: Shape,
    total: usize,
}

pub(crate) struct Lock {
    origin: f64,
    cfo_bins: f64,
    sync_word: u8,
    statistics: Statistics,
    snr_db: f32,
    symbol: usize,
    low_data_rate: bool,
    plan: Option<Plan>,
    timing: Timing,
    corrected: u32,
    confident: bool,
}

pub(crate) struct Finished {
    pub frame: Frame,
    pub resume_chip: u64,
}

pub(crate) enum Advance {
    Starved,
    Decoding,
    Done(Finished),
}

fn implicit_plan(settings: &Settings, low_data_rate: bool) -> Option<Plan> {
    let implicit = settings.implicit_header?;
    let header = Header {
        length: implicit.length,
        coding_rate: implicit.coding_rate,
        crc: implicit.crc,
    };
    let shape = Shape {
        spreading_factor: settings.spreading_factor,
        coding_rate: implicit.coding_rate,
        low_data_rate,
    };
    Some(Plan {
        header,
        shape,
        total: shape.symbols_for(header.payload_nibbles()),
    })
}

impl Lock {
    #[must_use]
    pub(crate) fn new(
        settings: &Settings,
        start: Start,
        sync_word: u8,
        statistics: Statistics,
        snr_db: f32,
        confident: bool,
    ) -> Self {
        let low_data_rate = low_data_rate(settings.spreading_factor, settings.bandwidth_hz);
        Self {
            origin: start.origin,
            cfo_bins: start.cfo_bins,
            sync_word,
            statistics,
            snr_db,
            symbol: 0,
            low_data_rate,
            plan: implicit_plan(settings, low_data_rate),
            timing: Timing {
                offset: 0.0,
                rate: start.drift,
            },
            corrected: 0,
            confident,
        }
    }

    /// Whether the SFD stood clear in every reading. A lock that only cleared the noise in sum
    /// reports its frame only when the CRC confirms it.
    #[must_use]
    pub(crate) fn confident(&self) -> bool {
        self.confident
    }

    /// Whether a frame that ended with `integrity` is reported.
    #[must_use]
    pub(crate) fn reports(&self, integrity: LoraIntegrity) -> bool {
        self.confident || integrity == LoraIntegrity::CrcOk
    }

    fn chips(settings: &Settings) -> usize {
        1 << settings.spreading_factor
    }

    fn window(&self, settings: &Settings) -> Window {
        let n = Self::chips(settings) as f64;
        Window {
            start_chip: self.origin + self.symbol as f64 * n + self.timing.offset,
            cfo_bins: self.cfo_bins,
            inverted: settings.inverted,
        }
    }

    fn bits(&self, settings: &Settings) -> (usize, bool) {
        let sf = usize::from(settings.spreading_factor);
        if self.symbol < HEADER_SYMBOLS || self.low_data_rate {
            (sf - 2, true)
        } else {
            (sf, false)
        }
    }

    pub(crate) fn advance(
        &mut self,
        settings: &Settings,
        tools: &mut Tools,
        ring: &Ring,
    ) -> Advance {
        let window = self.window(settings);
        if window.last_wide_index(Self::chips(settings)) >= ring.end() {
            return Advance::Starved;
        }
        if (self.symbol + 1) * MAX_BITS > tools.llrs.len() {
            return Advance::Done(self.failed(settings));
        }
        self.demodulate(settings, tools, ring, window);
        self.symbol += 1;
        if self.symbol == HEADER_SYMBOLS && self.plan.is_none() {
            match self.read_header(settings, tools) {
                Some(plan) => self.plan = Some(plan),
                None => return Advance::Done(self.failed(settings)),
            }
        }
        match self.plan {
            Some(plan) if self.symbol >= plan.total => {
                Advance::Done(self.finish(settings, tools, plan))
            }
            _ => Advance::Decoding,
        }
    }

    fn demodulate(&mut self, settings: &Settings, tools: &mut Tools, ring: &Ring, window: Window) {
        tools.extractor.extract(ring, window, &mut tools.samples);
        tools.dechirper.transform(&tools.samples, Slope::Up);
        let peak = tools.dechirper.peak();
        let noise = tools.dechirper.noise(peak.bin);
        let (bits, reduced) = self.bits(settings);
        let start = self.symbol * MAX_BITS;
        tools.demapper.llrs(
            tools.dechirper.energies(),
            Statistics {
                amplitude: self.statistics.amplitude,
                noise,
            },
            reduced,
            &mut tools.llrs[start..start + bits],
        );
        self.keep_tail(tools);
        self.timing.advance();
        if peak.energy > TRACK_RATIO * noise {
            let fraction = tools.dechirper.fraction(peak.bin);
            self.cfo_bins += CFO_GAIN * fraction;
            let chips = Self::chips(settings);
            let split = (chips - peak.bin) % chips;
            let margin = chips / WRAP_MARGIN;
            if (margin..chips - margin).contains(&split) {
                let tone = peak.bin as f64 + fraction;
                let late = tools.dechirper.lateness(&tools.samples, tone, split);
                self.timing.observe(late);
            }
        }
    }

    fn decode_block(
        &mut self,
        llrs: &[f32],
        first_symbol: usize,
        rows: usize,
        parity_bits: u8,
        nibbles: &mut Vec<u8>,
    ) {
        let columns = codeword_len(parity_bits);
        let mut codeword = [0.0f32; 8];
        for row in 0..rows {
            for (column, llr) in codeword[..columns].iter_mut().enumerate() {
                let symbol = first_symbol + column;
                *llr = llrs[symbol * MAX_BITS + diagonal(row, column, rows)];
            }
            let decision = decode_nibble_soft(&codeword[..columns], parity_bits);
            self.corrected += u32::from(decision.corrected);
            nibbles.push(decision.nibble);
        }
    }

    fn header_nibbles(&mut self, settings: &Settings, llrs: &[f32], nibbles: &mut Vec<u8>) {
        let rows = usize::from(settings.spreading_factor) - 2;
        nibbles.clear();
        self.decode_block(llrs, 0, rows, HEADER_PARITY_BITS, nibbles);
    }

    fn read_header(&mut self, settings: &Settings, tools: &mut Tools) -> Option<Plan> {
        let mut nibbles = std::mem::take(&mut tools.nibbles);
        self.header_nibbles(settings, &tools.llrs, &mut nibbles);
        let header = Header::parse(&nibbles);
        tools.nibbles = nibbles;
        let header = header?;
        let shape = Shape {
            spreading_factor: settings.spreading_factor,
            coding_rate: header.coding_rate,
            low_data_rate: self.low_data_rate,
        };
        Some(Plan {
            header,
            shape,
            total: shape.symbols_for(HEADER_NIBBLES + header.payload_nibbles()),
        })
    }

    fn nibbles(&mut self, settings: &Settings, tools: &mut Tools, plan: Plan) {
        self.corrected = 0;
        let mut nibbles = std::mem::take(&mut tools.nibbles);
        self.header_nibbles(settings, &tools.llrs, &mut nibbles);
        let parity = plan.shape.coding_rate.parity_bits();
        let mut symbol = HEADER_SYMBOLS;
        while symbol + plan.shape.columns() <= plan.total {
            self.decode_block(&tools.llrs, symbol, plan.shape.rows(), parity, &mut nibbles);
            symbol += plan.shape.columns();
        }
        tools.nibbles = nibbles;
    }

    fn finish(&mut self, settings: &Settings, tools: &mut Tools, plan: Plan) -> Finished {
        self.nibbles(settings, tools, plan);
        let mut payload = std::mem::take(&mut tools.payload);
        let integrity = self.read_payload(settings, tools, plan, &mut payload);
        let reported = if self.reports(integrity) {
            payload.clone()
        } else {
            Vec::new()
        };
        tools.payload = payload;
        let frame = self.frame(settings, plan.header.coding_rate, integrity, reported);
        self.finished(settings, frame)
    }

    /// Dewhitens the decoded nibbles into `payload` and checks it.
    fn read_payload(
        &self,
        settings: &Settings,
        tools: &Tools,
        plan: Plan,
        payload: &mut Vec<u8>,
    ) -> LoraIntegrity {
        let decoded = &tools.nibbles;
        let skip = if settings.implicit_header.is_none() {
            HEADER_NIBBLES.min(decoded.len())
        } else {
            0
        };
        let nibbles = &decoded[skip..];
        let length = usize::from(plan.header.length);
        dewhiten(nibbles, length, payload);
        if !plan.header.crc {
            LoraIntegrity::NoCrc
        } else if received_crc(nibbles, length) == Some(payload_crc(payload))
            && self.tail_holds(settings, tools, plan, decoded)
        {
            LoraIntegrity::CrcOk
        } else {
            LoraIntegrity::CrcFailed
        }
    }

    fn tail_start(plan: Plan) -> Option<usize> {
        (plan.total > HEADER_SYMBOLS).then(|| plan.total - plan.shape.columns())
    }

    fn keep_tail(&self, tools: &mut Tools) {
        let Some(start) = self.plan.and_then(Self::tail_start) else {
            return;
        };
        let Some(column) = self.symbol.checked_sub(start) else {
            return;
        };
        let energies = tools.dechirper.energies();
        let chips = energies.len();
        if let Some(slot) = tools.tail.get_mut(column * chips..(column + 1) * chips) {
            slot.copy_from_slice(energies);
        }
    }

    /// Whether the last block, encoded again from what was decoded, lands on symbols that hold
    /// signal energy. The CRC only XORs the last two payload bytes into itself and they share
    /// this block with it, so two symbol errors here pass the CRC far more often than 1 in 65536.
    fn tail_holds(&self, settings: &Settings, tools: &Tools, plan: Plan, decoded: &[u8]) -> bool {
        let rows = plan.shape.rows();
        let columns = plan.shape.columns();
        let (Some(_), Some(first)) = (Self::tail_start(plan), decoded.len().checked_sub(rows))
        else {
            return true;
        };
        let parity = plan.shape.coding_rate.parity_bits();
        let mut codewords = [0u8; MAX_BITS];
        for (codeword, &nibble) in codewords.iter_mut().zip(&decoded[first..]) {
            *codeword = encode_nibble(nibble, parity);
        }
        let chips = Self::chips(settings);
        let floor = ABSENT_SHARE * self.statistics.amplitude * self.statistics.amplitude;
        let reduced = plan.shape.low_data_rate;
        let absent = (0..columns)
            .filter(|&column| {
                let bin = usize::from(block_symbol(
                    &codewords[..rows],
                    columns,
                    column,
                    reduced,
                    settings.spreading_factor,
                ));
                let energies = &tools.tail[column * chips..(column + 1) * chips];
                let reach = usize::from(reduced);
                let energy = (bin + chips - reach..=bin + chips + reach)
                    .map(|k| energies[k % chips])
                    .fold(0.0, f32::max);
                energy < floor
            })
            .count();
        absent < ABSENT_LIMIT
    }

    fn failed(&self, settings: &Settings) -> Finished {
        let frame = self.frame(
            settings,
            LoraCodingRate::default(),
            LoraIntegrity::HeaderFailed,
            Vec::new(),
        );
        self.finished(settings, frame)
    }

    fn frame(
        &self,
        settings: &Settings,
        coding_rate: LoraCodingRate,
        integrity: LoraIntegrity,
        payload: Vec<u8>,
    ) -> Frame {
        let n = Self::chips(settings) as f64;
        let sign = if settings.inverted { -1.0 } else { 1.0 };
        Frame {
            spreading_factor: settings.spreading_factor,
            coding_rate,
            sync_word: self.sync_word,
            implicit_header: settings.implicit_header.is_some(),
            low_data_rate: self.low_data_rate,
            inverted_iq: settings.inverted,
            integrity,
            fec_corrected: self.corrected,
            snr_db: self.snr_db,
            frequency_error_hz: (sign * self.cfo_bins * settings.bandwidth_hz / n) as f32,
            payload,
        }
    }

    fn finished(&self, settings: &Settings, frame: Frame) -> Finished {
        let n = Self::chips(settings) as f64;
        let end = self.origin + self.symbol as f64 * n + self.timing.offset;
        Finished {
            frame,
            resume_chip: end.max(0.0).ceil() as u64,
        }
    }
}
