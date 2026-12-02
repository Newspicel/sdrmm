//! Segment and field framing: the timing loop on the segment sync, field sync detection and
//! the field count on the input side, and on the equalizer's output the choice of what each
//! symbol is trained on, decided by, and where it goes.

use num_complex::Complex;
use sdrmm_modem::atsc::{
    DATA_SEGMENTS, DATA_SYMBOLS, FIELD_SEGMENTS, LEVELS, PACKET, SEGMENT, SEGMENT_SYNC,
    field_sync::{self, KNOWN, PN63, PN63_AT, PN511, PN511_AT, PRECODE_AT},
};

use super::{Receiver, TAP_SYMBOLS, equalizer::Equalizer};

/// The symbol of a segment at which its sync's timing is measured, its last sample in reach.
pub const TIMING_AT: usize = 6;
/// The slope, per symbol of timing error, of the sync correlation's early-late power
/// difference over its sum.
const DETECTOR_SLOPE: f64 = 0.2;
/// The timing loop's gears: until a count of tracked segments, the share of the measured
/// error corrected at once and the share that goes into the rate. The loop starts wide to pull
/// in what acquisition left and narrows, as the sync's own data noise would jitter it.
const GEARS: [(usize, f64, f64); 4] = [
    (64, 0.08, 3e-3),
    (512, 0.03, 4e-4),
    (2048, 0.01, 5e-5),
    (usize::MAX, 0.004, 8e-6),
];
/// The sync correlation, against its nominal, below which a segment counts as weak.
const WEAK_SYNC: f32 = 0.35;
/// Weak segments in a row after which the receiver starts over: once the sync has held, and
/// right after acquisition, where a weak sync means acquisition was fooled.
const LOST_SEGMENTS: usize = 400;
const UNPROVEN_SEGMENTS: usize = 40;
const SYNC_SMOOTHING: f32 = 0.05;
/// A field sync correlates at least this well with the PN511, against its nominal.
const FIELD_SYNC: f32 = 0.55;
/// Missed field syncs in a row after which the field count is dropped.
const LOST_FIELDS: usize = 3;
/// Equalizer steps: on the known field sync, and led by decisions. Led by decisions it adapts
/// on one symbol in [`TRACK_EVERY`], which follows the channel as well for a fraction of the
/// work.
const TRAIN_RATE: f32 = 0.3;
const TRACK_RATE: f32 = 0.02;
const TRACK_EVERY: usize = 2;
const NOISE_SMOOTHING: f32 = 0.002;

/// What the segment on the equalizer's output is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    FieldSync { inverted: bool },
    Data(usize),
}

impl Receiver {
    /// Measures the segment sync's timing from its correlation half a symbol early and late,
    /// compared in power so the carrier phase cannot bias it, and steers the time and rate.
    pub(super) fn track_timing(&mut self) {
        let eighth = Complex::from_polar(1.0f32, std::f32::consts::FRAC_PI_4);
        let mut early = Complex::new(0.0f32, 0.0);
        let mut late = Complex::new(0.0f32, 0.0);
        for k in 0..SEGMENT_SYNC.len() {
            let turn = self.sync_turn[k] * (SEGMENT_SYNC[k] / 5.0);
            early +=
                self.interpolator.at(&self.pending, self.sync_at[k] - 0.5) * turn * eighth.conj();
            late += self.interpolator.at(&self.pending, self.sync_at[k] + 0.5) * turn * eighth;
        }
        let (late, early) = (f64::from(late.norm_sqr()), f64::from(early.norm_sqr()));
        if late + early <= 0.0 {
            return;
        }
        let error = (-(late - early) / ((late + early) * DETECTOR_SLOPE)).clamp(-0.5, 0.5);
        let (_, timing, rate) = GEARS
            .into_iter()
            .find(|&(until, _, _)| self.tracked < until)
            .unwrap_or(GEARS[GEARS.len() - 1]);
        self.tracked = self.tracked.saturating_add(1);
        self.position -= timing * error;
        self.carrier.shift(-timing * error);
        self.rate -= rate * error / SEGMENT as f64;
        self.carrier.retime(self.rate);
    }

    /// Once the input has passed a segment: the AGC, the sync's health and the field count.
    pub(super) fn segment_end(&mut self) {
        self.carrier.level();
        let sync = (self.raw[0] - self.raw[1] - self.raw[2] + self.raw[3]) / 20.0;
        self.sync_quality += SYNC_SMOOTHING * (sync - self.sync_quality);
        if self.sync_quality < WEAK_SYNC {
            self.weak += 1;
            let limit = if self.proven {
                LOST_SEGMENTS
            } else {
                UNPROVEN_SEGMENTS
            };
            if self.weak > limit {
                self.lose_lock();
                return;
            }
        } else {
            self.weak = 0;
            self.proven = true;
        }
        self.count_fields();
    }

