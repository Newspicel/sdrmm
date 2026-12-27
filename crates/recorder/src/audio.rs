use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub const AUDIO_SUFFIX: &str = sdrmm_wire::AUDIO_FILE_SUFFIX;
pub const AUDIO_BYTES_PER_SAMPLE: u64 = 2;
const HEADER_LEN: u64 = 44;
const RIFF_HEADER_LEN: u64 = 12;
const CHUNK_HEADER_LEN: u64 = 8;
const FMT_BODY_LEN: usize = 16;
const FORMAT_PCM: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const HEADER_REFRESH_FRAMES: u64 = 48_000;
const MAX_DATA_BYTES: u64 = u32::MAX as u64 - (HEADER_LEN - 8);
const SILENCE_BUFFER_BYTES: usize = 8192;
const MAX_NAME_ATTEMPTS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioInfo {
    pub channels: u8,
    pub sample_rate: u32,
    pub frames: u64,
    pub bytes: u64,
}

impl AudioInfo {
    #[must_use]
    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames as f64 / f64::from(self.sample_rate)
        }
    }
}

#[derive(Debug)]
pub struct AudioWriter {
    file: File,
    path: PathBuf,
    channels: u8,
    frames: u64,
    refreshed_at: u64,
    scratch: Vec<u8>,
}

impl AudioWriter {
    pub fn create(path: &Path, sample_rate: u32, channels: u8) -> io::Result<Self> {
        if channels == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an audio recording needs at least one channel",
            ));
        }
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(&header(sample_rate, channels, 0))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            channels,
            frames: 0,
            refreshed_at: 0,
            scratch: Vec::new(),
        })
    }

    pub fn write_frames(&mut self, interleaved: &[f32]) -> io::Result<()> {
        let channels = usize::from(self.channels);
        if !interleaved.len().is_multiple_of(channels) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} samples is not whole frames of {channels}-channel audio",
                    interleaved.len()
                ),
            ));
        }
        self.check_frame_capacity(interleaved.len() / channels)?;
        self.scratch.clear();
        self.scratch.reserve(interleaved.len() * 2);
        for &sample in interleaved {
            self.scratch
                .extend_from_slice(&to_pcm16(sample).to_le_bytes());
        }
        self.file.write_all(&self.scratch)?;
        self.frames += (interleaved.len() / channels) as u64;
        self.refresh_header()
    }

    pub fn write_silence(&mut self, frames: usize) -> io::Result<()> {
        self.check_frame_capacity(frames)?;
        if frames == 0 {
            return Ok(());
        }
        let frame_bytes = usize::from(self.channels) * AUDIO_BYTES_PER_SAMPLE as usize;
        let chunk_frames = SILENCE_BUFFER_BYTES / frame_bytes;
        let silence = [0u8; SILENCE_BUFFER_BYTES];
        let mut remaining = frames;
        while remaining > 0 {
            let chunk = remaining.min(chunk_frames);
            self.file.write_all(&silence[..chunk * frame_bytes])?;
            self.frames += chunk as u64;
            remaining -= chunk;
            self.refresh_header()?;
        }
        Ok(())
    }

    /// How many more frames the file can hold.
    #[must_use]
    pub fn frames_left(&self) -> u64 {
        let max_frames = MAX_DATA_BYTES / (u64::from(self.channels) * AUDIO_BYTES_PER_SAMPLE);
        max_frames.saturating_sub(self.frames)
    }

    fn check_frame_capacity(&self, additional: usize) -> io::Result<()> {
        if (additional as u64) > self.frames_left() {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "audio recording reached the RIFF WAV size limit",
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn frames_written(&self) -> u64 {
        self.frames
    }

    #[must_use]
    pub fn bytes_written(&self) -> u64 {
        self.frames * u64::from(self.channels) * AUDIO_BYTES_PER_SAMPLE
    }

    #[must_use]
    pub fn channels(&self) -> u8 {
        self.channels
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn finalize(mut self) -> io::Result<()> {
        self.write_sizes()?;
        self.file.sync_all()
    }

    fn refresh_header(&mut self) -> io::Result<()> {
        if self.frames - self.refreshed_at < HEADER_REFRESH_FRAMES {
            return Ok(());
        }
        self.write_sizes()
    }

    fn write_sizes(&mut self) -> io::Result<()> {
        let data_len = self.bytes_written();
        let riff = u32::try_from(HEADER_LEN - 8 + data_len)
            .map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
        let data =
            u32::try_from(data_len).map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&riff.to_le_bytes())?;
        self.file.seek(SeekFrom::Start(HEADER_LEN - 4))?;
        self.file.write_all(&data.to_le_bytes())?;
        self.file.seek(SeekFrom::End(0))?;
        self.refreshed_at = self.frames;
        Ok(())
    }
}

#[must_use]
pub fn audio_stem(started_at: jiff::Timestamp, mode: &str, freq_hz: f64) -> String {
    format!(
        "{}_{}_{}MHz",
        started_at.strftime("%Y%m%dT%H%M%SZ"),
        label(mode),
        megahertz(freq_hz)
    )
}

/// The name of a take from a source no radio tunes, such as a microphone or a voice chat.
#[must_use]
pub fn source_stem(started_at: jiff::Timestamp, source: &str) -> String {
    format!(
        "{}_{}",
        started_at.strftime("%Y%m%dT%H%M%SZ"),
        label(source)
    )
}

fn label(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn megahertz(freq_hz: f64) -> String {
    let steps = (freq_hz.max(0.0) / 100.0).round() as u64;
    let (whole, fraction) = (steps / 10_000, steps % 10_000);
    if fraction % 10 == 0 {
        format!("{whole}.{:03}", fraction / 10)
    } else {
        format!("{whole}.{fraction:04}")
    }
}

pub fn create_unique<T>(
    dir: &Path,
    stem: &str,
    mut create: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<T> {
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 1 {
            format!("{stem}{AUDIO_SUFFIX}")
        } else {
            format!("{stem}-{attempt}{AUDIO_SUFFIX}")
        };
        match create(&dir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            done => return done,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{MAX_NAME_ATTEMPTS} files already named {stem}"),
    ))
}

pub fn save_unique(dir: &Path, stem: &str, wav: &[u8]) -> io::Result<PathBuf> {
    create_unique(dir, stem, |path| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(wav)?;
        file.sync_all()?;
        Ok(path.to_path_buf())
    })
}

pub fn scan_audio(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut files = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        if name.to_str().is_some_and(|n| n.ends_with(AUDIO_SUFFIX)) {
            files.push(dir.join(name));
        }
    }
    files.sort();
    Ok(files)
}

