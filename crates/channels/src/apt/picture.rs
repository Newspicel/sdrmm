use crate::apt::AvhrrChannel;
use sdrmm_dsp::SampleHistory;

use super::{
    geometry::{LINE_WORDS, Side, WEDGE_LINES},
    telemetry::{self, Calibration},
};
use sdrmm_decoder::{ChannelOutputs, Look, Pacing, PictureFeed, VideoPicture};

pub(crate) const MAX_LINES: usize = 2_400;
const RAW_SCALE: f32 = 16_384.0;
const HISTOGRAM_SHIFT: u32 = 6;
const HISTOGRAM_BINS: usize = 1 << (u16::BITS - HISTOGRAM_SHIFT);
const STRETCH_TAIL: f64 = 0.005;
const TELEMETRY_MARGIN: usize = 8;
const REDRAW: Pacing = Pacing::Lines(8);
/// The calibration follows from the whole pass, so the live view takes it anew only each time
/// the pass grew by a sixteenth: a redraw then draws the new lines, and the pass whole where
/// the calibration moved.
const LOOK: Pacing = Pacing::Share { min: 8, share: 16 };

pub(crate) struct Picture {
    pub(crate) active: bool,
    pub(crate) lines: usize,
    pub(crate) synced_lines: usize,
    pub(crate) started: f64,
    raw: Vec<u16>,
    column_a: Vec<f32>,
    column_b: Vec<f32>,
    histogram: Vec<u32>,
    feed: PictureFeed,
    look: Look<Calibration>,
    calibration: Option<Calibration>,
    pub(crate) channel_a: Option<AvhrrChannel>,
    pub(crate) channel_b: Option<AvhrrChannel>,
}

fn quantize(amplitude: f32) -> u16 {
    (amplitude * RAW_SCALE)
        .round()
        .clamp(0.0, f32::from(u16::MAX)) as u16
}

impl Picture {
    pub(crate) fn new() -> Self {
        Self {
            active: false,
            lines: 0,
            synced_lines: 0,
            started: 0.0,
            raw: vec![0; MAX_LINES * LINE_WORDS],
            column_a: vec![0.0; MAX_LINES],
            column_b: vec![0.0; MAX_LINES],
            histogram: vec![0; HISTOGRAM_BINS],
            feed: PictureFeed::new(REDRAW).holding(MAX_LINES * LINE_WORDS),
            look: Look::new(LOOK),
            calibration: None,
            channel_a: None,
            channel_b: None,
        }
    }

    pub(crate) fn begin(&mut self, started: f64) {
        self.active = true;
        self.lines = 0;
        self.synced_lines = 0;
        self.started = started;
        self.histogram.fill(0);
        self.feed.restart();
        self.look.restart();
        self.calibration = None;
        self.channel_a = None;
        self.channel_b = None;
    }

    pub(crate) fn full(&self) -> bool {
        self.lines >= MAX_LINES
    }

    pub(crate) fn store_line(&mut self, track: &SampleHistory, start: f64, len: f64, synced: bool) {
        if self.full() {
            return;
        }
        let line = self.lines;
        let row = &mut self.raw[line * LINE_WORDS..(line + 1) * LINE_WORDS];
        let word = len / LINE_WORDS as f64;
        for (index, value) in row.iter_mut().enumerate() {
            *value = quantize(track.interpolate(start + (index as f64 + 0.5) * word));
        }
        for side in [Side::A, Side::B] {
            for &value in &row[side.image()] {
                self.histogram[usize::from(value >> HISTOGRAM_SHIFT)] += 1;
            }
        }
        self.column_a[line] = column_mean(row, Side::A);
        self.column_b[line] = column_mean(row, Side::B);
        self.lines += 1;
        if synced {
            self.synced_lines = self.lines;
        }
        if self.lines.is_multiple_of(WEDGE_LINES) {
            self.read_telemetry();
        }
    }

