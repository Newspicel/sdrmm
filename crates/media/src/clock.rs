use sdrmm_decoder::trim::MAX_TRIM;

use crate::DECODE_LEAD;

const REANCHOR: f64 = 900_000.0;
/// Kept above the latest arrival, so block timing and a slow transmitter cause no gap: 20 ms.
const GUARD: f64 = 1_800.0;
/// Ticks an excess is worked off over, below the pace limit: 20 s.
const SETTLE: f64 = 1_800_000.0;
/// Ticks one slot of [`Recent`] covers: 10 s.
const STEP: f64 = 900_000.0;
const STEPS: usize = 6;

/// Plays frames at their presentation time on a clock the input samples drive. Frames that
/// lead it, the sound, set how far playout trails their arrival: the most any arrived late in
/// the last minute. A source that delivers in bursts, as DVB-T2 does once a frame, so plays
/// evenly. Delay no longer needed is worked off by playing at most [`MAX_TRIM`] faster.
#[derive(Default)]
pub struct Clock {
    now: f64,
    origin: Option<(i64, f64)>,
    delay: f64,
    pace: f64,
    sound: Recent,
    pictures: Recent,
}

/// The latest arrival of the last minute.
#[derive(Default)]
struct Recent {
    peaks: [Option<f64>; STEPS],
    slot: usize,
    age: f64,
}

impl Recent {
    fn advance(&mut self, ticks: f64) {
        self.age += ticks;
        let steps = (self.age / STEP) as usize;
        self.age %= STEP;
        for _ in 0..steps.min(STEPS) {
            self.slot = (self.slot + 1) % STEPS;
            self.peaks[self.slot] = None;
        }
    }

    fn note(&mut self, late: f64) {
        let peak = &mut self.peaks[self.slot];
        *peak = Some(peak.map_or(late, |peak| peak.max(late)));
    }

    fn latest(&self) -> Option<f64> {
        self.peaks.iter().flatten().copied().reduce(f64::max)
    }
}

impl Clock {
    pub fn advance(&mut self, samples: usize, rate: f64) {
        let ticks = samples as f64 * 90_000.0 / rate;
        self.now += ticks;
        self.delay -= ticks.min(SETTLE) * self.pace;
        self.sound.advance(ticks);
        self.pictures.advance(ticks);
        self.pace = self.next_pace();
    }

    /// Sound sets the reserve. Pictures only stop it shrinking past what decoding them needs.
    fn next_pace(&self) -> f64 {
        let Some(late) = self.sound.latest() else {
            return 0.0;
        };
        let spare = self.delay - late - GUARD;
        let shown = self.pictures.latest().map_or(f64::INFINITY, |late| {
            (self.delay - late - DECODE_LEAD).max(0.0)
        });
        (spare.min(shown) / SETTLE).clamp(-MAX_TRIM, MAX_TRIM)
    }

    /// How fast sound plays now, 1 being its own speed.
    pub fn speed(&self) -> f64 {
        1.0 + self.pace
    }

    /// Notes a leading frame as it arrives, moving playout back by however late it is.
    pub fn arrive(&mut self, pts: i64) {
        let late = self.now - self.near(pts);
        self.delay = self.delay.max(late);
        self.sound.note(late);
    }

    /// Notes a coded picture as it arrives. It never anchors the clock.
    pub fn expect_picture(&mut self, decode: i64) {
        if let Some(at) = self.place(decode) {
            self.pictures.note(self.now - at);
        }
    }

    #[cfg(test)]
    pub fn has_pictures(&self) -> bool {
        self.pictures.latest().is_some()
    }

    /// Whether the frame at `pts` plays now.
    pub fn due(&mut self, pts: i64) -> bool {
        self.ready(pts, 0.0)
    }

    /// Whether `pts` is at most `lead` ahead of playout.
    pub fn ready(&mut self, pts: i64, lead: f64) -> bool {
        let at = self.near(pts);
        self.now + 1.0 + lead >= at + self.delay
    }

    /// When `pts` plays before any delay, or `None` without an anchor or when it is too far
    /// from playout to belong to the stream so far.
    fn place(&self, pts: i64) -> Option<f64> {
        let (last, at) = self.origin?;
        let delta = (pts - last + (1i64 << 32)).rem_euclid(1i64 << 33) - (1i64 << 32);
        let at = at + delta as f64;
        ((at + self.delay - self.now).abs() <= REANCHOR).then_some(at)
    }

    /// [`Self::place`], starting over from `pts` when it has none. The anchor moves along, so
    /// neither the timestamp wrap nor a clock offset ever reaches the limit.
    fn near(&mut self, pts: i64) -> f64 {
        let at = self.place(pts).unwrap_or_else(|| {
            *self = Self {
                now: self.now,
                ..Self::default()
            };
            self.now
        });
        self.origin = Some((pts, at));
        at
    }
}

#[cfg(test)]
mod tests;