pub fn read_audio_info(path: &Path) -> io::Result<AudioInfo> {
    Ok(locate(&mut File::open(path)?, path)?.0)
}

/// Reads a library WAV frame by frame, from anywhere in it.
#[derive(Debug)]
pub struct AudioReader {
    file: File,
    info: AudioInfo,
    data_at: u64,
    position: u64,
    scratch: Vec<u8>,
}

impl AudioReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let (info, data_at) = locate(&mut file, path)?;
        file.seek(SeekFrom::Start(data_at))?;
        Ok(Self {
            file,
            info,
            data_at,
            position: 0,
            scratch: Vec::new(),
        })
    }

    #[must_use]
    pub const fn info(&self) -> AudioInfo {
        self.info
    }

    /// The frame the next read starts at.
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }

    fn frame_bytes(&self) -> u64 {
        u64::from(self.info.channels) * AUDIO_BYTES_PER_SAMPLE
    }

    /// Moves to `frame`, or to the end when it lies past it.
    pub fn seek(&mut self, frame: u64) -> io::Result<()> {
        let frame = frame.min(self.info.frames);
        self.file
            .seek(SeekFrom::Start(self.data_at + frame * self.frame_bytes()))?;
        self.position = frame;
        Ok(())
    }

    /// Fills `out` with up to `frames` interleaved frames and returns how many: none at the end.
    pub fn read(&mut self, frames: usize, out: &mut Vec<f32>) -> io::Result<usize> {
        out.clear();
        let left = self.info.frames - self.position;
        let frames = (frames as u64).min(left);
        self.scratch
            .resize((frames * self.frame_bytes()) as usize, 0);
        self.file.read_exact(&mut self.scratch)?;
        self.position += frames;
        out.extend(
            self.scratch
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX)),
        );
        Ok(frames as usize)
    }
}

