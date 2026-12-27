//! Paces stereo audio a decoder produces in bursts out as a steady stream at the audio rate.

use std::collections::VecDeque;

use crate::{AUDIO_RATE, ChannelOutputs};

const CHANNELS: usize = 2;
const RESERVE_FRAMES: usize = AUDIO_RATE as usize * 3 / 10;
const CAPACITY_FRAMES: usize = 2 * AUDIO_RATE as usize;
const MAX_TRIM: f64 = 0.002;

pub struct Pacer {
    frames_per_input: f64,
    fifo: VecDeque<f32>,
    burst: ChannelOutputs,
    carry: f64,
    playing: bool,
    /// The mean level the trim steers to.
    target_frames: usize,
    capacity_frames: usize,
    /// Audio time to wait after the first audio, so a reserve is left when the next burst is due.
    hold_frames: f64,
    held: f64,
    pub dropped_frames: u32,
}

impl Pacer {
    pub fn new(input_rate: f64) -> Self {
        Self::with_levels(input_rate, RESERVE_FRAMES, CAPACITY_FRAMES, 0.0)
    }

    /// Paces audio that arrives `burst_seconds` at a time, keeping the reserve beneath each
    /// burst rather than counting the burst itself as one.
    pub fn for_bursts(input_rate: f64, burst_seconds: f64) -> Self {
        let burst = (burst_seconds * f64::from(AUDIO_RATE)).ceil() as usize;
        Self::with_levels(
            input_rate,
            RESERVE_FRAMES + burst / 2,
            CAPACITY_FRAMES + 2 * burst,
            RESERVE_FRAMES as f64,
        )
    }

    fn with_levels(
        input_rate: f64,
        target_frames: usize,
        capacity_frames: usize,
        hold_frames: f64,
    ) -> Self {
        Self {
            frames_per_input: f64::from(AUDIO_RATE) / input_rate,
            fifo: VecDeque::with_capacity(capacity_frames * CHANNELS),
            burst: burst_room(capacity_frames),
            carry: 0.0,
            playing: false,
            target_frames,
            capacity_frames,
            hold_frames,
            held: 0.0,
            dropped_frames: 0,
        }
    }

    pub fn reset(&mut self) {
        self.fifo.clear();
        self.carry = 0.0;
        self.playing = false;
        self.held = 0.0;
        self.dropped_frames = 0;
    }

    #[must_use]
    pub fn buffered(&self) -> usize {
        self.fifo.len() / CHANNELS
    }

    pub fn take(&mut self, out: &mut ChannelOutputs, from: usize) {
        let Some(fresh) = out.audio_pcm.get(from..) else {
            return;
        };
        enqueue(
            &mut self.fifo,
            self.capacity_frames,
            &mut self.dropped_frames,
            fresh,
        );
        out.audio_pcm.truncate(from);
    }

    /// Where a decoder drains audio that arrives in bursts, such as a media worker's, before
    /// [`Self::queue`] takes it. Its room is held from the start, so a burst never grows the
    /// block the host handed in.
    pub const fn burst(&mut self) -> &mut ChannelOutputs {
        &mut self.burst
    }

    /// Queues the audio drained into [`Self::burst`].
    pub fn queue(&mut self) {
        enqueue(
            &mut self.fifo,
            self.capacity_frames,
            &mut self.dropped_frames,
            &self.burst.audio_pcm,
        );
        self.burst.audio_pcm.clear();
    }

    pub fn release(&mut self, input_samples: usize, out: &mut ChannelOutputs) {
        if !self.playing && !self.start(input_samples) {
            return;
        }
        let target = self.target_frames as f64;
        let level = (self.buffered() as f64 - target) / target;
        let trim = 1.0 + level.clamp(-1.0, 1.0) * MAX_TRIM;
        self.carry += input_samples as f64 * self.frames_per_input * trim;
        let due = self.carry as usize;
        self.carry -= due as f64;
        let ready = due.min(self.buffered());
        if ready > 0 {
            out.audio_rate = AUDIO_RATE;
            out.audio_pcm.extend(self.fifo.drain(..ready * CHANNELS));
        }
        self.playing = ready == due;
    }

