use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_array::MAX_LANES;
use sdrmm_device::{Latency, Stop, lock};
use sdrmm_recorder::CollectionWriter;
use sdrmm_wire::ArrayRecordingStatus;

use crate::{
    EngineError,
    armed::{Armed, Writer},
    recording::{ArmedTake, Take},
};

pub(crate) const RECORD_SECONDS: f64 = 0.5;
pub(crate) const RECORD_NOTES: usize = 256;
const RECORD_MIN: usize = 1 << 16;
const WRITE_CHUNK: usize = 1 << 14;
const IDLE: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RecordNote {
    Start { at: u64 },
    Gap { at: u64, missing: u64 },
    NoiseOn { at: u64 },
    NoiseOff { at: u64 },
    Retuned { at: u64, centers: [f64; MAX_LANES] },
    Offsets { at: u64, offsets: [i64; MAX_LANES] },
}

impl RecordNote {
    const fn at(&self) -> u64 {
        match *self {
            Self::Start { at }
            | Self::Gap { at, .. }
            | Self::NoiseOn { at }
            | Self::NoiseOff { at }
            | Self::Retuned { at, .. }
            | Self::Offsets { at, .. } => at,
        }
    }
}

pub(crate) struct RecordTap {
    lanes: Vec<Producer<Complex<f32>>>,
    notes: Producer<RecordNote>,
    next: Option<u64>,
    shared: Arc<RecordShared>,
}

impl RecordTap {
    pub(crate) fn push(&mut self, raw: &[&[Complex<f32>]], index: u64, notes: &[RecordNote]) {
        let count = raw.iter().map(|lane| lane.len()).min().unwrap_or(0);
        if count == 0 {
            return;
        }
        match self.next {
            None => self.note(RecordNote::Start { at: index }),
            Some(next) if index > next => self.note(RecordNote::Gap {
                at: next,
                missing: index - next,
            }),
            Some(_) => {}
        }
        for note in notes {
            self.note(*note);
        }
        self.next = Some(index + count as u64);
        let room = self.lanes.iter().map(Producer::slots).min().unwrap_or(0);
        if room < count || raw.len() != self.lanes.len() || !self.push_all(raw, count) {
            self.missed(index, count as u64);
        }
    }

    fn push_all(&mut self, raw: &[&[Complex<f32>]], count: usize) -> bool {
        let mut taken = 0;
        for (lane, samples) in self.lanes.iter_mut().zip(raw) {
            taken += usize::from(lane.push_entire_slice(&samples[..count]).is_ok());
        }
        taken == self.lanes.len()
    }

    fn missed(&mut self, at: u64, missing: u64) {
        self.shared.dropped.fetch_add(missing, Ordering::Relaxed);
        self.note(RecordNote::Gap { at, missing });
    }

    pub(crate) fn next(&self) -> Option<u64> {
        self.next
    }

