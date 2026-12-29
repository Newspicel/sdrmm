//! Bursts onto the air: one timeslot of a mobile, or both of a repeater's output.

use std::collections::VecDeque;

use sdrmm_modem::{
    cpm::{CpmMod, c4fm::c4fm_params},
    keying::Burst,
    synth::dibits,
};

use super::Sample;
use crate::dmr::{
    BAUD, BURST_SYMBOLS, DEVIATION_HZ, INPUT_RATE_HZ, RRC_ALPHA, SLOT_SYMBOLS, SUPERFRAME_STRIDE,
    air::{Activity, SHORT_LC_LCSS, Sender, activity_update, cach, idle_burst},
};

const SAMPLES_PER_FRAME: usize = SUPERFRAME_STRIDE * (INPUT_RATE_HZ / BAUD) as usize;
/// Idle frames a repeater sends first, so a radio is in step when the call starts.
const LEAD_FRAMES: usize = 3;
/// Idle frames a repeater stays up for once it has nothing more to say.
const TAIL_FRAMES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Framing {
    Simplex,
    DualSlot(u8),
    Repeater(u8),
}

/// What a keyer sends: one burst every 60 ms.
pub(super) trait Bursts {
    /// The next burst, `None` once there is nothing to send.
    fn next_burst(&mut self) -> Option<Vec<bool>>;

    /// The voice call under way, as a repeater announces it.
    fn activity(&self) -> Option<Activity> {
        None
    }
}

pub(super) struct Keyer {
    framing: Framing,
    cpm: CpmMod,
    envelope: Burst,
    idle: Vec<bool>,
    fragments: [Vec<bool>; 4],
    fragment: usize,
    tail: usize,
    up: bool,
    block: Vec<Sample>,
    iq: VecDeque<Sample>,
}

impl Keyer {
    pub(super) fn new(framing: Framing, color_code: u8) -> Self {
        Self {
            framing,
            cpm: CpmMod::new(c4fm_params(INPUT_RATE_HZ, BAUD, DEVIATION_HZ, RRC_ALPHA)),
            envelope: Burst::new(INPUT_RATE_HZ),
            idle: Sender::Base.sourced(idle_burst(color_code)),
            fragments: activity_update([None; 2]),
            fragment: 0,
            tail: 0,
            up: false,
            block: Vec::new(),
            iq: VecDeque::with_capacity(SAMPLES_PER_FRAME),
        }
    }

    pub(super) fn generate(&mut self, out: &mut [Sample], source: &mut impl Bursts) -> usize {
        let mut written = 0;
        while written < out.len() {
            if self.iq.is_empty() && !self.refill(source) {
                break;
            }
            let take = self.iq.len().min(out.len() - written);
            for (slot, sample) in out[written..].iter_mut().zip(self.iq.drain(..take)) {
                *slot = sample;
            }
            written += take;
        }
        written
    }

    /// Makes the next stretch of signal; false once the carrier is down and stays down.
    fn refill(&mut self, source: &mut impl Bursts) -> bool {
        let burst = source.next_burst();
        match self.framing {
            Framing::Simplex => self.mobile(burst, Sender::Mobile, 0),
            Framing::DualSlot(slot) => {
                let lead = usize::from(slot == 2) * SLOT_SYMBOLS;
                self.mobile(burst, Sender::Direct(slot), lead)
            }
            Framing::Repeater(slot) => self.repeater(burst, slot, source.activity()),
        }
    }

    fn mobile(&mut self, burst: Option<Vec<bool>>, sender: Sender, lead: usize) -> bool {
        let Some(burst) = burst else {
            return false;
        };
        let mut symbols = vec![None; SUPERFRAME_STRIDE];
        let slot = &mut symbols[lead..lead + BURST_SYMBOLS];
        for (symbol, dibit) in slot.iter_mut().zip(dibits(&sender.sourced(burst))) {
            *symbol = Some(dibit);
        }
        let keyed = self.cpm.keyed(&symbols);
        self.iq.extend(keyed.into_iter().take(SAMPLES_PER_FRAME));
        true
    }

    fn repeater(&mut self, burst: Option<Vec<bool>>, slot: u8, activity: Option<Activity>) -> bool {
        let Some(burst) = burst else {
            if self.tail > 0 {
                self.tail -= 1;
                self.frame(None, slot, activity);
                return true;
            }
            return self.key_down();
        };
        if !self.up {
            self.up = true;
            for _ in 0..LEAD_FRAMES {
                self.frame(None, slot, activity);
            }
        }
        self.tail = TAIL_FRAMES;
        self.frame(Some(&Sender::Base.sourced(burst)), slot, activity);
        true
    }

    /// One 60 ms frame of both timeslots, each behind its CACH.
    fn frame(&mut self, burst: Option<&[bool]>, own: u8, activity: Option<Activity>) {
        let mut symbols = Vec::with_capacity(SUPERFRAME_STRIDE);
        for slot in 1..=2 {
            if self.fragment == 0 {
                let on = |slot| activity.filter(|_| slot == own);
                self.fragments = activity_update([on(1), on(2)]);
            }
            let at = self.fragment;
            self.fragment = (at + 1) % SHORT_LC_LCSS.len();
            symbols.extend(dibits(&cach(slot, SHORT_LC_LCSS[at], &self.fragments[at])));
            let sent = burst.filter(|_| slot == own).unwrap_or(&self.idle);
            symbols.extend(dibits(sent));
        }
        self.block.clear();
        self.cpm.modulate(&symbols, &mut self.block);
        self.take_block();
    }

    fn take_block(&mut self) {
        for sample in &self.block {
            let gain = self.envelope.next(true).unwrap_or(0.0);
            self.iq.push_back(sample * gain);
        }
    }

    fn key_down(&mut self) -> bool {
        if !std::mem::take(&mut self.up) {
            return false;
        }
        self.block.clear();
        self.cpm.flush(&mut self.block);
        self.take_block();
        let last = self.block.last().copied().unwrap_or_default();
        while let Some(gain) = self.envelope.next(false) {
            self.iq.push_back(last * gain);
        }
        self.fragment = 0;
        true
    }
}
