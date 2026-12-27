use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use sdrmm_recorder::{data_path, meta_path};

use super::RecordingRow;

/// The coarsest file clock in use counts in steps of two seconds, so a file changed later than
/// this could change again without its time moving.
const RACY: Duration = Duration::from_secs(3);

type Stamp = [(u64, SystemTime); 2];

/// The rows read off recordings on disk, so a pass over the library parses only the metadata
/// that changed since the last one.
#[derive(Default)]
pub(crate) struct SeenRecordings(Mutex<HashMap<PathBuf, (Stamp, RecordingRow)>>);

impl SeenRecordings {
    /// The row of the recording at `stem`, through `read` when its files changed.
    pub(crate) fn row(
        &self,
        stem: &Path,
        read: impl FnOnce() -> Option<RecordingRow>,
    ) -> Option<RecordingRow> {
        let stamp = stamp(stem);
        if let Some((seen, row)) = self.lock().get(stem)
            && stamp.as_ref() == Some(seen)
        {
            return Some(row.clone());
        }
        let row = read()?;
        if let Some(stamp) = stamp.filter(settled) {
            self.lock().insert(stem.to_path_buf(), (stamp, row.clone()));
        }
        Some(row)
    }

    /// Forgets every recording whose stem `kept` refuses.
    pub(crate) fn retain(&self, kept: impl Fn(&Path) -> bool) {
        self.lock().retain(|stem, _| kept(stem));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, (Stamp, RecordingRow)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn stamp(stem: &Path) -> Option<Stamp> {
    let of = |path: PathBuf| {
        let file = fs::metadata(path).ok()?;
        Some((file.len(), file.modified().ok()?))
    };
    Some([of(meta_path(stem))?, of(data_path(stem))?])
}

fn settled(stamp: &Stamp) -> bool {
    stamp
        .iter()
        .all(|(_, at)| at.elapsed().is_ok_and(|age| age > RACY))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn touch(path: &Path, text: &str, age: Duration) {
        fs::write(path, text).expect("write");
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open")
            .set_modified(SystemTime::now() - age)
            .expect("set the time");
    }

    fn row(stem: &str) -> RecordingRow {
        RecordingRow {
            stem: stem.to_owned(),
            name: None,
            created_at: String::new(),
            device_label: String::new(),
            center_hz: 0.0,
            sample_rate: 48_000.0,
            samples: 0,
            bytes: 0,
            tags: Vec::new(),
            note: None,
            lanes: 1,
        }
    }

    #[test]
    fn a_recording_is_read_again_only_once_its_files_change() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let stem = dir.path().join("take");
        let seen = SeenRecordings::default();
        let reads = Cell::new(0);
        let pass = || {
            let read = || {
                reads.set(reads.get() + 1);
                Some(row("take"))
            };
            assert_eq!(seen.row(&stem, read).expect("a row").stem, "take");
            reads.get()
        };
        touch(&data_path(&stem), "iq", Duration::from_secs(60));
        touch(&meta_path(&stem), "{}", Duration::from_secs(60));
        assert_eq!((pass(), pass()), (1, 1));

        touch(&meta_path(&stem), "{}", Duration::from_secs(30));
        assert_eq!((pass(), pass()), (2, 2));

        touch(&meta_path(&stem), "{}", Duration::ZERO);
        assert_eq!(
            (pass(), pass()),
            (3, 4),
            "a fresh change may not be the last"
        );

        touch(&meta_path(&stem), "{}", Duration::from_secs(20));
        assert_eq!((pass(), pass()), (5, 5));
        seen.retain(|_| false);
        assert_eq!(pass(), 6);
    }
}
