/// Plays frames at their presentation time on a clock the input samples drive. Frames that
/// lead it, the sound, set how far playout trails their arrival: the most any arrived late. A
/// source that delivers in bursts, as DVB-T2 does once a frame, so plays evenly.
#[derive(Default)]
pub struct Clock {
    now: f64,
    origin: Option<(i64, f64)>,
    delay: f64,
}

const REANCHOR: f64 = 900_000.0;

impl Clock {
    pub fn advance(&mut self, samples: usize, rate: f64) {
        self.now += samples as f64 * 90000.0 / rate;
    }

    /// Notes a leading frame as it arrives, moving playout back by however late it is.
    pub fn arrive(&mut self, pts: i64) {
        if let Some(at) = self.near(pts) {
            self.delay = self.delay.max(self.now - at);
        }
    }

    /// Whether the frame at `pts` plays now.
    pub fn due(&mut self, pts: i64) -> bool {
        self.ready(pts, 0.0)
    }

    /// Whether `pts` is at most `lead` ahead of playout.
    pub fn ready(&mut self, pts: i64, lead: f64) -> bool {
        self.near(pts)
            .is_none_or(|at| self.now + 1.0 + lead >= at + self.delay)
    }

    /// When `pts` plays before any delay, or `None` when it is too far from the clock to
    /// belong to the stream so far, which then starts over from it.
    fn near(&mut self, pts: i64) -> Option<f64> {
        let at = self.nominal(pts);
        if (at - self.now).abs() > REANCHOR + self.delay {
            self.origin = Some((pts, self.now));
            self.delay = 0.0;
            return None;
        }
        Some(at)
    }

    /// When `pts` plays before any delay, anchoring the clock on it if nothing has.
    fn nominal(&mut self, pts: i64) -> f64 {
        let (first, started) = *self.origin.get_or_insert((pts, self.now));
        let delta = (pts - first + (1i64 << 32)).rem_euclid(1i64 << 33) - (1i64 << 32);
        started + delta as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_and_reordered_video_share_a_wrapping_presentation_clock() {
        let mut clock = Clock::default();
        let first = (1i64 << 33) - 1800;
        assert!(clock.due(first));
        assert!(!clock.due(1800));
        clock.advance(960, 48000.0);
        assert!(clock.due(0));
        assert!(!clock.due(1800));
        clock.advance(960, 48000.0);
        assert!(clock.due(1800));
        assert!(clock.due(900));
    }

    #[test]
    fn a_late_frame_holds_back_the_frames_after_it() {
        let mut clock = Clock::default();
        clock.arrive(0);
        assert!(clock.due(0));
        clock.advance(9600, 48000.0);
        clock.arrive(1800);
        clock.arrive(3600);
        assert!(clock.due(1800));
        assert!(!clock.due(3600));
        clock.advance(960, 48000.0);
        assert!(clock.due(3600));
        assert!(!clock.due(5400));
    }

    #[test]
    fn frames_seen_a_block_late_do_not_add_up_delay() {
        let mut clock = Clock::default();
        clock.arrive(0);
        let mut next = 1920;
        for _ in 0..5000 {
            clock.advance(310, 48000.0);
            while next as f64 <= clock.now {
                clock.arrive(next);
                next += 1920;
            }
        }
        assert!(clock.delay < 600.0, "{}", clock.delay);
    }

    #[test]
    fn a_picture_goes_to_its_decoder_a_lead_ahead() {
        let mut clock = Clock::default();
        clock.arrive(0);
        assert!(clock.ready(9000, 9000.0));
        assert!(!clock.ready(9002, 9000.0));
        assert!(!clock.due(9000));
    }

    #[test]
    fn a_large_timestamp_discontinuity_reanchors_playback() {
        let mut clock = Clock::default();
        assert!(clock.due(90000));
        assert!(clock.due(90_000_000));
        assert!(!clock.due(90_003_600));
    }
}
