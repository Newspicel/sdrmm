use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{Stop, Supervised};

use crate::{cpu, iio::Buffer, loss::Chunk, session::SessionError};

const THREAD: &str = "iqlinkd-samples";
const CHUNKS: usize = 4;
const COPY_CPU: usize = 0;
const POLL: Duration = Duration::from_millis(200);
const CHECK_EVERY: Duration = Duration::from_millis(50);

pub struct Lease {
    pub chunk: Chunk,
    pub bytes: Vec<u8>,
}

pub struct Ring {
    full: Receiver<Lease>,
    free: SyncSender<Vec<u8>>,
    failed: Receiver<SessionError>,
    stop: Arc<AtomicBool>,
    filler: Supervised,
}

impl Ring {
    pub fn start(buffer: Buffer, stop: &Arc<AtomicBool>) -> Result<Self, SessionError> {
        let chunk_bytes = buffer.chunk_frames() * buffer.frame_bytes();
        let spare = (0..CHUNKS).map(|_| vec![0u8; chunk_bytes]).collect();
        let (free, free_rx) = sync_channel(CHUNKS);
        let (full_tx, full) = sync_channel(CHUNKS);
        let (failed_tx, failed) = sync_channel(1);
        let session = stop.clone();
        let filler = crate::supervised(THREAD, move |halt| {
            cpu::pin(COPY_CPU);
            if let Err(e) = fill(buffer, spare, &free_rx, &full_tx, &session, &halt)
                && let Err(unheard) = failed_tx.send(e)
            {
                eprintln!("iqlinkd: {}", unheard.0);
            }
        })?;
        Ok(Self {
            full,
            free,
            failed,
            stop: stop.clone(),
            filler,
        })
    }

    pub fn acquire(&mut self, timeout: Duration) -> Result<Option<Lease>, SessionError> {
        match self.full.recv_timeout(timeout) {
            Ok(lease) => Ok(Some(lease)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.ended()?;
                Ok(None)
            }
        }
    }

    pub fn release(&self, lease: Lease) {
        let _ = self.free.send(lease.bytes);
    }

    pub fn finish(mut self) -> Result<(), SessionError> {
        self.stop.store(true, Ordering::Release);
        self.ended()
    }

    /// How the filler ended, once it has: its panic, the error it stopped on, or neither.
    fn ended(&mut self) -> Result<(), SessionError> {
        self.filler.join();
        if let Some(fault) = self.filler.fault() {
            return Err(SessionError::Panicked(fault.to_owned()));
        }
        self.failed.try_recv().map_or(Ok(()), Err)
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn fill(
    mut buffer: Buffer,
    mut spare: Vec<Vec<u8>>,
    free: &Receiver<Vec<u8>>,
    full: &SyncSender<Lease>,
    stop: &AtomicBool,
    halt: &Stop,
) -> Result<(), SessionError> {
    let frame_bytes = buffer.frame_bytes().max(1);
    let mut status = Status::default();
    while !stop.load(Ordering::Acquire) && !halt.requested() {
        let mut bytes = match spare.pop().map_or_else(|| free.recv_timeout(POLL), Ok) {
            Ok(bytes) => bytes,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let begun = Instant::now();
        if !buffer.fill(&mut bytes, stop).map_err(SessionError::Radio)? {
            break;
        }
        let done = Instant::now();
        let chunk = Chunk {
            frames: bytes.len() / frame_bytes,
            done,
            waited: done - begun,
            rate: status.rate(&buffer, done),
        };
        if full.send(Lease { chunk, bytes }).is_err() {
            break;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Status {
    checked: Option<Instant>,
    rate: f64,
}

impl Status {
    fn rate(&mut self, buffer: &Buffer, now: Instant) -> f64 {
        if self
            .checked
            .is_none_or(|at| now.duration_since(at) >= CHECK_EVERY)
        {
            self.checked = Some(now);
            self.rate = buffer.rate();
        }
        self.rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iio::fake;

    #[test]
    fn chunks_read_before_the_radio_runs_dry_are_all_delivered() {
        let samples: Vec<u8> = (0..1_200u32).map(|i| (i % 251) as u8).collect();
        let root = tempfile::tempdir().expect("tempdir");
        let paths = fake::radio(root.path(), &samples);
        let buffer = Buffer::open(&paths, fake::NAME, &[0, 1], 100).expect("open");
        let stop = Arc::new(AtomicBool::new(false));
        let mut ring = Ring::start(buffer, &stop).expect("ring");
        let first = ring.acquire(POLL).expect("acquire").expect("first chunk");
        while ring.filler.alive() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut got = first.bytes.clone();
        ring.release(first);
        let ended = loop {
            match ring.acquire(POLL) {
                Ok(Some(lease)) => {
                    got.extend_from_slice(&lease.bytes);
                    ring.release(lease);
                }
                Ok(None) => {}
                Err(e) => break e,
            }
        };
        assert_eq!(got, samples);
        assert!(matches!(ended, SessionError::Radio(_)), "{ended:?}");
    }

    #[cfg(unix)]
    fn endless(root: &std::path::Path) -> Buffer {
        let paths = fake::radio(root, &[]);
        let node = paths.dev.join(fake::ID);
        std::fs::remove_file(&node).expect("remove");
        std::os::unix::fs::symlink("/dev/zero", &node).expect("endless radio");
        Buffer::open(&paths, fake::NAME, &[0, 1], 100).expect("open")
    }

    #[cfg(unix)]
    #[test]
    fn a_filler_that_panics_ends_the_ring_with_its_name_and_text() {
        let root = tempfile::tempdir().expect("tempdir");
        let stop = Arc::new(AtomicBool::new(false));
        let mut ring = Ring::start(endless(root.path()), &stop).expect("ring");
        ring.filler.inject_panic();
        let ended = loop {
            if let Err(e) = ring.acquire(POLL) {
                break e;
            }
        };
        let SessionError::Panicked(fault) = &ended else {
            panic!("expected a panic, got {ended:?}");
        };
        assert!(fault.starts_with("iqlinkd-samples panicked: "), "{fault}");
        assert!(matches!(ring.finish(), Err(SessionError::Panicked(_))));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_ring_stops_its_filler() {
        let root = tempfile::tempdir().expect("tempdir");
        let stop = Arc::new(AtomicBool::new(false));
        let ring = Ring::start(endless(root.path()), &stop).expect("ring");
        drop(ring);
        assert!(stop.load(Ordering::Acquire));
    }
}
