use sdrmm_decoder::Tally;
use serde_json::Value;

use super::{
    frame::{CODED_BITS, FrameBytes, FrameDecoder, FrameHeader, HEADER_BITS, UW},
    oqpsk::HR_CODED_BITS,
    satellite::SatelliteResolver,
    state::SuperframeLockStateMachine,
    su::{self, AeroUserData, Reassembler, SU_LEN},
};

const UW_TOLERANCE: u32 = 2;
const FLYWHEEL_TOLERANCE: u32 = 6;
const UW_BITS: u32 = 32;
/// How many bits early a unique word may end and still begin the next frame of the stream.
const SLIP_BITS: u32 = 2;

pub(super) type Unit = [u8; SU_LEN];

/// The signal units of the longest frame, the 10.5 kbit/s one: its coded bits at rate 1/2,
/// twelve bytes a unit.
pub(super) const FRAME_UNITS: usize = HR_CODED_BITS / 2 / 8 / SU_LEN;
/// Room for the signal units and user messages the frames of one block let go.
const FLUSH_ROOM: usize = 2 * FRAME_UNITS;

pub(super) struct DecodedFrame {
    pub header: FrameHeader,
    /// The frame's units, none where one failed its CRC; `unit_count` of them are read.
    pub units: [Option<Unit>; FRAME_UNITS],
    pub unit_count: usize,
    pub fec_corrected: u32,
    /// The sample its last bit came at, which the same frame from the other detector shares.
    pub ended: u64,
}

impl DecodedFrame {
    fn new(frame: FrameBytes<'_>, ended: u64) -> Self {
        let read = frame.bytes.as_chunks::<SU_LEN>().0;
        Self {
            header: frame.header,
            units: std::array::from_fn(|at| {
                read.get(at).filter(|unit| su::su_crc_ok(*unit)).copied()
            }),
            unit_count: read.len().min(FRAME_UNITS),
            fec_corrected: frame.fec_corrected,
            ended,
        }
    }

    fn units(&self) -> &[Option<Unit>] {
        &self.units[..self.unit_count]
    }

    /// Fills the units this frame failed with `other`'s, the same frame from another detector.
    fn merge(&mut self, other: &Self, prefer_other_header: bool) {
        for (unit, alternative) in self.units.iter_mut().zip(other.units) {
            if unit.is_none() {
                *unit = alternative;
            }
        }
        if prefer_other_header {
            self.header = other.header;
        }
        self.fec_corrected = self.fec_corrected.min(other.fec_corrected);
    }
}

struct Pending {
    source: usize,
    arrived: u64,
    merged: bool,
    frame: DecodedFrame,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MergeTiming {
    pub window: u64,
    pub settle: u64,
}

pub(super) struct FrameSink {
    reassembler: Reassembler,
    /// Frames waiting for their twin from the other detector, in the order they ended.
    pending: Vec<Pending>,
    merge: Option<MergeTiming>,
    pub lock: SuperframeLockStateMachine,
    pub resolver: SatelliteResolver,
    pub su_events: Vec<Value>,
    pub users: Vec<AeroUserData>,
    pub last_header: Option<FrameHeader>,
    pub last_fec_corrected: Option<u32>,
}

impl FrameSink {
    pub(super) fn new(merge: Option<MergeTiming>) -> Self {
        Self {
            reassembler: Reassembler::default(),
            pending: Vec::with_capacity(4),
            merge,
            lock: SuperframeLockStateMachine::new(),
            resolver: SatelliteResolver::default(),
            su_events: Vec::with_capacity(FLUSH_ROOM),
            users: Vec::with_capacity(FLUSH_ROOM),
            last_header: None,
            last_fec_corrected: None,
        }
    }

    pub(super) fn has_output(&self) -> bool {
        !self.users.is_empty() || !self.su_events.is_empty()
    }