/// What a WAV holds and where its samples start.
fn locate(file: &mut File, path: &Path) -> io::Result<(AudioInfo, u64)> {
    let invalid = |what: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {what}", path.display()),
        )
    };
    let mut riff = [0u8; RIFF_HEADER_LEN as usize];
    file.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF WAVE file"));
    }
    let total = file.metadata()?.len();
    let mut format = None;
    let mut at = RIFF_HEADER_LEN;
    while at + CHUNK_HEADER_LEN <= total {
        let mut head = [0u8; CHUNK_HEADER_LEN as usize];
        file.read_exact(&mut head)?;
        let declared = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        let body = at + CHUNK_HEADER_LEN;
        match &head[..4] {
            b"fmt " => format = read_format(file, declared)?,
            b"data" => {
                let Some(format) = format else {
                    return Err(invalid("only 16-bit PCM audio is read here"));
                };
                return Ok((info_of(format, data_bytes(declared, total - body)), body));
            }
            _ => {}
        }
        at = body + declared + declared % 2;
        file.seek(SeekFrom::Start(at))?;
    }
    Err(invalid("no audio data"))
}

#[derive(Clone, Copy)]
struct WavFormat {
    channels: u8,
    sample_rate: u32,
}

fn read_format(file: &mut File, declared: u64) -> io::Result<Option<WavFormat>> {
    if declared < FMT_BODY_LEN as u64 {
        return Ok(None);
    }
    let mut body = [0u8; FMT_BODY_LEN];
    file.read_exact(&mut body)?;
    let coding = u16::from_le_bytes([body[0], body[1]]);
    let bits = u16::from_le_bytes([body[14], body[15]]);
    if coding != FORMAT_PCM || bits != BITS_PER_SAMPLE {
        return Ok(None);
    }
    Ok(u8::try_from(u16::from_le_bytes([body[2], body[3]]))
        .ok()
        .filter(|channels| *channels > 0)
        .map(|channels| WavFormat {
            channels,
            sample_rate: u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
        }))
}

fn data_bytes(declared: u64, available: u64) -> u64 {
    if declared == 0 || declared > available {
        available
    } else {
        declared
    }
}

fn info_of(format: WavFormat, bytes: u64) -> AudioInfo {
    let frame_bytes = u64::from(format.channels) * AUDIO_BYTES_PER_SAMPLE;
    AudioInfo {
        channels: format.channels,
        sample_rate: format.sample_rate,
        frames: bytes / frame_bytes,
        bytes: bytes - bytes % frame_bytes,
    }
}

