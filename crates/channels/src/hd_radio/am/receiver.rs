use num_complex::Complex;
use sdrmm_modem::constellation::ConstellationError;

use super::{
    super::{
        frame::{AudioProgram, Frame, Shape},
        kept::Kept,
        receiver::Block,
        sis::Station,
    },
    acquire::Acquire,
    decode::Decoder,
    layout::Mode,
    sync::{State, Sync},
};

/// PIDS frames in a row that may fail their CRC before the lock counts as false.
const LOST_PIDS: u8 = 16;

/// The AM receiver from input samples to station information and HDC packets: hybrid (MA1)
/// and all digital (MA3).
pub struct Receiver {
    acquire: Acquire,
    sync: Sync,
    decoder: Decoder,
    pub frame: Frame,
    pub p3: Frame,
    pub station: Station,
    pub p1_ok: u32,
    pub p1_bad: u32,
    pub p3_ok: u32,
    pub p3_bad: u32,
    pids_failures: u8,
}

impl Receiver {
    pub fn new() -> Result<Self, ConstellationError> {
        Ok(Self {
            acquire: Acquire::new(),
            sync: Sync::new()?,
            decoder: Decoder::new(),
            frame: Frame::new(Shape::AM_P1),
            p3: Frame::new(Shape::MA3_P3),
            station: Station::default(),
            p1_ok: 0,
            p1_bad: 0,
            p3_ok: 0,
            p3_bad: 0,
            pids_failures: 0,
        })
    }

    pub fn locked(&self) -> bool {
        self.sync.state == State::Locked
    }

    pub fn mer_db(&self) -> f32 {
        self.sync.mer_db
    }

    /// The MER of the sidebands that carry P3, while P3 is sent.
    pub fn p3_mer_db(&self) -> Option<f32> {
        (self.locked() && !self.sync.control.reduced_bandwidth).then_some(self.sync.p3_mer_db)
    }

    pub fn offset_hz(&self) -> f64 {
        self.acquire.offset_hz()
    }

    pub fn bit_error_rate(&self) -> f32 {
        self.decoder.bit_error_rate
    }

    pub fn mode(&self) -> Mode {
        self.sync.mode
    }

    /// The last block's first `symbols` symbols of equalised upper primary data cells.
    pub fn points(&self, symbols: usize) -> impl Iterator<Item = Complex<f32>> + '_ {
        self.sync.points(symbols)
    }

    /// The P1 frame, then the P3 one.
    pub fn frames(&self) -> impl Iterator<Item = &Frame> {
        [&self.frame, &self.p3].into_iter()
    }

    /// What the PDU headers of whichever logical channel carries `program` say about it.
    pub fn program(&self, program: usize) -> Option<AudioProgram> {
        self.frames()
            .map(|frame| frame.programs[program])
            .find(|heard| heard.seen)
    }

    /// What `program`'s service data last said is playing, on whichever channel carries it.
    pub fn now_playing(&self, program: usize) -> &Kept {
        self.frames()
            .map(|frame| &frame.now_playing[program])
            .find(|playing| playing.as_deref().is_some())
            .unwrap_or(&self.frame.now_playing[program])
    }

    /// Takes samples up to the end of the next block; returns how many it took and, when a
    /// block was complete, what it brought.
    pub fn push(&mut self, iq: &[Complex<f32>]) -> (usize, Option<Block>) {
        let taken = self.acquire.push(iq);
        if !self.acquire.full() {
            return (taken, None);
        }
        (taken, Some(self.block()))
    }

    fn block(&mut self) -> Block {
        let tracking = self.locked().then_some(self.sync.tracking).flatten();
        self.acquire.process(tracking, &mut self.sync.bins);
        let was_locked = self.locked();
        if !was_locked {
            self.sync.state = State::Coarse;
        }
        let outcome = self.sync.process();
        if let Some(symbols) = outcome.delay {
            self.acquire.delay(symbols);
        }
        if !was_locked && self.locked() {
            self.decoder.reset();
            self.frame.reset();
            self.p3.reset();
            self.pids_failures = 0;
        }
        let mut block = Block::default();
        let Some(index) = outcome.block else {
            return block;
        };
        if !self.take_pids() {
            return block;
        }
        block.pids = Some(self.pids_failures == 0);
        let control = self.sync.control;
        let ready = self.decoder.push(
            index,
            &self.sync.cells,
            self.sync.mode,
            control.reduced_bandwidth,
        );
        block.window = ready.p1;
        if ready.p1 {
            self.frame.push(&self.decoder.p1);
            let ok = self.frame.decoded();
            block.p1 = Some(ok);
            count(ok, &mut self.p1_ok, &mut self.p1_bad);
        }
        if let Some(mode) = ready.p3 {
            let shape = match mode {
                Mode::Ma1 => Shape::MA1_P3,
                Mode::Ma3 => Shape::MA3_P3,
            };
            if self.p3.shape() != shape {
                self.p3.reshape(shape);
            }
            self.p3.push(&self.decoder.p3[..mode.p3_bits()]);
            let ok = self.p3.decoded();
            count(ok, &mut self.p3_ok, &mut self.p3_bad);
        }
        block
    }

    /// Decodes the block's PIDS frame; returns false when too many failed in a row and the
    /// lock was dropped.
    fn take_pids(&mut self) -> bool {
        let control = self.sync.control;
        let inner_off = self.sync.mode == Mode::Ma1 && control.reduced_bandwidth;
        self.decoder.decode_pids(&self.sync.pids, inner_off);
        if self.station.push(&self.decoder.pids) {
            self.pids_failures = 0;
            return true;
        }
        self.pids_failures = self.pids_failures.saturating_add(1);
        if self.pids_failures >= LOST_PIDS {
            self.pids_failures = 0;
            self.sync.state = State::Searching;
            return false;
        }
        true
    }
}

fn count(ok: bool, good: &mut u32, bad: &mut u32) {
    let counter = if ok { good } else { bad };
    *counter = counter.saturating_add(1);
}