    /// Lets go of the audio due while `input_samples` were lost, down to the reserve, so a gap
    /// a decoder bridges does not leave playback that much later.
    pub fn skip(&mut self, input_samples: u64) {
        if !self.playing {
            return;
        }
        let due = (input_samples as f64 * self.frames_per_input) as usize;
        let spare = self.buffered().saturating_sub(RESERVE_FRAMES);
        self.fifo.drain(..due.min(spare) * CHANNELS);
    }

    /// Whether playback starts now: the reserve is buffered and the hold has passed.
    fn start(&mut self, input_samples: usize) -> bool {
        if self.buffered() < RESERVE_FRAMES {
            return false;
        }
        if self.held < self.hold_frames {
            self.held += input_samples as f64 * self.frames_per_input;
            return false;
        }
        self.held = 0.0;
        self.carry = 0.0;
        self.playing = true;
        true
    }
}

/// Queues `fresh` behind what `fifo` holds, dropping the oldest frames past its capacity.
fn enqueue(
    fifo: &mut VecDeque<f32>,
    capacity_frames: usize,
    dropped_frames: &mut u32,
    fresh: &[f32],
) {
    let queued = fifo.len() / CHANNELS;
    let excess = (queued + fresh.len() / CHANNELS).saturating_sub(capacity_frames);
    let from_queue = excess.min(queued);
    fifo.drain(..from_queue * CHANNELS);
    fifo.extend(&fresh[(excess - from_queue) * CHANNELS..]);
    *dropped_frames = dropped_frames.saturating_add(excess as u32);
}

