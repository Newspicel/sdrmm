//! Sound files a person brings along, WAV, MP3 or FLAC, decoded in pure Rust.

use std::fs::File;

use symphonia::{
    core::{
        codecs::audio::{AudioDecoder, AudioDecoderOptions},
        errors::Error,
        formats::{FormatOptions, FormatReader, TrackType, probe::Hint},
        io::MediaSourceStream,
        meta::MetadataOptions,
    },
    default::{get_codecs, get_probe},
};

#[derive(Debug, thiserror::Error)]
pub enum AudioFileError {
    #[error("not a WAV, MP3 or FLAC file")]
    Unknown,
    #[error("the file holds no sound")]
    Silent,
    #[error("the file changes its sample rate or channels partway")]
    Changed,
    #[error("{0}")]
    Broken(Error),
}

/// How the samples of a file are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFileSpec {
    pub sample_rate: u32,
    pub channels: u8,
}

/// Decodes a sound file block by block.
pub struct AudioFile {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    spec: Option<AudioFileSpec>,
    damaged: u64,
}

impl AudioFile {
    pub fn open(file: File) -> Result<Self, AudioFileError> {
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let format = get_probe()
            .probe(
                &Hint::new(),
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|_| AudioFileError::Unknown)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(AudioFileError::Silent)?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or(AudioFileError::Silent)?;
        let decoder = get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|_| AudioFileError::Unknown)?;
        Ok(Self {
            track: track.id,
            decoder,
            format,
            spec: None,
            damaged: 0,
        })
    }

    /// Damaged stretches left out so far.
    #[must_use]
    pub const fn damaged(&self) -> u64 {
        self.damaged
    }

    /// Fills `out` with the next interleaved block and says how it is laid out: None at the end.
    pub fn next(&mut self, out: &mut Vec<f32>) -> Result<Option<AudioFileSpec>, AudioFileError> {
        while let Some(packet) = self.format.next_packet().map_err(AudioFileError::Broken)? {
            if packet.track_id != self.track {
                continue;
            }
            let block = match self.decoder.decode(&packet) {
                Ok(block) => block,
                Err(Error::DecodeError(_)) => {
                    self.damaged += 1;
                    continue;
                }
                Err(error) => return Err(AudioFileError::Broken(error)),
            };
            if block.frames() == 0 {
                continue;
            }
            let spec = AudioFileSpec {
                sample_rate: block.spec().rate(),
                channels: u8::try_from(block.spec().channels().count())
                    .map_err(|_| AudioFileError::Unknown)?,
            };
            if *self.spec.get_or_insert(spec) != spec {
                return Err(AudioFileError::Changed);
            }
            block.copy_to_vec_interleaved(out);
            return Ok(Some(spec));
        }
        if self.spec.is_none() {
            return Err(AudioFileError::Silent);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn fixture(name: &str) -> File {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/file/fixtures")
            .join(name);
        File::open(path).expect("fixture")
    }

    fn decoded(name: &str) -> (AudioFileSpec, Vec<f32>) {
        let mut file = AudioFile::open(fixture(name)).expect("opens");
        let (mut all, mut block, mut spec) = (Vec::new(), Vec::new(), None);
        while let Some(found) = file.next(&mut block).expect("decodes") {
            spec = Some(found);
            all.extend_from_slice(&block);
        }
        assert_eq!(file.damaged(), 0, "{name}");
        (spec.expect("a block"), all)
    }

    fn crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count()
    }

    #[test]
    fn every_format_gives_back_its_half_second_of_tone() {
        for (name, sample_rate, channels) in [
            ("tone.wav", 8_000, 1),
            ("tone.flac", 22_050, 1),
            ("tone.mp3", 44_100, 2),
        ] {
            let (spec, samples) = decoded(name);
            assert_eq!(
                spec,
                AudioFileSpec {
                    sample_rate,
                    channels
                },
                "{name}"
            );
            let left: Vec<f32> = samples
                .iter()
                .step_by(usize::from(channels))
                .copied()
                .collect();
            let seconds = left.len() as f64 / f64::from(sample_rate);
            assert!((seconds - 0.5).abs() < 0.06, "{name}: {seconds} s");
            let cycles = crossings(&left);
            assert!((495..=505).contains(&cycles), "{name}: {cycles} cycles");
        }
    }

    #[test]
    fn a_file_that_is_no_sound_is_refused() {
        let manifest = File::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        let refused = AudioFile::open(manifest.expect("a file")).err();
        assert!(
            matches!(refused, Some(AudioFileError::Unknown)),
            "{refused:?}"
        );
    }
}
