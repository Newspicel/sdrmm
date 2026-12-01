//! A sink set up but not yet fed, and the one order that takes it down again.

use std::path::PathBuf;

use sdrmm_device::{DeviceError, Latency, Stop, Supervised};

use crate::EngineError;

/// A thread that ends once every tap into it is gone. Dropped unfinished, it runs on alone
/// until then.
#[derive(Debug, Default)]
pub(crate) struct Writer(Option<Supervised>);

impl Writer {
    /// Starts a writer on a thread named `name`. If it panics, `failed` hears what it said.
    pub(crate) fn spawn(
        name: impl Into<String>,
        latency: Latency,
        failed: impl FnOnce(String) + Send + 'static,
        body: impl FnOnce(Stop) + Send + 'static,
    ) -> Result<Self, DeviceError> {
        Supervised::spawn(name, latency, failed, body).map(|thread| Self(Some(thread)))
    }

    /// Waits for the thread to end: call it once no tap is left. False if it panicked.
    pub(crate) fn finish(&mut self) -> bool {
        let Some(mut thread) = self.0.take() else {
            return true;
        };
        thread.join();
        thread.fault().is_none()
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.0.as_ref().is_none_or(|thread| !thread.alive())
    }

    #[cfg(test)]
    pub(crate) const fn thread(&self) -> Option<&Supervised> {
        self.0.as_ref()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            thread.detach();
        }
    }
}

/// What dropping an unfed sink undoes. The writer is joined before the files go, so a writer
/// still finalizing cannot put a file back.
struct Unfed {
    writer: Writer,
    files: Vec<PathBuf>,
}

impl Drop for Unfed {
    fn drop(&mut self) {
        self.writer.finish();
        for path in &self.files {
            if let Err(error) = std::fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %path.display(), %error, "an abandoned sink left a file behind");
            }
        }
    }
}

/// A sink whose tap, writer and files exist but which nothing feeds yet. Dropping it rolls
/// back in the one order that cannot hang: the tap goes first so the writer sees its input end,
/// then the writer is joined, then its files are removed. A commit is the only way to the tap.
#[must_use = "an armed sink dropped unfed is rolled back"]
pub(crate) struct Armed<T> {
    tap: T,
    unfed: Unfed,
}

impl<T> Armed<T> {
    /// A sink whose writer already runs and made no files.
    pub(crate) fn new(tap: T, writer: Writer) -> Self {
        Self {
            tap,
            unfed: Unfed {
                writer,
                files: Vec::new(),
            },
        }
    }

    /// A sink with no writer of its own, whose tap carries its files whole to a worker that
    /// already runs.
    pub(crate) fn holding(tap: T, files: Vec<PathBuf>) -> Self {
        Self {
            tap,
            unfed: Unfed {
                writer: Writer::default(),
                files,
            },
        }
    }

    /// Owns `files` before `spawn` runs, so a writer that never starts still takes them away.
    pub(crate) fn writing(
        tap: T,
        files: Vec<PathBuf>,
        spawn: impl FnOnce() -> Result<Writer, EngineError>,
    ) -> Result<Self, EngineError> {
        let mut unfed = Unfed {
            writer: Writer::default(),
            files,
        };
        unfed.writer = spawn()?;
        Ok(Self { tap, unfed })
    }

    /// Hands out the tap for a runtime to feed and keeps the files.
    pub(crate) fn commit(self) -> (T, Writer) {
        let Self { tap, mut unfed } = self;
        unfed.files.clear();
        (tap, std::mem::take(&mut unfed.writer))
    }

    /// Hands the tap to `deliver`, which keeps what it returns or drops the tap when its feeder
    /// refuses it. A refusal hands back the rest, which rolls back when dropped.
    pub(crate) fn feed<R>(
        self,
        deliver: impl FnOnce(T) -> Option<R>,
    ) -> Result<(R, Writer), Armed<()>> {
        let Self { tap, unfed } = self;
        let rest = Armed { tap: (), unfed };
        match deliver(tap) {
            Some(kept) => Ok((kept, rest.commit().1)),
            None => Err(rest),
        }
    }
}

/// Why an armed sink was not committed. A caller sees it only once the sink has rolled back.
#[derive(Debug)]
pub(crate) enum Refused {
    /// What the sink was armed for changed meanwhile: arm again.
    Moved,
    Error(EngineError),
}

impl From<EngineError> for Refused {
    fn from(error: EngineError) -> Self {
        Self::Error(error)
    }
}

