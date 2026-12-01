use num_complex::Complex;
use sdrmm_dsp::fast_arg;

use super::carrier::{
    COARSE_SYMBOLS, CoarseFrequency, POWER_BLOCK, anchored_drift, follow, known_reach, phase_at,
    power_order, power_phases, power_sums, quartic_reach, quartic_weight, track_power,
};
#[cfg(any(test, feature = "synth"))]
use super::frame::{interleave, modulate};
use super::{
    bb::{BaseBandFrame, StreamKind},
    bch::Bch,
    fec::Scratch,
    frame::{Constellation, ModCod, Modulation, deinterleave},
    gse::{Gse, GseMetrics, GsePdu},
    ldpc::{Code, Frame, Rate},
    level::Level,
    pl::{self, Scrambler, Signalling},
    superframe::{
        Burst, Container, Content, Identity, Settings, Unit,
        coding::{self, Coding},
    },
    vlsnr::{self, Carrier, Glimpse, HeaderSearch, Opening, Piece, VlMode, VlSet, VlSnrCodec},
    xfec::Xfec,
};
#[cfg(any(test, feature = "synth"))]
use sdrmm_modem::dvb::bb::TransportWriter;
use sdrmm_modem::dvb::{
    PACKET,
    bb::{Transport, Unbounded},
};

const LOCK_COHERENCE: f32 = 0.75;
const FLYWHEEL_COHERENCE: f32 = 0.3;
/// The least a start of frame fits before the whole header is matched. Noise passes one
/// position in sixty, a header 3 dB under the noise four times in five.
const FAINT_START: f32 = 0.4;
/// The least a whole header fits to open a frame no flywheel expects. A header 3 dB under
/// the noise fits 0.58, noise about 0.3.
const FAINT_HEADER: f32 = 0.5;
/// The least the header after a faint frame fits to confirm it.
const FOLLOWING_HEADER: f32 = 0.4;
/// The least the header one frame before the first found fits for its frame to be read
/// too, and the header one frame on for its frame to be surveyed with this one. Noise fits
/// one known header that well three times in ten thousand.
const PRECEDING_HEADER: f32 = 0.3;
/// Faint headers kept until the header after their frame confirms one.
const CANDIDATES: usize = 8;
/// The noise power, against a signal of one, past which a frame's pilots alone carry its
/// phase: 3 dB, under which a fourth power over a block no longer holds a QPSK carrier.
const FAINT_NOISE: f32 = 0.5;
const FLYWHEEL_SLACK: usize = 2;
/// Where the phase of a PLHEADER is read: its middle, counted from its first symbol.
const HEADER_MIDDLE: f32 = (pl::HEADER - 1) as f32 / 2.0;
/// Symbols from there to the frame's first.
const HEADER_LEAD: f32 = pl::HEADER as f32 - HEADER_MIDDLE;
/// Positions past a VL-SNR header candidate searched for a better fit.
const PEAK_SLACK: usize = 2;
/// The most the turn a faint frame's known symbols share is off what was taken out before
/// they were summed, in radians a symbol: under half a turn from one pilot block to the next.
const WIDEST_DRIFT: f32 = 2e-3;
/// The same for the fourth power of a frame without pilots, whose turn a transform took out.
const WIDEST_QUARTIC_DRIFT: f32 = 4e-4;
const FLYWHEEL_LOCKED: u32 = 2;
/// The most frames a gap in the stream is counted lost; past it the carrier was gone.
const MAX_SKIPPED_FRAMES: usize = 4;
const SETTLE_GAIN: f32 = 0.3;
const TRACK_GAIN: f32 = 0.02;
const ACQUIRE_GAIN: f32 = 1.0;
const RESIDUAL_GAIN: f32 = 0.5;
const TAP_CAPACITY: usize = 8_192;
/// Transport packets a block of symbols may complete: those of the frames it may end.
const PACKETS_A_BLOCK: usize = 256;
/// Datagrams a block of symbols usually completes; more make the list grow.
const PDUS_A_BLOCK: usize = 64;
const QUALITY_GAIN: f32 = 0.1;
const MAX_SNR_DB: f32 = 40.0;
const MIN_SNR_DB: f32 = -20.0;
/// Derotation steps a phasor from symbol to symbol and starts it afresh this often, so rounding
/// cannot pile up over a long frame.
const TURN_RESEED: usize = 1_024;
/// Slots of the longest frame, and the symbols kept waiting before the oldest are let go.
const LONGEST_SLOTS: usize = 360;
const PENDING_MOST: usize = 4 * (pl::HEADER + LONGEST_SLOTS * pl::SLOT);

#[derive(Clone, Copy, Debug, Default)]
pub struct Dvbs2Metrics {
    pub frames_ok: u32,
    pub frames_bad: u32,
    pub frames_skipped: u32,
    pub transport_errors: u32,
    pub corrected_bits: u32,
    pub iterations: u32,
    pub gse: GseMetrics,
}

#[derive(Clone, Debug, Default)]
pub struct Dvbs2Output {
    pub packets: Vec<[u8; PACKET]>,
    pub pdus: Vec<GsePdu>,
}

impl Dvbs2Output {
    /// With room for the packets one block of symbols completes.
    #[must_use]
    pub fn holding() -> Self {
        Self {
            packets: Vec::with_capacity(PACKETS_A_BLOCK),
            pdus: Vec::with_capacity(PDUS_A_BLOCK),
        }
    }

    pub fn clear(&mut self) {
        self.packets.clear();
        self.pdus.clear();
    }
}

/// The kind of frame the scope's points came from; a new kind starts a fresh cloud.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tapped {
    Plain(ModCod),
    VeryLow(VlMode),
    Burst(Coding),
}

struct Tap {
    every: usize,
    points: Vec<Complex<f32>>,
    source: Option<Tapped>,
    carrier: Carrier,
    bpsk: Constellation,
}

impl Tap {
    fn new() -> Self {
        Self {
            every: 0,
            points: Vec::with_capacity(TAP_CAPACITY),
            source: None,
            carrier: Carrier::Qpsk,
            bpsk: vlsnr::bpsk_decisions(),
        }
    }

    fn forget(&mut self) {
        self.source = None;
        self.points.clear();
    }

    fn keep(&mut self, source: Tapped, carrier: Carrier, payload: &[Complex<f32>]) {
        if self.source != Some(source) {
            self.source = Some(source);
            self.points.clear();
        }
        self.carrier = carrier;
        if self.every > 0 {
            carrier.decisions(payload, self.every, &mut self.points);
        }
    }
}

/// Makes `current` the codec `wanted` picks: kept as it is, taken back from `kept`, or built
/// where [`Dvbs2Decoder::hold`] did not build it ahead. The one it replaces is kept.
fn reuse<T>(
    current: &mut Option<T>,
    kept: &mut Vec<T>,
    wanted: impl Fn(&T) -> bool,
    build: impl FnOnce() -> Option<T>,
) {
    if current.as_ref().is_some_and(&wanted) {
        return;
    }
    let found = kept
        .iter()
        .position(&wanted)
        .map(|index| kept.swap_remove(index))
        .or_else(build);
    if let Some(previous) = std::mem::replace(current, found) {
        kept.push(previous);
    }
}

/// Builds into `kept` each codec of `keys` that neither it nor `current` holds yet, with room
/// for `current` to join them.
fn build_ahead<T, K: Copy>(
    current: Option<&T>,
    kept: &mut Vec<T>,
    keys: impl IntoIterator<Item = K>,
    is: impl Fn(&T, K) -> bool,
    build: impl Fn(K) -> Option<T>,
) {
    for key in keys {
        let held =
            current.is_some_and(|codec| is(codec, key)) || kept.iter().any(|codec| is(codec, key));
        if !held && let Some(codec) = build(key) {
            kept.push(codec);
        }
    }
    kept.reserve(1);
}

fn message_bits(modcod: ModCod, short: bool) -> usize {
    let information = modcod.rate.information(Frame::of(short));
    information.saturating_sub(modcod.correct(short) * if short { 14 } else { 16 })
}

pub struct Codec {
    pub modcod: ModCod,
    pub short: bool,
    pub ldpc: Code,
    pub bch: Bch,
    pub baseband: BaseBandFrame,
    pub constellation: Constellation,
}

impl Codec {
    #[must_use]
    pub fn new(modcod: ModCod, short: bool) -> Option<Self> {
        let extended = super::s2x::mode(modcod.index);
        if extended.is_some_and(|mode| mode.short != short) {
            return None;
        }
        let message = message_bits(modcod, short);
        if message == 0 {
            return None;
        }
        Some(Self {
            modcod,
            short,
            ldpc: Code::new(modcod.rate, Frame::of(short))?,
            bch: Bch::new(Frame::of(short), modcod.correct(short), message),
            baseband: BaseBandFrame::new(message),
            constellation: extended.map_or_else(
                || Constellation::new(modcod.modulation, modcod.rate),
                super::s2x::Mode::constellation,
            ),
        })
    }

    #[cfg(any(test, feature = "synth"))]
    #[must_use]
    pub const fn signalling(&self, pilots: bool) -> Signalling {
        Signalling {
            modcod: self.modcod.index,
            short: self.short,
            pilots,
        }
    }
}

#[cfg(any(test, feature = "synth"))]
pub struct Dvbs2Encoder {
    codec: Codec,
    pilots: bool,
    carry: u8,
    scrambler: Scrambler,
    coded: Vec<bool>,
    payload: Vec<Complex<f32>>,
    frame: Vec<Complex<f32>>,
}

#[cfg(any(test, feature = "synth"))]
impl Dvbs2Encoder {
    #[must_use]
    pub fn new(modcod: ModCod, short: bool, pilots: bool) -> Option<Self> {
        Some(Self {
            codec: Codec::new(modcod, short)?,
            pilots,
            carry: 0x47,
            scrambler: Scrambler::new(),
            coded: Vec::new(),
            payload: Vec::new(),
            frame: Vec::new(),
        })
    }

    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.codec.baseband.capacity()
    }

    #[must_use]
    pub const fn field_bytes(&self) -> usize {
        self.codec.baseband.field_bytes()
    }

    pub fn frame(&mut self, packets: &[[u8; PACKET]], out: &mut Vec<Complex<f32>>) -> bool {
        let Some(baseband) = self.codec.baseband.build(packets, &mut self.carry) else {
            return false;
        };
        self.emit(&baseband, out)
    }

    pub fn generic(&mut self, field: &[u8], isi: Option<u8>, out: &mut Vec<Complex<f32>>) -> bool {
        let Some(baseband) = self.codec.baseband.encapsulate(field, isi) else {
            return false;
        };
        self.emit(&baseband, out)
    }

    /// [`Self::generic`] with the frame marked high efficiency mode.
    pub fn generic_high_efficiency(
        &mut self,
        field: &[u8],
        isi: Option<u8>,
        out: &mut Vec<Complex<f32>>,
    ) -> bool {
        self.codec
            .baseband
            .encapsulate_high_efficiency(field, isi)
            .is_some_and(|baseband| self.emit(&baseband, out))
    }

    /// Sends the next frame of the transport stream `writer` holds, in the framing it was
    /// built for: normal or high efficiency mode, with null packets deleted, clocks or a
    /// stream identifier. False when `writer` cannot fill a frame and `flush` is not set.
    pub fn transport(
        &mut self,
        writer: &mut TransportWriter,
        flush: bool,
        out: &mut Vec<Complex<f32>>,
    ) -> bool {
        writer
            .frame(&self.codec.baseband, flush)
            .is_some_and(|baseband| self.emit(&baseband, out))
    }

    /// Whether `writer` holds enough to fill this encoder's next frame.
    #[must_use]
    pub fn fills(&self, writer: &TransportWriter) -> bool {
        writer.fills(&self.codec.baseband)
    }

    /// Sends a dummy PLFRAME, as a transmitter does when its stream runs short.
    pub fn dummy(&mut self, out: &mut Vec<Complex<f32>>) {
        let signalling = Signalling {
            modcod: 0,
            short: false,
            pilots: false,
        };
        pl::header(signalling, out);
        self.frame.clear();
        self.frame
            .resize(pl::DUMMY_FRAME - pl::HEADER, pl::pilot_symbol());
        self.scrambler.reset();
        self.scrambler.scramble(&mut self.frame);
        out.extend_from_slice(&self.frame);
    }

    fn emit(&mut self, baseband: &[bool], out: &mut Vec<Complex<f32>>) -> bool {
        let mut protected = Vec::new();
        self.codec.bch.encode(baseband, &mut protected);
        self.coded.clear();
        if self
            .codec
            .ldpc
            .encode(&protected, &mut self.coded)
            .is_none()
        {
            return false;
        }
        let interleaved = super::s2x::mode(self.codec.modcod.index).map_or_else(
            || {
                interleave(
                    &self.coded,
                    self.codec.modcod.modulation,
                    self.codec.modcod.rate,
                )
            },
            |mode| mode.interleave(&self.coded),
        );
        self.payload.clear();
        modulate(&interleaved, &self.codec.constellation, &mut self.payload);
        self.frame.clear();
        let slots = self.codec.modcod.slots(self.codec.short);
        for slot in 0..slots {
            if self.pilots && slot > 0 && slot.is_multiple_of(pl::PILOT_PERIOD) {
                self.frame
                    .extend(std::iter::repeat_n(pl::pilot_symbol(), pl::PILOT_LENGTH));
            }
            let start = slot * pl::SLOT;
            self.frame
                .extend_from_slice(&self.payload[start..start + pl::SLOT]);
        }
        self.scrambler.reset();
        self.scrambler.scramble(&mut self.frame);
        pl::header(self.codec.signalling(self.pilots), out);
        out.extend_from_slice(&self.frame);
        true
    }
}

