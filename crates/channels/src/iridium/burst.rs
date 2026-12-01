use num_complex::Complex;

const BLOCK: usize = 256;
const DETECT_RATIO: f32 = 1.6;
const FLOOR_RATE: f32 = 0.05;
const PRE_SAMPLES: u64 = 1_000;
const POST_SAMPLES: u64 = 1_500;
const MAX_BURST_SAMPLES: u64 = 25_000;
const ONSET_LEAD: u64 = 64;

#[derive(Clone, Copy)]
struct Active {
    start: u64,
    last_hot: u64,
    lowest: f32,
}

pub struct Window {
    pub start: u64,
    pub end: u64,
    pub onset: u64,
}

pub struct BurstDetector {
    sum: f32,
    count: usize,
    position: u64,
    floor: Option<f32>,
    active: Option<Active>,
}

impl BurstDetector {
    pub fn new() -> Self {
        Self {
            sum: 0.0,
            count: 0,
            position: 0,
            floor: None,
            active: None,
        }
    }

    /// The most samples a burst keeps waiting in the channel's buffer: its lead, itself and
    /// its tail.
    pub const REACH: usize = (PRE_SAMPLES + MAX_BURST_SAMPLES + POST_SAMPLES) as usize;

    /// The most samples a window spans: a burst cut at its longest, with its lead and tail.
    pub const WINDOW: usize =
        (PRE_SAMPLES + MAX_BURST_SAMPLES.next_multiple_of(BLOCK as u64) + POST_SAMPLES) as usize;

    /// The fewest samples from one window's end to the next: the quiet that ends a burst.
    pub const SPACING: usize = POST_SAMPLES.next_multiple_of(BLOCK as u64) as usize;

    pub fn earliest_needed(&self) -> u64 {
        let from = self.active.map_or(self.position, |a| a.start);
        from.saturating_sub(PRE_SAMPLES + BLOCK as u64)
    }

    pub fn push(&mut self, input: &[Complex<f32>], out: &mut Vec<Window>) {
        for sample in input {
            self.sum += sample.norm_sqr();
            self.count += 1;
            self.position += 1;
            if self.count == BLOCK {
                let mean = self.sum / BLOCK as f32;
                self.sum = 0.0;
                self.count = 0;
                self.block(mean, out);
            }
        }
    }

    fn block(&mut self, mean: f32, out: &mut Vec<Window>) {
        let floor = *self.floor.get_or_insert(mean);
        let end = self.position;
        let hot = mean > floor * DETECT_RATIO;
        match self.active {
            None if hot => {
                self.active = Some(Active {
                    start: end - BLOCK as u64,
                    last_hot: end,
                    lowest: mean,
                });
            }
            None => {
                self.floor = Some(floor + FLOOR_RATE * (mean - floor));
            }
            Some(mut active) => {
                if hot {
                    active.last_hot = end;
                }
                active.lowest = active.lowest.min(mean);
                let quiet = end - active.last_hot >= POST_SAMPLES;
                let long = end - active.start >= MAX_BURST_SAMPLES;
                if quiet || long {
                    out.push(Window {
                        start: active.start.saturating_sub(PRE_SAMPLES),
                        end: active.last_hot + POST_SAMPLES,
                        onset: active.start.saturating_sub(ONSET_LEAD),
                    });
                    self.active = None;
                    if !quiet {
                        self.floor = Some(active.lowest);
                    }
                } else {
                    self.active = Some(active);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steady(amplitude: f32, samples: usize) -> Vec<Complex<f32>> {
        vec![Complex::new(amplitude, 0.0); samples]
    }

    #[test]
    fn a_level_step_settles_instead_of_holding_the_detector_open() {
        let mut detector = BurstDetector::new();
        let mut windows = Vec::new();
        detector.push(&steady(1.0, 50 * BLOCK), &mut windows);
        detector.push(&steady(2.0, 400 * BLOCK), &mut windows);
        assert_eq!(windows.len(), 1);
        assert!(detector.active.is_none());
        windows.clear();
        detector.push(&steady(8.0, 10 * BLOCK), &mut windows);
        detector.push(&steady(2.0, 20 * BLOCK), &mut windows);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].onset, 450 * BLOCK as u64 - ONSET_LEAD);
    }

    #[test]
    fn windows_keep_their_spacing_and_their_longest_span() {
        let mut detector = BurstDetector::new();
        let mut windows = Vec::new();
        detector.push(&steady(1.0, BLOCK), &mut windows);
        for _ in 0..50 {
            detector.push(&steady(8.0, BLOCK), &mut windows);
            detector.push(&steady(1.0, BurstDetector::SPACING), &mut windows);
        }
        assert_eq!(windows.len(), 50, "a burst right after each quiet tail");
        let spacing = BurstDetector::SPACING as u64;
        assert!(windows.is_sorted_by(|a, b| b.end - a.end >= spacing));
        windows.clear();
        detector.push(&steady(8.0, 200 * BLOCK), &mut windows);
        let spans: Vec<u64> = windows.iter().map(|w| w.end - w.start).collect();
        assert_eq!(spans, [BurstDetector::WINDOW as u64]);
    }
}