/// Arms and commits until a commit holds, arming again whenever the world moved in between.
pub(crate) fn until_committed<A, R>(
    mut arm: impl FnMut() -> Result<A, EngineError>,
    mut commit: impl FnMut(A) -> Result<R, Refused>,
) -> Result<R, EngineError> {
    loop {
        match commit(arm()?) {
            Ok(done) => return Ok(done),
            Err(Refused::Moved) => {}
            Err(Refused::Error(error)) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    use super::*;

    fn writer(body: impl FnOnce() + Send + 'static) -> Writer {
        Writer::spawn("test-writer", Latency::Ordinary, |_| {}, move |_| body()).expect("spawned")
    }

    fn draining(files: Vec<PathBuf>) -> (Armed<mpsc::SyncSender<u8>>, mpsc::Receiver<()>) {
        let (tap, input) = mpsc::sync_channel::<u8>(4);
        let (ended, ends) = mpsc::channel();
        let armed = Armed::writing(tap, files, || {
            Ok(writer(move || {
                while input.recv().is_ok() {}
                std::thread::sleep(Duration::from_millis(50));
                let _ = ended.send(());
            }))
        })
        .expect("armed");
        (armed, ends)
    }

    #[test]
    fn dropping_an_armed_sink_finishes_its_writer_then_removes_its_files() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        std::fs::write(&file, b"x").expect("file");
        let (armed, ends) = draining(vec![file.clone()]);
        let started = Instant::now();
        drop(armed);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(ends.try_recv().is_ok(), "the writer was still running");
        assert!(!file.exists());
    }

    #[test]
    fn a_committed_sink_keeps_its_files_and_hands_out_its_writer() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        std::fs::write(&file, b"x").expect("file");
        let (armed, ends) = draining(vec![file.clone()]);
        let (tap, mut writer) = armed.commit();
        assert!(ends.try_recv().is_err(), "the writer ended while fed");
        drop(tap);
        assert!(writer.finish());
        assert!(writer.is_finished());
        assert!(file.exists());
    }

    #[test]
    fn a_refused_delivery_rolls_back_once_its_rest_is_dropped() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        std::fs::write(&file, b"x").expect("file");
        let (armed, ends) = draining(vec![file.clone()]);
        let Err(rest) = armed.feed(|tap| {
            drop(tap);
            None::<()>
        }) else {
            panic!("a refused delivery committed");
        };
        assert!(file.exists(), "rolled back before the caller let go");
        drop(rest);
        assert!(ends.try_recv().is_ok());
        assert!(!file.exists());
    }

    #[test]
    fn a_delivered_tap_keeps_the_files() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        std::fs::write(&file, b"x").expect("file");
        let (armed, _ends) = draining(vec![file.clone()]);
        let Ok((tap, mut writer)) = armed.feed(Some) else {
            panic!("a delivered tap was refused");
        };
        drop(tap);
        assert!(writer.finish());
        assert!(file.exists());
    }

    #[test]
    fn a_move_arms_again_until_a_commit_holds() {
        let mut attempts = 0;
        let done = until_committed(
            || {
                attempts += 1;
                Ok(attempts)
            },
            |attempt| {
                if attempt < 3 {
                    Err(Refused::Moved)
                } else {
                    Ok(attempt)
                }
            },
        );
        assert_eq!(done.expect("committed"), 3);
        let refused: Result<(), _> = until_committed(
            || Ok(()),
            |()| Err(Refused::Error(EngineError::Recording("busy".to_owned()))),
        );
        assert!(refused.is_err());
    }

    #[test]
    fn a_writer_that_never_starts_still_removes_the_files() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        std::fs::write(&file, b"x").expect("file");
        let failed = Armed::writing((), vec![file.clone()], || {
            Err(EngineError::RecordingIo("no thread".to_owned()))
        });
        assert!(failed.is_err());
        assert!(!file.exists());
    }

    #[test]
    fn a_hand_over_a_stopped_worker_refuses_removes_the_files() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("take");
        let made = std::fs::File::create(&file).expect("file");
        let (handover, stopped) = mpsc::channel::<std::fs::File>();
        drop(stopped);
        let refused =
            Armed::holding(made, vec![file.clone()]).feed(|made| handover.send(made).ok());
        assert!(refused.is_err());
        drop(refused);
        assert!(!file.exists());
    }

    #[test]
    fn a_panicked_writer_reports_it() {
        let (tap, input) = mpsc::sync_channel::<u8>(1);
        let (heard, faults) = mpsc::channel();
        let armed = Armed::new(
            tap,
            Writer::spawn(
                "test-writer",
                Latency::Ordinary,
                move |fault| {
                    let _ = heard.send(fault);
                },
                move |_| {
                    let _ = input.recv();
                    panic!("writer fault");
                },
            )
            .expect("spawned"),
        );
        let (tap, mut writer) = armed.commit();
        drop(tap);
        assert!(!writer.finish());
        assert_eq!(
            faults.try_recv().as_deref(),
            Ok("test-writer panicked: writer fault")
        );
    }

    #[test]
    fn a_writer_dropped_unfinished_writes_on_until_its_tap_is_gone() {
        let (tap, input) = mpsc::sync_channel::<u8>(1);
        let (ended, ends) = mpsc::channel();
        drop(writer(move || {
            while input.recv().is_ok() {}
            let _ = ended.send(());
        }));
        assert!(ends.recv_timeout(Duration::from_millis(50)).is_err());
        drop(tap);
        assert!(ends.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