/// A PLHEADER found in the stream: what it signals and how to turn the frame behind it.
#[derive(Clone, Copy)]
struct Detection {
    signalling: Signalling,
    /// The phase of the header as a whole, where it was read as one.
    reference: Complex<f32>,
    /// `None` when the header was too faint to measure it.
    rotation: Option<f32>,
    /// Opened on a whole header no start of frame vouched for.
    faint: bool,
    /// What a VL-SNR frame opens with, once read.
    opening: Option<Opening>,
    /// The carrier rotation left over the guess that a survey of the frames from this one on
    /// showed, in radians a symbol.
    turn: f32,
}

impl Detection {
    const fn faint(header: pl::HeaderFit) -> Self {
        Self {
            signalling: header.signalling,
            reference: header.reference,
            rotation: None,
            faint: true,
            opening: None,
            turn: 0.0,
        }
    }

    fn very_low(opening: Opening) -> Self {
        Self {
            signalling: opening.mode.set.signalling(),
            reference: opening.reference,
            rotation: Some(opening.rotation),
            faint: false,
            opening: Some(opening),
            turn: 0.0,
        }
    }
}

/// What a survey of an unlocked carrier says of the frame it starts at.
enum Survey {
    /// Read it, the carrier turning this much more than the guess, in radians a symbol.
    Read(f32),
    /// The frames that would show the carrier have not all arrived.
    Wait,
}

/// What became of a header found in the stream.
enum Taken {
    Frame,
    /// Its frame has not all arrived.
    Wait,
    /// It announces nothing this receiver can size.
    Nothing,
}

enum Search {
    Found(usize, Detection),
    /// A candidate whose confirmation needs symbols not yet received.
    Wait,
    Miss,
}

pub struct Dvbs2Decoder {
    transport: Transport,
    #[expect(
        clippy::option_option,
        reason = "None is unselected, Some(None) is a single stream"
    )]
    transport_isi: Option<Option<u8>>,
    container: Option<Container>,
    contained: Vec<Complex<f32>>,
    content: Content,
    codec: Option<Codec>,
    codecs: Vec<Codec>,
    scrambler: Scrambler,
    pending: Vec<Complex<f32>>,
    /// Faint headers not yet confirmed: where in `pending` each starts and what it signals.
    candidates: Vec<(usize, Signalling)>,
    /// A VL-SNR opening found where the flywheel expected it, while its frame still arrives.
    ahead: Option<(usize, Detection)>,
    sums: Vec<(usize, Complex<f32>)>,
    turned: Vec<Complex<f32>>,
    window: Vec<Complex<f32>>,
    frame: Vec<Complex<f32>>,
    payload: Vec<Complex<f32>>,
    anchors: Vec<(usize, f32)>,
    block_phases: Vec<f32>,
    coarse: CoarseFrequency,
    /// The pilot blocks of the longest frame as sent.
    pilots: Vec<Complex<f32>>,
    header_search: HeaderSearch,
    scratch: Scratch,
    /// Whether [`Self::hold`] built the codecs ahead.
    held: bool,
    /// Whether a frame decoded since the carrier was last searched for, so its turn is known.
    tuned: bool,
    /// Whether the stream ends with what is held, so nothing waits for more.
    ending: bool,
    /// The turn a survey added to the guess the frame being read was turned back by.
    turn: f32,
    searched: usize,
    frequency: f32,
    good: u32,
    flywheel: u32,
    /// Symbols the last frame held, 0 before the first: what a gap in the stream is counted in.
    last_span: usize,
    residual: Option<f32>,
    gse: Gse,
    wanted: Option<u8>,
    seen: Vec<u32>,
    very_low: Option<VlSnrCodec>,
    very_lows: Vec<VlSnrCodec>,
    xfec: Option<Xfec>,
    xfecs: Vec<Xfec>,
    burst_mode: Option<(Modulation, Rate)>,
    tap: Tap,
    quality: Option<(f32, f32)>,
    pub metrics: Dvbs2Metrics,
    pub signalling: Option<Signalling>,
    pub stream: Option<StreamKind>,
    pub isi: Option<u8>,
}

