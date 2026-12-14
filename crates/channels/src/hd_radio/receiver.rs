use num_complex::Complex;

use super::{
    acquire::Acquire,
    decode::{Backup, Decoder, Extended},
    frame::{AudioProgram, Frame, Shape},
    kept::Kept,
    layout::{BACKUP_LANE, BLOCKS, Carries, LANES, Lane, Main, backup, lanes, main},
    sis::Station,
    sync::{State, Sync},
};

/// PIDS frames in a row that may fail their CRC before the lock counts as false: a block
/// sync on a sample slip or a wrong control word reads nothing at all.
const LOST_PIDS: u8 = 8;

/// What one block brought.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Block {
    /// A PIDS frame was decoded; whether it passed its CRC.
    pub pids: Option<bool>,
    /// A P1 frame was decoded; whether its control word was valid.
    pub p1: Option<bool>,
    /// A P2 frame was decoded; whether its control word was valid.
    pub p2: Option<bool>,
    /// A P3 or P4 frame was decoded; whether its control word was valid.
    pub extended: [Option<bool>; LANES],
    /// The block closed the span bit rates are measured over.
    pub window: bool,
}

/// A logical channel whose frames carry programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logical {
    P1,
    P2,
    /// P3 or P4, by extended lane.
    Lane(usize),
}

/// The hybrid FM receiver from input samples to station information and HDC packets.
pub struct Receiver {
    acquire: Acquire,
    sync: Sync,
    decoder: Decoder,
    extended: Extended,
    backup: Backup,
    /// The service mode the logical channels are set up for.
    lane_mode: Option<u8>,
    main: Main,
    pub frame: Frame,
    pub p2: Frame,
    /// The P3 and P4 frames of the extended partitions.
    pub lanes: [Frame; LANES],
    pub station: Station,
    pub p1_ok: u32,
    pub p1_bad: u32,
    pub p2_ok: u32,
    pub p2_bad: u32,
    pub extended_ok: u32,
    pub extended_bad: u32,
    pids_failures: u8,
}

impl Receiver {
    pub fn new() -> Self {
        Self {
            acquire: Acquire::new(),
            sync: Sync::new(),
            decoder: Decoder::new(),
            extended: Extended::new(),
            backup: Backup::new(),
            lane_mode: None,
            main: main(1),
            frame: Frame::new(Shape::P1),
            p2: Frame::new(Shape::sized(main(5).p2_bits)),
            lanes: std::array::from_fn(|lane| Frame::new(Shape::lane(Lane::wide(lane)))),
            station: Station::default(),
            p1_ok: 0,
            p1_bad: 0,
            p2_ok: 0,
            p2_bad: 0,
            extended_ok: 0,
            extended_bad: 0,
            pids_failures: 0,
        }
    }

    pub fn locked(&self) -> bool {
        self.sync.state == State::Locked
    }

    pub fn mer_db(&self) -> f32 {
        self.sync.mer_db
    }

    pub fn offset_hz(&self) -> f64 {
        self.acquire.offset_hz()
    }

    /// Coded bit errors of the primary main sidebands' frames, or of P1' where they carry
    /// none decoded alone.
    /// Whether the last P1 frame was decoded from both its copies.
    #[cfg(test)]
    pub fn p1_combined(&self) -> bool {
        self.backup.combined
    }

    pub fn bit_error_rate(&self) -> f32 {
        if self.main.p1_frames == 1 || self.main.p2_bits > 0 {
            self.decoder.errors
        } else {
            self.backup.errors
        }
    }

    pub fn service_mode(&self) -> u8 {
        self.sync.psmi
    }

    /// The P1 frame, then the P2, P3 and P4 ones.
    pub fn frames(&self) -> impl Iterator<Item = &Frame> {
        [&self.frame, &self.p2].into_iter().chain(&self.lanes)
    }

    pub fn logical(&self, channel: Logical) -> &Frame {
        match channel {
            Logical::P1 => &self.frame,
            Logical::P2 => &self.p2,
            Logical::Lane(lane) => &self.lanes[lane],
        }
    }

    /// What the PDU headers of whichever logical channel carries `program` say about it.
    pub fn program(&self, program: usize) -> Option<AudioProgram> {
        self.frames()
            .map(|frame| frame.programs[program])
            .find(|heard| heard.seen)
    }

    /// What `program`'s service data last said is playing, on whichever channel carries it.
    pub fn now_playing(&self, program: usize) -> &Kept {
        let frames = || self.frames().map(|frame| &frame.now_playing[program]);
        frames()
            .find(|playing| playing.as_deref().is_some())
            .unwrap_or(&self.frame.now_playing[program])
    }

