//! What every Signal Hound API library shares: where it is looked for, how it is loaded once,
//! and the lock its calls take turns under.

use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::lock;

pub const OVERRIDE_VAR: &str = "SDRMM_SIGNALHOUND_DIR";
pub const RETRY_AFTER: Duration = Duration::from_secs(5);
pub const YIELD: Duration = Duration::from_millis(1);

/// A library's lock. The APIs are not thread safe, so every call takes its turn here. A
/// control call announces itself before it waits, and the stream thread stands back while one
/// is waiting, so a retune is not starved by back-to-back blocks.
#[derive(Default)]
pub struct Turns<S> {
    session: Mutex<S>,
    waiting: AtomicUsize,
}

impl<S> Turns<S> {
    pub fn control(&self) -> MutexGuard<'_, S> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let session = lock(&self.session);
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        session
    }

    pub fn stream(&self) -> MutexGuard<'_, S> {
        while self.waiting.load(Ordering::Acquire) > 0 {
            std::thread::sleep(YIELD);
        }
        lock(&self.session)
    }
}

/// Where an API library may be. One named without a folder is left to the system's own
/// library search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Install {
    pub library: PathBuf,
    pub searched: bool,
}

impl Install {
    #[must_use]
    pub fn present(&self) -> bool {
        self.searched || self.library.exists()
    }
}

fn file_name(library: &str) -> String {
    if cfg!(windows) {
        format!("{library}.dll")
    } else {
        format!("lib{library}.so")
    }
}

fn in_folder(dir: &Path, library: &str) -> Install {
    Install {
        library: dir.join(file_name(library)),
        searched: false,
    }
}

/// Spike installs the analyser libraries, and `ftd2xx` for `bb_api`, in its own folder.
#[cfg(windows)]
fn default_installs(library: &str) -> Vec<Install> {
    ["ProgramW6432", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|programs| {
            let spike = PathBuf::from(programs).join("Signal Hound").join("Spike");
            in_folder(&spike, library)
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn default_installs(library: &str) -> Vec<Install> {
    vec![
        in_folder(Path::new("/usr/local/lib"), library),
        in_folder(Path::new("/usr/lib"), library),
        Install {
            library: PathBuf::from(file_name(library)),
            searched: true,
        },
    ]
}

#[cfg(not(any(windows, target_os = "linux")))]
fn default_installs(_library: &str) -> Vec<Install> {
    Vec::new()
}

fn beside_the_program(library: &str) -> Option<Install> {
    let program = std::env::current_exe().ok()?;
    Some(in_folder(program.parent()?, library))
}

/// The override folder first, then where the vendor installs, then next to this program.
#[must_use]
pub fn candidates(library: &str) -> Vec<Install> {
    std::env::var_os(OVERRIDE_VAR)
        .map(|dir| in_folder(Path::new(&dir), library))
        .into_iter()
        .chain(default_installs(library))
        .chain(beside_the_program(library))
        .collect()
}

/// Whether this platform has Signal Hound APIs this driver looks for at all.
#[must_use]
pub fn platform_supported() -> bool {
    cfg!(any(windows, target_os = "linux")) || std::env::var_os(OVERRIDE_VAR).is_some()
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<libloading::Library, String> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
    };
    unsafe {
        Library::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        )
    }
    .map(libloading::Library::from)
    .map_err(|error| format!("{} could not be loaded: {error}", path.display()))
}

#[cfg(not(windows))]
fn load_library(path: &Path) -> Result<libloading::Library, String> {
    unsafe { libloading::Library::new(path) }
        .map_err(|error| format!("{} could not be loaded: {error}", path.display()))
}

/// The first install of `library` that is there and that `bind` accepts.
pub fn load<T>(
    library: &str,
    bind: impl Fn(libloading::Library, PathBuf) -> Result<T, String>,
) -> Result<T, String> {
    let mut failures = Vec::new();
    for install in candidates(library) {
        if !install.present() {
            continue;
        }
        match load_library(&install.library).and_then(|loaded| bind(loaded, install.library)) {
            Ok(api) => return Ok(api),
            Err(error) => failures.push(error),
        }
    }
    Err(if failures.is_empty() {
        format!("{library} is not installed")
    } else {
        failures.join("; ")
    })
}

/// One library, loaded once. A failed load is held for [`RETRY_AFTER`] and then tried again.
pub struct Loader<T> {
    api: Option<T>,
    failure: Option<(String, Instant)>,
}

impl<T: Clone> Loader<T> {
    pub const EMPTY: Self = Self {
        api: None,
        failure: None,
    };

    pub fn resolve(
        &mut self,
        now: Instant,
        load: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(api) = &self.api {
            return Ok(api.clone());
        }
        if let Some((error, at)) = &self.failure
            && now.duration_since(*at) < RETRY_AFTER
        {
            return Err(error.clone());
        }
        match load() {
            Ok(api) => {
                self.api = Some(api.clone());
                self.failure = None;
                Ok(api)
            }
            Err(error) => {
                self.failure = Some((error.clone(), now));
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_is_looked_for_under_its_own_name() {
        let install = in_folder(Path::new("/somewhere"), "sm_api");
        assert!(install.library.starts_with("/somewhere"));
        assert!(!install.searched);
        let name = install.library.file_name().expect("file name");
        assert!(name.to_string_lossy().contains("sm_api"));
    }

    #[test]
    fn a_library_is_also_looked_for_next_to_the_program() {
        let beside = beside_the_program("vsg_api").expect("the test binary has a folder");
        assert!(candidates("vsg_api").contains(&beside));
    }

    #[test]
    fn a_failed_load_is_held_briefly_and_then_tried_again() {
        let attempts = std::cell::Cell::new(0);
        let mut loader = Loader::<u8>::EMPTY;
        let start = Instant::now();
        let mut attempt = |now| {
            let result = loader.resolve(now, || {
                attempts.set(attempts.get() + 1);
                Err("not installed".to_string())
            });
            assert!(result.is_err());
        };
        attempt(start);
        attempt(start + RETRY_AFTER / 2);
        assert_eq!(attempts.get(), 1);
        attempt(start + RETRY_AFTER);
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn a_loaded_library_is_kept() {
        let mut loader = Loader::<u8>::EMPTY;
        let now = Instant::now();
        assert_eq!(loader.resolve(now, || Ok(7)), Ok(7));
        assert_eq!(loader.resolve(now, || Err("gone".to_string())), Ok(7));
    }
}