/// Empty outputs with room for as much audio as the pacer queues.
fn burst_room(capacity_frames: usize) -> ChannelOutputs {
    let mut burst = ChannelOutputs::default();
    burst.audio_pcm.reserve(capacity_frames * CHANNELS);
    burst
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUT_RATE: f64 = 2_048_000.0;
    const BLOCK: usize = 16_384;
    const BLOCK_FRAMES: usize = BLOCK * AUDIO_RATE as usize / INPUT_RATE as usize;
    const SUPERFRAME: usize = 5_760;

    fn offer(pacer: &mut Pacer, frames: usize) {
        let mut out = ChannelOutputs::default();
        out.audio_pcm.resize(frames * CHANNELS, 0.5);
        pacer.take(&mut out, 0);
        assert!(out.audio_pcm.is_empty());
    }

    fn released(pacer: &mut Pacer) -> usize {
        let mut out = ChannelOutputs::default();
        pacer.release(BLOCK, &mut out);
        assert_eq!(out.audio_pcm.len() % CHANNELS, 0);
        out.audio_pcm.len() / CHANNELS
    }

    #[test]
    fn superframe_bursts_leave_as_a_steady_stream() {
        let mut pacer = Pacer::new(INPUT_RATE);
        let mut sent = Vec::new();
        for block in 0..2_000 {
            if block % 12 == 0 {
                let frame = block / 12;
                for _ in 4 * frame / 5..4 * (frame + 1) / 5 {
                    offer(&mut pacer, SUPERFRAME);
                }
            }
            sent.push(released(&mut pacer));
        }
        let playing = sent
            .iter()
            .position(|&frames| frames > 0)
            .expect("playback");
        for frames in &sent[playing..] {
            assert!(frames.abs_diff(BLOCK_FRAMES) <= 1, "{frames}");
        }
        assert_eq!(pacer.dropped_frames, 0);
    }

    /// Blocks after playback starts that came up short, with `units` of audio a burst in turn.
    fn starved_blocks(pacer: &mut Pacer, burst_seconds: f64, units: &[usize]) -> usize {
        const UNIT: usize = 2_229;
        let blocks = (120.0 * INPUT_RATE / BLOCK as f64) as usize;
        let mut bursts = 0;
        let mut started = false;
        let mut starved = 0;
        for block in 1..=blocks {
            let seconds = (block * BLOCK) as f64 / INPUT_RATE;
            if seconds >= (bursts + 1) as f64 * burst_seconds {
                offer(pacer, units[bursts % units.len()] * UNIT);
                bursts += 1;
            }
            let frames = released(pacer);
            started |= frames > 0;
            starved += usize::from(started && frames + 1 < BLOCK_FRAMES);
        }
        assert!(started);
        starved
    }

    #[test]
    fn long_bursts_never_run_dry() {
        const HD_RADIO_FRAME: f64 = 1.486_077;
        for units in [&[32][..], &[34, 30], &[29, 32, 35]] {
            let mut pacer = Pacer::for_bursts(INPUT_RATE, HD_RADIO_FRAME);
            assert_eq!(starved_blocks(&mut pacer, HD_RADIO_FRAME, units), 0);
            assert_eq!(pacer.dropped_frames, 0);
        }
    }

    #[test]
    fn nothing_leaves_until_the_target_is_buffered() {
        let mut pacer = Pacer::new(INPUT_RATE);
        offer(&mut pacer, RESERVE_FRAMES - 1);
        assert_eq!(released(&mut pacer), 0);
        offer(&mut pacer, 1);
        assert!(released(&mut pacer) > 0);
    }

    #[test]
    fn a_starved_stream_buffers_again_before_resuming() {
        let mut pacer = Pacer::new(INPUT_RATE);
        offer(&mut pacer, RESERVE_FRAMES);
        released(&mut pacer);
        while pacer.playing {
            released(&mut pacer);
        }
        offer(&mut pacer, BLOCK_FRAMES);
        assert_eq!(released(&mut pacer), 0);
    }

    #[test]
    fn overflow_drops_the_oldest_audio_and_counts_it() {
        let mut pacer = Pacer::new(INPUT_RATE);
        offer(&mut pacer, CAPACITY_FRAMES);
        let mut out = ChannelOutputs::default();
        out.audio_pcm.extend_from_slice(&[0.25; 20]);
        pacer.take(&mut out, 0);
        assert_eq!(pacer.dropped_frames, 10);
        assert_eq!(pacer.buffered(), CAPACITY_FRAMES);
        assert_eq!(pacer.fifo.back(), Some(&0.25));
        pacer.reset();
        assert_eq!(pacer.dropped_frames, 0);
    }

    #[test]
    fn bridged_gaps_do_not_pile_up_audio() {
        let mut pacer = Pacer::new(INPUT_RATE);
        offer(&mut pacer, 2 * RESERVE_FRAMES);
        for _ in 0..200 {
            offer(&mut pacer, 10 * BLOCK_FRAMES);
            for _ in 0..8 {
                assert!(released(&mut pacer) > 0);
            }
            pacer.skip(2 * BLOCK as u64);
        }
        assert_eq!(pacer.dropped_frames, 0);
        assert!(pacer.buffered() < 3 * RESERVE_FRAMES);

        pacer.skip(u64::MAX);
        assert_eq!(pacer.buffered(), RESERVE_FRAMES);
    }

    #[test]
    fn a_burst_is_queued_in_the_room_held_for_it() {
        let mut pacer = Pacer::new(INPUT_RATE);
        let room = pacer.burst().audio_pcm.capacity();
        pacer.burst().audio_pcm.resize(SUPERFRAME * CHANNELS, 0.5);
        pacer.queue();
        assert_eq!(pacer.buffered(), SUPERFRAME);
        assert!(pacer.burst().audio_pcm.is_empty());
        assert_eq!(pacer.burst().audio_pcm.capacity(), room);
    }

    #[test]
    fn a_full_buffer_drains_slightly_faster_than_real_time() {
        let mut pacer = Pacer::new(INPUT_RATE);
        offer(&mut pacer, 2 * RESERVE_FRAMES);
        let sent: usize = (0..50).map(|_| released(&mut pacer)).sum();
        assert!(sent > 50 * BLOCK_FRAMES);
    }
}