    /// Checks whether the segment just passed is a field sync and moves the field count on.
    fn count_fields(&mut self) {
        let (pn511, middle) = self.field_sync_correlation();
        let found = pn511 > FIELD_SYNC;
        match self.field {
            Some(0) if found => self.misses = 0,
            Some(0) => {
                self.misses += 1;
                if self.misses > LOST_FIELDS {
                    self.field = None;
                    return;
                }
            }
            _ if found => {
                self.field = Some(0);
                self.misses = 0;
            }
            _ => {}
        }
        if self.field == Some(0) {
            let passed = if found { middle < 0.0 } else { self.inverted };
            self.inverted = !passed;
            self.field_bad = self.decoder.statistics().packets_bad - self.bad_in_field;
            self.bad_in_field = self.decoder.statistics().packets_bad;
        }
        self.field = self.field.map(|index| (index + 1) % FIELD_SEGMENTS);
    }

    /// The segment's correlation with the PN511 and with the middle PN63, each 1 at nominal.
    fn field_sync_correlation(&self) -> (f32, f32) {
        let correlate = |at: usize, bits: &[bool]| {
            let sum: f32 = bits
                .iter()
                .zip(&self.raw[at..at + bits.len()])
                .map(|(&bit, &value)| if bit { value } else { -value })
                .sum();
            sum / (5.0 * bits.len() as f32)
        };
        (correlate(PN511_AT, &PN511), correlate(PN63_AT[1], &PN63))
    }

    /// Decides one equalizer output, adapts the equalizer, and feeds the back end.
    pub(super) fn output(&mut self, output: f32, packets: &mut Vec<[u8; PACKET]>) {
        let place = self.out_place;
        if place == 0 {
            self.kind = self.next_kind();
        }
        let (decision, rate) = match self.kind {
            _ if place < SEGMENT_SYNC.len() => (SEGMENT_SYNC[place], TRACK_RATE),
            Kind::FieldSync { inverted } => self.field_sync_target(place, output, inverted),
            Kind::Data(index) => (
                self.data_decision(index, place, output, packets),
                TRACK_RATE,
            ),
            Kind::Unknown => (slice(output), TRACK_RATE),
        };
        let rate = if rate == TRACK_RATE && !place.is_multiple_of(TRACK_EVERY) {
            0.0
        } else {
            rate
        };
        self.equalizer
            .decide(output, decision, Equalizer::step(rate));
        if place >= SEGMENT - self.latest.len() {
            self.latest[place + self.latest.len() - SEGMENT] = decision;
        }
        self.out_place += 1;
        if self.out_place == SEGMENT {
            self.out_place = 0;
            if matches!(self.kind, Kind::Data(_)) {
                self.previous = self.latest;
            }
        }
    }

    /// The segment the equalizer starts to put out: it is the one the input is in.
    fn next_kind(&self) -> Kind {
        match self.field {
            Some(0) => Kind::FieldSync {
                inverted: self.inverted,
            },
            Some(index) => Kind::Data(index - 1),
            None => Kind::Unknown,
        }
    }

    fn field_sync_target(&self, place: usize, output: f32, inverted: bool) -> (f32, f32) {
        if place < KNOWN {
            (field_sync::known(place, inverted), TRAIN_RATE)
        } else if place >= PRECODE_AT {
            (self.previous[place - PRECODE_AT], TRAIN_RATE)
        } else {
            (if output < 0.0 { -5.0 } else { 5.0 }, TRACK_RATE)
        }
    }

    fn data_decision(
        &mut self,
        index: usize,
        place: usize,
        output: f32,
        packets: &mut Vec<[u8; PACKET]>,
    ) -> f32 {
        let symbol = place - SEGMENT_SYNC.len();
        if symbol == 0 {
            self.decoder.begin(index % DATA_SEGMENTS);
        }
        let decision = self.decoder.push(output);
        self.noise += NOISE_SMOOTHING * ((output - decision).powi(2) - self.noise);
        if self.tapping {
            self.tap.push(output);
            self.tapping = self.tap.len() < TAP_SYMBOLS;
        }
        if symbol + 1 == DATA_SYMBOLS {
            self.decoder.finish(packets);
            let ok = self.decoder.statistics().packets_ok;
            self.quiet = if ok > self.last_ok {
                0
            } else {
                self.quiet.saturating_add(1)
            };
            self.last_ok = ok;
        }
        decision
    }
}

/// The nearest of the eight levels.
fn slice(value: f32) -> f32 {
    let index = f32::midpoint(value, 7.0).round().clamp(0.0, 7.0) as usize;
    LEVELS[index]
}
