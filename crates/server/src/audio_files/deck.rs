use std::{io, path::Path};

use sdrmm_decoder::AUDIO_RATE;
use sdrmm_dsp::{RealResampler, audio::downmix::mono_mix};
use sdrmm_recorder::AudioReader;
use sdrmm_wire::PlaybackStatus;

/// Samples in one 20 ms frame at the rate voices run at.
pub(super) const FRAME: usize = 960;

/// One open file and its transport: read, mixed to mono and brought to 48 kHz frame by frame.
pub(super) struct Deck {
    reader: AudioReader,
    resampler: Option<RealResampler>,
    paused: bool,
    /// The resampler gave out what it still held at the end of the file.
    drained: bool,
    raw: Vec<f32>,
    shaped: Vec<f32>,
    ready: Vec<f32>,
}

impl Deck {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let reader = AudioReader::open(path)?;
        let rate = reader.info().sample_rate;
        if rate == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the file names no sample rate",
            ));
        }
        Ok(Self {
            reader,
            resampler: (rate != AUDIO_RATE).then(|| RealResampler::between(rate, AUDIO_RATE)),
            paused: true,
            drained: false,
            raw: Vec::new(),
            shaped: Vec::new(),
            ready: Vec::new(),
        })
    }

    pub(super) const fn sample_rate(&self) -> u32 {
        self.reader.info().sample_rate
    }

    pub(super) const fn status(&self) -> PlaybackStatus {
        PlaybackStatus {
            position_samples: self.reader.position(),
            total_samples: self.reader.info().frames,
            paused: self.paused,
        }
    }

    pub(super) const fn pause(&mut self) {
        self.paused = true;
    }

    /// Plays on from where it stands, or from the start once it stands at the end.
    pub(super) fn play(&mut self) -> io::Result<()> {
        if self.reader.position() >= self.reader.info().frames {
            self.seek(0)?;
        }
        self.paused = false;
        Ok(())
    }

    pub(super) fn seek(&mut self, frame: u64) -> io::Result<()> {
        self.reader.seek(frame)?;
        self.ready.clear();
        self.drained = false;
        if let Some(resampler) = &mut self.resampler {
            resampler.reset();
        }
        Ok(())
    }

    /// The next frame, the last one filled up with silence. None while paused, and at the end,
    /// where a file that does not loop stops and goes back to its start.
    pub(super) fn next(&mut self, looping: bool) -> io::Result<Option<Vec<f32>>> {
        if self.paused {
            return Ok(None);
        }
        while self.ready.len() < FRAME {
            if self.fill()? || self.drain() {
                continue;
            }
            if looping && self.reader.info().frames > 0 {
                self.reader.seek(0)?;
                self.drained = false;
                continue;
            }
            if self.ready.is_empty() {
                self.pause();
                self.seek(0)?;
                return Ok(None);
            }
            self.ready.resize(FRAME, 0.0);
        }
        Ok(Some(self.ready.drain(..FRAME).collect()))
    }

    /// Reads 20 ms on: false at the end.
    fn fill(&mut self) -> io::Result<bool> {
        let info = self.reader.info();
        let frames = (info.sample_rate as usize / 50).max(1);
        if self.reader.read(frames, &mut self.raw)? == 0 {
            return Ok(false);
        }
        let mono = mono_mix(&self.raw, usize::from(info.channels));
        self.take(&mono);
        Ok(true)
    }

    /// Lets the resampler give out the end of the file: false once it has.
    fn drain(&mut self) -> bool {
        let Some(delay) = self.resampler.as_ref().map(RealResampler::delay) else {
            return false;
        };
        if self.drained {
            return false;
        }
        self.drained = true;
        self.take(&vec![0.0; delay.ceil() as usize]);
        true
    }

    fn take(&mut self, mono: &[f32]) {
        match &mut self.resampler {
            Some(resampler) => {
                resampler.process(mono, &mut self.shaped);
                self.ready.extend_from_slice(&self.shaped);
            }
            None => self.ready.extend_from_slice(mono),
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_recorder::AudioWriter;
    use tempfile::TempDir;

    use super::*;

    fn deck(rate: u32, channels: u8, frames: usize) -> (TempDir, Deck) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("deck.wav");
        let mut writer = AudioWriter::create(&path, rate, channels).expect("create");
        writer
            .write_frames(&vec![0.5; frames * usize::from(channels)])
            .expect("write");
        writer.finalize().expect("finalize");
        let deck = Deck::open(&path).expect("opens");
        (dir, deck)
    }

    fn played(deck: &mut Deck) -> Vec<f32> {
        let mut heard = Vec::new();
        while let Some(frame) = deck.next(false).expect("plays") {
            assert_eq!(frame.len(), FRAME);
            heard.extend(frame);
            assert!(heard.len() < 480_000, "it never ended");
        }
        heard
    }

    #[test]
    fn a_file_waits_paused_then_plays_whole_and_rewinds() {
        let (_dir, mut deck) = deck(48_000, 2, 2_000);
        assert!(deck.status().paused);
        assert_eq!(deck.next(false).expect("paused"), None);
        deck.play().expect("plays");
        let heard = played(&mut deck);
        assert_eq!(heard.len(), 3 * FRAME);
        assert!(heard[..2_000].iter().all(|x| (x - 0.5).abs() < 1e-3));
        assert!(heard[2_000..].iter().all(|x| *x == 0.0));
        let ended = deck.status();
        assert!(ended.paused);
        assert_eq!((ended.position_samples, ended.total_samples), (0, 2_000));
    }

    #[test]
    fn a_file_at_another_rate_lasts_as_long_and_as_loud() {
        for rate in [8_000, 44_100, 96_000] {
            let (_dir, mut deck) = deck(rate, 1, rate as usize / 2);
            deck.play().expect("plays");
            let heard = played(&mut deck);
            assert!(
                heard.len().abs_diff(24_000) <= 2 * FRAME,
                "{rate} Hz came as {} samples",
                heard.len()
            );
            assert!((heard[12_000] - 0.5).abs() < 0.01, "{rate} Hz");
        }
    }

    #[test]
    fn a_looping_file_starts_over_without_a_gap() {
        let (_dir, mut deck) = deck(48_000, 1, 1_000);
        deck.play().expect("plays");
        for _ in 0..10 {
            let frame = deck.next(true).expect("plays").expect("a frame");
            assert!(frame.iter().all(|x| (x - 0.5).abs() < 1e-3), "a gap");
        }
        assert!(!deck.status().paused);
    }

    #[test]
    fn a_seek_moves_on_and_play_at_the_end_starts_over() {
        let (_dir, mut deck) = deck(48_000, 1, 4_800);
        deck.seek(3_840).expect("seeks");
        assert_eq!(deck.status().position_samples, 3_840);
        deck.play().expect("plays");
        assert_eq!(played(&mut deck).len(), FRAME);
        deck.seek(99_999).expect("seeks");
        deck.play().expect("plays");
        assert_eq!(deck.status().position_samples, 0);
    }

    #[test]
    fn an_empty_file_ends_at_once_even_when_it_loops() {
        let (_dir, mut deck) = deck(48_000, 1, 0);
        deck.play().expect("plays");
        assert_eq!(deck.next(true).expect("ends"), None);
        assert!(deck.status().paused);
    }
}
