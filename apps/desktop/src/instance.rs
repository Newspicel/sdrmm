use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};

/// How long a launch waits for a run that is still starting or closing.
pub const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

/// The one run that may use a data directory. Dropping it lets the next one in.
#[derive(Debug)]
pub struct Instance {
    _own: File,
    window: File,
}

impl Instance {
    /// Tells later launches whether Chromium is up to bring its window forward.
    pub fn set_shown(&self, shown: bool) {
        let done = if shown {
            self.window.lock()
        } else {
            self.window.unlock()
        };
        if let Err(error) = done {
            tracing::warn!(%error, "another launch cannot tell whether the window is open");
        }
    }
}

/// Claims `data_dir`, or returns `None` when another run has its window open.
pub fn claim(data_dir: &Path, patience: Duration) -> Result<Option<Instance>> {
    let own = open(&data_dir.join("instance.lock"))?;
    let window = open(&data_dir.join("window.lock"))?;
    let since = Instant::now();
    loop {
        if taken(own.try_lock())? {
            return Ok(Some(Instance { _own: own, window }));
        }
        if !taken(window.try_lock_shared())? {
            return Ok(None);
        }
        window.unlock()?;
        ensure!(
            since.elapsed() < patience,
            "SDRmm is still starting or closing"
        );
        std::thread::sleep(POLL);
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

fn taken(lock: Result<(), TryLockError>) -> io::Result<bool> {
    match lock {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_launch_yields_to_the_open_window() {
        let dir = tempfile::tempdir().unwrap();
        let first = claim(dir.path(), Duration::ZERO).unwrap().unwrap();
        first.set_shown(true);
        assert!(claim(dir.path(), PATIENCE).unwrap().is_none());
        drop(first);
        assert!(claim(dir.path(), Duration::ZERO).unwrap().is_some());
    }

    #[test]
    fn a_run_without_a_window_is_never_shared() {
        let dir = tempfile::tempdir().unwrap();
        let first = claim(dir.path(), Duration::ZERO).unwrap().unwrap();
        assert!(claim(dir.path(), Duration::ZERO).is_err());
        first.set_shown(true);
        first.set_shown(false);
        assert!(claim(dir.path(), Duration::ZERO).is_err());
    }

    #[test]
    fn a_launch_waits_for_a_closing_run() {
        let dir = tempfile::tempdir().unwrap();
        let first = claim(dir.path(), Duration::ZERO).unwrap().unwrap();
        let closing = std::thread::spawn(move || {
            std::thread::sleep(POLL);
            drop(first);
        });
        assert!(claim(dir.path(), PATIENCE).unwrap().is_some());
        closing.join().unwrap();
    }
}