    /// Takes a frame one detector let go at sample `now`, booking signal units no detector
    /// passed the CRC of in `losses`. Frames the two detectors ended together are one.
    pub(super) fn offer(
        &mut self,
        source: usize,
        now: u64,
        frame: DecodedFrame,
        losses: &mut Tally,
    ) {
        let Some(merge) = self.merge else {
            self.flush(&frame, losses);
            return;
        };
        let twin = self.pending.iter_mut().find(|pending| {
            !pending.merged
                && pending.source != source
                && pending.frame.ended.abs_diff(frame.ended) < merge.window
        });
        if let Some(twin) = twin {
            twin.merged = true;
            twin.frame.merge(&frame, source > twin.source);
            return;
        }
        let at = self
            .pending
            .partition_point(|pending| pending.frame.ended <= frame.ended);
        self.pending.insert(
            at,
            Pending {
                source,
                arrived: now,
                merged: false,
                frame,
            },
        );
    }

    /// Flushes waiting frames in the order they ended: one both detectors gave at once, one
    /// alone once it waited `settle` and no other detector still holds a frame that ended with
    /// it. `held` gives, by detector, where its held frame ended.
    pub(super) fn expire(&mut self, now: u64, held: &[Option<u64>], losses: &mut Tally) {
        let Some(merge) = self.merge else {
            return;
        };
        while let Some(first) = self.pending.first() {
            let twin_held = held.iter().enumerate().any(|(source, ended)| {
                source != first.source
                    && ended.is_some_and(|ended| ended.abs_diff(first.frame.ended) < merge.window)
            });
            let settled = now.saturating_sub(first.arrived) >= merge.settle;
            if !first.merged && (twin_held || !settled) {
                return;
            }
            let first = self.pending.remove(0);
            self.flush(&first.frame, losses);
        }
    }

    /// Flushes every frame still waiting for a twin, as when the stream ends.
    pub(super) fn drain(&mut self, losses: &mut Tally) {
        for pending in std::mem::take(&mut self.pending) {
            self.flush(&pending.frame, losses);
        }
    }

    fn flush(&mut self, frame: &DecodedFrame, losses: &mut Tally) {
        self.last_header = Some(frame.header);
        self.last_fec_corrected = Some(frame.fec_corrected);
        self.lock.update(frame.header);
        let failed = frame.units().iter().filter(|unit| unit.is_none()).count();
        losses.reject(u32::try_from(failed).unwrap_or(u32::MAX));
        for unit in frame.units().iter().flatten() {
            if let Some(event) = su::parse_p_su(unit) {
                self.resolver.observe(&event);
                self.su_events.push(event);
            }
            if let Some(user) = self.reassembler.push(unit) {
                self.users.push(user);
            }
        }
        *losses += std::mem::take(&mut self.reassembler.lost);
    }
}

/// One detector's run of the P-channel's unbroken code. Each frame waits for the first
/// interleaver block of the next to settle its last bits, or goes at its edge once no unique
/// word ended where the next had to begin.
pub(super) struct FrameStream {
    decoder: FrameDecoder,
    word_bits: u32,
    held: Option<Held>,
}

struct Held {
    ended: u64,
    age: u32,
    followed: bool,
}

impl FrameStream {
    pub(super) fn new(rate_bps: u32, word_bits: u32) -> Self {
        Self {
            decoder: FrameDecoder::new(rate_bps),
            word_bits,
            held: None,
        }
    }

    /// Counts one more bit; true when a unique word ending on it would begin the frame after
    /// the held one.
    pub(super) fn tick(&mut self) -> bool {
        let Some(held) = &mut self.held else {
            return false;
        };
        held.age = held.age.saturating_add(1);
        !held.followed && (self.word_bits - SLIP_BITS..=self.word_bits).contains(&held.age)
    }

    /// The coded bits of one interleaver block.
    pub(super) const fn block_bits(&self) -> usize {
        self.decoder.block_bits()
    }

