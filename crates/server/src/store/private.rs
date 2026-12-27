use std::path::Path;

/// Leaves the database at `path` to its owner alone, for it holds credentials. Made before
/// `SQLite` opens it, which gives the `-wal` and `-shm` files the mode of the database. An
/// existing file is never opened here: closing it would drop the locks `SQLite` holds on it.
#[cfg(unix)]
pub(super) fn restrict(path: &Path) {
    use std::{fs, io::ErrorKind, os::unix::fs::OpenOptionsExt};

    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(OWNER_ONLY)
        .open(path);
    match made {
        Ok(_) => return,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => {
            tracing::warn!(db = %path.display(), %error, "could not make a private database");
            return;
        }
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        tighten(Path::new(&file));
    }
}

#[cfg(unix)]
const OWNER_ONLY: u32 = 0o600;

#[cfg(unix)]
const OTHERS: u32 = 0o077;

#[cfg(unix)]
fn tighten(path: &Path) {
    use std::{
        fs::{self, Permissions},
        io::ErrorKind,
        os::unix::fs::PermissionsExt,
    };

    let tightened = fs::metadata(path).and_then(|held| {
        if held.permissions().mode() & OTHERS == 0 {
            return Ok(());
        }
        fs::set_permissions(path, Permissions::from_mode(OWNER_ONLY))
    });
    if let Err(error) = tightened
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(file = %path.display(), %error, "others may read the database");
    }
}

#[cfg(not(unix))]
pub(super) fn restrict(_path: &Path) {}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use super::super::Store;

    fn mode(path: &Path) -> u32 {
        let held = fs::metadata(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        held.permissions().mode() & 0o777
    }

    #[test]
    fn a_database_and_its_log_are_for_their_owner_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("sdrmm.db");
        let _store = Store::open(Some(&path)).expect("open");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.path().join("sdrmm.db-wal")), 0o600);
    }

    #[test]
    fn an_older_database_is_tightened() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("sdrmm.db");
        drop(Store::open(Some(&path)).expect("open"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen");
        let _store = Store::open(Some(&path)).expect("reopen");
        assert_eq!(mode(&path), 0o600);
    }
}
