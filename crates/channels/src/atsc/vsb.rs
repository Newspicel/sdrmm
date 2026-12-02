//! The ATSC 1.0 8-VSB receiver, A/53 Part 2: complex baseband at the symbol rate, centred
//! on the channel, to transport packets.
//!
//! Acquisition finds the pilot in a spectrum and the segment sync by correlation. A matched
//! filter read at fractional delays follows the segment sync's timing, a loop on the pilot
//! holds the carrier, and a decision feedback equalizer trained on each field sync and led by
//! the trellis decoder's decisions takes out the echoes before the back end of
//! [`sdrmm_modem::atsc::Decoder`].

mod acquire;
mod carrier;
mod equalizer;
mod framing;
mod interpolator;
#[cfg(test)]
mod tests;

use num_complex::Complex;
use sdrmm_decoder::{SymbolTap, broadcast::BroadcastStatus};
use sdrmm_modem::{
    atsc::{Decoder, LEVELS, PACKET, SEGMENT, SYMBOL_RATE, field_sync::PRECODE_LEN},
    cpm::Mapping,
};

use acquire::Acquirer;
use carrier::Carrier;
use equalizer::Equalizer;
use framing::Kind;
use interpolator::Interpolator;

/// The rate the receiver takes samples at: one a symbol.
pub const INPUT_RATE: f64 = SYMBOL_RATE;
/// Samples the input buffer holds before it is compacted.
const PENDING: usize = 1 << 17;
/// Samples kept behind the current symbol when compacting.
const HISTORY: usize = 2 * SEGMENT;
const BLOCK: usize = 4096;
const TAP_SYMBOLS: usize = 2048;
/// Segments without a repaired packet after which the receiver no longer calls itself locked.
const QUIET: usize = 313;

/// What the receiver measures.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    pub snr_db: f32,
    pub carrier_offset_hz: f32,
    pub packets_ok: u32,
    pub packets_bad: u32,
    pub corrected_bytes: u32,
    pub segment_lock: bool,
    pub field_lock: bool,
}

