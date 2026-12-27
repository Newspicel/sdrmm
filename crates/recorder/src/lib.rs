mod audio;
mod collection;
mod export;
mod fits;
mod import;
mod library;
mod track;

use std::{
    borrow::Cow,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub use audio::{
    AUDIO_BYTES_PER_SAMPLE, AUDIO_SUFFIX, AudioInfo, AudioReader, AudioWriter, audio_stem,
    create_unique, read_audio_info, save_unique, scan_audio, source_stem,
};
pub use collection::{
    COLLECTION_SUFFIX, CollectionArray, CollectionReader, CollectionWriter, LaneMeta, ReadChunk,
    RecordingNotes, collection_path, lane_of, lane_stem, scan_collections,
};
pub use export::{Export, ExportKind};
pub use fits::{FitsError, FitsImage};
pub use import::{
    ARCHIVE_SUFFIX, Datatype, Imported, MAX_IMPORT_NAME_LEN, claim_spool, import_archive,
    import_pair, sanitize as import_name, sweep_spools,
};
pub use library::{Stored, scan_library};
use num_complex::Complex;
use sdrmm_wire::PositionFix;
use serde::{Deserialize, Serialize};
pub use track::RecordedTrack;

pub const SIGMF_VERSION: &str = "1.2.6";
pub const DATATYPE_CF32_LE: &str = "cf32_le";
pub const BYTES_PER_SAMPLE: u64 = sdrmm_wire::IQ_SAMPLE_BYTES;

const RECORDER_NAME: &str = "SDRmm";
const META_SUFFIX: &str = ".sigmf-meta";
const DATA_SUFFIX: &str = ".sigmf-data";
const TMP_META_SUFFIX: &str = ".sigmf-meta.tmp";
const STAGED_META_SUFFIX: &str = ".sigmf-meta.staged";
const LIVE_META_SUFFIX: &str = ".sigmf-meta.live";
const CHANNELS_KEY: &str = "core:num_channels";
const EXTENSION_NAME: &str = "sdrmm";
const EXTENSION_VERSION: &str = "1.0.0";
const WRITE_CHUNK_SAMPLES: usize = 65_536;
/// How long a take's data must sit untouched before [`recover_unfinished`] takes it for dead.
pub const SETTLED_AFTER: Duration = Duration::from_secs(10);
/// The least time between two live copies of a take's meta.
const REFRESH_PAUSE: Duration = Duration::from_secs(1);
/// A live copy waits this many times what the last one took, so a long GPS track never holds
/// the writer up.
const REFRESH_SPACING: u32 = 50;

#[derive(Debug, thiserror::Error)]
pub enum SigmfError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("metadata: {0}")]
    Meta(#[from] serde_json::Error),
    #[error("unsupported datatype `{0}`: only {DATATYPE_CF32_LE} is supported")]
    UnsupportedDatatype(String),
    #[error("{0}")]
    Malformed(String),
    #[error("the collection has {expected} lanes, got {got}")]
    LaneCount { expected: usize, got: usize },
    #[error("every lane of a collection block must hold the same number of samples")]
    LaneLength,
    #[error("stem `{}` is already claimed by another recording", .0.display())]
    StemTaken(PathBuf),
    #[error("cannot export `{}` as {format}: {reason}", .stem.display())]
    Unexportable {
        stem: PathBuf,
        format: &'static str,
        reason: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SigmfGlobal {
    #[serde(rename = "core:datatype")]
    pub datatype: String,
    #[serde(rename = "core:version")]
    pub version: String,
    #[serde(
        rename = "core:extensions",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub extensions: Vec<SigmfExtension>,
    #[serde(
        rename = "core:sample_rate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub sample_rate: Option<f64>,
    #[serde(
        rename = "core:recorder",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub recorder: Option<String>,
    #[serde(rename = "core:hw", default, skip_serializing_if = "Option::is_none")]
    pub hw: Option<String>,
    #[serde(
        rename = "core:description",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        rename = "sdrmm:name",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(rename = "sdrmm:tags", default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(
        rename = "sdrmm:rx_stream",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub rx_stream: Option<u32>,
    #[serde(
        rename = "sdrmm:lane",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub lane: Option<u32>,
    #[serde(
        rename = "core:geolocation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub geolocation: Option<SigmfGeolocation>,
    /// Keys this build does not model, kept so a file another tool wrote loses nothing here.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigmfExtension {
    pub name: String,
    pub version: String,
    pub optional: bool,
}

impl SigmfExtension {
    pub(crate) fn sdrmm() -> Self {
        Self {
            name: EXTENSION_NAME.to_owned(),
            version: EXTENSION_VERSION.to_owned(),
            optional: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SigmfCapture {
    #[serde(rename = "core:sample_start")]
    pub sample_start: u64,
    #[serde(
        rename = "core:frequency",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub frequency: Option<f64>,
    #[serde(
        rename = "core:datetime",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub datetime: Option<String>,
    #[serde(
        rename = "core:geolocation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub geolocation: Option<SigmfGeolocation>,
    #[serde(
        rename = "core:global_index",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub global_index: Option<u64>,
    #[serde(
        rename = "sdrmm:offsets",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub offsets: Option<Vec<i64>>,
    /// When the position was taken, which can be long before the capture's samples.
    #[serde(
        rename = "sdrmm:fix_time",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fix_time: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SigmfGeolocation {
    #[serde(rename = "type")]
    pub kind: String,
    pub coordinates: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SigmfMeta {
    pub global: SigmfGlobal,
    pub captures: Vec<SigmfCapture>,
    #[serde(default)]
    pub annotations: Vec<serde_json::Value>,
}

#[must_use]
pub fn meta_path(stem: &Path) -> PathBuf {
    with_suffix(stem, META_SUFFIX)
}

#[must_use]
pub fn data_path(stem: &Path) -> PathBuf {
    with_suffix(stem, DATA_SUFFIX)
}

/// Every file a take at `stem` can leave, published or not.
#[must_use]
pub fn take_files(stem: &Path) -> [PathBuf; 5] {
    [
        meta_path(stem),
        tmp_meta_path(stem),
        live_meta_path(stem),
        staged_meta_path(stem),
        data_path(stem),
    ]
}

fn tmp_meta_path(stem: &Path) -> PathBuf {
    with_suffix(stem, TMP_META_SUFFIX)
}

fn staged_meta_path(stem: &Path) -> PathBuf {
    with_suffix(stem, STAGED_META_SUFFIX)
}

fn live_meta_path(stem: &Path) -> PathBuf {
    with_suffix(stem, LIVE_META_SUFFIX)
}

fn with_suffix(stem: &Path, suffix: &str) -> PathBuf {
    let mut name = stem.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn read_meta(stem: &Path) -> Result<SigmfMeta, SigmfError> {
    read_meta_at(&meta_path(stem))
}

fn read_meta_at(path: &Path) -> Result<SigmfMeta, SigmfError> {
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// Interleaved channels read as one stream would play as garbled IQ.
pub(crate) fn refuse_channels(meta: &SigmfMeta) -> Result<(), SigmfError> {
    match meta.global.extra.get(CHANNELS_KEY) {
        Some(channels) if channels.as_f64() != Some(1.0) => Err(SigmfError::Malformed(format!(
            "{channels} interleaved channels are not supported: only one is"
        ))),
        _ => Ok(()),
    }
}

/// The unpublished metas a take keeps, from the most to the least complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MetaFile {
    Staged,
    Live,
    Created,
}

impl MetaFile {
    fn at(self, stem: &Path) -> PathBuf {
        match self {
            Self::Staged => staged_meta_path(stem),
            Self::Live => live_meta_path(stem),
            Self::Created => tmp_meta_path(stem),
        }
    }

    pub(crate) fn read(self, stem: &Path) -> Result<SigmfMeta, SigmfError> {
        read_meta_at(&self.at(stem))
    }

    /// The most complete one that is `usable`, or why the last one is not.
    pub(crate) fn best(
        usable: impl Fn(Self) -> Result<(), SigmfError>,
    ) -> Result<Self, SigmfError> {
        [Self::Staged, Self::Live]
            .into_iter()
            .find(|from| usable(*from).is_ok())
            .map_or_else(|| usable(Self::Created).map(|()| Self::Created), Ok)
    }

    fn clear(stem: &Path) -> std::io::Result<()> {
        [Self::Created, Self::Live, Self::Staged]
            .into_iter()
            .try_for_each(|file| remove_if_present(&file.at(stem)))
    }
}

pub fn scan_stems(dir: &Path) -> Result<Vec<PathBuf>, SigmfError> {
    stems_ending(dir, META_SUFFIX)
}

pub(crate) fn stems_ending(dir: &Path, suffix: &str) -> Result<Vec<PathBuf>, SigmfError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut stems = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(stem) = name.strip_suffix(suffix) {
            stems.push(dir.join(stem));
        }
    }
    stems.sort();
    Ok(stems)
}

#[derive(Debug)]
pub struct SigmfWriter {
    data: BufWriter<File>,
    meta: SigmfMeta,
    stem: PathBuf,
    samples: u64,
    skipped: u64,
    scratch: Vec<u8>,
    refresh: Refresh,
}

/// When the live copy of the meta is written next.
#[derive(Debug)]
struct Refresh {
    owed: bool,
    due: Instant,
}

impl SigmfWriter {
    pub fn create(
        stem: &Path,
        sample_rate: f64,
        center_hz: f64,
        hw: &str,
    ) -> Result<Self, SigmfError> {
        let meta = SigmfMeta {
            global: SigmfGlobal {
                datatype: DATATYPE_CF32_LE.to_string(),
                version: SIGMF_VERSION.to_string(),
                extensions: Vec::new(),
                sample_rate: Some(sample_rate),
                recorder: Some(RECORDER_NAME.to_string()),
                hw: Some(hw.to_string()),
                description: None,
                name: None,
                tags: Vec::new(),
                rx_stream: None,
                lane: None,
                geolocation: None,
                extra: serde_json::Map::new(),
            },
            captures: vec![SigmfCapture {
                sample_start: 0,
                frequency: Some(center_hz),
                datetime: Some(jiff::Timestamp::now().to_string()),
                ..SigmfCapture::default()
            }],
            annotations: Vec::new(),
        };
        if collection::holds(stem) {
            return Err(SigmfError::StemTaken(stem.to_path_buf()));
        }
        let tmp = tmp_meta_path(stem);
        let tmp_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|err| claim_error(stem, err))?;
        if let Err(err) = write_meta_synced(tmp_file, &meta) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        let data = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(data_path(stem))
        {
            Ok(data) => data,
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                return Err(claim_error(stem, err));
            }
        };
        Ok(Self {
            data: BufWriter::with_capacity(WRITE_CHUNK_SAMPLES * BYTES_PER_SAMPLE as usize, data),
            meta,
            stem: stem.to_path_buf(),
            samples: 0,
            skipped: 0,
            scratch: Vec::new(),
            refresh: Refresh {
                owed: false,
                due: Instant::now(),
            },
        })
    }

    pub fn write_block(&mut self, block: &[Complex<f32>]) -> Result<(), SigmfError> {
        self.append(block)?;
        if self.refresh_due() {
            self.refresh();
        }
        Ok(())
    }

    pub(crate) fn refresh_due(&self) -> bool {
        self.refresh.owed && Instant::now() >= self.refresh.due
    }

    /// Copies the meta to disk for a crash or a full disk to fall back on. A copy that fails is
    /// tried again, and the one before it stays; what ends the take reports the fault.
    pub(crate) fn refresh(&mut self) {
        let started = Instant::now();
        self.refresh.owed = write_live(&self.stem, &self.meta).is_err();
        self.refresh.due = Instant::now() + REFRESH_PAUSE.max(started.elapsed() * REFRESH_SPACING);
    }

    pub(crate) fn append(&mut self, block: &[Complex<f32>]) -> Result<(), SigmfError> {
        for chunk in block.chunks(WRITE_CHUNK_SAMPLES) {
            self.scratch
                .resize(chunk.len() * BYTES_PER_SAMPLE as usize, 0);
            let (encoded, _) = self.scratch.as_chunks_mut::<8>();
            for (bytes, sample) in encoded.iter_mut().zip(chunk) {
                bytes[..4].copy_from_slice(&sample.re.to_le_bytes());
                bytes[4..].copy_from_slice(&sample.im.to_le_bytes());
            }
            self.data.write_all(&self.scratch)?;
            self.samples += chunk.len() as u64;
        }
        Ok(())
    }

    pub fn set_rx_stream(&mut self, stream: u32) {
        self.refresh.owed = true;
        self.meta.global.rx_stream = Some(stream);
    }

    pub fn add_capture(&mut self, frequency_hz: f64) {
        self.capture_here().frequency = Some(frequency_hz);
    }

    pub fn set_lane(&mut self, lane: u32) {
        self.refresh.owed = true;
        self.meta.global.lane = Some(lane);
    }

    /// A new capture keeps the place of the one before it: a capture without a geolocation says
    /// the position was lost, not that the radio retuned.
    pub fn capture_here(&mut self) -> &mut SigmfCapture {
        self.refresh.owed = true;
        let captures = &mut self.meta.captures;
        if captures
            .last()
            .is_none_or(|capture| capture.sample_start != self.samples)
        {
            let last = captures.last();
            captures.push(SigmfCapture {
                sample_start: self.samples,
                frequency: last.and_then(|capture| capture.frequency),
                geolocation: last.and_then(|capture| capture.geolocation.clone()),
                fix_time: last.and_then(|capture| capture.fix_time.clone()),
                ..SigmfCapture::default()
            });
        }
        let at = captures.len() - 1;
        &mut captures[at]
    }

    /// Opens a capture after `missing` samples the file never received. Per `SigMF` the jump shows
    /// in `core:global_index`, and `core:datetime` says when the stream picked up again.
    pub fn skip(&mut self, missing: u64, at: &str) {
        self.skipped += missing;
        let global = self.samples + self.skipped;
        let capture = self.capture_here();
        capture.global_index = Some(global);
        capture.datetime = Some(at.to_owned());
    }

    pub fn push_annotation(&mut self, annotation: serde_json::Value) {
        self.refresh.owed = true;
        self.meta.annotations.push(annotation);
    }

    pub fn stamp_capture(&mut self, at: &str) {
        self.refresh.owed = true;
        if let Some(capture) = self.meta.captures.last_mut() {
            capture.datetime = Some(at.to_owned());
        }
    }

    /// Places the samples from here on. The fix keeps its own time: `core:datetime` belongs to
    /// the sample clock, and a standing fix can be older than the take.
    pub fn set_position(&mut self, fix: Option<&PositionFix>) {
        let capture = self.capture_here();
        capture.geolocation = fix.map(|fix| {
            let mut coordinates = vec![fix.longitude, fix.latitude];
            if let Some(altitude) = fix.altitude_m {
                coordinates.push(altitude);
            }
            SigmfGeolocation {
                kind: "Point".to_owned(),
                coordinates,
            }
        });
        capture.fix_time = fix.map(|fix| fix.time.clone());
    }

    #[must_use]
    pub fn samples_written(&self) -> u64 {
        self.samples
    }

    #[must_use]
    pub fn bytes_written(&self) -> u64 {
        self.samples * BYTES_PER_SAMPLE
    }

    #[must_use]
    pub fn meta(&self) -> &SigmfMeta {
        &self.meta
    }

    #[must_use]
    pub fn stem(&self) -> &Path {
        &self.stem
    }

    /// Publishes the pair even when the disk filled: the samples that reached it stay playable,
    /// and the fault still comes back as the error.
    pub fn finalize(self) -> Result<SigmfMeta, SigmfError> {
        self.settle().stage().publish()
    }

    /// Flushes what the buffer holds. When the flush fails, the meta is cut to the whole
    /// samples the file kept, so it never claims more than the disk took.
    pub(crate) fn settle(mut self) -> Settled {
        let flushed = self.data.flush();
        let (data, _) = self.data.into_parts();
        let mut settled = Settled {
            stem: self.stem,
            meta: self.meta,
            data,
            samples: self.samples,
            fault: None,
        };
        if let Err(err) = flushed {
            settled.note(err);
            let kept = settled.on_disk();
            settled.cut(kept);
        }
        settled
    }
}

/// A recording whose samples are on disk as far as the disk took them.
#[derive(Debug)]
pub(crate) struct Settled {
    stem: PathBuf,
    meta: SigmfMeta,
    data: File,
    samples: u64,
    fault: Option<SigmfError>,
}

impl Settled {
    pub(crate) const fn samples(&self) -> u64 {
        self.samples
    }

    fn on_disk(&self) -> u64 {
        self.data
            .metadata()
            .map_or(self.samples, |meta| meta.len() / BYTES_PER_SAMPLE)
            .min(self.samples)
    }

    /// Cuts the data to `samples` and drops the captures that would start past its end.
    pub(crate) fn cut(&mut self, samples: u64) {
        let bytes = samples * BYTES_PER_SAMPLE;
        if self.data.metadata().is_ok_and(|meta| meta.len() > bytes)
            && let Err(err) = self.data.set_len(bytes)
        {
            self.note(err);
        }
        self.samples = samples;
        drop_captures_past(&mut self.meta, samples);
    }

    /// Writes the final meta beside the live copy and the creation breadcrumb, never over them.
    /// When that write fails the best of those is published, so a pair always lands.
    pub(crate) fn stage(mut self) -> StagedMeta {
        if let Err(err) = self.data.sync_all() {
            self.note(err);
        }
        let staged = staged_meta_path(&self.stem);
        let from = match write_meta_at(&staged, &self.meta) {
            Ok(()) => MetaFile::Staged,
            Err(err) => {
                let _ = fs::remove_file(&staged);
                self.note(err);
                fit_live(&self.stem, self.samples);
                best_meta(&self.stem).unwrap_or(MetaFile::Created)
            }
        };
        StagedMeta {
            stem: self.stem,
            meta: self.meta,
            samples: self.samples,
            from,
            fault: self.fault,
        }
    }

    fn note(&mut self, err: impl Into<SigmfError>) {
        if self.fault.is_none() {
            self.fault = Some(err.into());
        }
    }
}

#[derive(Debug)]
pub(crate) struct StagedMeta {
    stem: PathBuf,
    meta: SigmfMeta,
    samples: u64,
    from: MetaFile,
    fault: Option<SigmfError>,
}

impl StagedMeta {
    pub(crate) fn stem(&self) -> &Path {
        &self.stem
    }

    /// The meta file that publishing moves into place.
    pub(crate) fn file(&self) -> PathBuf {
        self.from.at(&self.stem)
    }

    pub(crate) fn is_final(&self) -> bool {
        self.from == MetaFile::Staged
    }

    /// Fits the live copy to the samples kept, for lanes that publish the same kind of meta.
    pub(crate) fn fit_live(&self) {
        fit_live(&self.stem, self.samples);
    }

    pub(crate) fn publish_from(&mut self, from: MetaFile) {
        self.from = from;
    }

    /// Lands the pair, then reports any fault met on the way to it.
    pub(crate) fn publish(self) -> Result<SigmfMeta, SigmfError> {
        fs::rename(self.file(), meta_path(&self.stem))?;
        MetaFile::clear(&self.stem)?;
        self.fault.map_or(Ok(self.meta), Err)
    }
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn holds_recording(stem: &Path) -> bool {
    meta_path(stem).exists() || tmp_meta_path(stem).exists() || data_path(stem).exists()
}

fn claim_error(stem: &Path, err: std::io::Error) -> SigmfError {
    if err.kind() == std::io::ErrorKind::AlreadyExists {
        SigmfError::StemTaken(stem.to_path_buf())
    } else {
        err.into()
    }
}

fn write_meta_synced(mut file: File, meta: &SigmfMeta) -> Result<(), SigmfError> {
    let meta = declared(meta);
    file.write_all(serde_json::to_string_pretty(&*meta)?.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// Lands by rename and without waiting for the disk, which would hold up the samples.
fn write_live(stem: &Path, meta: &SigmfMeta) -> Result<(), SigmfError> {
    let staged = staged_meta_path(stem);
    let copied = copy_meta(&staged, meta)
        .and_then(|()| fs::rename(&staged, live_meta_path(stem)).map_err(SigmfError::from));
    if copied.is_err() {
        let _ = fs::remove_file(&staged);
    }
    copied
}

fn copy_meta(path: &Path, meta: &SigmfMeta) -> Result<(), SigmfError> {
    let mut out = BufWriter::new(File::create(path)?);
    serde_json::to_writer(&mut out, &*declared(meta))?;
    out.flush()?;
    Ok(())
}

/// Cuts the live copy to the captures that start in the `samples` kept. One that cannot be cut
/// goes, which leaves the creation breadcrumb: its one capture starts with the data.
fn fit_live(stem: &Path, samples: u64) {
    let live = live_meta_path(stem);
    let fitted = read_meta_at(&live).and_then(|mut meta| {
        let captures = meta.captures.len();
        drop_captures_past(&mut meta, samples);
        if meta.captures.len() == captures {
            Ok(())
        } else {
            write_meta_at(&live, &meta)
        }
    });
    if fitted.is_err() {
        let _ = fs::remove_file(&live);
    }
}

fn drop_captures_past(meta: &mut SigmfMeta, samples: u64) {
    let end = samples.max(1);
    meta.captures.retain(|capture| capture.sample_start < end);
}

fn write_meta_at(path: &Path, meta: &SigmfMeta) -> Result<(), SigmfError> {
    write_meta_synced(File::create(path)?, meta)
}

/// The meta with the sdrmm extension declared whenever it carries an sdrmm key, as `SigMF`
/// asks of every namespace a file uses.
fn declared(meta: &SigmfMeta) -> Cow<'_, SigmfMeta> {
    let global = &meta.global;
    let uses = global.name.is_some()
        || !global.tags.is_empty()
        || global.rx_stream.is_some()
        || global.lane.is_some()
        || meta
            .captures
            .iter()
            .any(|capture| capture.offsets.is_some() || capture.fix_time.is_some());
    let listed = global
        .extensions
        .iter()
        .any(|extension| extension.name == EXTENSION_NAME);
    if !uses || listed {
        return Cow::Borrowed(meta);
    }
    let mut meta = meta.clone();
    meta.global.extensions.push(SigmfExtension::sdrmm());
    Cow::Owned(meta)
}

pub(crate) fn publish_meta(stem: &Path, meta: &SigmfMeta) -> Result<(), SigmfError> {
    write_meta_synced(File::create(tmp_meta_path(stem))?, meta)?;
    fs::rename(tmp_meta_path(stem), meta_path(stem))?;
    Ok(())
}

pub fn annotate(
    stem: &Path,
    name: Option<&str>,
    tags: &[String],
    note: Option<&str>,
) -> Result<(), SigmfError> {
    let notes = RecordingNotes {
        name: name.map(str::to_owned),
        tags: tags.to_vec(),
        note: note.map(str::to_owned),
    };
    match Stored::at(stem) {
        Stored::Collection(_) => collection::annotate_collection(stem, notes),
        Stored::Recording(_) => annotate_pair(stem, notes),
    }
}

fn annotate_pair(stem: &Path, notes: RecordingNotes) -> Result<(), SigmfError> {
    let mut meta = read_meta(stem)?;
    meta.global.name = notes.name;
    meta.global.tags = notes.tags;
    meta.global.description = notes.note;
    publish_meta(stem, &meta)
}

/// What [`recover_unfinished`] did: the takes it published, the ones whose data changed too
/// recently to touch, and the ones it could not publish.
#[derive(Debug, Default)]
pub struct Recovery {
    pub recovered: Vec<PathBuf>,
    pub waiting: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, SigmfError)>,
}

impl Recovery {
    fn note(&mut self, stem: &Path, outcome: Result<Option<CutOff>, SigmfError>) {
        match outcome {
            Ok(Some(CutOff::Settled)) => self.recovered.push(stem.to_path_buf()),
            Ok(Some(CutOff::Waiting)) => self.waiting.push(stem.to_path_buf()),
            Ok(None) => {}
            Err(err) => self.failed.push((stem.to_path_buf(), err)),
        }
    }
}

/// Publishes the takes and collections a crash cut off in `dir`, with the most complete meta
/// each one left. Data written in the last seconds may still be recording, so that take waits
/// for [`recover_waiting`].
pub fn recover_unfinished(dir: &Path) -> Result<Recovery, SigmfError> {
    recover_settled_before(dir, settled_by_now())
}

/// Sweeps the takes an earlier sweep left `waiting` again, and no others, so a take started
/// since is never touched.
#[must_use]
pub fn recover_waiting(waiting: &[PathBuf]) -> Recovery {
    recover_stems(waiting, settled_by_now())
}

fn settled_by_now() -> SystemTime {
    SystemTime::now()
        .checked_sub(SETTLED_AFTER)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn recover_settled_before(dir: &Path, settled: SystemTime) -> Result<Recovery, SigmfError> {
    let collections = collection::unfinished_collections(dir)?;
    let mut stems = stems_ending(dir, TMP_META_SUFFIX)?;
    stems.retain(|stem| {
        collections
            .iter()
            .all(|collection| lane_of(collection, stem).is_none())
    });
    stems.extend(collections);
    Ok(recover_stems(&stems, settled))
}

fn recover_stems(stems: &[PathBuf], settled: SystemTime) -> Recovery {
    let mut recovery = Recovery::default();
    for stem in stems {
        let outcome = if collection::unfinished(stem) {
            collection::recover(stem, settled)
        } else {
            recover_single(stem, settled)
        };
        recovery.note(stem, outcome);
    }
    recovery
}

/// Whether the data of a take a crash cut off stopped changing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CutOff {
    Settled,
    Waiting,
}

/// A take with its creation breadcrumb and data but no published meta; none for any other.
pub(crate) fn cut_off(stem: &Path, settled: SystemTime) -> Option<CutOff> {
    if !tmp_meta_path(stem).is_file() || meta_path(stem).exists() {
        return None;
    }
    let modified = fs::metadata(data_path(stem))
        .and_then(|meta| meta.modified())
        .ok()?;
    Some(if modified <= settled {
        CutOff::Settled
    } else {
        CutOff::Waiting
    })
}

fn recover_single(stem: &Path, settled: SystemTime) -> Result<Option<CutOff>, SigmfError> {
    let cut = cut_off(stem, settled);
    if cut == Some(CutOff::Settled) {
        recover_take(stem, best_meta(stem)?)?;
    }
    Ok(cut)
}

fn best_meta(stem: &Path) -> Result<MetaFile, SigmfError> {
    MetaFile::best(|from| from.read(stem).map(drop))
}

/// Publishes `from`, less the captures whose samples never reached the disk.
pub(crate) fn recover_take(stem: &Path, from: MetaFile) -> Result<(), SigmfError> {
    let mut meta = from.read(stem)?;
    let captures = meta.captures.len();
    let samples = fs::metadata(data_path(stem))?.len() / BYTES_PER_SAMPLE;
    drop_captures_past(&mut meta, samples);
    if meta.captures.len() == captures {
        fs::rename(from.at(stem), meta_path(stem))?;
    } else {
        publish_meta(stem, &meta)?;
    }
    MetaFile::clear(stem)?;
    Ok(())
}

#[derive(Debug)]
pub struct SigmfReader {
    meta: SigmfMeta,
    data: BufReader<File>,
    total_samples: u64,
    pos: u64,
    scratch: Vec<u8>,
}

impl SigmfReader {
    pub fn open(stem: &Path) -> Result<Self, SigmfError> {
        let meta = read_meta(stem)?;
        if meta.global.datatype != DATATYPE_CF32_LE {
            return Err(SigmfError::UnsupportedDatatype(meta.global.datatype));
        }
        refuse_channels(&meta)?;
        let data = File::open(data_path(stem))?;
        let total_samples = data.metadata()?.len() / BYTES_PER_SAMPLE;
        Ok(Self {
            meta,
            data: BufReader::new(data),
            total_samples,
            pos: 0,
            scratch: Vec::new(),
        })
    }

    #[must_use]
    pub fn meta(&self) -> &SigmfMeta {
        &self.meta
    }

    #[must_use]
    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    pub fn read_block(&mut self, buf: &mut [Complex<f32>]) -> Result<usize, SigmfError> {
        let remaining = self.total_samples - self.pos;
        let n = remaining.min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        self.scratch.resize(n * BYTES_PER_SAMPLE as usize, 0);
        self.data.read_exact(&mut self.scratch)?;
        let (pairs, _) = self.scratch.as_chunks::<{ BYTES_PER_SAMPLE as usize }>();
        for (sample, bytes) in buf[..n].iter_mut().zip(pairs) {
            *sample = Complex::new(
                f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            );
        }
        self.pos += n as u64;
        Ok(n)
    }

    pub fn rewind(&mut self) -> Result<(), SigmfError> {
        self.data.rewind()?;
        self.pos = 0;
        Ok(())
    }

    pub fn seek_to(&mut self, sample: u64) -> Result<(), SigmfError> {
        let target = sample.min(self.total_samples);
        self.data
            .seek(std::io::SeekFrom::Start(target * BYTES_PER_SAMPLE))?;
        self.pos = target;
        Ok(())
    }

    #[must_use]
    pub fn position(&self) -> u64 {
        self.pos
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn samples(n: usize) -> Vec<Complex<f32>> {
        (0..n)
            .map(|i| {
                let phase = i as f32 * 0.01;
                Complex::new(phase.cos(), phase.sin())
            })
            .collect()
    }

    fn assert_bits_eq(a: &[Complex<f32>], b: &[Complex<f32>]) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x.re.to_bits(), y.re.to_bits(), "re mismatch at {i}");
            assert_eq!(x.im.to_bits(), y.im.to_bits(), "im mismatch at {i}");
        }
    }

    fn read_all(reader: &mut SigmfReader) -> Vec<Complex<f32>> {
        let mut out = Vec::new();
        let mut buf = vec![Complex::new(0.0f32, 0.0); 1_000];
        loop {
            let n = reader.read_block(&mut buf).unwrap();
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    #[test]
    fn take_files_name_every_file_a_take_leaves() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("abandoned");
        drop(SigmfWriter::create(&stem, 48_000.0, 1e6, "hw").unwrap());
        let published = dir.path().join("published");
        SigmfWriter::create(&published, 48_000.0, 1e6, "hw")
            .unwrap()
            .finalize()
            .unwrap();
        for stem in [&stem, &published] {
            for path in take_files(stem) {
                let _ = fs::remove_file(path);
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "writes a 160 MB history window to measure capture startup"]
    fn large_history_dump_throughput() {
        let directory = TempDir::new().expect("directory");
        let input = vec![Complex::new(0.25, -0.5); 20_000_000];
        for block_size in [input.len(), 2048] {
            let stem = directory.path().join(format!("history-{block_size}"));
            let mut writer = SigmfWriter::create(&stem, 20e6, 100e6, "test").expect("writer");
            let started = std::time::Instant::now();
            for block in input.chunks(block_size) {
                writer.write_block(block).expect("history dump");
            }
            eprintln!(
                "history dump blocks={block_size} {:?}, scratch {} bytes",
                started.elapsed(),
                writer.scratch.capacity()
            );
            assert_eq!(writer.samples_written(), input.len() as u64);
            writer.finalize().expect("finalize");
            let mut reader = SigmfReader::open(&stem).expect("reader");
            let mut actual = [Complex::new(0.0, 0.0); 17];
            for at in [0, 9_999_999, 19_999_983] {
                reader.seek_to(at).expect("seek");
                assert_eq!(reader.read_block(&mut actual).expect("read"), actual.len());
                assert_bits_eq(&actual, &input[..actual.len()]);
            }
        }
    }

    #[test]
    fn large_and_ragged_writes_preserve_every_bit_with_bounded_scratch() {
        let directory = TempDir::new().expect("directory");
        let stem = directory.path().join("chunked");
        let input: Vec<_> = (0..WRITE_CHUNK_SAMPLES * 3 + 17)
            .map(|index| {
                Complex::new(
                    f32::from_bits((index as u32).wrapping_mul(0x9e37_79b9)),
                    f32::from_bits(!(index as u32).wrapping_mul(0x85eb_ca6b)),
                )
            })
            .collect();
        let mut writer = SigmfWriter::create(&stem, 20e6, 100e6, "test").expect("writer");
        writer.write_block(&input).expect("large block");
        writer.write_block(&[]).expect("empty block");
        writer.write_block(&input[..3]).expect("short tail");
        assert!(writer.scratch.capacity() <= WRITE_CHUNK_SAMPLES * BYTES_PER_SAMPLE as usize);
        assert_eq!(writer.samples_written(), input.len() as u64 + 3);
        writer.finalize().expect("finalize");
        let expected: Vec<_> = input
            .iter()
            .chain(&input[..3])
            .flat_map(|sample| {
                sample
                    .re
                    .to_le_bytes()
                    .into_iter()
                    .chain(sample.im.to_le_bytes())
            })
            .collect();
        assert_eq!(fs::read(data_path(&stem)).expect("raw data"), expected);
        let mut reader = SigmfReader::open(&stem).expect("reader");
        let actual = read_all(&mut reader);
        assert_bits_eq(&actual[..input.len()], &input);
        assert_bits_eq(&actual[input.len()..], &input[..3]);
    }

    #[test]
    fn a_failed_flush_still_publishes_the_samples_that_reached_the_disk() {
        let directory = TempDir::new().expect("directory");
        let stem = directory.path().join("flush-failure");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 100e6, "test").expect("writer");
        writer.write_block(&samples(4)).expect("first samples");
        writer.data.flush().expect("first samples reach the disk");
        writer.add_capture(101e6);
        writer.data = BufWriter::new(File::open(data_path(&stem)).expect("read-only file"));
        writer
            .write_block(&samples(3))
            .expect("buffer accepts samples");

        assert!(matches!(writer.finalize(), Err(SigmfError::Io(_))));

        assert!(!tmp_meta_path(&stem).exists());
        assert_eq!(
            scan_stems(directory.path()).expect("scan"),
            vec![stem.clone()]
        );
        let mut reader = SigmfReader::open(&stem).expect("plays back");
        assert_eq!(reader.meta().captures.len(), 1, "no capture past the end");
        assert_bits_eq(&samples(4), &read_all(&mut reader));
    }

    #[test]
    fn a_failed_flush_and_final_meta_leave_no_capture_past_the_data() {
        let directory = TempDir::new().expect("directory");
        let stem = directory.path().join("both-fail");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 100e6, "test").expect("writer");
        writer.write_block(&samples(4)).expect("first samples");
        writer.data.flush().expect("first samples reach the disk");
        writer.set_rx_stream(1);
        writer.data = BufWriter::new(File::open(data_path(&stem)).expect("read-only file"));
        writer.write_block(&samples(3)).expect("buffered samples");
        writer.add_capture(101e6);
        writer.refresh();
        fs::create_dir(staged_meta_path(&stem)).expect("block the staged meta");

        assert!(matches!(writer.finalize(), Err(SigmfError::Io(_))));

        let mut reader = SigmfReader::open(&stem).expect("plays back");
        assert_eq!(reader.meta().global.rx_stream, Some(1), "the live copy");
        assert_eq!(reader.meta().captures.len(), 1, "no capture past the end");
        assert_bits_eq(&samples(4), &read_all(&mut reader));
    }

    #[test]
    fn a_meta_that_cannot_be_written_publishes_the_creation_breadcrumb() {
        let directory = TempDir::new().expect("directory");
        let stem = directory.path().join("meta-failure");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 100e6, "test").expect("writer");
        writer.write_block(&samples(5)).expect("samples");
        writer.set_rx_stream(1);
        fs::create_dir(staged_meta_path(&stem)).expect("block the staged meta");

        assert!(matches!(writer.finalize(), Err(SigmfError::Io(_))));

        assert!(!tmp_meta_path(&stem).exists());
        let mut reader = SigmfReader::open(&stem).expect("plays back");
        assert_eq!(
            reader.meta().global.rx_stream,
            None,
            "the breadcrumb as created"
        );
        assert_bits_eq(&samples(5), &read_all(&mut reader));
    }

    #[test]
    fn a_meta_with_sdrmm_keys_declares_the_extension() {
        let directory = TempDir::new().expect("directory");
        let plain = directory.path().join("plain");
        SigmfWriter::create(&plain, 48_000.0, 100e6, "test")
            .expect("writer")
            .finalize()
            .expect("finalize");
        let lane = directory.path().join("lane");
        let mut writer = SigmfWriter::create(&lane, 48_000.0, 100e6, "test").expect("writer");
        writer.set_rx_stream(2);
        writer.finalize().expect("finalize");

        let json = |stem: &Path| -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(meta_path(stem)).expect("meta")).expect("json")
        };
        assert!(json(&plain)["global"].get("core:extensions").is_none());
        assert_eq!(
            json(&lane)["global"]["core:extensions"],
            serde_json::json!([{"name": "sdrmm", "version": "1.0.0", "optional": true}])
        );
        annotate(&lane, Some("again"), &[], None).expect("annotate");
        let extensions = &json(&lane)["global"]["core:extensions"];
        assert_eq!(extensions.as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn keys_this_build_does_not_model_survive_a_round_trip() {
        let json = serde_json::json!({
            "global": {
                "core:datatype": "cf32_le",
                "core:version": "1.2.6",
                "core:author": "someone",
                "other:key": {"nested": [1, 2]},
            },
            "captures": [{"core:sample_start": 0, "other:gain": 12.5}],
            "annotations": [],
        });
        let meta: SigmfMeta = serde_json::from_value(json.clone()).expect("meta");
        assert_eq!(meta.global.extra["core:author"], "someone");
        assert_eq!(serde_json::to_value(&meta).expect("json"), json);
    }

    #[test]
    fn writer_reader_roundtrip_bit_exact() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("rec");
        let tone = samples(10_000);

        let mut writer =
            SigmfWriter::create(&stem, 2_400_000.0, 100_000_000.0, "Signal Generator").unwrap();
        writer.write_block(&tone[..4_000]).unwrap();
        writer.write_block(&tone[4_000..]).unwrap();
        assert_eq!(writer.samples_written(), 10_000);
        assert_eq!(writer.bytes_written(), 80_000);
        let meta = writer.finalize().unwrap();

        assert_eq!(meta.global.datatype, DATATYPE_CF32_LE);
        assert_eq!(meta.global.version, SIGMF_VERSION);
        assert_eq!(meta.global.sample_rate, Some(2_400_000.0));
        assert_eq!(meta.global.recorder.as_deref(), Some("SDRmm"));
        assert_eq!(meta.global.hw.as_deref(), Some("Signal Generator"));
        assert_eq!(meta.captures.len(), 1);
        assert_eq!(meta.captures[0].sample_start, 0);
        assert_eq!(meta.captures[0].frequency, Some(100_000_000.0));
        meta.captures[0]
            .datetime
            .as_deref()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap();

        let mut reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta(), &meta);
        assert_eq!(reader.total_samples(), 10_000);
        assert_bits_eq(&tone, &read_all(&mut reader));
    }

    #[test]
    fn annotation_survives_a_reopen_and_replaces_what_was_there() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("annotated");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 7_100_000.0, "hw").unwrap();
        writer.write_block(&samples(64)).unwrap();
        let meta = writer.finalize().unwrap();
        assert!(meta.global.tags.is_empty());
        assert_eq!(meta.global.description, None);

        let tags = vec!["airband".to_owned(), "tower".to_owned()];
        annotate(
            &stem,
            Some("Tower watch"),
            &tags,
            Some("EDDF ground, 12:04 local"),
        )
        .unwrap();
        let reopened = SigmfReader::open(&stem).unwrap();
        assert_eq!(reopened.meta().global.name.as_deref(), Some("Tower watch"));
        assert_eq!(reopened.meta().global.tags, tags);
        assert_eq!(
            reopened.meta().global.description.as_deref(),
            Some("EDDF ground, 12:04 local")
        );
        assert_eq!(reopened.total_samples(), 64);

        annotate(&stem, None, &[], None).unwrap();
        let cleared = read_meta(&stem).unwrap();
        assert!(cleared.global.tags.is_empty());
        assert_eq!(cleared.global.name, None);
        assert_eq!(cleared.global.description, None);
        assert!(!tmp_meta_path(&stem).exists());
    }

    #[test]
    fn annotating_a_stem_that_is_not_there_is_an_error() {
        let dir = TempDir::new().unwrap();
        let err = annotate(&dir.path().join("absent"), None, &[], None).unwrap_err();
        assert!(
            matches!(&err, SigmfError::Io(io) if io.kind() == std::io::ErrorKind::NotFound),
            "{err}"
        );
    }

    #[test]
    fn name_tags_and_note_use_the_sigmf_global_keys() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("keyed");
        SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw")
            .unwrap()
            .finalize()
            .unwrap();
        annotate(&stem, Some("Bench"), &["ism".to_owned()], Some("bench run")).unwrap();

        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(meta_path(&stem)).unwrap()).unwrap();
        assert_eq!(raw["global"]["sdrmm:tags"][0], "ism");
        assert_eq!(raw["global"]["sdrmm:name"], "Bench");
        assert_eq!(raw["global"]["core:description"], "bench run");
    }

    #[test]
    fn rewind_restarts_at_sample_zero() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("looped");
        let tone = samples(2_500);

        let mut writer = SigmfWriter::create(&stem, 48_000.0, 7_100_000.0, "hw").unwrap();
        writer.write_block(&tone).unwrap();
        writer.finalize().unwrap();

        let mut reader = SigmfReader::open(&stem).unwrap();
        assert_bits_eq(&tone, &read_all(&mut reader));
        assert_eq!(reader.read_block(&mut [Complex::new(0.0, 0.0)]).unwrap(), 0);
        reader.rewind().unwrap();
        assert_bits_eq(&tone, &read_all(&mut reader));
    }

    #[test]
    fn retune_appends_capture_segment() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("retuned");
        let tone = samples(1_500);

        let mut writer = SigmfWriter::create(&stem, 2_400_000.0, 100_000_000.0, "hw").unwrap();
        writer.write_block(&tone[..1_000]).unwrap();
        writer.add_capture(146_000_000.0);
        writer.add_capture(145_500_000.0);
        writer.write_block(&tone[1_000..]).unwrap();
        let meta = writer.finalize().unwrap();

        assert_eq!(meta.captures.len(), 2);
        assert_eq!(meta.captures[0].sample_start, 0);
        assert_eq!(meta.captures[0].frequency, Some(100_000_000.0));
        assert_eq!(meta.captures[1].sample_start, 1_000);
        assert_eq!(meta.captures[1].frequency, Some(145_500_000.0));
        assert_eq!(meta.captures[1].datetime, None);
    }

    #[test]
    fn a_skip_opens_a_capture_at_the_global_index_after_the_gap() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("gapped");
        let tone = samples(300);

        let mut writer = SigmfWriter::create(&stem, 48_000.0, 100_000_000.0, "hw").unwrap();
        writer.write_block(&tone[..100]).unwrap();
        writer.skip(50, "2026-11-12T10:00:01Z");
        writer.write_block(&tone[100..200]).unwrap();
        writer.skip(0, "2026-11-12T10:00:05Z");
        writer.add_capture(101_000_000.0);
        writer.write_block(&tone[200..]).unwrap();
        let meta = writer.finalize().unwrap();

        assert_eq!(meta.captures.len(), 3);
        assert_eq!(meta.captures[0].global_index, None);
        assert_eq!(meta.captures[1].sample_start, 100);
        assert_eq!(meta.captures[1].global_index, Some(150));
        assert_eq!(meta.captures[1].frequency, Some(100_000_000.0));
        assert_eq!(
            meta.captures[1].datetime.as_deref(),
            Some("2026-11-12T10:00:01Z")
        );
        assert_eq!(meta.captures[2].sample_start, 200);
        assert_eq!(meta.captures[2].global_index, Some(250));
        assert_eq!(meta.captures[2].frequency, Some(101_000_000.0));
        assert_eq!(
            meta.captures[2].datetime.as_deref(),
            Some("2026-11-12T10:00:05Z")
        );
    }

    #[test]
    fn clearing_position_at_same_sample_clears_coordinates_and_preserves_timestamp() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("geotagged");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        let fix = PositionFix {
            latitude: 52.52,
            longitude: 13.405,
            altitude_m: Some(40.0),
            accuracy_m: None,
            speed_mps: None,
            track_deg: None,
            time: "2026-08-14T12:00:00Z".to_owned(),
            time_synced: false,
            attitude: sdrmm_wire::Attitude::default(),
        };

        let started = writer.meta().captures[0].datetime.clone();
        writer.set_position(Some(&fix));
        assert_eq!(writer.meta().captures[0].datetime, started);
        assert_eq!(
            writer.meta().captures[0].fix_time.as_deref(),
            Some(fix.time.as_str())
        );
        writer.set_position(None);

        let capture = writer.meta().captures.last().unwrap();
        assert_eq!(capture.geolocation, None);
        assert_eq!(capture.fix_time, None);
        assert_eq!(capture.datetime, started);
    }

    #[test]
    fn position_serializes_as_two_or_three_dimensional_geojson() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("geojson");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        let mut fix = PositionFix {
            latitude: 52.52,
            longitude: 13.405,
            altitude_m: None,
            accuracy_m: None,
            speed_mps: None,
            track_deg: None,
            time: "2026-08-14T12:00:00Z".to_owned(),
            time_synced: false,
            attitude: sdrmm_wire::Attitude::default(),
        };

        writer.write_block(&samples(12)).unwrap();
        writer.set_position(Some(&fix));
        assert_eq!(writer.meta().captures.len(), 2);
        let capture = &writer.meta().captures[1];
        assert_eq!(capture.sample_start, 12);
        assert_eq!(capture.frequency, Some(1_000_000.0));
        assert_eq!(capture.datetime, None);
        assert_eq!(capture.fix_time.as_deref(), Some(fix.time.as_str()));
        let json = serde_json::to_value(writer.meta()).unwrap();
        assert_eq!(
            json["captures"][1]["core:geolocation"],
            serde_json::json!({"type": "Point", "coordinates": [13.405, 52.52]})
        );

        fix.altitude_m = Some(40.0);
        writer.set_position(Some(&fix));
        let json = serde_json::to_value(writer.meta()).unwrap();
        assert_eq!(
            json["captures"][1]["core:geolocation"],
            serde_json::json!({"type": "Point", "coordinates": [13.405, 52.52, 40.0]})
        );
    }

    #[test]
    fn finalize_swaps_tmp_breadcrumb_for_real_meta() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("inflight");

        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        assert!(tmp_meta_path(&stem).exists());
        assert!(data_path(&stem).exists());
        assert!(!meta_path(&stem).exists());
        assert!(scan_stems(dir.path()).unwrap().is_empty());

        writer.finalize().unwrap();
        assert!(!tmp_meta_path(&stem).exists());
        assert!(meta_path(&stem).exists());
        assert_eq!(scan_stems(dir.path()).unwrap(), vec![stem]);
    }

    fn settled_now() -> SystemTime {
        SystemTime::now() + Duration::from_secs(60)
    }

    #[test]
    fn a_take_a_crash_cut_off_is_published_from_its_breadcrumb() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("crashed");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        drop(writer);
        assert!(scan_stems(dir.path()).unwrap().is_empty());

        let recovery = recover_settled_before(dir.path(), settled_now()).unwrap();

        assert_eq!(recovery.recovered, vec![stem.clone()]);
        assert!(recovery.failed.is_empty());
        assert!(!tmp_meta_path(&stem).exists());
        assert_eq!(scan_stems(dir.path()).unwrap(), vec![stem.clone()]);
        let mut reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta().captures[0].frequency, Some(1_000_000.0));
        assert_bits_eq(&samples(10), &read_all(&mut reader));
    }

    #[test]
    fn a_take_whose_data_still_changes_is_left_to_its_writer() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("live");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();

        let recovery = recover_settled_before(dir.path(), SystemTime::UNIX_EPOCH).unwrap();
        assert!(recovery.recovered.is_empty());
        assert_eq!(recovery.waiting, vec![stem.clone()]);
        assert!(recover_unfinished(dir.path()).unwrap().recovered.is_empty());
        assert!(tmp_meta_path(&stem).exists());

        writer.finalize().unwrap();
        assert_eq!(scan_stems(dir.path()).unwrap(), vec![stem]);
    }

    #[test]
    fn a_take_left_waiting_is_recovered_once_its_data_settled() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("restarted");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        drop(writer);
        let waiting = recover_unfinished(dir.path()).unwrap().waiting;
        assert_eq!(waiting, vec![stem.clone()]);
        assert_eq!(recover_waiting(&waiting).waiting, waiting);

        let old = SystemTime::now() - SETTLED_AFTER * 2;
        File::options()
            .write(true)
            .open(data_path(&stem))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let other = dir.path().join("started-since");
        let _live = SigmfWriter::create(&other, 48_000.0, 1_000_000.0, "hw").unwrap();

        let recovery = recover_waiting(&waiting);

        assert_eq!(recovery.recovered, vec![stem.clone()]);
        assert!(recovery.waiting.is_empty());
        assert!(tmp_meta_path(&other).exists());
        assert_eq!(scan_stems(dir.path()).unwrap(), vec![stem]);
    }

    fn retuned_take(stem: &Path) -> SigmfWriter {
        let mut writer = SigmfWriter::create(stem, 48_000.0, 100e6, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        writer.set_rx_stream(1);
        writer.skip(5, "2026-11-12T10:00:01Z");
        writer.add_capture(145e6);
        writer.write_block(&samples(10)).unwrap();
        writer
    }

    #[test]
    fn a_take_a_crash_cut_off_keeps_its_retunes_and_gaps() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("retuned");
        drop(retuned_take(&stem));

        let recovery = recover_settled_before(dir.path(), settled_now()).unwrap();

        assert_eq!(recovery.recovered, vec![stem.clone()]);
        assert!(!live_meta_path(&stem).exists());
        let reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta().global.rx_stream, Some(1));
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[1].sample_start, 10);
        assert_eq!(captures[1].frequency, Some(145e6));
        assert_eq!(captures[1].global_index, Some(15));
    }

    #[test]
    fn a_recovered_take_has_no_capture_past_its_data() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("short");
        drop(retuned_take(&stem));
        File::options()
            .write(true)
            .open(data_path(&stem))
            .unwrap()
            .set_len(8 * BYTES_PER_SAMPLE)
            .unwrap();

        recover_settled_before(dir.path(), settled_now()).unwrap();

        let reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.total_samples(), 8);
        assert_eq!(reader.meta().captures.len(), 1);
        assert!(take_files(&stem)[1..4].iter().all(|path| !path.exists()));
    }

    #[test]
    fn a_final_meta_that_cannot_be_written_falls_back_to_the_live_copy() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("full");
        let writer = retuned_take(&stem);
        fs::create_dir(staged_meta_path(&stem)).unwrap();

        assert!(matches!(writer.finalize(), Err(SigmfError::Io(_))));

        let reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta().captures.len(), 2);
        assert_eq!(reader.meta().captures[1].frequency, Some(145e6));
    }

    #[test]
    fn a_live_copy_is_not_rewritten_for_every_change() {
        let dir = TempDir::new().unwrap();
        let mut writer = retuned_take(&dir.path().join("paced"));
        writer.add_capture(146e6);
        assert!(writer.refresh.owed);
        assert!(!writer.refresh_due());
        writer.refresh.due = Instant::now();
        assert!(writer.refresh_due());
    }

    #[test]
    fn interleaved_channels_are_refused_rather_than_read_as_one() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("stereo");
        SigmfWriter::create(&stem, 48_000.0, 1e6, "hw")
            .unwrap()
            .finalize()
            .unwrap();
        let mut meta = read_meta(&stem).unwrap();
        for (channels, plays) in [(1, true), (2, false)] {
            meta.global
                .extra
                .insert(CHANNELS_KEY.to_owned(), channels.into());
            publish_meta(&stem, &meta).unwrap();
            assert_eq!(SigmfReader::open(&stem).is_ok(), plays, "{channels}");
        }
    }

    #[test]
    fn a_staged_final_meta_wins_over_the_breadcrumb() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("staged");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        writer.add_capture(2_000_000.0);
        writer.write_block(&samples(10)).unwrap();
        drop(writer.settle().stage());

        let recovery = recover_settled_before(dir.path(), settled_now()).unwrap();

        assert_eq!(recovery.recovered, vec![stem.clone()]);
        assert!(!staged_meta_path(&stem).exists());
        assert!(!tmp_meta_path(&stem).exists());
        let reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta().captures.len(), 2);
        assert_eq!(reader.total_samples(), 20);
    }

    #[test]
    fn a_breadcrumb_that_does_not_parse_is_reported_and_kept() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("torn-meta");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        drop(writer);
        fs::write(tmp_meta_path(&stem), "{").unwrap();

        let recovery = recover_settled_before(dir.path(), settled_now()).unwrap();

        assert!(recovery.recovered.is_empty());
        assert_eq!(recovery.failed.len(), 1);
        assert_eq!(recovery.failed[0].0, stem);
        assert!(tmp_meta_path(&stem).exists());
        assert!(!meta_path(&stem).exists());
    }

    #[test]
    fn a_collection_a_crash_cut_off_is_published_with_its_lanes_lined_up() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("bank");
        let lanes: Vec<LaneMeta> = (0..2)
            .map(|stream| LaneMeta {
                lane: sdrmm_wire::LaneKey {
                    device: "virtual:kraken5".to_owned(),
                    stream,
                },
                center_hz: 433_920_000.0,
            })
            .collect();
        let array = CollectionArray {
            node: "array".to_owned(),
            tier: sdrmm_wire::Coherence::TimeSync,
            geometry: sdrmm_wire::ArrayGeometry::default(),
            noise_source: sdrmm_wire::NoiseSource::Isolated,
            retune_keeps_phase: false,
            dc_artifact: sdrmm_wire::DcArtifact::Managed,
        };
        let mut writer = CollectionWriter::create(&stem, &lanes, 48_000.0, array).unwrap();
        let block = samples(10);
        writer.write(&[block.as_slice(), block.as_slice()]).unwrap();
        drop(writer);
        let longer = data_path(&lane_stem(&stem, 1));
        let mut bytes = fs::read(&longer).unwrap();
        bytes.extend([0; 3 * BYTES_PER_SAMPLE as usize]);
        fs::write(&longer, bytes).unwrap();
        assert!(scan_library(dir.path()).unwrap().is_empty());

        let recovery = recover_settled_before(dir.path(), settled_now()).unwrap();

        assert_eq!(recovery.recovered, vec![stem.clone()]);
        assert!(recovery.failed.is_empty());
        assert_eq!(
            scan_library(dir.path()).unwrap(),
            vec![Stored::Collection(stem.clone())]
        );
        let mut reader = CollectionReader::open(&stem).unwrap();
        assert_eq!(reader.total_samples(), 10);
        let mut out = vec![Vec::new(); 2];
        assert_eq!(reader.read(&mut out, 64).unwrap(), ReadChunk::Samples(10));
        assert_bits_eq(&block, &out[1]);
    }

    #[test]
    fn scan_skips_crashed_recordings_and_foreign_files() {
        let dir = TempDir::new().unwrap();

        let done = dir.path().join("b_done");
        let mut writer = SigmfWriter::create(&done, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&samples(10)).unwrap();
        writer.finalize().unwrap();

        let done_first = dir.path().join("a_done");
        SigmfWriter::create(&done_first, 48_000.0, 1_000_000.0, "hw")
            .unwrap()
            .finalize()
            .unwrap();

        let crashed = dir.path().join("crashed");
        drop(SigmfWriter::create(&crashed, 48_000.0, 1_000_000.0, "hw").unwrap());

        fs::write(dir.path().join("notes.txt"), "not sigmf").unwrap();

        assert_eq!(scan_stems(dir.path()).unwrap(), vec![done_first, done]);
        assert!(scan_stems(&dir.path().join("missing")).unwrap().is_empty());
    }

    #[test]
    fn truncated_data_yields_complete_prefix() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("torn");
        let tone = samples(100);

        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.write_block(&tone).unwrap();
        writer.finalize().unwrap();

        let data = fs::OpenOptions::new()
            .write(true)
            .open(data_path(&stem))
            .unwrap();
        data.set_len(50 * BYTES_PER_SAMPLE + 3).unwrap();

        let mut reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.total_samples(), 50);
        assert_bits_eq(&tone[..50], &read_all(&mut reader));
    }

    #[test]
    fn create_refuses_a_claimed_stem() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("claimed");
        let mut first = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        first.write_block(&samples(8)).unwrap();
        first.data.flush().expect("persist prefix");

        match SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw") {
            Err(SigmfError::StemTaken(taken)) => assert_eq!(taken, stem),
            other => panic!("expected StemTaken, got {other:?}"),
        }
        assert!(tmp_meta_path(&stem).exists());
        assert_eq!(
            fs::metadata(data_path(&stem)).unwrap().len(),
            8 * BYTES_PER_SAMPLE
        );

        first.finalize().unwrap();
        let mut reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.total_samples(), 8);
        assert_bits_eq(&samples(8), &read_all(&mut reader));
    }

    #[test]
    fn create_over_a_stray_data_file_fails_and_removes_only_its_own_breadcrumb() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("stray");
        fs::write(data_path(&stem), [1, 2, 3]).unwrap();

        assert!(matches!(
            SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw"),
            Err(SigmfError::StemTaken(_))
        ));
        assert!(!tmp_meta_path(&stem).exists());
        assert_eq!(fs::read(data_path(&stem)).unwrap(), [1, 2, 3]);
    }

    #[test]
    fn meta_without_sample_rate_parses_as_none() {
        let meta: SigmfMeta = serde_json::from_str(
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.2.6"},"captures":[]}"#,
        )
        .unwrap();
        assert_eq!(meta.global.sample_rate, None);
        let json = serde_json::to_value(&meta).unwrap();
        assert!(json["global"].get("core:sample_rate").is_none());
    }

    #[test]
    fn rejects_non_cf32_datatype() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("foreign");
        fs::write(
            meta_path(&stem),
            r#"{"global":{"core:datatype":"ci16_le","core:version":"1.2.6","core:sample_rate":48000.0},"captures":[]}"#,
        )
        .unwrap();
        fs::write(data_path(&stem), []).unwrap();

        match SigmfReader::open(&stem) {
            Err(SigmfError::UnsupportedDatatype(datatype)) => assert_eq!(datatype, "ci16_le"),
            other => panic!("expected UnsupportedDatatype, got {other:?}"),
        }
    }

    #[test]
    fn meta_serializes_core_prefixed_keys() {
        let meta = SigmfMeta {
            global: SigmfGlobal {
                datatype: DATATYPE_CF32_LE.to_string(),
                version: SIGMF_VERSION.to_string(),
                extensions: Vec::new(),
                sample_rate: Some(2_400_000.0),
                recorder: Some("SDRmm".to_string()),
                hw: None,
                description: None,
                name: None,
                tags: Vec::new(),
                rx_stream: None,
                lane: None,
                geolocation: None,
                extra: serde_json::Map::new(),
            },
            captures: vec![SigmfCapture {
                sample_start: 7,
                frequency: Some(100_000_000.0),
                ..SigmfCapture::default()
            }],
            annotations: Vec::new(),
        };
        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(json["global"]["core:datatype"], "cf32_le");
        assert_eq!(json["global"]["core:version"], "1.2.6");
        assert_eq!(json["global"]["core:sample_rate"], 2_400_000.0);
        assert_eq!(json["global"]["core:recorder"], "SDRmm");
        assert!(json["global"].get("core:hw").is_none());
        assert!(json["global"].get("sdrmm:rx_stream").is_none());
        assert_eq!(json["captures"][0]["core:sample_start"], 7);
        assert_eq!(json["captures"][0]["core:frequency"], 100_000_000.0);
        assert_eq!(json["annotations"], serde_json::json!([]));

        let back: SigmfMeta = serde_json::from_value(json).unwrap();
        assert_eq!(back, meta);
    }

    #[test]
    fn rx_stream_is_stamped_into_the_final_meta_and_read_back() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("lane2");
        let mut writer = SigmfWriter::create(&stem, 48_000.0, 1_000_000.0, "hw").unwrap();
        writer.set_rx_stream(2);
        writer.write_block(&samples(4)).unwrap();
        let meta = writer.finalize().unwrap();
        assert_eq!(meta.global.rx_stream, Some(2));

        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(json["global"]["sdrmm:rx_stream"], 2);
        let reader = SigmfReader::open(&stem).unwrap();
        assert_eq!(reader.meta().global.rx_stream, Some(2));
    }
}
