use std::time::{Duration, SystemTime};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::runtime::{DspMeta, MAX_DSP_BLOCK};

const FEED: Duration = Duration::from_millis(500);
const MIN_CAPACITY: usize = 1 << 16;
const MAX_CAPACITY: usize = 1 << 23;
const MARKS: usize = 64;

/// Where the samples from ring position `at` on belong, until the next mark.
#[derive(Clone, Copy)]
struct Mark {
    at: u64,
    start: u64,
    meta: DspMeta,
    captured_at: SystemTime,
}

/// A run of samples without a gap, all captured at one tuning.
pub(super) struct Run<'a> {
    pub(super) samples: &'a [Complex<f32>],
    pub(super) start: u64,
    pub(super) meta: DspMeta,
    /// When the first run at this tuning was queued, and its first sample.
    pub(super) anchor: (u64, SystemTime),
}

pub(super) struct FeedWriter {
    samples: Producer<Complex<f32>>,
    marks: Producer<Mark>,
    pushed: u64,
    next: Option<(u64, DspMeta)>,
}

pub(super) struct FeedReader {
    samples: Consumer<Complex<f32>>,
    marks: Consumer<Mark>,
    popped: u64,
    mark: Option<Mark>,
}

fn capacity(rate: f64) -> usize {
    ((rate * FEED.as_secs_f64()).ceil() as usize).clamp(MIN_CAPACITY, MAX_CAPACITY)
}

/// A queue that holds half a second at `rate` however short the blocks are that fill it.
pub(super) fn feed(rate: f64) -> (FeedWriter, FeedReader) {
    let (samples, sample_rx) = RingBuffer::new(capacity(rate));
    let (marks, mark_rx) = RingBuffer::new(MARKS);
    (
        FeedWriter {
            samples,
            marks,
            pushed: 0,
            next: None,
        },
        FeedReader {
            samples: sample_rx,
            marks: mark_rx,
            popped: 0,
            mark: None,
        },
    )
}

impl FeedWriter {
    /// Queues all of `samples` or, without room, none.
    pub(super) fn push(&mut self, samples: &[Complex<f32>], start: u64, meta: DspMeta) -> bool {
        if self.samples.slots() < samples.len() {
            return false;
        }
        if self.next != Some((start, meta)) {
            let mark = Mark {
                at: self.pushed,
                start,
                meta,
                captured_at: SystemTime::now(),
            };
            if self.marks.push(mark).is_err() {
                return false;
            }
        }
        if self.samples.push_entire_slice(samples).is_err() {
            return false;
        }
        self.pushed += samples.len() as u64;
        self.next = Some((start + samples.len() as u64, meta));
        true
    }

    #[cfg(test)]
    pub(super) fn drained(&self) -> bool {
        self.samples.slots() == self.samples.buffer().capacity()
    }
}

impl FeedReader {
    /// Whether what is queued leaves time for work that can wait.
    pub(super) fn has_room(&self) -> bool {
        self.samples.slots() < self.samples.buffer().capacity() / 4
    }

    /// Hands over the next queued samples. False when there are none.
    pub(super) fn read(&mut self, mut receive: impl FnMut(Run<'_>)) -> bool {
        let queued = self.samples.slots();
        if queued == 0 {
            return false;
        }
        while let Ok(&mark) = self.marks.peek() {
            if mark.at > self.popped {
                break;
            }
            self.mark = Some(mark);
            let _ = self.marks.pop();
        }
        let until = self
            .marks
            .peek()
            .map_or(u64::MAX, |mark| mark.at - self.popped);
        let take = (queued.min(MAX_DSP_BLOCK) as u64).min(until) as usize;
        let (Some(mark), Ok(chunk)) = (self.mark, self.samples.read_chunk(take)) else {
            return false;
        };
        let mut start = mark.start + (self.popped - mark.at);
        let (head, tail) = chunk.as_slices();
        for samples in [head, tail] {
            if samples.is_empty() {
                continue;
            }
            receive(Run {
                samples,
                start,
                meta: mark.meta,
                anchor: (mark.start, mark.captured_at),
            });
            start += samples.len() as u64;
        }
        chunk.commit_all();
        self.popped += take as u64;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::dsp_block_len;

    fn meta(center_hz: f64) -> DspMeta {
        DspMeta {
            center_hz,
            sample_rate: 2_400_000.0,
            dc_block: false,
        }
    }

    #[test]
    fn half_a_second_fits_whatever_the_block_length() {
        for rate in [48_000.0, 2_400_000.0, 3_200_000.0, 10_000_000.0] {
            for block in [dsp_block_len(rate), 700] {
                let (mut writer, _reader) = feed(rate);
                let samples = vec![Complex::new(0.0, 0.0); block];
                let blocks = (rate * 0.5) as usize / block;
                for index in 0..blocks {
                    assert!(
                        writer.push(&samples, (index * block) as u64, meta(1e8)),
                        "{rate} S/s in {block}: full after {index} of {blocks}"
                    );
                }
            }
        }
        assert_eq!(capacity(61_440_000.0), MAX_CAPACITY);
    }

    #[test]
    fn runs_break_where_samples_were_lost_or_the_tuning_changed() {
        let (mut writer, mut reader) = feed(48_000.0);
        let ramp = |from: u64| -> Vec<_> {
            (from..from + 10)
                .map(|n| Complex::new(n as f32, 0.0))
                .collect()
        };
        assert!(writer.push(&ramp(0), 0, meta(1e8)));
        assert!(writer.push(&ramp(10), 10, meta(1e8)));
        assert!(writer.push(&ramp(50), 50, meta(1e8)));
        assert!(writer.push(&ramp(60), 60, meta(2e8)));
        let mut runs = Vec::new();
        while reader.read(|run| {
            assert_eq!(run.samples[0].re, run.start as f32);
            runs.push((run.start, run.samples.len(), run.meta.center_hz));
        }) {}
        assert_eq!(runs, [(0, 20, 1e8), (50, 10, 1e8), (60, 10, 2e8)]);
        assert!(writer.drained());
    }
}
