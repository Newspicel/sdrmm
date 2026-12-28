//! The inner and outer decoder of DVB-T, worked beside the demodulator.

use sdrmm_decoder::offload::{Offload, Work};
use sdrmm_dsp::Soft;
use sdrmm_modem::dvb::{
    PACKET, PunctureRate,
    dvbs::{DvbsDecoder, DvbsMetrics},
};

/// The soft bits of the largest symbol: 8K carriers of 64-QAM.
pub const SYMBOL_BITS: usize = 6048 * 6;
/// Symbols that may wait for the decoder: some 8 ms of 8K ones.
const SYMBOLS: usize = 8;
/// Packets one symbol hands out at most: those held back while aligning, then its own.
const SYMBOL_PACKETS: usize = 64;

struct Symbol {
    soft: Vec<Soft>,
    rate: PunctureRate,
    /// The stream before this symbol broke off.
    fresh: bool,
    stream: u32,
    packets: Vec<[u8; PACKET]>,
    metrics: DvbsMetrics,
    running: bool,
}

impl Symbol {
    fn new() -> Self {
        Self {
            soft: Vec::with_capacity(SYMBOL_BITS),
            rate: PunctureRate::Half,
            fresh: false,
            stream: 0,
            packets: Vec::with_capacity(SYMBOL_PACKETS),
            metrics: DvbsMetrics::default(),
            running: false,
        }
    }
}

struct Decode(DvbsDecoder);

impl Work for Decode {
    type Slot = Symbol;

    fn run(&mut self, symbol: &mut Symbol) {
        if symbol.fresh {
            self.0.reset();
        }
        symbol.packets.clear();
        self.0
            .push_soft(&symbol.soft, symbol.rate, &mut symbol.packets);
        symbol.metrics = self.0.metrics();
        symbol.running = self.0.running();
    }
}

/// What the results so far say of the stream now received.
#[derive(Default)]
struct Seen {
    stream: u32,
    broken: bool,
    lost: u32,
    metrics: DvbsMetrics,
    running: bool,
}

impl Seen {
    fn take(&mut self, symbol: Option<&mut Symbol>, packets: &mut Vec<[u8; PACKET]>) {
        let Some(symbol) = symbol else {
            self.lost = self.lost.saturating_add(1);
            self.running = false;
            self.broken = true;
            return;
        };
        packets.extend_from_slice(&symbol.packets);
        if symbol.stream == self.stream {
            self.metrics = symbol.metrics;
            self.running = symbol.running;
        }
    }
}

pub struct Fec {
    line: Offload<Decode>,
    seen: Seen,
}

impl Fec {
    pub fn new(beside: bool) -> Self {
        let decoder = DvbsDecoder::new(None, 1_000_000.0).holding_soft(SYMBOL_BITS);
        Self {
            line: Offload::new("dvbt-fec", beside, Decode(decoder), SYMBOLS, Symbol::new),
            seen: Seen::default(),
        }
    }

    /// Takes the soft bits `fill` writes as the stream's next symbol.
    pub fn push(
        &mut self,
        rate: PunctureRate,
        fill: impl FnOnce(&mut Vec<Soft>),
        packets: &mut Vec<[u8; PACKET]>,
    ) {
        let seen = &mut self.seen;
        let (fresh, stream) = (std::mem::take(&mut seen.broken), seen.stream);
        self.line.submit(
            |symbol| {
                fill(&mut symbol.soft);
                symbol.rate = rate;
                symbol.fresh = fresh;
                symbol.stream = stream;
            },
            |symbol| seen.take(symbol, packets),
        );
    }

    /// Hands out what is decoded by now.
    pub fn collect(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.line.collect(|symbol| self.seen.take(symbol, packets));
    }

    /// Hands out the rest, as the input ends.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.line.finish(|symbol| self.seen.take(symbol, packets));
    }

    /// Breaks the stream off here. Symbols already taken still decode.
    pub fn reset(&mut self) {
        self.seen.stream = self.seen.stream.wrapping_add(1);
        self.seen.broken = true;
        self.seen.metrics = DvbsMetrics::default();
        self.seen.running = false;
    }

    /// Breaks the stream off and forgets the symbols still being decoded.
    pub fn restart(&mut self) {
        self.reset();
        self.line.discard();
    }

    pub const fn metrics(&self) -> DvbsMetrics {
        self.seen.metrics
    }

    pub const fn running(&self) -> bool {
        self.seen.running
    }

    /// Symbols the decoder failed on, for a fault of its own.
    pub const fn lost(&self) -> u32 {
        self.seen.lost
    }
}