fn header(sample_rate: u32, channels: u8, data_len: u32) -> Vec<u8> {
    let block_align = u16::from(channels) * BITS_PER_SAMPLE / 8;
    let mut out = Vec::with_capacity(HEADER_LEN as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(HEADER_LEN as u32 - 8 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&FORMAT_PCM.to_le_bytes());
    out.extend_from_slice(&u16::from(channels).to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(
        &sample_rate
            .saturating_mul(u32::from(block_align))
            .to_le_bytes(),
    );
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out
}

fn to_pcm16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const RATE: u32 = 48_000;

    fn samples(path: &Path) -> Vec<i16> {
        let bytes = fs::read(path).expect("read wav");
        bytes[HEADER_LEN as usize..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect()
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
    }

    #[test]
    fn riff_limit_rejects_audio_and_silence_without_changing_the_file() {
        for channels in [1, 2, 3, 255] {
            let dir = TempDir::new().expect("tempdir");
            let path = dir.path().join("limit.wav");
            let mut writer = AudioWriter::create(&path, RATE, channels).expect("create");
            let frame_bytes = u64::from(channels) * AUDIO_BYTES_PER_SAMPLE;
            let max_frames = MAX_DATA_BYTES / frame_bytes;
            writer.frames = max_frames - 1;
            let initial_len = HEADER_LEN + writer.bytes_written();
            writer.file.set_len(initial_len).expect("sparse file");
            writer.file.seek(SeekFrom::End(0)).expect("seek");

            let frame = vec![0.5; usize::from(channels)];
            writer.write_frames(&frame).expect("last complete frame");
            let len = fs::metadata(&path).expect("metadata").len();
            assert_eq!(len, initial_len + frame_bytes);
            assert_eq!(writer.frames_written(), max_frames);
            for err in [
                writer.write_frames(&frame).expect_err("audio limit"),
                writer.write_silence(1).expect_err("silence limit"),
                writer.write_silence(usize::MAX).expect_err("overflow"),
            ] {
                assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
            }
            assert_eq!(writer.frames_written(), max_frames);
            assert_eq!(fs::metadata(&path).expect("metadata").len(), len);
            writer.finalize().expect("finalize valid prefix");
            let mut head = [0; HEADER_LEN as usize];
            File::open(&path)
                .expect("open")
                .read_exact(&mut head)
                .expect("header");
            assert_eq!(u64::from(u32_at(&head, 4)), len - 8);
            assert_eq!(u64::from(u32_at(&head, 40)), len - HEADER_LEN);
        }
    }

    #[test]
    fn long_silence_preserves_samples_and_whole_multichannel_frames() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("silence.wav");
        let mut writer = AudioWriter::create(&path, RATE, 3).expect("create");
        let frames = HEADER_REFRESH_FRAMES as usize + 17;
        writer.write_frames(&[0.5; 3]).expect("leading frame");
        writer.write_silence(frames).expect("silence");
        writer.write_frames(&[-0.5; 3]).expect("trailing frame");
        writer.finalize().expect("finalize");
        let pcm = samples(&path);
        assert_eq!(&pcm[..3], &[16_384; 3]);
        assert!(pcm[3..pcm.len() - 3].iter().all(|&sample| sample == 0));
        assert_eq!(&pcm[pcm.len() - 3..], &[-16_384; 3]);
        assert_eq!(
            read_audio_info(&path).expect("info").frames,
            frames as u64 + 2
        );
    }

    #[test]
    fn a_finalized_file_is_mono_48k_pcm_with_the_samples_that_were_written() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("voice.wav");
        let mut writer = AudioWriter::create(&path, RATE, 1).expect("create");
        writer.write_frames(&[0.0, 1.0, -1.0, 0.5]).expect("write");
        writer.write_silence(2).expect("silence");
        assert_eq!(writer.frames_written(), 6);
        assert_eq!(writer.bytes_written(), 12);
        writer.finalize().expect("finalize");

        let bytes = fs::read(&path).expect("read");
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32_at(&bytes, 24), RATE);
        assert_eq!(
            u32_at(&bytes, 40) as usize,
            bytes.len() - HEADER_LEN as usize
        );
        assert_eq!(
            samples(&path),
            [0, i16::MAX, -i16::MAX, 16_384, 0, 0],
            "samples were not written at full scale"
        );

        let info = read_audio_info(&path).expect("info");
        assert_eq!(
            info,
            AudioInfo {
                channels: 1,
                sample_rate: RATE,
                frames: 6,
                bytes: 12,
            }
        );
        assert!((info.duration_s() - 6.0 / f64::from(RATE)).abs() < 1e-9);
    }

    #[test]
    fn stereo_frames_carry_both_sides() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("stereo.wav");
        let mut writer = AudioWriter::create(&path, RATE, 2).expect("create");
        writer.write_frames(&[1.0, -1.0, 0.5, -0.5]).expect("write");
        writer.finalize().expect("finalize");

        let info = read_audio_info(&path).expect("info");
        assert_eq!((info.channels, info.frames, info.bytes), (2, 2, 8));
        assert_eq!(samples(&path), [i16::MAX, -i16::MAX, 16_384, -16_384]);
    }

    #[test]
    fn a_reader_gives_back_what_was_written_from_wherever_it_is_sent() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("read.wav");
        let mut writer = AudioWriter::create(&path, RATE, 2).expect("create");
        writer
            .write_frames(&[1.0, -1.0, 0.5, -0.5, 0.0, 0.25])
            .expect("write");
        writer.finalize().expect("finalize");

        let mut reader = AudioReader::open(&path).expect("open");
        assert_eq!((reader.info().frames, reader.info().channels), (3, 2));
        let mut out = Vec::new();
        assert_eq!(reader.read(2, &mut out).expect("read"), 2);
        assert_eq!(&out[..2], &[1.0, -1.0]);
        assert!((out[2] - 0.5).abs() < 1e-4 && (out[3] + 0.5).abs() < 1e-4);
        assert_eq!(reader.read(2, &mut out).expect("read"), 1, "the last frame");
        assert_eq!(reader.read(2, &mut out).expect("read"), 0, "the end");
        assert!(out.is_empty());

        reader.seek(1).expect("seek");
        assert_eq!(reader.read(1, &mut out).expect("read"), 1);
        assert!((out[0] - 0.5).abs() < 1e-4);
        assert_eq!(reader.position(), 2);
        reader.seek(99).expect("seek past the end");
        assert_eq!(reader.position(), 3);
    }

    #[test]
    fn a_ragged_block_is_refused_rather_than_written_half_a_frame_short() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("ragged.wav");
        let mut writer = AudioWriter::create(&path, RATE, 2).expect("create");
        let err = writer.write_frames(&[1.0, -1.0, 0.5]).expect_err("refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(writer.frames_written(), 0);
    }

    #[test]
    fn a_writer_that_never_finalizes_leaves_a_playable_file() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("killed.wav");
        let mut writer = AudioWriter::create(&path, RATE, 1).expect("create");
        writer
            .write_frames(&vec![0.25; 2 * HEADER_REFRESH_FRAMES as usize])
            .expect("write");
        drop(writer);

        let bytes = fs::read(&path).expect("read");
        assert_eq!(
            u64::from(u32_at(&bytes, 40)),
            2 * HEADER_REFRESH_FRAMES * AUDIO_BYTES_PER_SAMPLE
        );
        let info = read_audio_info(&path).expect("info");
        assert_eq!(info.frames, 2 * HEADER_REFRESH_FRAMES);
    }

    #[test]
    fn out_of_range_and_non_finite_samples_are_bounded() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("hot.wav");
        let mut writer = AudioWriter::create(&path, RATE, 1).expect("create");
        writer
            .write_frames(&[4.0, -4.0, f32::NAN, f32::INFINITY])
            .expect("write");
        writer.finalize().expect("finalize");
        assert_eq!(samples(&path), [i16::MAX, -i16::MAX, 0, 0]);
    }

    #[test]
    fn a_stem_names_time_mode_and_frequency() {
        let at: jiff::Timestamp = "2026-10-01T22:31:05Z".parse().expect("time");
        assert_eq!(
            audio_stem(at, "nfm", 144_200_000.0),
            "20261001T223105Z_NFM_144.200MHz"
        );
        assert_eq!(
            audio_stem(at, "D-STAR/x", 438_012_500.0),
            "20261001T223105Z_D-STARX_438.0125MHz"
        );
        assert_eq!(source_stem(at, "mic 2"), "20261001T223105Z_MIC2");
    }

    #[test]
    fn a_saved_name_advances_past_files_already_there() {
        let dir = TempDir::new().expect("tempdir");
        let names: Vec<String> = (0..3)
            .map(|_| {
                save_unique(dir.path(), "call", b"RIFF")
                    .expect("save")
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("name")
                    .to_owned()
            })
            .collect();
        assert_eq!(names, ["call.wav", "call-2.wav", "call-3.wav"]);
    }

    #[test]
    fn a_claimed_name_is_refused_rather_than_shared() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("taken.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        writer.finalize().expect("finalize");
        let err = AudioWriter::create(&path, RATE, 1).expect_err("refused");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn the_library_lists_only_finished_looking_wavs_and_survives_a_missing_directory() {
        let dir = TempDir::new().expect("tempdir");
        assert!(
            scan_audio(&dir.path().join("never-recorded"))
                .expect("missing dir")
                .is_empty()
        );
        for name in ["b.wav", "a.wav"] {
            AudioWriter::create(&dir.path().join(name), RATE, 1)
                .expect("create")
                .finalize()
                .expect("finalize");
        }
        fs::write(dir.path().join("notes.txt"), b"not audio").expect("write");
        let listed: Vec<String> = scan_audio(dir.path())
            .expect("scan")
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
            .collect();
        assert_eq!(listed, ["a.wav", "b.wav"]);
    }

    #[test]
    fn a_wav_with_a_chunk_before_its_data_is_counted_from_the_data_chunk() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("tagged.wav");
        let pcm = [1i16, -1, 2, -2, 3, -3];
        let mut bytes = header(RATE, 2, (pcm.len() * 2) as u32);
        let tag = b"LIST\x08\x00\x00\x00INFOIART";
        bytes.splice(
            HEADER_LEN as usize - 8..HEADER_LEN as usize - 8,
            tag.iter().copied(),
        );
        for sample in pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        fs::write(&path, &bytes).expect("write");

        let info = read_audio_info(&path).expect("info");
        assert_eq!(
            info,
            AudioInfo {
                channels: 2,
                sample_rate: RATE,
                frames: 3,
                bytes: 12,
            }
        );
    }

    #[test]
    fn a_file_that_is_not_a_pcm_wav_is_named_rather_than_guessed_at() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("bogus.wav");
        fs::write(&path, vec![0u8; HEADER_LEN as usize]).expect("write");
        let err = read_audio_info(&path).expect_err("refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