    pub(crate) fn note(&mut self, note: RecordNote) {
        if self.notes.push(note).is_err() {
            self.shared.notes_lost.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
pub(crate) struct RecordShared {
    samples: AtomicU64,
    dropped: AtomicU64,
    notes_lost: AtomicU64,
    error: Mutex<Option<String>>,
}

pub(crate) struct RecordReader {
    lanes: Vec<Consumer<Complex<f32>>>,
    notes: Consumer<RecordNote>,
}

pub(crate) fn record_tap(lanes: usize, sample_rate: f64) -> (Box<RecordTap>, RecordReader) {
    let capacity = ((sample_rate * RECORD_SECONDS) as usize).max(RECORD_MIN);
    let (producers, consumers): (Vec<_>, Vec<_>) = (0..lanes.min(MAX_LANES))
        .map(|_| RingBuffer::new(capacity))
        .unzip();
    let (notes_tx, notes_rx) = RingBuffer::new(RECORD_NOTES);
    (
        Box::new(RecordTap {
            lanes: producers,
            notes: notes_tx,
            next: None,
            shared: Arc::new(RecordShared::default()),
        }),
        RecordReader {
            lanes: consumers,
            notes: notes_rx,
        },
    )
}

/// An array take, whose writer drains the tap's lanes into one collection.
pub(crate) type ArrayRecording = Take<RecordShared>;

impl Take<RecordShared> {
    pub(crate) fn status(&self) -> ArrayRecordingStatus {
        let lost = self.shared.notes_lost.load(Ordering::Relaxed);
        let error = lock(&self.shared.error)
            .clone()
            .or_else(|| (lost > 0).then(|| format!("{lost} recording marks lost")));
        ArrayRecordingStatus {
            stem: self.file.clone(),
            started_at: self.started_at.clone(),
            samples: self.shared.samples.load(Ordering::Relaxed),
            dropped: self.shared.dropped.load(Ordering::Relaxed),
            error,
        }
    }

    /// Waits for the collection to close: call it once the tap is gone.
    pub(crate) fn close(mut self) -> ArrayRecordingStatus {
        self.finish();
        self.status()
    }
}

/// Starts the writer of an array take whose collection `writer` already claimed on disk.
pub(crate) fn arm(
    thread: String,
    started_at: jiff::Timestamp,
    writer: CollectionWriter,
    sample_rate: f64,
) -> Result<ArmedTake<Box<RecordTap>, RecordShared>, EngineError> {
    let files = writer.files();
    let path = writer.stem().to_path_buf();
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let (tap, reader) = record_tap(writer.lanes(), sample_rate);
    let shared = tap.shared.clone();
    let (writing, failed) = (shared.clone(), shared.clone());
    let armed = Armed::writing(tap, files, || {
        Writer::spawn(
            thread,
            Latency::Ordinary,
            move |fault| *lock(&failed.error) = Some(fault),
            move |stop| write_loop(writer, reader, &writing, &stop),
        )
        .map_err(|error| EngineError::Recording(format!("start array recorder: {error}")))
    })?;
    Ok(ArmedTake::new(armed, path, file, started_at, shared))
}

struct Cursor {
    position: Option<u64>,
    noise_from: Option<u64>,
    chunk: Vec<Vec<Complex<f32>>>,
}

fn write_loop(
    mut writer: CollectionWriter,
    mut reader: RecordReader,
    shared: &RecordShared,
    stop: &Stop,
) {
    let lanes = reader.lanes.len();
    let mut cursor = Cursor {
        position: None,
        noise_from: None,
        chunk: (0..lanes)
            .map(|_| Vec::with_capacity(WRITE_CHUNK))
            .collect(),
    };
    loop {
        match drain(&mut writer, &mut reader, &mut cursor, shared) {
            Ok(true) => {}
            Ok(false) => {
                let done = reader.notes.is_abandoned()
                    && reader.notes.is_empty()
                    && reader.lanes.iter().all(Consumer::is_empty);
                if done || !stop.sleep(IDLE) {
                    break;
                }
            }
            Err(error) => {
                *lock(&shared.error) = Some(error);
                break;
            }
        }
    }
    if let Err(error) = writer.finalize() {
        lock(&shared.error).get_or_insert_with(|| error.to_string());
    }
}

fn drain(
    writer: &mut CollectionWriter,
    reader: &mut RecordReader,
    cursor: &mut Cursor,
    shared: &RecordShared,
) -> Result<bool, String> {
    let mut progressed = false;
    while let Ok(note) = reader.notes.peek().copied() {
        let due = match (cursor.position, note) {
            (None, _) | (_, RecordNote::Start { .. }) => true,
            (Some(position), note) => note.at() <= position,
        };
        if !due {
            break;
        }
        let _ = reader.notes.pop();
        apply(writer, cursor, note).map_err(|error| error.to_string())?;
        progressed = true;
    }
    let Some(position) = cursor.position else {
        return Ok(progressed);
    };
    let limit = reader.notes.peek().map_or(usize::MAX, |note| {
        note.at().saturating_sub(position) as usize
    });
    let ready = reader
        .lanes
        .iter()
        .map(Consumer::slots)
        .min()
        .unwrap_or(0)
        .min(limit)
        .min(WRITE_CHUNK);
    if ready == 0 {
        return Ok(progressed);
    }
    for (lane, out) in reader.lanes.iter_mut().zip(&mut cursor.chunk) {
        out.resize(ready, Complex::default());
        let _ = lane.pop_entire_slice(out);
    }
    let views: Vec<&[Complex<f32>]> = cursor.chunk.iter().map(Vec::as_slice).collect();
    writer.write(&views).map_err(|error| error.to_string())?;
    cursor.position = Some(position + ready as u64);
    shared.samples.fetch_add(ready as u64, Ordering::Relaxed);
    Ok(true)
}

fn apply(
    writer: &mut CollectionWriter,
    cursor: &mut Cursor,
    note: RecordNote,
) -> Result<(), sdrmm_recorder::SigmfError> {
    let lanes = writer.lanes();
    match note {
        RecordNote::Start { at } => match cursor.position {
            Some(position) if at > position => {
                writer.gap(at - position)?;
                cursor.position = Some(at);
            }
            Some(_) => {}
            None => cursor.position = Some(at),
        },
        RecordNote::Gap { at, missing } => {
            writer.gap(missing)?;
            cursor.position = Some(at + missing);
        }
        RecordNote::NoiseOn { at } => cursor.noise_from = Some(written_at(writer, cursor, at)),
        RecordNote::NoiseOff { at } => {
            if let Some(from) = cursor.noise_from.take() {
                let until = written_at(writer, cursor, at);
                writer.noise(from, until.saturating_sub(from))?;
            }
        }
        RecordNote::Retuned { centers, .. } => {
            let at = format!("{:.9}", jiff::Timestamp::now());
            writer.retuned(&centers[..lanes.min(MAX_LANES)], &at)?;
        }
        RecordNote::Offsets { offsets, .. } => {
            writer.offsets(&offsets[..lanes.min(MAX_LANES)])?;
        }
    }
    Ok(())
}

fn written_at(writer: &CollectionWriter, cursor: &Cursor, at: u64) -> u64 {
    let behind = cursor
        .position
        .map_or(0, |position| position.saturating_sub(at));
    writer.samples_written().saturating_sub(behind)
}

#[cfg(test)]
pub(super) mod tests;