    /// Takes whole interleaver blocks of the frame arriving, the first letting go the frame it
    /// continues.
    pub(super) fn blocks(&mut self, coded: &[f32]) -> Option<DecodedFrame> {
        let frame = self.decoder.push(coded)?;
        Some(DecodedFrame::new(frame, self.held.take()?.ended))
    }

    /// Ends the frame arriving, whose last bit came at sample `at`.
    pub(super) fn complete(&mut self, header: FrameHeader, at: u64) {
        self.decoder.end(header);
        self.held = Some(Held {
            ended: at,
            age: 0,
            followed: false,
        });
    }

    /// Settles a bit spent hunting: a unique word where the next frame was `due` keeps the held
    /// frame waiting for it, while any other word, or none by the time it was due, lets it go.
    pub(super) fn hunted(&mut self, found: bool, due: bool) -> Option<DecodedFrame> {
        let held = self.held.as_mut().filter(|held| !held.followed)?;
        if found && due {
            held.followed = true;
            return None;
        }
        if found || held.age >= self.word_bits {
            return self.finish();
        }
        None
    }

    /// Lets the held frame go at its edge and drops a frame cut short.
    pub(super) fn finish(&mut self) -> Option<DecodedFrame> {
        let frame = self.decoder.finish()?;
        Some(DecodedFrame::new(frame, self.held.take()?.ended))
    }

    /// Where the frame waiting for its successor ended.
    pub(super) fn held_end(&self) -> Option<u64> {
        self.held.as_ref().map(|held| held.ended)
    }
}

pub(super) struct Framer {
    stream: FrameStream,
    shift: u32,
    buffer: Vec<f32>,
    collecting: bool,
    flywheel: bool,
}

impl Framer {
    pub(super) fn new(rate_bps: u32, flywheel: bool) -> Self {
        Self {
            stream: FrameStream::new(rate_bps, UW_BITS),
            shift: 0,
            buffer: Vec::with_capacity(HEADER_BITS + CODED_BITS),
            collecting: false,
            flywheel,
        }
    }

    /// Takes one bit, sampled at `at`, and returns a frame once one is let go.
    pub(super) fn push(&mut self, soft: f32, hard: u8, at: u64) -> Option<DecodedFrame> {
        let due = self.stream.tick();
        self.shift = (self.shift << 1) | u32::from(hard);
        if self.collecting {
            return self.collect(soft, at);
        }
        let errors = (self.shift ^ UW).count_ones();
        self.collecting =
            errors <= UW_TOLERANCE || (self.flywheel && due && errors <= FLYWHEEL_TOLERANCE);
        self.stream.hunted(self.collecting, due)
    }

    /// Hands each interleaver block on as it fills, so the frame before goes on the first.
    fn collect(&mut self, soft: f32, at: u64) -> Option<DecodedFrame> {
        self.buffer.push(soft);
        let coded = self.buffer.len().checked_sub(HEADER_BITS)?;
        let block = self.stream.block_bits();
        if coded == 0 || !coded.is_multiple_of(block) {
            return None;
        }
        let let_go = self
            .stream
            .blocks(&self.buffer[self.buffer.len() - block..]);
        if coded == CODED_BITS {
            self.collecting = false;
            let header = FrameHeader::from_soft_bits(&self.buffer[..HEADER_BITS]);
            self.stream.complete(header, at);
            self.buffer.clear();
        }
        let_go
    }

    /// Lets the frame waiting for its successor go, as when the stream ends.
    pub(super) fn finish(&mut self) -> Option<DecodedFrame> {
        self.stream.finish()
    }

    /// Drops the frame arriving, as when the stream ends inside it. True when one was.
    pub(super) fn cut(&mut self) -> bool {
        self.buffer.clear();
        std::mem::take(&mut self.collecting)
    }

    pub(super) fn held_end(&self) -> Option<u64> {
        self.stream.held_end()
    }
}