    /// The last block's first `symbols` symbols of equalised QPSK data subcarriers.
    pub fn points(&self, symbols: usize) -> impl Iterator<Item = Complex<f32>> + '_ {
        self.sync.points(symbols)
    }

    pub fn data_carriers(&self) -> usize {
        self.sync.data_carriers()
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
        let step = self.acquire.process(tracking, &mut self.sync.bins);
        self.sync.retime(step);
        let was_locked = self.locked();
        if !was_locked {
            self.sync.state = State::Coarse;
        }
        let outcome = self.sync.process();
        if let Some((bins, symbols)) = outcome.shift {
            self.acquire.shift_carriers(bins);
            self.acquire.delay(symbols);
        }
        if !was_locked && self.locked() {
            self.lane_mode = None;
        }
        if self.locked() && self.lane_mode != Some(self.sync.psmi) {
            self.set_mode(self.sync.psmi);
        }
        let mut block = Block::default();
        if let Some(index) = outcome.block {
            self.take(index, was_locked, &mut block);
        }
        block
    }

    /// Decodes what block `index` of the frame completed. The block the lock was found in
    /// may straddle where blocks start, so the extended lanes, which would decode P1' from it
    /// at once, begin with the next.
    fn take(&mut self, index: usize, was_locked: bool, block: &mut Block) {
        let done = self.decoder.push(index, &self.sync.soft);
        let pids_ok = self.station.push(&self.decoder.pids);
        block.pids = Some(pids_ok);
        self.pids_failures = if pids_ok {
            0
        } else {
            self.pids_failures.saturating_add(1)
        };
        if self.pids_failures >= LOST_PIDS {
            self.pids_failures = 0;
            self.sync.state = State::Searching;
            return;
        }
        if was_locked {
            self.push_lanes(index, block);
        }
        if index + 1 < BLOCKS {
            return;
        }
        block.window = true;
        self.backup
            .end_frame(done.then(|| self.decoder.p1_mother()).flatten());
        if done && self.main.p1_frames == 1 {
            let held = self.frame.push(&self.decoder.p1);
            self.count_p1(held, block);
        }
        if done && self.main.p2_bits > 0 {
            self.p2.push(&self.decoder.p2);
            let ok = self.p2.decoded();
            block.p2 = Some(ok);
            count(ok, &mut self.p2_ok, &mut self.p2_bad);
        }
    }

    /// Counts a P1 frame; a bad one drops the lock.
    /// Counts a P1 frame good once a PDU in it decoded; a control word that failed loses lock.
    fn count_p1(&mut self, held: bool, block: &mut Block) {
        let ok = self.frame.decoded();
        block.p1 = Some(ok);
        count(ok, &mut self.p1_ok, &mut self.p1_bad);
        if !held {
            self.sync.state = State::Searching;
        }
    }

    /// Sets the logical channels up for service mode `psmi`.
    fn set_mode(&mut self, psmi: u8) {
        self.lane_mode = Some(psmi);
        self.main = main(psmi);
        self.decoder.set_main(self.main);
        self.frame.reshape(Shape::sized(self.main.p1_bits));
        if self.main.p2_bits > 0 {
            self.p2.reshape(Shape::sized(self.main.p2_bits));
        } else {
            self.p2.reset();
        }
        let lanes = lanes(psmi);
        self.extended.reset(lanes);
        self.backup.reset(backup(psmi));
        for (frame, lane) in self.lanes.iter_mut().zip(lanes) {
            let program = lane.filter(|lane| lane.carries == Carries::Program);
            frame.reshape(Shape::lane(program.unwrap_or(Lane::wide(0))));
        }
    }

    /// Decodes the P3, P4 and P1' frames block `index` completed. A bad P3 or P4 frame
    /// counts, but leaves the lock to the P1 and PIDS frames.
    fn push_lanes(&mut self, index: usize, block: &mut Block) {
        for lane in 0..LANES {
            if !self.extended.push(lane, index, &self.sync.extended[lane]) {
                continue;
            }
            self.lanes[lane].push(&self.extended.bits[lane]);
            let ok = self.lanes[lane].decoded();
            block.extended[lane] = Some(ok);
            count(ok, &mut self.extended_ok, &mut self.extended_bad);
        }
        if self.backup.push(index, &self.sync.extended[BACKUP_LANE]) {
            let held = self.frame.push(&self.backup.bits);
            self.count_p1(held, block);
        }
    }
}

fn count(ok: bool, good: &mut u32, bad: &mut u32) {
    let counter = if ok { good } else { bad };
    *counter = counter.saturating_add(1);
}
