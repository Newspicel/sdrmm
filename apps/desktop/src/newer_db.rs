use std::{
    ffi::OsString,
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use sdrmm_server::StoreError;

use crate::{dialog, exit::Exit, update};

const UPDATE: &str = "Update";
const FRESH: &str = "Start fresh";
const QUIT: &str = "Quit";

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Update,
    Fresh,
    Quit,
}

pub fn ask(db: &Path, error: &StoreError) -> Exit {
    let answer = MessageDialog::new()
        .set_title("Database is newer")
        .set_description(format!(
            "{error}\n\n{}\n\n{FRESH} keeps it as a backup beside the new one.",
            db.display()
        ))
        .set_level(MessageLevel::Warning)
        .set_buttons(MessageButtons::YesNoCancelCustom(
            UPDATE.to_owned(),
            FRESH.to_owned(),
            QUIT.to_owned(),
        ))
        .show();
    match choice(&answer) {
        Choice::Update => update::update_now(),
        Choice::Fresh => match set_aside(db, now()) {
            Ok(()) => Exit::Relaunch,
            Err(e) => {
                let message = format!("Could not rename {}: {e}", db.display());
                tracing::error!("{message}");
                dialog::fail(&message);
                Exit::Failed
            }
        },
        Choice::Quit => Exit::Quit,
    }
}

fn choice(answer: &MessageDialogResult) -> Choice {
    match answer {
        MessageDialogResult::Custom(label) if label == UPDATE => Choice::Update,
        MessageDialogResult::Custom(label) if label == FRESH => Choice::Fresh,
        MessageDialogResult::Yes => Choice::Update,
        MessageDialogResult::No => Choice::Fresh,
        _ => Choice::Quit,
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Renames the database to `<name>.<stamp>.bak`. Its journal moves first and under the same
/// name, so the backup opens with every commit; a failure puts back what already moved.
fn set_aside(db: &Path, stamp: u64) -> io::Result<()> {
    let backup = with_suffix(db, &format!(".{stamp}.bak"));
    let mut moved = Vec::new();
    for suffix in ["-wal", "-shm", ""] {
        let from = with_suffix(db, suffix);
        let to = with_suffix(Path::new(&backup), suffix);
        match std::fs::rename(&from, &to) {
            Ok(()) => moved.push((from, to)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                put_back(&moved);
                return Err(e);
            }
        }
    }
    Ok(())
}

fn put_back(moved: &[(OsString, OsString)]) {
    for (from, to) in moved {
        if let Err(e) = std::fs::rename(to, from) {
            tracing::error!("could not rename {} back: {e}", Path::new(to).display());
        }
    }
}

fn with_suffix(path: &Path, suffix: &str) -> OsString {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_fresh_keeps_the_database_and_its_journal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sdrmm.db");
        std::fs::write(&db, b"db").unwrap();
        std::fs::write(dir.path().join("sdrmm.db-wal"), b"wal").unwrap();
        set_aside(&db, 7).unwrap();
        assert!(!db.exists());
        let kept = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
        assert_eq!(kept("sdrmm.db.7.bak"), b"db");
        assert_eq!(kept("sdrmm.db.7.bak-wal"), b"wal");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_failed_rename_leaves_the_database_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sdrmm.db");
        std::fs::write(&db, b"db").unwrap();
        std::fs::write(dir.path().join("sdrmm.db-wal"), b"wal").unwrap();
        std::fs::create_dir(dir.path().join("sdrmm.db.7.bak")).unwrap();
        assert!(set_aside(&db, 7).is_err());
        assert_eq!(std::fs::read(&db).unwrap(), b"db");
        assert_eq!(
            std::fs::read(dir.path().join("sdrmm.db-wal")).unwrap(),
            b"wal"
        );
    }

    #[test]
    fn every_platform_answer_maps_to_one_choice() {
        let custom = |label: &str| MessageDialogResult::Custom(label.to_owned());
        assert_eq!(choice(&custom(UPDATE)), Choice::Update);
        assert_eq!(choice(&custom(FRESH)), Choice::Fresh);
        assert_eq!(choice(&custom(QUIT)), Choice::Quit);
        assert_eq!(choice(&MessageDialogResult::Yes), Choice::Update);
        assert_eq!(choice(&MessageDialogResult::No), Choice::Fresh);
        assert_eq!(choice(&MessageDialogResult::Cancel), Choice::Quit);
    }
}