    fn read_telemetry(&mut self) {
        let lines = self.lines;
        let Some(reading) = telemetry::read(&self.column_a[..lines], &self.column_b[..lines])
        else {
            return;
        };
        self.calibration = Some(reading.calibration);
        self.channel_a = reading.channel_a.or(self.channel_a);
        self.channel_b = reading.channel_b.or(self.channel_b);
    }

    /// Redraws the live view once it is due.
    pub(crate) fn redraw(&mut self, out: &mut ChannelOutputs) {
        let (read, histogram) = (self.calibration, &self.histogram);
        let look = self.look.at(self.lines, &mut self.feed, || {
            read.unwrap_or_else(|| stretch(histogram)).coarse()
        });
        if let Some(shown) = self.feed.extend(out, self.lines, self.lines) {
            self.paint(look, shown.from, self.lines, shown.picture);
        }
    }

    pub(crate) fn calibration(&self) -> Calibration {
        self.calibration.unwrap_or_else(|| stretch(&self.histogram))
    }

    pub(crate) fn mode(&self) -> String {
        match (self.channel_a, self.channel_b) {
            (Some(a), Some(b)) => format!("APT {}/{}", a.label(), b.label()),
            _ => "APT".to_owned(),
        }
    }

    /// Draws its first `lines` on `picture`.
    pub(crate) fn draw(&self, lines: usize, picture: &mut VideoPicture) {
        self.paint(self.calibration(), 0, lines, picture);
    }

    /// Draws its first `lines` from line `from` on as `calibration` levels them on `picture`,
    /// which carries the lines above.
    fn paint(
        &self,
        calibration: Calibration,
        from: usize,
        lines: usize,
        picture: &mut VideoPicture,
    ) {
        let lines = lines.min(self.lines);
        let drawn = picture.lines_from(LINE_WORDS as u16, lines as u16, from);
        let raw = &self.raw[drawn.first * LINE_WORDS..lines * LINE_WORDS];
        for ((value, pixel), &raw) in drawn.luma.iter_mut().zip(drawn.rgb).zip(raw) {
            *value = calibration.level(raw);
            *pixel = [*value; 3];
        }
    }
}

/// The calibration that spreads the levels `histogram` counts, less a tail at each end.
fn stretch(histogram: &[u32]) -> Calibration {
    let total: u64 = histogram.iter().map(|&count| u64::from(count)).sum();
    let tail = (total as f64 * STRETCH_TAIL) as u64;
    let bin_value = |bin: usize| (bin << HISTOGRAM_SHIFT) as f32;
    let mut seen = 0u64;
    let mut black = 0.0;
    let mut white = f32::from(u16::MAX);
    let mut black_found = false;
    for (bin, &count) in histogram.iter().enumerate() {
        seen += u64::from(count);
        if !black_found && seen > tail {
            black = bin_value(bin);
            black_found = true;
        }
        if seen >= total.saturating_sub(tail) {
            white = bin_value(bin + 1);
            break;
        }
    }
    Calibration { black, white }
}