pub struct Receiver {
    acquirer: Acquirer,
    interpolator: Interpolator,
    carrier: Carrier,
    equalizer: Equalizer,
    decoder: Decoder,
    mapping: Mapping,
    pending: Vec<Complex<f32>>,
    position: f64,
    rate: f64,
    tracking: bool,
    /// Segments since acquisition, which set the timing loop's gear.
    tracked: usize,
    place: usize,
    sync_at: [f64; 4],
    sync_turn: [Complex<f32>; 4],
    raw: Vec<f32>,
    sync_quality: f32,
    weak: usize,
    /// Whether the segment sync has held since acquisition.
    proven: bool,
    field: Option<usize>,
    /// Whether the next field sync's middle PN63 is inverted.
    inverted: bool,
    misses: usize,
    out_place: usize,
    kind: Kind,
    previous: [f32; PRECODE_LEN],
    latest: [f32; PRECODE_LEN],
    noise: f32,
    quiet: usize,
    last_ok: u32,
    field_bad: u32,
    bad_in_field: u32,
    tap: Vec<f32>,
    tapping: bool,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            acquirer: Acquirer::new(),
            interpolator: Interpolator::new(),
            carrier: Carrier::new(0.0, 1.0),
            equalizer: Equalizer::new(),
            decoder: Decoder::new(),
            mapping: Mapping::new(LEVELS.to_vec()),
            pending: Vec::with_capacity(PENDING + BLOCK),
            position: 0.0,
            rate: 1.0,
            tracking: false,
            tracked: 0,
            place: 0,
            sync_at: [0.0; 4],
            sync_turn: [Complex::new(0.0, 0.0); 4],
            raw: vec![0.0; SEGMENT],
            sync_quality: 0.0,
            weak: 0,
            proven: false,
            field: None,
            inverted: false,
            misses: 0,
            out_place: 0,
            kind: Kind::Unknown,
            previous: [0.0; PRECODE_LEN],
            latest: [0.0; PRECODE_LEN],
            noise: 0.0,
            quiet: QUIET,
            last_ok: 0,
            field_bad: 0,
            bad_in_field: 0,
            tap: Vec::with_capacity(TAP_SYMBOLS),
            tapping: false,
        }
    }

    /// Forgets the signal and the packet counts.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.lose_lock();
        self.decoder.clear_statistics();
        self.last_ok = 0;
        self.field_bad = 0;
        self.bad_in_field = 0;
        self.tap.clear();
        self.tapping = false;
    }

    /// Back to acquisition, keeping the input and the counts.
    fn lose_lock(&mut self) {
        self.tracking = false;
        self.field = None;
        self.misses = 0;
        self.weak = 0;
        self.proven = false;
        self.sync_quality = 0.0;
        self.kind = Kind::Unknown;
        self.noise = 0.0;
        self.quiet = QUIET;
        self.equalizer.reset();
        self.decoder.reset();
    }

    /// Takes samples at [`INPUT_RATE`] and appends the packets they complete.
    pub fn push(&mut self, iq: &[Complex<f32>], packets: &mut Vec<[u8; PACKET]>) {
        for block in iq.chunks(BLOCK) {
            self.compact();
            self.pending.extend_from_slice(block);
            if !self.tracking {
                self.acquire();
            }
            while self.tracking
                && self.position + (interpolator::AFTER + 2) as f64 <= self.pending.len() as f64
            {
                self.symbol(packets);
            }
        }
    }

    /// Drops input the receiver no longer needs, so the buffer never grows.
    fn compact(&mut self) {
        let behind = if self.tracking {
            (self.position as usize).saturating_sub(HISTORY)
        } else {
            self.pending.len().saturating_sub(acquire::SPAN)
        };
        if behind == 0 || self.pending.len() + BLOCK <= PENDING {
            return;
        }
        self.pending.copy_within(behind.., 0);
        self.pending.truncate(self.pending.len() - behind);
        self.position -= behind as f64;
        for at in &mut self.sync_at {
            *at -= behind as f64;
        }
    }

    fn acquire(&mut self) {
        if self.pending.len() < acquire::SPAN {
            return;
        }
        let Some(found) = self.acquirer.acquire(&self.pending, carrier::POWER) else {
            let drop = acquire::SPAN / 2;
            self.pending.copy_within(drop.., 0);
            self.pending.truncate(self.pending.len() - drop);
            return;
        };
        self.carrier = Carrier::new(found.frequency, found.gain);
        self.rate = found.rate;
        self.carrier.retime(found.rate);
        self.position = found.sync;
        while self.position < (interpolator::BEFORE + 1) as f64 {
            self.position += SEGMENT as f64 * found.rate;
        }
        self.place = 0;
        self.tracked = 0;
        self.out_place = SEGMENT - equalizer::CURSOR;
        self.tracking = true;
    }

    /// One symbol: filtered at the tracked time, turned onto the pilot, equalized and decided.
    fn symbol(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        let filtered = self.interpolator.at(&self.pending, self.position);
        if self.place < self.sync_at.len() {
            self.sync_at[self.place] = self.position;
            self.sync_turn[self.place] = self.carrier.rotation();
        }
        let sample = self.carrier.apply(filtered);
        self.raw[self.place] = sample.re;
        if self.place == framing::TIMING_AT {
            self.track_timing();
        }
        let output = self.equalizer.push(sample);
        self.output(output, packets);
        self.position += self.rate;
        self.place += 1;
        if self.place == SEGMENT {
            self.place = 0;
            self.segment_end();
        }
    }

    #[must_use]
    pub fn locked(&self) -> bool {
        self.tracking && self.field.is_some() && self.quiet < QUIET
    }

    #[cfg(test)]
    #[must_use]
    pub fn report(&self) -> Report {
        let statistics = self.decoder.statistics();
        Report {
            snr_db: self.snr_db(),
            carrier_offset_hz: self.carrier_offset_hz(),
            packets_ok: statistics.packets_ok,
            packets_bad: statistics.packets_bad,
            corrected_bytes: statistics.corrected_bytes,
            segment_lock: self.tracking && self.weak == 0,
            field_lock: self.field.is_some(),
        }
    }

    fn snr_db(&self) -> f32 {
        if self.noise > 0.0 {
            (10.0 * (21.0 / self.noise).log10()).max(0.0)
        } else {
            0.0
        }
    }

    /// The carrier's offset: the pilot's, less what the sample clock's own error makes of it.
    fn carrier_offset_hz(&self) -> f32 {
        if !self.tracking {
            return 0.0;
        }
        let clock = std::f64::consts::FRAC_PI_2 * (1.0 - 1.0 / self.rate);
        let turn = f64::from(self.carrier.frequency()) - clock;
        (turn * INPUT_RATE / std::f64::consts::TAU) as f32
    }

    /// The receiver's part of the broadcast status, `rate` the input rate.
    #[must_use]
    pub fn status(&self, rate: f64) -> BroadcastStatus {
        let statistics = self.decoder.statistics();
        let locked = self.locked();
        BroadcastStatus {
            locked,
            snr_db: self.snr_db(),
            frequency_error_hz: self.carrier_offset_hz() * (rate / INPUT_RATE) as f32,
            code_rate: locked.then(|| "8VSB".into()),
            frames_ok: statistics.packets_ok,
            frames_bad: statistics.packets_bad,
            bit_error_rate: statistics.byte_error_rate(),
            data_error: (locked && self.field_bad > 0).then(|| "RS errors".into()),
            ..BroadcastStatus::default()
        }
    }

    /// Asks the next data symbols to be kept for the scope.
    pub fn request_tap(&mut self) {
        self.tapping = true;
        self.tap.clear();
    }

    /// Hands the kept symbols to the scope once, `rate` the input rate.
    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64) {
        if self.tapping || self.tap.is_empty() {
            return;
        }
        out.levels(
            &self.tap,
            &[],
            &self.mapping,
            rate,
            f64::from(self.carrier_offset_hz()),
        );
        self.tap.clear();
    }
}
