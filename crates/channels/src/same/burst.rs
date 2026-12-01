use crate::same;
use crate::same::SAME_BURSTS;
use crate::same::SameMessage;
use sdrmm_decoder::Tally;
use sdrmm_dsp::SyncDetector;

use super::RATE;

pub(crate) const PREAMBLE_BYTE: u8 = 0xAB;
#[cfg(any(test, feature = "synth"))]
pub(crate) const PREAMBLE_BYTES: usize = 16;
const SYNC_BYTES: u32 = 4;
const SYNC_TOLERANCE: u32 = 2;
/// How long a header alone waits for its repeat before it counts as rejected.
pub(crate) const WINDOW_S: u64 = 20;
const WINDOW_SAMPLES: u64 = WINDOW_S * RATE as u64;
const MIN_COPIES: usize = 2;

const fn preamble_word(bytes: u32) -> u64 {
    let mut word = 0;
    let mut bit = 0;
    while bit < bytes * 8 {
        word = (word << 1) | ((PREAMBLE_BYTE >> (bit % 8)) & 1) as u64;
        bit += 1;
    }
    word
}

const HEADER_START: [u8; 2] = *b"ZN";
const MAX_BITS: usize = same::MAX_HEADER_LEN * 8;
/// Settled headers remembered at once; the oldest goes when another comes.
const MAX_SETTLED: usize = 32;

/// A burst's header as heard: one soft value a bit, sent first first and positive for a one,
/// and its text when the bits alone already read as a header.
#[derive(Clone, Copy)]
pub(crate) struct Burst<'a> {
    pub(crate) soft: &'a [f32],
    pub(crate) text: Option<&'a str>,
}

enum Step {
    More,
    Abandon,
    Done,
}

/// The header being collected, in room held from the start.
struct Collect {
    byte: [f32; 8],
    index: usize,
    started: bool,
    soft: Vec<f32>,
    text: String,
    /// Every byte so far reads as header text.
    reads: bool,
}

impl Collect {
    fn new() -> Self {
        Self {
            byte: [0.0; 8],
            index: 0,
            started: false,
            soft: Vec::with_capacity(MAX_BITS),
            text: String::with_capacity(same::MAX_HEADER_LEN),
            reads: false,
        }
    }

    fn begin(&mut self) {
        self.index = 0;
        self.started = false;
        self.soft.clear();
        self.text.clear();
        self.reads = false;
    }

    fn push(&mut self, soft: f32) -> Step {
        self.byte[self.index] = soft;
        self.index += 1;
        if self.index < 8 {
            return Step::More;
        }
        self.index = 0;
        let byte = hard_byte(&self.byte);
        if !self.started {
            if HEADER_START.iter().any(|&start| near(byte, start, 1)) {
                self.started = true;
                self.reads = true;
            } else if !near(byte, PREAMBLE_BYTE, SYNC_TOLERANCE) {
                return Step::Abandon;
            } else {
                return Step::More;
            }
        }
        self.soft.extend_from_slice(&self.byte);
        if self.reads {
            if carries(byte, self.text.is_empty()) {
                self.text.push(char::from(byte));
            } else {
                self.reads = false;
            }
        }
        if self.reads && same::is_whole(&self.text) {
            return Step::Done;
        }
        if self.soft.len() >= MAX_BITS {
            self.reads = false;
            return Step::Done;
        }
        Step::More
    }

    fn burst(&self) -> Burst<'_> {
        Burst {
            soft: &self.soft,
            text: self.reads.then_some(self.text.as_str()),
        }
    }
}

pub(crate) struct Framer {
    sync: SyncDetector,
    collect: Collect,
    /// The header a new sync cut short, kept while it is handed out.
    cut: Collect,
    collecting: bool,
}

impl Default for Framer {
    fn default() -> Self {
        Self {
            sync: SyncDetector::new(preamble_word(SYNC_BYTES), SYNC_BYTES * 8, SYNC_TOLERANCE),
            collect: Collect::new(),
            cut: Collect::new(),
            collecting: false,
        }
    }
}

impl Framer {
    /// Takes one soft bit, positive for a one.
    pub(crate) fn push(&mut self, soft: f32) -> Option<Burst<'_>> {
        if self.sync.push(soft > 0.0) {
            let started = self.collecting && self.collect.started;
            self.collecting = true;
            std::mem::swap(&mut self.collect, &mut self.cut);
            self.collect.begin();
            self.cut.reads = false;
            return started.then(|| self.cut.burst());
        }
        if !self.collecting {
            return None;
        }
        match self.collect.push(soft) {
            Step::More => None,
            Step::Abandon => {
                self.collecting = false;
                None
            }
            Step::Done => {
                self.collecting = false;
                Some(self.collect.burst())
            }
        }
    }
}

fn hard_byte(bits: &[f32; 8]) -> u8 {
    (0..8).fold(0, |byte, bit| byte | u8::from(bits[bit] > 0.0) << bit)
}

fn near(byte: u8, to: u8, tolerance: u32) -> bool {
    (byte ^ to).count_ones() <= tolerance
}

fn carries(byte: u8, first: bool) -> bool {
    if first {
        HEADER_START.contains(&byte)
    } else {
        byte.is_ascii_graphic() || byte == b' '
    }
}