fn column_mean(row: &[u16], side: Side) -> f32 {
    let range = side.telemetry();
    let words = &row[range.start + TELEMETRY_MARGIN..range.end - TELEMETRY_MARGIN];
    words.iter().map(|&v| f32::from(v)).sum::<f32>() / words.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_telemetry_the_picture_stretches_its_histogram() {
        let mut picture = Picture::new();
        picture.begin(0.0);
        let mut track = SampleHistory::new(crate::apt::TRACK_CAPACITY);
        for k in 0..20_000 {
            track.push(0.2 + 0.6 * (k % 7) as f32 / 6.0);
        }
        for line in 0..4 {
            picture.store_line(&track, f64::from(line) * 4_000.0, 4_000.0, true);
        }
        let calibration = picture.calibration();
        assert!(calibration.level(quantize(0.2)) < 8);
        assert!(calibration.level(quantize(0.8)) > 247);
        assert!(picture.calibration.is_none());
    }

    #[test]
    fn the_mode_names_both_channels_once_known() {
        let mut picture = Picture::new();
        assert_eq!(picture.mode(), "APT");
        picture.channel_a = Some(AvhrrChannel::Ch2);
        picture.channel_b = Some(AvhrrChannel::Ch4);
        assert_eq!(picture.mode(), "APT 2/4");
    }

    #[test]
    fn a_full_picture_stops_taking_lines() {
        let mut picture = Picture::new();
        picture.begin(0.0);
        let track = SampleHistory::new(crate::apt::TRACK_CAPACITY);
        for _ in 0..MAX_LINES + 3 {
            picture.store_line(&track, 0.0, 6_000.0, false);
        }
        assert_eq!(picture.lines, MAX_LINES);
        assert!(picture.full());
    }

    fn track(len: usize) -> SampleHistory {
        let mut track = SampleHistory::new(crate::apt::TRACK_CAPACITY);
        for k in 0..len {
            let rise = 0.3 + 0.7 * k as f32 / len as f32;
            track.push(0.1 + 0.8 * rise * (k % 7) as f32 / 6.0);
        }
        track
    }

    /// Takes a pass of `lines` lines, each read `drift` samples further down the track, into a
    /// watched picture, a line a block, and hands `seen` what each block put out.
    fn watch_pass(lines: usize, drift: f64, mut seen: impl FnMut(&Picture, &mut ChannelOutputs)) {
        let track = track(60_000);
        let mut picture = Picture::new();
        let mut out = ChannelOutputs::default();
        picture.begin(0.0);
        for line in 0..lines {
            picture.store_line(&track, line as f64 * drift, 4_000.0, true);
            picture.redraw(&mut out);
            seen(&picture, &mut out);
            out.reset();
        }
    }

    #[test]
    fn a_redraw_of_a_steady_pass_draws_only_its_new_lines() {
        let mut viewer = sdrmm_decoder_test_support::Viewer::default();
        watch_pass(1_600, 0.0, |_, out| viewer.watch(out));
        assert_eq!(viewer.redraws, 1_600 / 8);
        assert_eq!(viewer.shown, 8 * 200 * 201 / 2, "what whole redraws drew");
        assert_eq!(viewer.drawn, 1_600);
    }

    #[test]
    fn a_moving_calibration_redraws_the_pass_in_proportion_to_it() {
        let mut viewer = sdrmm_decoder_test_support::Viewer::default();
        watch_pass(1_600, 30.0, |_, out| viewer.watch(out));
        assert!(viewer.shown > 100 * 1_600, "showed {}", viewer.shown);
        assert!(viewer.drawn <= 20 * 1_600, "drew {}", viewer.drawn);
    }

    #[test]
    fn the_live_view_shows_the_pass_as_the_held_calibration_levels_it() {
        let mut redraws = 0;
        watch_pass(300, 30.0, |picture, out| {
            let Some(live) = out.video().last() else {
                return;
            };
            let look = picture.look.held().expect("a look once it draws");
            let whole = VideoPicture::drawn(|drawn| picture.paint(look, 0, picture.lines, drawn));
            assert!(*live == whole, "redraw {redraws} at {} lines", live.height);
            redraws += 1;
        });
        assert!(redraws >= 300 / 8, "{redraws} redraws");
    }

    #[test]
    fn a_coarse_calibration_holds_through_the_noise_of_a_reading() {
        let read = |black: f32, white: f32| Calibration { black, white }.coarse();
        assert_eq!(read(1_000.4, 13_010.0), read(1_010.0, 12_990.0));
        assert_ne!(read(1_000.0, 13_000.0), read(1_100.0, 13_000.0));
        assert!((read(1_000.4, 13_010.0).black - 1_000.4).abs() <= 32.0);
    }
}