impl Dvbs2Decoder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            transport: Transport::new(),
            transport_isi: None,
            container: None,
            contained: Vec::new(),
            content: Content::Plain,
            codec: None,
            codecs: Vec::new(),
            scrambler: Scrambler::new(),
            pending: Vec::new(),
            candidates: Vec::with_capacity(CANDIDATES),
            ahead: None,
            sums: Vec::new(),
            turned: Vec::new(),
            window: Vec::new(),
            frame: Vec::new(),
            payload: Vec::new(),
            anchors: Vec::new(),
            block_phases: Vec::with_capacity(1 << 12),
            coarse: CoarseFrequency::new(),
            pilots: pl::sent_pilots(LONGEST_SLOTS),
            header_search: HeaderSearch::new(),
            scratch: Scratch::new(),
            held: false,
            tuned: false,
            ending: false,
            turn: 0.0,
            searched: 0,
            frequency: 0.0,
            good: 0,
            flywheel: 0,
            last_span: 0,
            residual: None,
            gse: Gse::new(),
            wanted: None,
            seen: vec![0; 256],
            very_low: None,
            very_lows: Vec::new(),
            xfec: None,
            xfecs: Vec::new(),
            burst_mode: None,
            tap: Tap::new(),
            quality: None,
            metrics: Dvbs2Metrics::default(),
            signalling: None,
            stream: None,
            isi: None,
        }
    }

    pub fn select(&mut self, isi: Option<u8>) {
        if self.wanted != isi {
            self.wanted = isi;
            self.transport.reset();
            self.transport_isi = None;
            self.gse.reset();
        }
    }

    pub fn reset(&mut self) {
        self.transport.reset();
        self.transport_isi = None;
        if let Some(container) = &mut self.container {
            container.reset();
        }
        self.content = Content::Plain;
        self.contained.clear();
        self.codecs.extend(self.codec.take());
        self.very_lows.extend(self.very_low.take());
        self.burst_mode = None;
        self.tap.forget();
        self.forget_pending();
        self.frequency = 0.0;
        self.tuned = false;
        self.good = 0;
        self.flywheel = 0;
        self.last_span = 0;
        self.quality = None;
        self.gse.reset();
        self.seen.fill(0);
        self.metrics = Dvbs2Metrics::default();
        self.signalling = None;
        self.stream = None;
        self.isi = None;
    }

    #[must_use]
    pub fn streams(&self) -> Vec<(u8, u32)> {
        self.seen
            .iter()
            .enumerate()
            .filter(|&(_, &frames)| frames > 0)
            .map(|(isi, &frames)| (isi as u8, frames))
            .collect()
    }

    #[must_use]
    pub fn very_low_mode(&self) -> Option<VlMode> {
        self.very_low.as_ref().map(|codec| codec.mode)
    }

    #[must_use]
    pub fn mode(&self) -> Option<(Modulation, Rate)> {
        self.burst_mode.or_else(|| {
            self.codec
                .as_ref()
                .map(|codec| (codec.modcod.modulation, codec.modcod.rate))
        })
    }

    /// Keeps every `every`th payload symbol of each frame for the scope; zero keeps none.
    pub fn tap(&mut self, every: usize) {
        self.tap.every = every;
        self.tap.points.clear();
    }

    /// The decision points kept since the last [`Self::tap`], after carrier recovery.
    #[must_use]
    pub fn points(&self) -> &[Complex<f32>] {
        &self.tap.points
    }

    /// The constellation [`Self::points`] sit on: that of the last frame read, or
    /// [`vlsnr::bpsk_decisions`] for a BPSK carrier.
    #[must_use]
    pub fn constellation(&self) -> Option<&Constellation> {
        let source = self.tap.source?;
        if self.tap.carrier != Carrier::Qpsk {
            return Some(&self.tap.bpsk);
        }
        match source {
            Tapped::Plain(_) => self.codec.as_ref().map(|codec| &codec.constellation),
            Tapped::VeryLow(_) => self.very_low.as_ref().map(VlSnrCodec::constellation),
            Tapped::Burst(_) => self.xfec.as_ref().map(Xfec::constellation),
        }
    }

    #[must_use]
    pub const fn locked(&self) -> bool {
        self.good > 0
    }

    #[must_use]
    pub const fn frequency_error(&self) -> f32 {
        self.frequency
    }

    /// The SNR the known PLHEADER symbols arrive at, smoothed over frames. Unlike a power
    /// coherence it holds for every constellation, since the header is always pi/2-BPSK.
    #[must_use]
    pub fn snr_db(&self) -> Option<f32> {
        self.quality.map(|(signal, error)| {
            (10.0 * (signal.max(f32::MIN_POSITIVE) / error.max(f32::MIN_POSITIVE)).log10())
                .clamp(MIN_SNR_DB, MAX_SNR_DB)
        })
    }

    fn measure(&mut self, signalling: Signalling) {
        let Some((signal, error)) = pl::header_quality(&self.window, signalling) else {
            return;
        };
        self.quality = Some(self.quality.map_or((signal, error), |(kept, noise)| {
            (
                kept + QUALITY_GAIN * (signal - kept),
                noise + QUALITY_GAIN * (error - noise),
            )
        }));
    }

    pub fn superframes(&mut self, enabled: bool) {
        if enabled != self.container.is_some() {
            self.reset();
            self.container = enabled.then(Container::new);
            if enabled && self.held {
                self.build_bursts();
            }
        }
    }

    pub fn configure_superframes(&mut self, settings: Settings) {
        if let Some(container) = &mut self.container {
            container.configure(settings);
        }
    }

    #[must_use]
    pub fn superframe_identity(&self) -> Option<Identity> {
        self.container
            .as_ref()
            .map(Container::identity)
            .filter(|identity| identity.format.is_some())
    }

    #[must_use]
    pub fn superframe_format(&self) -> Option<u8> {
        self.superframe_identity()
            .and_then(|identity| identity.format)
    }

    pub fn push(&mut self, symbols: &[Complex<f32>], out: &mut Dvbs2Output) {
        if self.container.is_none() {
            self.push_plain(symbols, out);
            return;
        }
        if let Some(container) = &mut self.container {
            container.push(symbols);
        }
        let mut contained = std::mem::take(&mut self.contained);
        while let Some(unit) = self
            .container
            .as_mut()
            .and_then(|container| container.next(&mut contained))
        {
            match unit {
                Unit::Symbols(content) => {
                    if matches!(content, Content::Unsupported(_)) && self.content != content {
                        self.metrics.frames_skipped += 1;
                        self.forget_pending();
                    }
                    self.content = content;
                    self.push_plain(&contained, out);
                }
                Unit::Burst(burst) => self.consume_burst(burst, &contained, out),
            }
            let dropped = self.container.as_mut().map_or(0, Container::take_dropped);
            if dropped > 0 {
                self.transport.reset();
                self.metrics.frames_bad += dropped;
            }
        }
        self.contained = contained;
    }

    /// The stream ends with what was pushed. Reads the frames that waited for more to come:
    /// one whose neighbours would have shown its carrier, and one whose faint header the next
    /// header would have confirmed.
    pub fn finish(&mut self, out: &mut Dvbs2Output) {
        self.ending = true;
        loop {
            while self.step(out) {}
            if !self.take_unconfirmed(out) {
                break;
            }
        }
        self.ending = false;
    }

    /// Reads the frame of the first faint header kept whose frame has all arrived, as a
    /// guess. Whether there was one.
    fn take_unconfirmed(&mut self, out: &mut Dvbs2Output) -> bool {
        let whole = |&&(start, signalling): &&(usize, Signalling)| {
            self.span(signalling, self.very_low_set(signalling))
                .is_some_and(|span| start + span <= self.pending.len())
        };
        let Some(&(start, signalling)) = self.candidates.iter().find(whole) else {
            return false;
        };
        self.derotate(start, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
        pl::fit_known(&self.window, signalling).is_some_and(|header| {
            matches!(
                self.take(start, Detection::faint(header), out),
                Taken::Frame
            )
        })
    }

    fn consume_burst(&mut self, burst: Burst, symbols: &[Complex<f32>], out: &mut Dvbs2Output) {
        let coding = burst.coding;
        reuse(
            &mut self.xfec,
            &mut self.xfecs,
            |codec| codec.coding() == coding,
            || Xfec::new(coding),
        );
        let Some(mut codec) = self.xfec.take() else {
            for _ in 0..burst.frames {
                self.fail();
            }
            return;
        };
        self.payload.clear();
        self.payload.extend_from_slice(symbols);
        if !burst.tracked {
            self.track_burst(&codec);
        }
        self.tap
            .keep(Tapped::Burst(burst.coding), codec.carrier(), &self.payload);
        codec.soft(&self.payload, &mut self.scratch);
        for index in 0..burst.frames {
            match codec.decode(index, burst.compact, &mut self.scratch) {
                Some(decoded) => {
                    self.metrics.frames_ok += 1;
                    self.metrics.iterations += decoded.iterations as u32;
                    self.metrics.corrected_bits += decoded.corrected as u32;
                    self.good = self.good.saturating_add(1);
                    self.deliver(out);
                }
                None => self.fail(),
            }
        }
        self.burst_mode = burst.coding.mode();
        self.xfec = Some(codec);
    }

    fn track_burst(&mut self, codec: &Xfec) {
        if codec.carrier() != Carrier::Qpsk {
            return;
        }
        let constellation = codec.constellation();
        match codec
            .coding()
            .mode()
            .and_then(|(modulation, _)| power_order(modulation))
        {
            Some(order) => {
                let reference = constellation.point(0).powi(order);
                track_power(
                    &mut self.payload,
                    order,
                    reference,
                    POWER_BLOCK,
                    &mut self.block_phases,
                );
            }
            None => track_decisions(&mut self.payload, constellation),
        }
    }

    /// Makes room for blocks of up to `symbols` symbols and builds the codec of every mode a
    /// header may announce, so neither the first block nor the first frame of any mode grows
    /// or builds anything where the symbols are read.
    pub fn hold(&mut self, symbols: usize) {
        let longest = pl::frame_symbols(LONGEST_SLOTS, true);
        let known = longest / POWER_BLOCK + 2;
        self.pending.reserve(PENDING_MOST + symbols);
        self.window.reserve(longest);
        self.frame.reserve(longest);
        self.payload.reserve(longest);
        self.sums.reserve(known);
        self.turned.reserve(known);
        self.anchors.reserve(known);
        self.held = true;
        let modes = (1..=u8::MAX)
            .filter_map(ModCod::from_index)
            .flat_map(|modcod| [(modcod, false), (modcod, true)]);
        build_ahead(
            self.codec.as_ref(),
            &mut self.codecs,
            modes,
            |codec, (modcod, short)| codec.modcod == modcod && codec.short == short,
            |(modcod, short)| Codec::new(modcod, short),
        );
        build_ahead(
            self.very_low.as_ref(),
            &mut self.very_lows,
            vlsnr::CATALOGUE,
            |codec, mode| codec.mode == mode,
            VlSnrCodec::new,
        );
        for code in self
            .codecs
            .iter()
            .map(|codec| &codec.ldpc)
            .chain(self.very_lows.iter().map(|codec| &codec.ldpc))
        {
            self.scratch.fit(code);
        }
        if self.container.is_some() {
            self.build_bursts();
        }
    }

    /// Builds the codec of every coding a superframe may signal.
    fn build_bursts(&mut self) {
        build_ahead(
            self.xfec.as_ref(),
            &mut self.xfecs,
            coding::every(),
            |codec, coding| codec.coding() == coding,
            Xfec::new,
        );
        for codec in &self.xfecs {
            self.scratch.fit(codec.code());
        }
    }

    fn forget_pending(&mut self) {
        self.pending.clear();
        self.candidates.clear();
        self.ahead = None;
        self.searched = 0;
    }

    fn push_plain(&mut self, symbols: &[Complex<f32>], out: &mut Dvbs2Output) {
        self.pending.extend_from_slice(symbols);
        while self.step(out) {}
        if self.pending.len() > PENDING_MOST {
            let excess = self.pending.len() - PENDING_MOST / 2;
            self.pending.drain(..excess);
            self.ahead = None;
            self.searched = self.searched.saturating_sub(excess);
            self.candidates.retain_mut(|(at, _)| {
                let kept = *at >= excess;
                *at = at.saturating_sub(excess);
                kept
            });
        }
    }

    fn derotate(&mut self, at: usize, span: usize, rotation: f32, reference: Complex<f32>) {
        self.window.clear();
        self.window.reserve(span);
        let correction = reference.conj() / reference.norm().max(f32::EPSILON);
        let step = Complex::from_polar(1.0, -rotation);
        let mut turn = correction;
        for (index, &symbol) in self.pending[at..at + span].iter().enumerate() {
            if index.is_multiple_of(TURN_RESEED) {
                turn = Complex::from_polar(1.0, -rotation * index as f32) * correction;
            }
            self.window.push(symbol * turn);
            turn *= step;
        }
    }

    fn step(&mut self, out: &mut Dvbs2Output) -> bool {
        if self.searched == 0 && self.expecting() {
            match self.expected_very_low(out) {
                Some(Taken::Frame) => return true,
                Some(Taken::Wait) => return false,
                Some(Taken::Nothing) | None => {}
            }
            if self.pending.len() < FLYWHEEL_SLACK + pl::HEADER {
                return false;
            }
            self.searched = self.align();
        }
        while self.searched + pl::HEADER <= self.pending.len() {
            let at = self.searched;
            let (at, detection) = match self.detect_plain(at) {
                Some(found) => found,
                None => match self.detect_very_low(at) {
                    Search::Found(at, detection) => (at, detection),
                    Search::Wait => return false,
                    Search::Miss => {
                        if at >= FLYWHEEL_SLACK {
                            self.flywheel = 0;
                            self.tuned = false;
                        }
                        self.searched += 1;
                        continue;
                    }
                },
            };
            match self.take(at, detection, out) {
                Taken::Frame => return true,
                Taken::Wait => return false,
                Taken::Nothing => self.searched += 1,
            }
        }
        false
    }

    /// Reads the frame behind a header found at `at` once it has all arrived, and moves the
    /// stream on past it.
    fn take(&mut self, at: usize, detection: Detection, out: &mut Dvbs2Output) -> Taken {
        let signalling = detection.signalling;
        let set = self.very_low_set(signalling);
        let Some(span) = self.span(signalling, set) else {
            return Taken::Nothing;
        };
        if at + span > self.pending.len() {
            return Taken::Wait;
        }
        let plain = set.is_none() && !signalling.is_dummy();
        let (at, mut detection) = if self.flywheel == 0 && plain {
            self.earliest(at, span, detection)
        } else {
            (at, detection)
        };
        if plain && !self.tuned {
            match self.survey(at, span, signalling) {
                Survey::Read(turn) => detection.turn = turn,
                Survey::Wait => return Taken::Wait,
            }
        }
        let detection = self.opened(at, detection, set);
        let rotation = detection
            .opening
            .map(|opening| opening.rotation)
            .or(detection.rotation.filter(|_| detection.turn == 0.0))
            .unwrap_or(detection.turn);
        self.count_skipped(at);
        self.last_span = span;
        if !signalling.is_dummy() {
            self.open_frame(at, span, detection, set, out);
        }
        self.flywheel = self.flywheel.saturating_add(1);
        let gain = if self.good == 0 {
            if self.flywheel > FLYWHEEL_LOCKED {
                SETTLE_GAIN
            } else {
                ACQUIRE_GAIN
            }
        } else if self.residual.is_none() {
            TRACK_GAIN
        } else {
            0.0
        };
        self.frequency += gain * rotation;
        self.pending.drain(..at + span);
        self.candidates.clear();
        self.ahead = None;
        self.searched = 0;
        Taken::Frame
    }

    /// The first of the frames like the one found at `at` that the search passed over. Before
    /// anything is locked a faint header may fall short of the bars the search sets anywhere
    /// in the stream, and still stand out a frame's length before a header that cleared them.
    /// The frame found is read after, where the flywheel then expects it.
    fn earliest(&mut self, at: usize, span: usize, found: Detection) -> (usize, Detection) {
        let (mut at, mut detection) = (at, found);
        while let Some(start) = at.checked_sub(span) {
            self.derotate(start, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
            match pl::fit_known(&self.window, found.signalling)
                .filter(|header| header.coherence >= PRECEDING_HEADER)
            {
                Some(header) => (at, detection) = (start, Detection::faint(header)),
                None => break,
            }
        }
        (at, detection)
    }

    /// The turn of a carrier no frame has decoded on yet, read off a power of the frame at `at`
    /// with its header and pilots and, where that one is too short or too faint to show it
    /// alone, of the frames like it that follow, as one run. A frame that needs its
    /// neighbours waits for them.
    fn survey(&mut self, at: usize, span: usize, signalling: Signalling) -> Survey {
        let surveyed = ModCod::from_index(signalling.modcod)
            .filter(|_| self.content == Content::Plain)
            .and_then(|modcod| Some((modcod, power_order(modcod.modulation)?)));
        let Some((modcod, order)) = surveyed else {
            return Survey::Read(0.0);
        };
        let slots = modcod.slots(signalling.short);
        let mut end = at + span;
        loop {
            let shown = {
                let run = &self.pending[at..end.min(at + COARSE_SYMBOLS)];
                let known = pl::KnownFrames::new(signalling, slots, &self.pilots);
                let known = known.stretches((end - at) / span);
                self.coarse.show(run, order, self.frequency, &known)
            };
            if let Some(shown) = shown {
                return Survey::Read(shown - self.frequency);
            }
            if end - at >= COARSE_SYMBOLS || end + span > PENDING_MOST {
                return Survey::Read(0.0);
            }
            match self.follows(end, span, signalling) {
                Some(true) => end += span,
                Some(false) => return Survey::Read(0.0),
                None => return Survey::Wait,
            }
        }
    }

    /// Whether a frame like the one before it starts at `start` and has all arrived. None
    /// while that cannot be told yet; at the end of a stream what is there is all there is.
    fn follows(&mut self, start: usize, span: usize, signalling: Signalling) -> Option<bool> {
        if start + pl::HEADER > self.pending.len() {
            return self.ending.then_some(false);
        }
        self.derotate(start, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
        if pl::fit_known(&self.window, signalling)
            .is_none_or(|header| header.coherence < PRECEDING_HEADER)
        {
            return Some(false);
        }
        if start + span > self.pending.len() {
            return self.ending.then_some(false);
        }
        Some(true)
    }

    /// The VL-SNR frame the flywheel expects after one, found by its whole opening wherever
    /// within the slack that fits best: far below the noise neither a start of frame nor a
    /// PLHEADER says where it is. None when no such frame is expected or none is there.
    fn expected_very_low(&mut self, out: &mut Dvbs2Output) -> Option<Taken> {
        let expected = self.signalling?;
        self.very_low_set(expected)?;
        if self.ahead.is_none() {
            if self.pending.len() < FLYWHEEL_SLACK + vlsnr::KNOWN {
                return Some(Taken::Wait);
            }
            self.ahead = self.best_opening(0, FLYWHEEL_SLACK);
        }
        let (at, detection) = self.ahead?;
        Some(self.take(at, detection, out))
    }

    /// The opening that fits best at `first` or up to `slack` symbols on.
    fn best_opening(&mut self, first: usize, slack: usize) -> Option<(usize, Detection)> {
        let pilots = self.content == Content::Plain;
        let guess = self.frequency;
        (first..=first + slack)
            .filter_map(|at| {
                let opening = self
                    .header_search
                    .open(self.pending.get(at..)?, guess, pilots)?;
                Some((at, opening))
            })
            .max_by(|a, b| a.1.coherence.total_cmp(&b.1.coherence))
            .map(|(at, opening)| (at, Detection::very_low(opening)))
    }

    /// `detection` with the opening of its frame read, where it is a VL-SNR frame found by
    /// its PLHEADER alone.
    fn opened(&mut self, at: usize, detection: Detection, set: Option<VlSet>) -> Detection {
        if set.is_none() || detection.opening.is_some() {
            return detection;
        }
        let pilots = self.content == Content::Plain;
        Detection {
            opening: self
                .header_search
                .open(&self.pending[at..], self.frequency, pilots),
            ..detection
        }
    }

    /// Whether the flywheel expects the next header within [`FLYWHEEL_SLACK`] of the stream's start.
    fn expecting(&self) -> bool {
        self.flywheel > 0 && self.content == Content::Plain
    }

    /// Where within the flywheel's slack the header fits best, so a header that slipped a symbol
    /// is not read one early from a weaker fit at the first place it was looked for. The whole
    /// header the last frame signalled fits far more surely than its start of frame alone; the
    /// start of frame still counts for a stream whose mode changes from frame to frame.
    fn align(&mut self) -> usize {
        let mut best = (f32::NEG_INFINITY, 0);
        for at in 0..=FLYWHEEL_SLACK {
            self.derotate(at, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
            let start = pl::correlate_sof(&self.window).map_or(0.0, |fit| fit.coherence);
            let whole = self
                .signalling
                .and_then(|expected| pl::fit_known(&self.window, expected))
                .map_or(0.0, |header| header.coherence);
            let fit = start.max(whole);
            if fit > best.0 {
                best = (fit, at);
            }
        }
        best.1
    }

    /// The VL-SNR set a header opens, if any; in a superframe its pilot bit is not sent.
    fn very_low_set(&self, signalling: Signalling) -> Option<VlSet> {
        vlsnr::set_of(if self.content == Content::Extended {
            Signalling {
                pilots: true,
                ..signalling
            }
        } else {
            signalling
        })
    }

    /// A header found by its 26-symbol start of frame, its signalling read off the rest; one
    /// too faint for that goes to [`Self::detect_faint`], and a faint VL-SNR header on to
    /// [`Self::detect_very_low`], which has 900 more symbols to go by.
    fn detect_plain(&mut self, at: usize) -> Option<(usize, Detection)> {
        let guess = self.frequency;
        let fit = self.header_search.start(&self.pending[at..], guess)?;
        let expected = self.expecting() && at <= FLYWHEEL_SLACK;
        let awaited = self.awaited(at);
        if !expected && awaited.is_none() && fit.coherence < FAINT_START {
            return None;
        }
        if let Some(confirmed) = awaited.and_then(|kept| self.confirm(at, kept)) {
            return Some(confirmed);
        }
        let clear = fit.coherence >= LOCK_COHERENCE;
        if clear || (expected && fit.coherence >= FLYWHEEL_COHERENCE) {
            self.derotate(at, pl::HEADER, guess, fit.reference);
            let read = pl::fit_header(&self.window)
                .map(|header| header.signalling)
                .filter(|&read| clear || self.signalling == Some(read));
            if let Some(signalling) = read {
                let rotation = pl::header_rotation(&self.window, signalling).filter(|_| clear);
                let anchor = pl::header_phase(&self.window, signalling).unwrap_or(0.0);
                let detection = Detection {
                    signalling,
                    reference: fit.reference * Complex::from_polar(1.0, anchor),
                    rotation,
                    faint: false,
                    opening: None,
                    turn: 0.0,
                };
                return Some((at, detection));
            }
        }
        self.detect_faint(at, expected)
    }

    /// The faint header whose frame ends where `at` starts, if one is kept.
    fn awaited(&self, at: usize) -> Option<(usize, Signalling)> {
        self.candidates
            .iter()
            .copied()
            .find(|&(start, signalling)| {
                self.span(signalling, self.very_low_set(signalling))
                    .is_some_and(|span| start + span == at)
            })
    }

    /// The header at `at` matched as a whole, turned by the frequency guess alone.
    fn whole_header(&mut self, at: usize) -> Option<pl::HeaderFit> {
        self.derotate(at, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
        pl::fit_header(&self.window)
    }

    /// The frame of the faint header `kept`, now that a header follows it at `at`.
    fn confirm(&mut self, at: usize, kept: (usize, Signalling)) -> Option<(usize, Detection)> {
        let (start, signalling) = kept;
        self.whole_header(at)
            .filter(|header| header.coherence >= FOLLOWING_HEADER)?;
        self.derotate(start, pl::HEADER, self.frequency, Complex::new(1.0, 0.0));
        pl::fit_known(&self.window, signalling).map(|first| (start, Detection::faint(first)))
    }

    /// A header matched as a whole where its start of frame alone says too little: against
    /// the header the flywheel expects, or against every header there is. One the flywheel
    /// did not expect is kept until the header after its frame confirms it, and its frame is
    /// read then.
    fn detect_faint(&mut self, at: usize, expected: bool) -> Option<(usize, Detection)> {
        let header = self.whole_header(at)?;
        let known = self
            .signalling
            .filter(|_| expected)
            .and_then(|signalling| pl::fit_known(&self.window, signalling))
            .filter(|known| known.coherence >= FLYWHEEL_COHERENCE);
        let header = known.unwrap_or(header);
        if self.very_low_set(header.signalling).is_some() {
            return None;
        }
        if known.is_some() || (expected && header.coherence >= FAINT_HEADER) {
            return Some((at, Detection::faint(header)));
        }
        if header.coherence >= FAINT_HEADER {
            if self.candidates.len() >= CANDIDATES {
                self.candidates.remove(0);
            }
            self.candidates.push((at, header.signalling));
        }
        None
    }

    /// A VL-SNR frame found by its whole known opening, for one too weak for the start of frame.
    /// The search moves on to the neighbouring position the opening fits best, since a stream
    /// whose symbol timing still settles can show one a symbol early as well.
    fn detect_very_low(&mut self, first: usize) -> Search {
        match self
            .header_search
            .glimpse(&self.pending[first..], self.frequency)
        {
            Glimpse::Nothing => return Search::Miss,
            Glimpse::Partial => return Search::Wait,
            Glimpse::Opening => {}
        }
        if first + PEAK_SLACK + vlsnr::KNOWN > self.pending.len() {
            return Search::Wait;
        }
        self.best_opening(first, PEAK_SLACK)
            .map_or(Search::Miss, |(at, detection)| Search::Found(at, detection))
    }

    /// Books the frames a stream passed over while no header was found, `gap` symbols since the
    /// last frame ended. A gap of many frames is a carrier that went and came back, not a loss.
    fn count_skipped(&mut self, gap: usize) {
        if self.last_span == 0 {
            return;
        }
        let frames = (gap + self.last_span / 2) / self.last_span;
        if frames <= MAX_SKIPPED_FRAMES {
            self.metrics.frames_bad += u32::try_from(frames).unwrap_or(u32::MAX);
        }
    }

    /// The symbols of the frame a header announces, or `None` for one this receiver cannot size.
    fn span(&self, signalling: Signalling, set: Option<VlSet>) -> Option<usize> {
        if signalling.is_dummy() {
            return Some(pl::DUMMY_FRAME);
        }
        match (set, ModCod::from_index(signalling.modcod)) {
            (Some(set), _) => Some(if self.content == Content::Extended {
                vlsnr::superframe_symbols(set)
            } else {
                vlsnr::frame_symbols(set)
            }),
            (None, Some(modcod)) => Some(pl::frame_symbols(
                modcod.slots(signalling.short),
                signalling.pilots && self.content == Content::Plain,
            )),
            (None, None) => super::s2x::reserved_symbols(signalling.code()),
        }
    }

    /// Reads the frame `detection` opens. One opened on a faint header before anything locked
    /// is a guess: if it does not decode no frame is booked lost, as none would be had the
    /// header gone unseen.
    fn open_frame(
        &mut self,
        at: usize,
        span: usize,
        detection: Detection,
        set: Option<VlSet>,
        out: &mut Dvbs2Output,
    ) {
        let guessed = detection.faint && self.good == 0;
        let lost = self.metrics.frames_bad;
        self.read_frame(at, span, detection, set, out);
        if guessed && self.good == 0 {
            self.metrics.frames_bad = lost;
        }
    }

    fn read_frame(
        &mut self,
        at: usize,
        span: usize,
        detection: Detection,
        set: Option<VlSet>,
        out: &mut Dvbs2Output,
    ) {
        let signalling = detection.signalling;
        self.signalling = Some(signalling);
        if let Some(set) = set {
            match detection.opening.filter(|opening| opening.mode.set == set) {
                Some(opening) => {
                    let turn = self.frequency + opening.rotation;
                    self.derotate(at, span, turn, opening.reference);
                    self.measure(signalling);
                    self.consume_very_low(opening, out);
                }
                None => self.fail(),
            }
            return;
        }
        self.turn = detection.turn;
        let reference = detection.reference * Complex::from_polar(1.0, -self.turn * HEADER_MIDDLE);
        self.derotate(at, span, self.frequency + self.turn, reference);
        self.measure(signalling);
        match ModCod::from_index(signalling.modcod) {
            Some(modcod) => {
                let payload_signalling = Signalling {
                    pilots: signalling.pilots && self.content == Content::Plain,
                    ..signalling
                };
                self.consume(
                    payload_signalling,
                    modcod,
                    modcod.slots(signalling.short),
                    out,
                );
            }
            None => {
                self.metrics.frames_skipped += 1;
            }
        }
    }

    fn anchor(&mut self, at: usize, len: usize) {
        let Some(phase) = pl::pilot_phase(&self.frame[at..at + len]) else {
            return;
        };
        let position = pl::HEADER + at + len / 2;
        let predicted = if self.block_phases.is_empty() {
            match self.anchors.as_slice() {
                [.., before, last] => {
                    last.1
                        + (last.1 - before.1) * (position - last.0) as f32
                            / (last.0 - before.0) as f32
                }
                [.., last] => last.1,
                [] => 0.0,
            }
        } else {
            phase_at(&self.block_phases, POWER_BLOCK, position - pl::HEADER)
        };
        let turns = ((phase - predicted) / std::f32::consts::TAU).round();
        self.anchors
            .push((position, phase - turns * std::f32::consts::TAU));
    }

    /// Turns the frame upright between its header and its pilot blocks. Where a power of the
    /// payload between them is clear, it says which way round each pilot's phase went. A
    /// frame at `faint` SNR is read off its pilots alone, summed with their neighbours, and
    /// the turn they share is returned.
    fn track_phase(
        &mut self,
        signalling: Signalling,
        slots: usize,
        modulation: Modulation,
        faint: Option<f32>,
    ) -> Option<f32> {
        self.block_phases.clear();
        if let Some(snr) = faint {
            return Some(self.follow_pilots(slots, snr));
        }
        if signalling.pilots
            && let (Some(order), Some(codec)) = (power_order(modulation), &self.codec)
        {
            let reference = codec.constellation.point(0).powi(order);
            power_phases(
                &self.frame,
                order,
                reference,
                POWER_BLOCK,
                &mut self.block_phases,
            );
        }
        self.anchors.clear();
        self.anchors.push((pl::HEADER / 2, 0.0));
        if signalling.pilots {
            for block in 1..=pl::pilot_blocks(slots) {
                self.anchor(pl::pilot_block_start(block), pl::PILOT_LENGTH);
            }
        }
        self.interpolate();
        None
    }

    fn follow_pilots(&mut self, slots: usize, snr: f32) -> f32 {
        let header = self
            .signalling
            .map_or(Complex::new(0.0, 0.0), |signalling| {
                pl::correlate(&self.window, &pl::known_header(signalling)).0
            });
        self.sums.clear();
        self.sums.push((pl::HEADER / 2, header));
        for block in 1..=pl::pilot_blocks(slots) {
            let start = pl::pilot_block_start(block);
            self.sums.push((
                pl::HEADER + start + pl::PILOT_LENGTH / 2,
                pl::pilot_sum(&self.frame[start..start + pl::PILOT_LENGTH]),
            ));
        }
        let share =
            pl::PILOT_LENGTH as f32 / (pl::PILOT_PERIOD * pl::SLOT + pl::PILOT_LENGTH) as f32;
        self.follow_sums(known_reach(snr, share), WIDEST_DRIFT, 1.0)
    }

    /// Turns a faint QPSK frame without pilots upright by the fourth power of its symbols,
    /// each block summed with its neighbours out to `reach`, the header saying which of the
    /// four ways round it starts.
    fn follow_quartic(&mut self, reference: Complex<f32>, reach: usize, level: Level) -> f32 {
        let signal = (level.gain * level.gain).recip();
        let header = quartic_weight(pl::HEADER, level.noise, signal);
        self.sums.clear();
        self.sums.push((pl::HEADER / 2, Complex::new(header, 0.0)));
        power_sums(&self.frame, 4, reference, pl::HEADER, &mut self.sums);
        self.follow_sums(reach, WIDEST_QUARTIC_DRIFT, 4.0)
    }

    /// Turns the frame upright by the phases [`follow`] reads off `self.sums`, which hold
    /// `order` times the carrier's phase, and returns the turn left in the frame before.
    fn follow_sums(&mut self, reach: usize, widest: f32, order: f32) -> f32 {
        let turn = follow(
            &self.sums,
            reach,
            widest,
            &mut self.turned,
            &mut self.anchors,
        ) / order;
        for anchor in &mut self.anchors {
            anchor.1 /= order;
        }
        let end = pl::HEADER + self.frame.len();
        if let Some(&(last, phase)) = self.anchors.last()
            && last < end
        {
            self.anchors.push((end, phase + turn * (end - last) as f32));
        }
        self.interpolate();
        turn
    }

    fn interpolate(&mut self) {
        if self.anchors.len() < 2 {
            return;
        }
        let mut segment = 0;
        for (index, symbol) in self.frame.iter_mut().enumerate() {
            let position = index + pl::HEADER;
            while segment + 2 < self.anchors.len() && position >= self.anchors[segment + 1].0 {
                segment += 1;
            }
            let (first, second) = (self.anchors[segment], self.anchors[segment + 1]);
            let span = (second.0 - first.0) as f32;
            let fraction = (position as f32 - first.0 as f32) / span;
            let phase = first.1 + fraction * (second.1 - first.1);
            *symbol *= Complex::from_polar(1.0, -phase);
        }
    }

    /// Reads the VL-SNR frame behind `opening`, turned upright by it and the pilots after.
    fn consume_very_low(&mut self, opening: Opening, out: &mut Dvbs2Output) {
        let mode = opening.mode;
        reuse(
            &mut self.very_low,
            &mut self.very_lows,
            |codec| codec.mode == mode,
            || VlSnrCodec::new(mode),
        );
        let Some(mut codec) = self.very_low.take() else {
            self.fail();
            return;
        };
        codec.arrange(self.content == Content::Extended);
        self.frame.clear();
        self.frame.extend_from_slice(&self.window[pl::HEADER..]);
        vlsnr::scramble(
            &mut self.scrambler,
            codec.layout(),
            mode.carrier,
            &mut self.frame,
            false,
        );
        let drift = self.follow_very_low(codec.layout(), opening);
        self.residual = Some(opening.rotation + drift);
        self.tap
            .keep(Tapped::VeryLow(mode), mode.carrier, &self.payload);
        let decoded = codec.decode(&self.payload, &mut self.scratch);
        self.very_low = Some(codec);
        match decoded {
            Some(()) => {
                self.metrics.frames_ok += 1;
                self.good = self.good.saturating_add(1);
                self.tuned = true;
                self.frequency += opening.rotation + drift;
                self.deliver(out);
            }
            None => self.fail(),
        }
    }

    /// Turns a descrambled VL-SNR frame upright by its opening and its pilot blocks, gathers
    /// its payload and returns the turn the frame still had.
    fn follow_very_low(&mut self, layout: &[Piece], opening: Opening) -> f32 {
        self.block_phases.clear();
        self.sums.clear();
        self.sums
            .push((vlsnr::KNOWN / 2, Complex::new(opening.weight, 0.0)));
        let (mut at, mut pilots) = (0, 0);
        for piece in layout {
            if piece.is_pilot() {
                self.sums.push((
                    pl::HEADER + at + piece.len() / 2,
                    pl::pilot_sum(&self.frame[at..at + piece.len()]),
                ));
                pilots += piece.len();
            }
            at += piece.len();
        }
        let share = pilots as f32 / at.max(1) as f32;
        let drift = self.follow_sums(known_reach(opening.snr(), share), WIDEST_DRIFT, 1.0);
        self.payload.clear();
        let mut at = 0;
        for piece in layout {
            if let Piece::Payload(len) = piece {
                self.payload.extend_from_slice(&self.frame[at..at + len]);
            }
            at += piece.len();
        }
        drift
    }

    /// Books a frame lost. A second in a row says the carrier may have moved, so the next is
    /// surveyed again.
    fn fail(&mut self) {
        self.transport.reset();
        self.metrics.frames_bad += 1;
        if self.good == 0 {
            self.tuned = false;
        }
        self.good = 0;
    }

    /// Hands on the base band frame last read into the scratch.
    fn deliver(&mut self, out: &mut Dvbs2Output) {
        let data = &self.scratch.data;
        self.stream = Some(data.header.kind);
        self.isi = (!data.header.single).then_some(data.header.isi);
        if !data.header.single {
            self.seen[usize::from(data.header.isi)] += 1;
        }
        if self
            .wanted
            .is_some_and(|isi| !data.header.single && isi != data.header.isi)
        {
            self.metrics.frames_skipped += 1;
            return;
        }
        if data.header.kind.is_encapsulated() {
            self.gse.push(&data.field, &mut out.pdus);
            self.metrics.gse = self.gse.metrics;
        } else {
            let isi = (!data.header.single).then_some(data.header.isi);
            if self.transport_isi.is_some_and(|selected| selected != isi) {
                self.metrics.frames_skipped += 1;
                return;
            }
            self.transport_isi = Some(isi);
            let lost = self
                .transport
                .push(data, &mut Unbounded(&mut out.packets))
                .map_or(1, |report| report.errors());
            self.metrics.transport_errors = self
                .metrics
                .transport_errors
                .saturating_add(u32::try_from(lost).unwrap_or(u32::MAX));
        }
    }

    fn consume(
        &mut self,
        signalling: Signalling,
        modcod: ModCod,
        slots: usize,
        out: &mut Dvbs2Output,
    ) {
        let short = signalling.short;
        reuse(
            &mut self.codec,
            &mut self.codecs,
            |codec| codec.modcod == modcod && codec.short == short,
            || Codec::new(modcod, short),
        );
        if self.codec.is_none() {
            self.fail();
            return;
        }
        self.frame.clear();
        self.frame.extend_from_slice(&self.window[pl::HEADER..]);
        self.scrambler.reset();
        self.scrambler.descramble(&mut self.frame);
        let widest = if self.tuned || self.turn != 0.0 {
            WIDEST_DRIFT
        } else {
            f32::INFINITY
        };
        let coarse = match power_order(modcod.modulation) {
            Some(order) if self.content == Content::Plain => {
                self.coarse
                    .remove(&mut self.frame, order, HEADER_LEAD, widest)
            }
            _ => 0.0,
        };
        let Some(level) = self
            .codec
            .as_ref()
            .map(|codec| Level::of_moments(&self.frame, codec.constellation.kurtosis()))
        else {
            self.fail();
            return;
        };
        let bare = !signalling.pilots && modcod.modulation == Modulation::Qpsk;
        let reach = quartic_reach(level.noise).filter(|_| bare);
        let followed = if let (Some(reach), Some(codec)) = (reach, &self.codec) {
            let reference = codec.constellation.point(0).powi(4);
            Some(self.follow_quartic(reference, reach, level))
        } else {
            let faint = (signalling.pilots && level.noise > FAINT_NOISE)
                .then(|| level.noise.max(f32::MIN_POSITIVE).recip());
            self.track_phase(signalling, slots, modcod.modulation, faint)
        };
        self.payload.clear();
        let mut cursor = 0;
        for slot in 0..slots {
            if signalling.pilots && slot > 0 && slot.is_multiple_of(pl::PILOT_PERIOD) {
                cursor += pl::PILOT_LENGTH;
            }
            self.payload
                .extend_from_slice(&self.frame[cursor..cursor + pl::SLOT]);
            cursor += pl::SLOT;
        }
        let Some(codec) = &mut self.codec else {
            self.fail();
            return;
        };
        self.residual = if let Some(drift) = followed {
            Some(coarse + drift)
        } else if signalling.pilots {
            Some(coarse + anchored_drift(&self.anchors))
        } else if let Some(order) = power_order(modcod.modulation) {
            let reference = codec.constellation.point(0).powi(order);
            let drift = track_power(
                &mut self.payload,
                order,
                reference,
                POWER_BLOCK,
                &mut self.block_phases,
            );
            Some(coarse + drift)
        } else {
            track_decisions(&mut self.payload, &codec.constellation);
            None
        };
        self.tap
            .keep(Tapped::Plain(modcod), Carrier::Qpsk, &self.payload);
        let scratch = &mut self.scratch;
        scratch.llrs.clear();
        Carrier::Qpsk.soft(&self.payload, &codec.constellation, &mut scratch.llrs);
        match super::s2x::mode(modcod.index) {
            Some(mode) => mode.deinterleave(&scratch.llrs, &mut scratch.ordered),
            None => deinterleave(
                &scratch.llrs,
                modcod.modulation,
                modcod.rate,
                &mut scratch.ordered,
            ),
        }
        let Some(iterations) = scratch.decode(&codec.ldpc) else {
            self.fail();
            return;
        };
        self.metrics.iterations += iterations as u32;
        let Some(corrected) = codec.bch.decode(&mut scratch.bits) else {
            self.fail();
            return;
        };
        self.metrics.corrected_bits += corrected as u32;
        scratch.bits.truncate(codec.bch.message());
        if codec
            .baseband
            .read_into(&mut scratch.bits, &mut scratch.data)
            .is_none()
        {
            self.fail();
            return;
        }
        self.metrics.frames_ok += 1;
        self.good = self.good.saturating_add(1);
        self.tuned = true;
        if let Some(residual) = self.residual {
            let gain = if self.good == 1 {
                ACQUIRE_GAIN
            } else {
                RESIDUAL_GAIN
            };
            self.frequency += self.turn + gain * residual;
        }
        self.deliver(out);
    }
}

fn track_decisions(symbols: &mut [Complex<f32>], constellation: &Constellation) {
    let mut phase = 0.0f32;
    let mut frequency = 0.0f32;
    for symbol in symbols {
        let corrected = *symbol * Complex::from_polar(1.0, -phase);
        let mut decision = constellation.point(0);
        let mut distance = (corrected - decision).norm_sqr();
        for label in 1..constellation.count() {
            let point = constellation.point(label);
            let candidate = (corrected - point).norm_sqr();
            if candidate < distance {
                distance = candidate;
                decision = point;
            }
        }
        let error = fast_arg(corrected * decision.conj()).clamp(-0.3, 0.3);
        frequency = (frequency + 0.0001 * error).clamp(-0.02, 0.02);
        phase = (phase + frequency + 0.03 * error + std::f32::consts::PI)
            .rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
        *symbol = corrected;
    }
}

impl Default for Dvbs2Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Pushes `signal` in blocks of `block` symbols and reads the scope after each: the size of
/// the table its points sit on and their EVM.
#[cfg(test)]
pub(crate) fn scoped(
    decoder: &mut Dvbs2Decoder,
    signal: &[Complex<f32>],
    block: usize,
) -> Vec<(usize, f32)> {
    let mut out = Dvbs2Output::default();
    let mut seen = Vec::new();
    for chunk in signal.chunks(block) {
        decoder.tap(1);
        decoder.push(chunk, &mut out);
        let Some(table) = decoder.constellation() else {
            continue;
        };
        let points = decoder.points();
        if points.is_empty() {
            continue;
        }
        let labels = 0..table.count();
        let power = labels
            .clone()
            .map(|label| table.point(label).norm_sqr())
            .sum::<f32>()
            / table.count() as f32;
        let error = points
            .iter()
            .map(|point| {
                labels
                    .clone()
                    .map(|label| (point - table.point(label)).norm_sqr())
                    .fold(f32::INFINITY, f32::min)
            })
            .sum::<f32>()
            / points.len() as f32;
        seen.push((table.count(), (error / power).sqrt()));
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_modem::dvb::SYNC;
    use sdrmm_modem::dvb::bb::{Framing, Iscr};

    fn transport(count: usize, seed: u32) -> Vec<[u8; PACKET]> {
        let mut state = seed | 1;
        (0..count)
            .map(|index| {
                let mut packet = [0u8; PACKET];
                packet[0] = SYNC;
                packet[1] = 0x41;
                packet[2] = index as u8;
                for byte in &mut packet[3..] {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *byte = state as u8;
                }
                packet
            })
            .collect()
    }

    fn assert_tail(sent: &[[u8; PACKET]], received: &[[u8; PACKET]], least: usize, what: &str) {
        assert!(
            received.len() >= least.saturating_sub(1),
            "{what}: {} packets of {least} wanted",
            received.len()
        );
        assert_eq!(
            received,
            &sent[sent.len() - received.len() - 1..sent.len() - 1],
            "{what}"
        );
    }

    fn round_trip(
        modcod: ModCod,
        short: bool,
        pilots: bool,
    ) -> (Vec<[u8; PACKET]>, Vec<[u8; PACKET]>) {
        let mut encoder = Dvbs2Encoder::new(modcod, short, pilots).expect("a supported mode");
        let sent = transport(3 * encoder.capacity(), 19);
        let mut symbols = Vec::new();
        for chunk in sent.chunks(encoder.capacity()) {
            encoder.frame(chunk, &mut symbols);
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        for block in symbols.chunks(4_096) {
            decoder.push(block, &mut received);
        }
        (sent, received.packets)
    }

    /// Sends `packets` in frames of alternately 73 and 511 field bytes, so packets straddle
    /// frames and some frames hold no packet start, and returns what the decoder hands on.
    fn split_across_frames(packets: &[[u8; PACKET]], high_efficiency: bool) -> Dvbs2Decoder {
        use sdrmm_modem::dvb::bb::{self, BaseBandHeader};
        let mode = ModCod::find(Modulation::Qpsk, Rate::R1_2).unwrap();
        let mut encoder = Dvbs2Encoder::new(mode, true, false).unwrap();
        let mut adapted = Vec::new();
        let mut carry = 0;
        for packet in packets {
            if !high_efficiency {
                adapted.push(carry);
            }
            adapted.extend_from_slice(&packet[1..]);
            carry = bb::crc8(&packet[1..]);
        }
        if !high_efficiency {
            adapted.push(carry);
        }
        let period = PACKET - usize::from(high_efficiency);
        let mut symbols = Vec::new();
        let mut offset = 0;
        while offset < adapted.len() {
            let count = (if offset % 2 == 0 { 73 } else { 511 }).min(adapted.len() - offset);
            let distance = (period - offset % period) % period;
            let header = BaseBandHeader {
                data_field_bits: (count * 8) as u16,
                sync_distance: if distance < count {
                    (distance * 8) as u16
                } else {
                    u16::MAX
                },
                high_efficiency,
                ..Default::default()
            };
            let header = if high_efficiency {
                BaseBandHeader {
                    user_packet_bits: 0,
                    sync: 0,
                    ..header
                }
            } else {
                header
            };
            let mut frame = Vec::new();
            bb::unpack(&header.bytes(), &mut frame);
            bb::unpack(&adapted[offset..offset + count], &mut frame);
            frame.resize(encoder.codec.bch.message(), false);
            bb::scramble(&mut frame);
            encoder.emit(&frame, &mut symbols);
            offset += count;
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut output = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut output);
        assert_eq!(output.packets, packets, "high efficiency {high_efficiency}");
        decoder
    }

    #[test]
    fn transport_reassembly_handles_partial_packets_and_frames_without_a_sync_byte() {
        let decoder = split_across_frames(&transport(11, 63917), false);
        assert_eq!(decoder.metrics.transport_errors, 0);
        assert_eq!(decoder.metrics.frames_bad, 0);
    }

    #[test]
    fn a_high_efficiency_transport_stream_is_delivered() {
        let decoder = split_across_frames(&transport(11, 71), true);
        assert_eq!(decoder.metrics.transport_errors, 0);
        assert_eq!(decoder.metrics.frames_bad, 0);
        assert_eq!(decoder.metrics.frames_skipped, 0);
    }

    #[test]
    fn a_short_frame_round_trips_through_the_whole_chain() {
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R1_2).expect("QPSK 1/2");
        let (sent, received) = round_trip(modcod, true, false);
        assert_eq!(received, sent[..sent.len() - 1]);
    }

    #[test]
    fn pilot_blocks_are_stepped_over() {
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R3_4).expect("QPSK 3/4");
        let (sent, received) = round_trip(modcod, false, true);
        assert_eq!(received, sent[..sent.len() - 1]);
    }

    #[test]
    fn every_catalogued_mode_round_trips() {
        for index in 1..=28u8 {
            let modcod = ModCod::from_index(index).expect("a catalogued index");
            for short in [false, true] {
                if Codec::new(modcod, short).is_none() {
                    assert!(short && modcod.rate == Rate::R9_10);
                    continue;
                }
                let (sent, received) = round_trip(modcod, short, false);
                assert_eq!(
                    received,
                    sent[..sent.len() - 1],
                    "modcod {index}: {:?} {} short={short}",
                    modcod.modulation,
                    modcod.rate.label()
                );
            }
        }
    }

    #[test]
    fn the_twisted_interleaver_survives_the_whole_chain() {
        let modcod = ModCod::find(Modulation::Psk8, Rate::R3_5).expect("8PSK 3/5");
        assert_eq!(modcod.index, 12);
        let (sent, received) = round_trip(modcod, false, true);
        assert_eq!(received, sent[..sent.len() - 1]);
    }

    #[test]
    fn the_higher_order_constellations_carry_their_frames() {
        for (modulation, rate) in [
            (Modulation::Apsk16, Rate::R2_3),
            (Modulation::Apsk16, Rate::R9_10),
            (Modulation::Apsk32, Rate::R3_4),
            (Modulation::Apsk32, Rate::R9_10),
        ] {
            let modcod = ModCod::find(modulation, rate).expect("a catalogued mode");
            let (sent, received) = round_trip(modcod, false, true);
            assert_eq!(
                received,
                sent[..sent.len() - 1],
                "{modulation:?} {}",
                rate.label()
            );
        }
    }

    #[test]
    fn the_signalling_read_from_the_header_names_the_mode() {
        let modcod = ModCod::find(Modulation::Psk8, Rate::R3_4).expect("8PSK 3/4");
        let mut encoder = Dvbs2Encoder::new(modcod, false, true).expect("a supported mode");
        let mut symbols = Vec::new();
        encoder.frame(&transport(encoder.capacity(), 3), &mut symbols);
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        decoder.push(&symbols, &mut received);
        assert_eq!(
            decoder.signalling,
            Some(Signalling {
                modcod: modcod.index,
                short: false,
                pilots: true
            })
        );
        assert_eq!(decoder.mode(), Some((Modulation::Psk8, Rate::R3_4)));
        assert_eq!(decoder.metrics.frames_ok, 1);
    }

    #[test]
    fn a_frame_that_starts_late_in_the_stream_is_still_found() {
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R1_2).expect("QPSK 1/2");
        let mut encoder = Dvbs2Encoder::new(modcod, true, false).expect("a supported mode");
        let sent = transport(encoder.capacity(), 23);
        let mut symbols = vec![Complex::new(0.01, -0.02); 137];
        encoder.frame(&sent, &mut symbols);
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        decoder.push(&symbols, &mut received);
        assert_eq!(received.packets, sent[..sent.len() - 1]);
    }

    #[test]
    fn a_turned_constellation_is_recovered_from_the_header_phase() {
        let modcod = ModCod::find(Modulation::Psk8, Rate::R3_4).expect("8PSK 3/4");
        let mut encoder = Dvbs2Encoder::new(modcod, false, false).expect("a supported mode");
        let sent = transport(encoder.capacity(), 29);
        let mut symbols = Vec::new();
        encoder.frame(&sent, &mut symbols);
        for turn in [0.0f32, 0.7, 1.9, 3.5, 5.1] {
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .map(|&value| value * Complex::from_polar(1.0, turn))
                .collect();
            let mut decoder = Dvbs2Decoder::new();
            let mut received = Dvbs2Output::default();
            decoder.push(&turned, &mut received);
            assert_eq!(
                received.packets,
                sent[..sent.len() - 1],
                "turned by {turn} rad"
            );
        }
    }

    #[test]
    fn a_carrier_offset_is_tracked_across_a_frame() {
        for (modulation, rate) in [
            (Modulation::Qpsk, Rate::R1_2),
            (Modulation::Psk8, Rate::R3_5),
            (Modulation::Apsk16, Rate::R3_4),
            (Modulation::Apsk32, Rate::R5_6),
        ] {
            let modcod = ModCod::find(modulation, rate).expect("a catalogued mode");
            let mut encoder = Dvbs2Encoder::new(modcod, false, true).expect("a supported mode");
            let sent = transport(3 * encoder.capacity(), 31);
            let mut symbols = Vec::new();
            for chunk in sent.chunks(encoder.capacity()) {
                encoder.frame(chunk, &mut symbols);
            }
            let offset = 0.004f32;
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .enumerate()
                .map(|(index, &value)| {
                    value * Complex::from_polar(1.0, 0.9 + offset * index as f32)
                })
                .collect();
            let mut decoder = Dvbs2Decoder::new();
            let mut received = Dvbs2Output::default();
            for block in turned.chunks(4_096) {
                decoder.push(block, &mut received);
            }
            let label = format!("{modulation:?} {}", rate.label());
            assert_tail(&sent, &received.packets, 2 * encoder.capacity(), &label);
            assert!(
                (decoder.frequency_error() - offset).abs() < 1e-3,
                "{label}: {}",
                decoder.frequency_error()
            );
        }
    }

    #[test]
    fn a_stream_without_pilots_locks_after_the_first_frame() {
        let modcod = ModCod::find(Modulation::Apsk16, Rate::R2_3).expect("16APSK 2/3");
        let mut encoder = Dvbs2Encoder::new(modcod, true, false).expect("a supported mode");
        let sent = transport(4 * encoder.capacity(), 37);
        let mut symbols = Vec::new();
        for chunk in sent.chunks(encoder.capacity()) {
            encoder.frame(chunk, &mut symbols);
        }
        let turned: Vec<Complex<f32>> = symbols
            .iter()
            .enumerate()
            .map(|(index, &value)| value * Complex::from_polar(1.0, 0.002 * index as f32))
            .collect();
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        for block in turned.chunks(4_096) {
            decoder.push(block, &mut received);
        }
        assert_tail(
            &sent,
            &received.packets,
            3 * encoder.capacity(),
            "16APSK 2/3 short",
        );
    }

    #[test]
    fn pilotless_frames_track_residual_rotation_despite_noisy_headers() {
        for (modulation, rate) in [
            (Modulation::Qpsk, Rate::R3_4),
            (Modulation::Apsk16, Rate::R2_3),
        ] {
            let modcod = ModCod::find(modulation, rate).expect("mode");
            let mut encoder = Dvbs2Encoder::new(modcod, true, false).expect("encoder");
            let sent = transport(6 * encoder.capacity(), 47);
            let mut symbols = Vec::new();
            for packets in sent.chunks(encoder.capacity()) {
                encoder.frame(packets, &mut symbols);
            }
            let mut state = 0x87230a91u32;
            for (index, symbol) in symbols.iter_mut().enumerate() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let noise = Complex::new(
                    (state >> 16) as f32 / 32768.0 - 1.0,
                    (state & 65535) as f32 / 32768.0 - 1.0,
                );
                *symbol = *symbol * Complex::from_polar(1.0, 0.0007 * index as f32) + noise * 0.03;
            }
            let mut decoder = Dvbs2Decoder::new();
            let mut output = Dvbs2Output::default();
            for chunk in symbols.chunks(997) {
                decoder.push(chunk, &mut output);
            }
            assert_tail(
                &sent,
                &output.packets,
                5 * encoder.capacity(),
                "noisy pilotless carrier",
            );
        }
    }

    fn drive(symbols: &[Complex<f32>], decoder: &mut Dvbs2Decoder, out: &mut Dvbs2Output) {
        for block in symbols.chunks(4_096) {
            decoder.push(block, out);
        }
    }

    fn datagram(protocol: u16, label: &[u8], len: usize, seed: u32) -> GsePdu {
        let mut state = seed | 1;
        GsePdu {
            protocol,
            label: label.to_vec(),
            data: (0..len)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state as u8
                })
                .collect(),
        }
    }

    #[test]
    fn an_encapsulated_stream_hands_over_whole_datagrams() {
        use super::super::gse::GseWriter;

        let modcod = ModCod::find(Modulation::Apsk16, Rate::R3_4).expect("16APSK 3/4");
        let mut encoder = Dvbs2Encoder::new(modcod, false, true).expect("a supported mode");
        let sent: Vec<GsePdu> = (0..6)
            .map(|index| datagram(0x0800, &[1, 2, 3, 4, 5, index], 900 + index as usize, 41))
            .collect();
        let mut writer = GseWriter::new();
        let mut symbols = Vec::new();
        let mut field = Vec::new();
        for pdu in &sent {
            writer.fragmented(pdu, 3, &mut field);
            GseWriter::pad(&mut field, encoder.field_bytes());
            assert!(encoder.generic(&field, None, &mut symbols));
            field.clear();
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.pdus, sent);
        assert!(received.packets.is_empty());
        assert_eq!(decoder.stream, Some(StreamKind::GenericContinuous));
        assert_eq!(decoder.metrics.gse.crc_errors, 0);
        assert_eq!(decoder.metrics.gse.pdus, sent.len() as u32);
    }

    #[test]
    fn only_the_chosen_input_stream_is_handed_on() {
        use super::super::gse::GseWriter;

        let modcod = ModCod::find(Modulation::Qpsk, Rate::R3_4).expect("QPSK 3/4");
        let mut encoder = Dvbs2Encoder::new(modcod, true, false).expect("a supported mode");
        let mut symbols = Vec::new();
        let mut wanted = Vec::new();
        for round in 0..4u8 {
            for isi in [7u8, 9] {
                let pdu = datagram(0x86DD, &[isi, round, 0], 200, u32::from(round) + 1);
                if isi == 7 {
                    wanted.push(pdu.clone());
                }
                let mut field = Vec::new();
                GseWriter::whole(&pdu, &mut field);
                GseWriter::pad(&mut field, encoder.field_bytes());
                assert!(encoder.generic(&field, Some(isi), &mut symbols));
            }
        }
        let mut decoder = Dvbs2Decoder::new();
        decoder.select(Some(7));
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.pdus, wanted);
        assert_eq!(decoder.metrics.frames_skipped, 4);
        assert_eq!(decoder.isi, Some(9));

        let mut all = Dvbs2Decoder::new();
        let mut every = Dvbs2Output::default();
        drive(&symbols, &mut all, &mut every);
        assert_eq!(every.pdus.len(), 8);
        assert_eq!(all.metrics.frames_skipped, 0);
    }

    #[test]
    fn the_mode_may_change_from_one_frame_to_the_next() {
        let modes = [
            (Modulation::Qpsk, Rate::R1_2),
            (Modulation::Apsk32, Rate::R3_4),
            (Modulation::Psk8, Rate::R3_5),
            (Modulation::Apsk16, Rate::R9_10),
        ];
        let mut symbols = Vec::new();
        let mut sent: Vec<[u8; PACKET]> = Vec::new();
        let mut seed = 43u32;
        for (modulation, rate) in modes {
            let modcod = ModCod::find(modulation, rate).expect("a catalogued mode");
            let mut encoder = Dvbs2Encoder::new(modcod, false, true).expect("a supported mode");
            if let Some(previous) = sent.last() {
                encoder.carry = sdrmm_modem::dvb::bb::crc8(&previous[1..]);
            }
            let packets = transport(encoder.capacity(), seed);
            seed += 2;
            assert!(encoder.frame(&packets, &mut symbols));
            sent.extend(packets);
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.packets, sent[..sent.len() - 1]);
        assert_eq!(decoder.metrics.frames_ok, modes.len() as u32);
        assert_eq!(decoder.metrics.frames_bad, 0);
        assert_eq!(decoder.mode(), Some((Modulation::Apsk16, Rate::R9_10)));
    }

    #[test]
    fn every_very_low_signal_mode_round_trips_through_the_whole_chain() {
        use super::super::vlsnr::{CATALOGUE, VlSnrEncoder};

        for mode in CATALOGUE {
            let mut encoder = VlSnrEncoder::new(mode).unwrap_or_else(|| panic!("{}", mode.label));
            let sent = transport(2 * encoder.capacity(), 47);
            let mut symbols = Vec::new();
            for chunk in sent.chunks(encoder.capacity()) {
                assert!(encoder.frame(chunk, &mut symbols), "{}", mode.label);
            }
            let mut decoder = Dvbs2Decoder::new();
            let mut received = Dvbs2Output::default();
            drive(&symbols, &mut decoder, &mut received);
            assert_eq!(received.packets, sent[..sent.len() - 1], "{}", mode.label);
            assert_eq!(decoder.metrics.frames_bad, 0, "{}", mode.label);
            assert_eq!(decoder.very_low_mode(), Some(mode), "{}", mode.label);
            assert_eq!(decoder.mode(), None, "{}", mode.label);
        }
    }

    #[test]
    fn a_very_low_signal_frame_is_the_length_of_the_legacy_frame_it_hides_in() {
        use super::super::vlsnr::{CATALOGUE, VlSet, VlSnrEncoder};

        for mode in CATALOGUE {
            let mut encoder = VlSnrEncoder::new(mode).expect("a supported mode");
            let mut symbols = Vec::new();
            encoder.frame(&transport(encoder.capacity(), 51), &mut symbols);
            let legacy = match mode.set {
                VlSet::One => {
                    let modcod = ModCod::find(Modulation::Qpsk, Rate::R9_10).expect("QPSK 9/10");
                    pl::frame_symbols(modcod.slots(false), true)
                }
                VlSet::Two => {
                    let modcod =
                        ModCod::find(Modulation::Apsk16, Rate::R9_10).expect("16APSK 9/10");
                    pl::frame_symbols(modcod.slots(false), true)
                }
            };
            assert_eq!(symbols.len(), legacy, "{}", mode.label);
        }
    }

    #[test]
    fn a_very_low_signal_stream_carries_a_generic_stream_too() {
        use super::super::{
            gse::GseWriter,
            vlsnr::{VlMode, VlSnrEncoder},
        };

        let mode = VlMode::from_header(9).expect("BPSK 1/5 short");
        let mut encoder = VlSnrEncoder::new(mode).expect("a supported mode");
        let sent: Vec<GsePdu> = (0..3)
            .map(|index| datagram(0x86DD, &[7, 7, index], 200 + index as usize, 53))
            .collect();
        let mut symbols = Vec::new();
        for pdu in &sent {
            let mut field = Vec::new();
            GseWriter::whole(pdu, &mut field);
            GseWriter::pad(&mut field, encoder.field_bytes());
            assert!(encoder.generic(&field, Some(7), &mut symbols));
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.pdus, sent);
        assert_eq!(decoder.isi, Some(7));
        assert_eq!(decoder.metrics.frames_bad, 0);
    }

    #[test]
    fn a_very_low_signal_frame_rides_out_a_carrier_offset() {
        use super::super::vlsnr::{VlMode, VlSnrEncoder};

        let mode = VlMode::from_header(11).expect("BPSK 1/3 short");
        let mut encoder = VlSnrEncoder::new(mode).expect("a supported mode");
        let sent = transport(3 * encoder.capacity(), 59);
        let mut symbols = Vec::new();
        for chunk in sent.chunks(encoder.capacity()) {
            encoder.frame(chunk, &mut symbols);
        }
        let turned: Vec<Complex<f32>> = symbols
            .iter()
            .enumerate()
            .map(|(index, &value)| value * Complex::from_polar(1.0, 1.7 + 0.003 * index as f32))
            .collect();
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&turned, &mut decoder, &mut received);
        assert_tail(&sent, &received.packets, 2 * encoder.capacity(), "BPSK 1/3");
    }

    /// Packets with two null packets in every five, ending on two that are not.
    fn sparse(count: usize, seed: u32) -> Vec<[u8; PACKET]> {
        let mut packets = transport(count, seed);
        for (index, packet) in packets.iter_mut().enumerate().take(count - 2) {
            if index % 5 >= 3 {
                *packet = sdrmm_modem::mpegts::null_packet();
            }
        }
        packets
    }

    /// The symbols of `sent` laid end to end into frames by `framing`.
    fn framed(
        encoder: &mut Dvbs2Encoder,
        framing: Framing,
        sent: &[[u8; PACKET]],
    ) -> Vec<Complex<f32>> {
        let mut writer = TransportWriter::new(framing);
        let mut symbols = Vec::new();
        for packet in sent {
            writer.push(packet);
            while encoder.transport(&mut writer, false, &mut symbols) {}
        }
        while encoder.transport(&mut writer, true, &mut symbols) {}
        symbols
    }

    const FRAMINGS: [Framing; 5] = [
        Framing {
            high_efficiency: false,
            null_deletion: false,
            iscr: None,
            stream: None,
        },
        Framing {
            high_efficiency: false,
            null_deletion: true,
            iscr: Some(Iscr {
                long: false,
                step: 211,
            }),
            stream: None,
        },
        Framing {
            high_efficiency: true,
            null_deletion: false,
            iscr: None,
            stream: None,
        },
        Framing {
            high_efficiency: true,
            null_deletion: true,
            iscr: None,
            stream: None,
        },
        Framing {
            high_efficiency: true,
            null_deletion: false,
            iscr: Some(Iscr {
                long: true,
                step: 211,
            }),
            stream: Some(3),
        },
    ];

    #[test]
    fn every_stream_framing_round_trips_in_short_and_normal_frames() {
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R1_2).expect("QPSK 1/2");
        for short in [true, false] {
            for framing in FRAMINGS {
                let mut encoder = Dvbs2Encoder::new(modcod, short, !short).expect("an encoder");
                let sent = sparse(60, 83);
                let symbols = framed(&mut encoder, framing, &sent);
                let frames =
                    (symbols.len() / pl::frame_symbols(modcod.slots(short), !short)) as u32;
                let mut decoder = Dvbs2Decoder::new();
                let mut received = Dvbs2Output::default();
                drive(&symbols, &mut decoder, &mut received);
                let what = format!("{framing:?} short={short}");
                assert_eq!(decoder.metrics.frames_ok, frames, "{what}");
                assert!(
                    frames >= if short { 8 } else { 2 },
                    "{what}: {frames} frames"
                );
                assert_eq!(decoder.metrics.frames_bad, 0, "{what}");
                assert_eq!(decoder.metrics.transport_errors, 0, "{what}");
                assert_eq!(decoder.stream, Some(StreamKind::Transport), "{what}");
                assert_eq!(decoder.isi, framing.stream, "{what}");
                let held = usize::from(!framing.high_efficiency);
                assert_eq!(received.packets, sent[..sent.len() - held], "{what}");
            }
        }
    }

    #[test]
    fn a_very_low_signal_frame_carries_a_high_efficiency_stream() {
        use super::super::vlsnr::{VlMode, VlSnrEncoder};

        let mode = VlMode::from_header(9).expect("BPSK 1/5");
        let mut encoder = VlSnrEncoder::new(mode).expect("an encoder");
        let framing = Framing {
            high_efficiency: true,
            null_deletion: true,
            ..Framing::default()
        };
        let mut writer = TransportWriter::new(framing);
        let sent = sparse(9, 47);
        for packet in &sent {
            writer.push(packet);
        }
        let mut symbols = Vec::new();
        while encoder.transport(&mut writer, true, &mut symbols) {}
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.packets, sent);
        assert_eq!(decoder.metrics.frames_bad, 0);
        assert!(decoder.metrics.frames_ok >= 3);
    }

    #[test]
    fn one_transport_stream_is_picked_from_several() {
        let modcod = ModCod::find(Modulation::Psk8, Rate::R2_3).expect("8PSK 2/3");
        let mut encoder = Dvbs2Encoder::new(modcod, true, true).expect("an encoder");
        let streams = [(5u8, transport(40, 5)), (9u8, transport(40, 9))];
        let mut writers = streams.clone().map(|(stream, packets)| {
            let mut writer = TransportWriter::new(Framing {
                high_efficiency: true,
                stream: Some(stream),
                ..Framing::default()
            });
            for packet in &packets {
                writer.push(packet);
            }
            writer
        });
        let mut symbols = Vec::new();
        let mut frames = 0;
        while writers.iter_mut().fold(false, |sent, writer| {
            encoder.transport(writer, true, &mut symbols) | sent
        }) {
            frames += 1;
        }
        for (stream, sent) in &streams {
            let mut decoder = Dvbs2Decoder::new();
            decoder.select(Some(*stream));
            let mut received = Dvbs2Output::default();
            drive(&symbols, &mut decoder, &mut received);
            assert_eq!(&received.packets, sent, "stream {stream}");
            assert_eq!(decoder.metrics.frames_skipped, frames, "stream {stream}");
            assert_eq!(decoder.streams().len(), 2);
        }
    }

    #[test]
    fn a_high_efficiency_generic_stream_hands_over_its_datagrams() {
        use super::super::gse::GseWriter;

        let modcod = ModCod::find(Modulation::Qpsk, Rate::R3_4).expect("QPSK 3/4");
        for short in [true, false] {
            let mut encoder = Dvbs2Encoder::new(modcod, short, false).expect("an encoder");
            let mut symbols = Vec::new();
            let sent: Vec<GsePdu> = (0..4u8)
                .map(|round| datagram(0x0800, &[round, 1, 2], 300, u32::from(round) + 7))
                .collect();
            for pdu in &sent {
                let mut field = Vec::new();
                GseWriter::whole(pdu, &mut field);
                GseWriter::pad(&mut field, encoder.field_bytes());
                assert!(encoder.generic_high_efficiency(&field, None, &mut symbols));
            }
            let too_long = vec![0; encoder.field_bytes() + 1];
            assert!(!encoder.generic_high_efficiency(&too_long, None, &mut symbols));
            let mut decoder = Dvbs2Decoder::new();
            let mut received = Dvbs2Output::default();
            drive(&symbols, &mut decoder, &mut received);
            assert_eq!(received.pdus, sent, "short={short}");
            assert_eq!(decoder.stream, Some(StreamKind::HighEfficiency));
            assert_eq!(decoder.metrics.frames_bad, 0);
        }
    }

    #[test]
    fn dummy_frames_are_stepped_over_without_losing_the_flywheel() {
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R1_2).expect("QPSK 1/2");
        let mut encoder = Dvbs2Encoder::new(modcod, true, false).expect("a supported mode");
        let sent = transport(3 * encoder.capacity(), 71);
        let mut symbols = Vec::new();
        for chunk in sent.chunks(encoder.capacity()) {
            let start = symbols.len();
            encoder.frame(chunk, &mut symbols);
            if start > 0 {
                for index in [1, 5, 9, 13, 17] {
                    symbols[start + index] = -symbols[start + index];
                }
            }
            let length = symbols.len();
            encoder.dummy(&mut symbols);
            assert_eq!(symbols.len() - length, pl::DUMMY_FRAME);
        }
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        drive(&symbols, &mut decoder, &mut received);
        assert_eq!(received.packets, sent[..sent.len() - 1]);
        assert_eq!(decoder.metrics.frames_ok, 3);
        assert_eq!(decoder.metrics.frames_bad, 0);
        assert_eq!(decoder.metrics.frames_skipped, 0);
        assert_eq!(
            decoder.signalling,
            Some(Signalling {
                modcod: modcod.index,
                short: true,
                pilots: false
            })
        );
    }

    #[test]
    fn the_snr_is_read_off_the_header_whatever_the_constellation() {
        use sdrmm_modem_test_support::ber::{
            impair::{Awgn, Impairment},
            rng::Rng,
        };

        for (modulation, rate, es_n0_db) in [
            (Modulation::Qpsk, Rate::R3_4, 10.0f32),
            (Modulation::Apsk16, Rate::R2_3, 14.0),
            (Modulation::Apsk32, Rate::R3_4, 18.0),
        ] {
            let modcod = ModCod::find(modulation, rate).expect("a catalogued mode");
            let mut encoder = Dvbs2Encoder::new(modcod, false, true).expect("a supported mode");
            let mut symbols = Vec::new();
            for chunk in transport(4 * encoder.capacity(), 73).chunks(encoder.capacity()) {
                encoder.frame(chunk, &mut symbols);
            }
            let sigma = (10f64.powf(-f64::from(es_n0_db) / 10.0) / 2.0).sqrt();
            Awgn::with_sigma(sigma).apply(&mut symbols, &mut Rng::new(9));
            let mut decoder = Dvbs2Decoder::new();
            let mut received = Dvbs2Output::default();
            drive(&symbols, &mut decoder, &mut received);
            let snr = decoder.snr_db().expect("a header was read");
            assert!(
                (snr - es_n0_db).abs() < 2.0,
                "{modulation:?}: {snr} dB, sent at {es_n0_db} dB"
            );
        }
    }

    #[test]
    fn derotation_keeps_the_exact_turn_over_a_whole_frame() {
        let span = vlsnr::superframe_symbols(VlSet::One);
        let rotation = 0.004f32;
        let reference = Complex::from_polar(1.0, 0.7);
        let mut decoder = Dvbs2Decoder::new();
        decoder.pending = vec![Complex::new(1.0, 0.0); span];
        decoder.derotate(0, span, rotation, reference);
        assert_eq!(decoder.window.len(), span);
        for (index, &symbol) in decoder.window.iter().enumerate() {
            let angle = -f64::from(rotation) * index as f64 - 0.7;
            let want = Complex::new(angle.cos() as f32, angle.sin() as f32);
            assert!(
                (symbol - want).norm() < 1e-3,
                "{index}: {symbol} for {want}"
            );
        }
    }

    #[test]
    fn alternating_modes_build_each_codec_once() {
        let mut built = 0;
        let mut current = None;
        let mut kept = Vec::new();
        for wanted in [1u8, 2, 1, 2, 3, 1, 3, 2] {
            reuse(
                &mut current,
                &mut kept,
                |&have| have == wanted,
                || {
                    built += 1;
                    Some(wanted)
                },
            );
            assert_eq!(current, Some(wanted));
        }
        assert_eq!(built, 3);
        assert_eq!(kept, [1, 3]);
    }

    /// The room a receiver holds: its codecs, and the buffers a frame is read in.
    fn room(decoder: &Dvbs2Decoder) -> [usize; 12] {
        [
            decoder.codecs.len() + usize::from(decoder.codec.is_some()),
            decoder.very_lows.len() + usize::from(decoder.very_low.is_some()),
            decoder.xfecs.len() + usize::from(decoder.xfec.is_some()),
            decoder.codecs.capacity(),
            decoder.very_lows.capacity(),
            decoder.pending.capacity(),
            decoder.window.capacity(),
            decoder.frame.capacity(),
            decoder.payload.capacity(),
            decoder.scratch.llrs.capacity(),
            decoder.scratch.bits.capacity(),
            decoder.scratch.data.field.capacity(),
        ]
    }

    #[test]
    fn a_held_receiver_builds_and_grows_nothing_when_frames_of_any_mode_arrive() {
        use super::super::vlsnr::{CATALOGUE, VlSnrEncoder};

        let mut symbols = Vec::new();
        for (modulation, rate, short) in [
            (Modulation::Qpsk, Rate::R1_4, false),
            (Modulation::Apsk32, Rate::R9_10, false),
            (Modulation::Psk8, Rate::R3_5, true),
        ] {
            let modcod = ModCod::find(modulation, rate).expect("a catalogued mode");
            let mut encoder = Dvbs2Encoder::new(modcod, short, true).expect("an encoder");
            for _ in 0..2 {
                encoder.frame(&transport(encoder.capacity(), 81), &mut symbols);
            }
        }
        let mut very_low = VlSnrEncoder::new(CATALOGUE[0]).expect("an encoder");
        for _ in 0..2 {
            very_low.frame(&transport(very_low.capacity(), 83), &mut symbols);
        }
        let mut decoder = Dvbs2Decoder::new();
        decoder.hold(4_096);
        let held = room(&decoder);
        assert!(held[0] > 100, "{} codecs", held[0]);
        assert_eq!(held[1], CATALOGUE.len());
        assert_eq!(held[2], 0);
        let mut received = Dvbs2Output::holding();
        for block in symbols.chunks(4_096) {
            received.clear();
            decoder.push(block, &mut received);
        }
        assert_eq!(decoder.metrics.frames_ok, 8);
        assert_eq!(decoder.metrics.frames_bad, 0);
        assert_eq!(room(&decoder), held);
        decoder.reset();
        assert_eq!(room(&decoder), held);
        decoder.superframes(true);
        assert_eq!(room(&decoder)[2], coding::every().len());
        assert_eq!(room(&decoder)[..2], held[..2]);
    }

    #[test]
    fn noise_yields_neither_a_frame_nor_a_packet() {
        let mut state = 0x0c0f_fee1u32;
        let noise: Vec<Complex<f32>> = (0..200_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                Complex::new(
                    (state >> 16) as f32 / 32_768.0 - 1.0,
                    (state & 0xFFFF) as f32 / 32_768.0 - 1.0,
                )
            })
            .collect();
        let mut decoder = Dvbs2Decoder::new();
        let mut received = Dvbs2Output::default();
        decoder.push(&noise, &mut received);
        assert!(received.packets.is_empty());
        assert_eq!(decoder.metrics.frames_ok, 0);
    }

    fn assert_scoped(seen: &[(usize, f32)], sizes: &[usize], what: &str) {
        let mut order: Vec<usize> = seen.iter().map(|&(size, _)| size).collect();
        order.dedup();
        assert_eq!(order, sizes, "{what}");
        for &(size, evm) in seen {
            assert!(evm < 0.05, "{what}: {size} points at {evm} EVM");
        }
    }

    #[test]
    fn very_low_signal_frames_feed_the_scope_their_own_constellation() {
        use super::super::vlsnr::{VlMode, VlSnrEncoder};

        for (header, size) in [(0u8, 4), (9, 2), (4, 2)] {
            let mode = VlMode::from_header(header).expect("a catalogued mode");
            let mut encoder = VlSnrEncoder::new(mode).expect("a supported mode");
            let mut symbols = Vec::new();
            for chunk in transport(3 * encoder.capacity(), 61).chunks(encoder.capacity()) {
                encoder.frame(chunk, &mut symbols);
            }
            let seen = scoped(&mut Dvbs2Decoder::new(), &symbols, 4096);
            assert_scoped(&seen, &[size], mode.label);
        }
    }

    #[test]
    fn the_scope_table_follows_the_frame_type() {
        use super::super::vlsnr::{VlMode, VlSnrEncoder};

        let mode = VlMode::from_header(9).expect("BPSK 1/5 short");
        let mut very_low = VlSnrEncoder::new(mode).expect("a supported mode");
        let modcod = ModCod::find(Modulation::Apsk16, Rate::R3_4).expect("16APSK 3/4");
        let mut normal = Dvbs2Encoder::new(modcod, false, true).expect("an encoder");
        let mut symbols = Vec::new();
        for _ in 0..2 {
            very_low.frame(&transport(very_low.capacity(), 63), &mut symbols);
        }
        for _ in 0..2 {
            normal.frame(&transport(normal.capacity(), 65), &mut symbols);
        }
        very_low.frame(&transport(very_low.capacity(), 67), &mut symbols);
        very_low.frame(&transport(very_low.capacity(), 69), &mut symbols);
        let seen = scoped(&mut Dvbs2Decoder::new(), &symbols, 4096);
        assert_scoped(&seen, &[2, 16, 2], "BPSK, 16APSK, BPSK");
    }
}