/// A header's text held in place: ASCII, no longer than a header may be.
#[derive(Clone, Copy, Debug)]
struct Text {
    bytes: [u8; same::MAX_HEADER_LEN],
    len: usize,
}

impl Text {
    const EMPTY: Self = Self {
        bytes: [0; same::MAX_HEADER_LEN],
        len: 0,
    };

    /// None for text longer than a header.
    fn of(text: &str) -> Option<Self> {
        let mut held = Self::EMPTY;
        held.bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        held.len = text.len();
        Some(held)
    }

    /// None once a header's length is full.
    fn push(&mut self, byte: u8) -> Option<()> {
        *self.bytes.get_mut(self.len)? = byte;
        self.len += 1;
        Some(())
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

/// The header the soft bits read as, byte by byte until it parses.
fn read(soft: &[f32]) -> Option<Text> {
    let mut text = Text::EMPTY;
    for bits in soft.as_chunks::<8>().0 {
        let byte = hard_byte(bits);
        if !carries(byte, text.len == 0) {
            return None;
        }
        text.push(byte)?;
        if same::is_whole(text.as_str()) {
            return Some(text);
        }
    }
    None
}

/// The bursts' soft bits summed place by place into `sum`, a short burst adding nothing past
/// its end.
fn combine<'a>(bursts: impl Iterator<Item = &'a [f32]> + Clone, sum: &mut Vec<f32>) {
    let len = bursts.clone().map(<[f32]>::len).max().unwrap_or(0);
    sum.clear();
    sum.resize(len, 0.0);
    for soft in bursts {
        for (total, value) in sum.iter_mut().zip(soft) {
            *total += value;
        }
    }
}

/// A burst kept in place until its header settles.
struct Seen {
    at: u64,
    soft: [f32; MAX_BITS],
    bits: usize,
    text: Option<Text>,
}

impl Seen {
    fn of(at: u64, burst: Burst<'_>) -> Self {
        let mut soft = [0.0; MAX_BITS];
        let bits = burst.soft.len().min(MAX_BITS);
        soft[..bits].copy_from_slice(&burst.soft[..bits]);
        Self {
            at,
            soft,
            bits,
            text: burst.text.and_then(Text::of),
        }
    }

    fn soft(&self) -> &[f32] {
        &self.soft[..self.bits]
    }
}

struct Settled {
    at: u64,
    text: Text,
}

pub(crate) struct Bursts {
    seen: Vec<Seen>,
    settled: Vec<Settled>,
    sum: Vec<f32>,
    ready: Vec<SameMessage>,
    pub(crate) lost: Tally,
}

/// Holds room for a header's three bursts and the headers settled in one window.
impl Default for Bursts {
    fn default() -> Self {
        Self {
            seen: Vec::with_capacity(usize::from(SAME_BURSTS)),
            settled: Vec::with_capacity(MAX_SETTLED),
            sum: Vec::with_capacity(MAX_BITS),
            ready: Vec::new(),
            lost: Tally::default(),
        }
    }
}

impl Bursts {
    pub(crate) fn received(&mut self, at: u64, burst: Burst<'_>) {
        self.expire(at);
        let settled = |text: &str| self.settled.iter().any(|seen| seen.text.as_str() == text);
        if burst.text.is_some_and(settled) {
            return;
        }
        self.seen.push(Seen::of(at, burst));
        self.settle(at);
    }

    /// Forgets bursts older than the window; one that read as a header alone counts as rejected.
    pub(crate) fn expire(&mut self, at: u64) {
        let stale = |at_seen: u64| at.saturating_sub(at_seen) > WINDOW_SAMPLES;
        self.lost.reject(
            self.seen
                .iter()
                .filter(|seen| stale(seen.at) && seen.text.is_some())
                .count() as u32,
        );
        self.seen.retain(|seen| !stale(seen.at));
        self.settled.retain(|seen| !stale(seen.at));
    }

    pub(crate) fn take(&mut self) -> Vec<SameMessage> {
        std::mem::take(&mut self.ready)
    }

    /// Two bursts that read the same settle the header; otherwise all three bursts' soft bits
    /// are summed and read once.
    fn settle(&mut self, at: u64) {
        if let Some(text) = self.seen.last().and_then(|seen| seen.text) {
            let copies = self
                .seen
                .iter()
                .filter(|seen| seen.text.as_ref() == Some(&text))
                .count();
            if copies >= MIN_COPIES {
                self.emit(at, &text, copies);
                return;
            }
        }
        if self.seen.len() < usize::from(SAME_BURSTS) {
            return;
        }
        combine(self.seen.iter().map(Seen::soft), &mut self.sum);
        self.seen.clear();
        match read(&self.sum) {
            Some(text) => self.emit(at, &text, usize::from(SAME_BURSTS)),
            None => self.lost.reject(1),
        }
    }

    fn emit(&mut self, at: u64, text: &Text, copies: usize) {
        let Some(body) = same::parse(text.as_str()) else {
            self.lost.reject(1);
            return;
        };
        self.seen.retain(|seen| seen.text.as_ref() != Some(text));
        self.ready.push(SameMessage {
            body,
            copies: u8::try_from(copies).unwrap_or(SAME_BURSTS),
            raw: text.as_str().to_owned(),
        });
        if self.settled.len() == MAX_SETTLED {
            self.settled.remove(0);
        }
        self.settled.push(Settled { at, text: *text });
    }
}

#[cfg(test)]
mod tests;
