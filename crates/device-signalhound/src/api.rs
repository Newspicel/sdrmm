use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{DeviceError, lock};

use crate::{
    bb::BbAdapter,
    ffi,
    model::{Chunk, Family, Found, Reference, Setup},
    spsm::SpSmAdapter,
};

pub const OVERRIDE_VAR: &str = "SDRMM_SIGNALHOUND_DIR";
pub const RETRY_AFTER: Duration = Duration::from_secs(5);
const YIELD: Duration = Duration::from_millis(1);

/// One loaded API library and the analysers it has open, so tests can stand in for it.
pub trait Hound: Send + Sync {
    fn family(&self) -> Family;
    fn version(&self) -> String;
    fn library_path(&self) -> &Path;
    fn devices(&self) -> Result<Vec<Found>, DeviceError>;
    fn open(&self, found: &Found) -> Result<i32, DeviceError>;
    fn close(&self, handle: i32);
    /// Ends a running stream, writes `setup` and starts the stream again. Returns its rate.
    fn start(&self, handle: i32, setup: &Setup) -> Result<f64, DeviceError>;
    fn abort(&self, handle: i32) -> Result<(), DeviceError>;
    /// Fills `out` with the stream's next pairs, or yields briefly when no stream runs.
    fn read(&self, handle: i32, out: &mut [f32]) -> Result<Option<Chunk>, DeviceError>;
}

/// A step of a setup the analyser refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Refused {
    pub status: ffi::Status,
    pub what: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fetched {
    pub status: ffi::Status,
    pub lost: bool,
}

/// The raw calls of one family's library. The APIs are not thread safe, so [`Library`] makes
/// every one of them under its lock.
pub trait Adapter: Send + Sync {
    fn family(&self) -> Family;
    fn version(&self) -> String;
    fn error_text(&self, status: ffi::Status) -> Option<String>;
    fn list(&self) -> Result<Vec<Found>, ffi::Status>;
    fn open(&self, serial: i32) -> Result<i32, ffi::Status>;
    fn close(&self, handle: i32) -> ffi::Status;
    fn abort(&self, handle: i32) -> ffi::Status;
    /// `port` says whether the reference input is written at all: it stays untouched until an
    /// external reference was asked for once.
    fn set_up(&self, handle: i32, model: &str, setup: &Setup, port: bool) -> Result<(), Refused>;
    fn initiate(&self, handle: i32) -> ffi::Status;
    fn rate(&self, handle: i32) -> Result<f64, ffi::Status>;
    fn fetch(&self, handle: i32, out: &mut [f32]) -> Fetched;
}

const fn overflow(family: Family) -> ffi::Status {
    match family {
        Family::Bb => ffi::BB_ADC_OVERFLOW,
        Family::Sp => ffi::SP_ADC_OVERFLOW,
        Family::Sm => ffi::SM_ADC_OVERFLOW,
    }
}

#[must_use]
pub fn classify(family: Family, status: ffi::Status, message: String) -> DeviceError {
    match (family, status) {
        (Family::Bb, ffi::BB_CONNECTION_LOST) => DeviceError::Disconnected(message),
        _ => DeviceError::Io(message),
    }
}

struct Held {
    handle: i32,
    found: Found,
}

#[derive(Default)]
struct Session {
    open: BTreeMap<i32, Held>,
    streaming: BTreeSet<i32>,
    external: BTreeSet<i32>,
    listed: Vec<Found>,
}

impl Session {
    fn model(&self, handle: i32) -> Option<String> {
        self.open
            .values()
            .find(|held| held.handle == handle)
            .map(|held| held.found.model.clone())
    }
}

/// The library's lock. A control call announces itself before it waits, and the capture thread
/// stands back while one is waiting, so a retune is not starved by back-to-back reads.
#[derive(Default)]
struct Turns {
    session: Mutex<Session>,
    waiting: AtomicUsize,
}

impl Turns {
    fn control(&self) -> MutexGuard<'_, Session> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let session = lock(&self.session);
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        session
    }

    fn stream(&self) -> MutexGuard<'_, Session> {
        while self.waiting.load(Ordering::Acquire) > 0 {
            std::thread::sleep(YIELD);
        }
        lock(&self.session)
    }
}

pub struct Library<A> {
    adapter: A,
    path: PathBuf,
    turns: Turns,
}

impl<A: Adapter> Library<A> {
    #[must_use]
    pub fn new(adapter: A, path: PathBuf) -> Self {
        Self {
            adapter,
            path,
            turns: Turns::default(),
        }
    }

    #[cfg(test)]
    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    fn describe(&self, status: ffi::Status) -> String {
        match self.adapter.error_text(status) {
            Some(text) => format!("{text} ({status})"),
            None => format!("status {status}"),
        }
    }

    fn fail(&self, status: ffi::Status, action: &str) -> DeviceError {
        classify(
            self.adapter.family(),
            status,
            format!("{action}: {}", self.describe(status)),
        )
    }

    fn check(&self, status: ffi::Status, action: &str) -> Result<(), DeviceError> {
        if status < 0 {
            return Err(self.fail(status, action));
        }
        Ok(())
    }

    fn end_stream(&self, session: &mut Session, handle: i32) -> Result<(), DeviceError> {
        if !session.streaming.remove(&handle) {
            return Ok(());
        }
        self.check(self.adapter.abort(handle), "ending the IQ stream")
    }
}

impl<A: Adapter> Hound for Library<A> {
    fn family(&self) -> Family {
        self.adapter.family()
    }

    fn version(&self) -> String {
        self.adapter.version()
    }

    fn library_path(&self) -> &Path {
        &self.path
    }

    /// The APIs stop listing an analyser this process has open, so those are added back. The
    /// bus is left alone while a stream runs.
    fn devices(&self) -> Result<Vec<Found>, DeviceError> {
        let mut session = self.turns.control();
        if session.streaming.is_empty() {
            session.listed = self
                .adapter
                .list()
                .map_err(|status| self.fail(status, "listing Signal Hound analysers"))?;
        }
        let open = session.open.values().map(|held| held.found.clone());
        let idle = session
            .listed
            .iter()
            .filter(|found| !session.open.contains_key(&found.serial))
            .cloned();
        Ok(open.chain(idle).collect())
    }

    fn open(&self, found: &Found) -> Result<i32, DeviceError> {
        let mut session = self.turns.control();
        if session.open.contains_key(&found.serial) {
            return Err(DeviceError::InUse(format!(
                "{} {} is already open",
                found.model, found.serial
            )));
        }
        let handle = self.adapter.open(found.serial).map_err(|status| {
            let message = format!(
                "opening {} {}: {}",
                found.model,
                found.serial,
                self.describe(status)
            );
            match classify(self.adapter.family(), status, message) {
                DeviceError::Disconnected(message) => DeviceError::InUse(message),
                error => error,
            }
        })?;
        session.open.insert(
            found.serial,
            Held {
                handle,
                found: found.clone(),
            },
        );
        Ok(handle)
    }

    fn close(&self, handle: i32) {
        let mut session = self.turns.control();
        if let Err(error) = self.end_stream(&mut session, handle) {
            tracing::warn!(%error, "ending the stream of an analyser being closed");
        }
        let status = self.adapter.close(handle);
        if status < 0 {
            tracing::warn!("closing the analyser: {}", self.describe(status));
        }
        session.external.remove(&handle);
        session.open.retain(|_, held| held.handle != handle);
    }

    fn start(&self, handle: i32, setup: &Setup) -> Result<f64, DeviceError> {
        let mut session = self.turns.control();
        let model = session
            .model(handle)
            .ok_or_else(|| DeviceError::Io("the analyser is not open".to_string()))?;
        self.end_stream(&mut session, handle)?;
        let external = setup.reference == Reference::External;
        let port = external || session.external.contains(&handle);
        self.adapter
            .set_up(handle, &model, setup, port)
            .map_err(|refused| self.fail(refused.status, refused.what))?;
        if external {
            session.external.insert(handle);
        } else {
            session.external.remove(&handle);
        }
        self.check(self.adapter.initiate(handle), "starting the IQ stream")?;
        let rate = self
            .adapter
            .rate(handle)
            .map_err(|status| self.fail(status, "reading the IQ sample rate"))?;
        session.streaming.insert(handle);
        Ok(rate)
    }

    fn abort(&self, handle: i32) -> Result<(), DeviceError> {
        let mut session = self.turns.control();
        self.end_stream(&mut session, handle)
    }

    fn read(&self, handle: i32, out: &mut [f32]) -> Result<Option<Chunk>, DeviceError> {
        let session = self.turns.stream();
        if !session.streaming.contains(&handle) {
            drop(session);
            std::thread::sleep(YIELD);
            return Ok(None);
        }
        let fetched = self.adapter.fetch(handle, out);
        self.check(fetched.status, "reading IQ data")?;
        Ok(Some(Chunk {
            pairs: out.len() / 2,
            lost: fetched.lost,
            overdriven: fetched.status == overflow(self.adapter.family()),
        }))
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
    fn present(&self) -> bool {
        self.searched || self.library.exists()
    }
}

fn file_name(family: Family) -> String {
    if cfg!(windows) {
        format!("{}.dll", family.library())
    } else {
        format!("lib{}.so", family.library())
    }
}

fn in_folder(dir: &Path, family: Family) -> Install {
    Install {
        library: dir.join(file_name(family)),
        searched: false,
    }
}

/// Spike installs all three libraries, and `ftd2xx` for `bb_api`, in its own folder.
#[cfg(windows)]
fn default_installs(family: Family) -> Vec<Install> {
    ["ProgramW6432", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|programs| {
            let spike = PathBuf::from(programs).join("Signal Hound").join("Spike");
            in_folder(&spike, family)
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn default_installs(family: Family) -> Vec<Install> {
    vec![
        in_folder(Path::new("/usr/local/lib"), family),
        in_folder(Path::new("/usr/lib"), family),
        Install {
            library: PathBuf::from(file_name(family)),
            searched: true,
        },
    ]
}

#[cfg(not(any(windows, target_os = "linux")))]
fn default_installs(_family: Family) -> Vec<Install> {
    Vec::new()
}

#[must_use]
pub fn candidates(family: Family) -> Vec<Install> {
    std::env::var_os(OVERRIDE_VAR)
        .map(|dir| in_folder(Path::new(&dir), family))
        .into_iter()
        .chain(default_installs(family))
        .collect()
}

/// Whether this platform has Signal Hound APIs to look for at all; there are none for macOS.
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

fn open_install(family: Family, install: &Install) -> Result<Arc<dyn Hound>, String> {
    let library = load_library(&install.library)?;
    let path = install.library.clone();
    Ok(match family {
        Family::Bb => Arc::new(Library::new(BbAdapter::bind(library)?, path)),
        Family::Sp | Family::Sm => {
            Arc::new(Library::new(SpSmAdapter::bind(family, library)?, path))
        }
    })
}

fn load(family: Family) -> Result<Arc<dyn Hound>, String> {
    let mut failures = Vec::new();
    for install in candidates(family) {
        if !install.present() {
            continue;
        }
        match open_install(family, &install) {
            Ok(api) => {
                tracing::info!(
                    path = %api.library_path().display(),
                    version = %api.version(),
                    "loaded the Signal Hound {} API",
                    family.name()
                );
                return Ok(api);
            }
            Err(error) => failures.push(error),
        }
    }
    Err(if failures.is_empty() {
        format!("{} is not installed", family.library())
    } else {
        failures.join("; ")
    })
}

struct Loader {
    api: Option<Arc<dyn Hound>>,
    failure: Option<(String, Instant)>,
}

impl Loader {
    const EMPTY: Self = Self {
        api: None,
        failure: None,
    };

    fn resolve_with<T: Clone>(
        slot: &mut Option<T>,
        failure: &mut Option<(String, Instant)>,
        now: Instant,
        load: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(api) = slot {
            return Ok(api.clone());
        }
        if let Some((error, at)) = failure
            && now.duration_since(*at) < RETRY_AFTER
        {
            return Err(error.clone());
        }
        match load() {
            Ok(api) => {
                *slot = Some(api.clone());
                *failure = None;
                Ok(api)
            }
            Err(error) => {
                *failure = Some((error.clone(), now));
                Err(error)
            }
        }
    }
}

static LOADERS: [Mutex<Loader>; 3] = [
    Mutex::new(Loader::EMPTY),
    Mutex::new(Loader::EMPTY),
    Mutex::new(Loader::EMPTY),
];

/// The family's library, loaded once. A missing one is normal: it only takes its own family
/// out of the list.
pub fn shared(family: Family) -> Result<Arc<dyn Hound>, String> {
    if !platform_supported() {
        return Err("Signal Hound ships no API for this platform".to_string());
    }
    let mut loader = LOADERS[family.slot()]
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Loader { api, failure } = &mut *loader;
    Loader::resolve_with(api, failure, Instant::now(), || load(family))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, FakeAdapter, SETUP};

    fn library(family: Family) -> Library<FakeAdapter> {
        Library::new(FakeAdapter::new(family), PathBuf::from("fake"))
    }

    #[test]
    fn only_a_lost_bb60_connection_reads_as_disconnected() {
        let lost = ffi::BB_CONNECTION_LOST;
        assert!(matches!(
            classify(Family::Bb, lost, "gone".to_string()),
            DeviceError::Disconnected(_)
        ));
        assert!(matches!(
            classify(Family::Bb, -13, "framing".to_string()),
            DeviceError::Io(_)
        ));
        assert!(matches!(
            classify(Family::Sm, lost, "unknown".to_string()),
            DeviceError::Io(_)
        ));
    }

    #[test]
    fn an_open_analyser_stays_listed_after_the_api_drops_it() {
        let library = library(Family::Bb);
        let found = library.devices().expect("list").remove(0);
        library.open(&found).expect("open");
        assert!(library.adapter().list().expect("raw list").is_empty());
        assert_eq!(library.devices().expect("list"), vec![found]);
    }

    #[test]
    fn the_bus_is_not_asked_while_a_stream_runs() {
        let library = library(Family::Sp);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        library.start(handle, &SETUP).expect("start");
        library.adapter().take_calls();
        assert_eq!(library.devices().expect("list"), vec![found]);
        assert!(library.adapter().take_calls().is_empty());
        library.abort(handle).expect("abort");
        library.devices().expect("list");
        assert_eq!(
            library.adapter().take_calls(),
            vec![Call::Abort, Call::List]
        );
    }

    #[test]
    fn a_second_open_of_the_same_serial_is_refused() {
        let library = library(Family::Sm);
        let found = library.devices().expect("list").remove(0);
        library.open(&found).expect("open");
        assert!(matches!(library.open(&found), Err(DeviceError::InUse(_))));
    }

    #[test]
    fn an_analyser_another_program_holds_reads_as_in_use() {
        let library = library(Family::Bb);
        let found = library.devices().expect("list").remove(0);
        library.adapter().hold_elsewhere();
        assert!(matches!(library.open(&found), Err(DeviceError::InUse(_))));
    }

    #[test]
    fn a_start_ends_the_running_stream_first() {
        let library = library(Family::Bb);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        library.start(handle, &SETUP).expect("start");
        library.adapter().take_calls();
        library.start(handle, &SETUP).expect("restart");
        assert_eq!(
            library.adapter().take_calls(),
            vec![Call::Abort, Call::SetUp(SETUP, false), Call::Initiate]
        );
    }

    #[test]
    fn the_reference_input_is_written_only_once_an_external_one_was_asked_for() {
        let library = library(Family::Bb);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        let external = Setup {
            reference: Reference::External,
            ..SETUP
        };
        library.start(handle, &external).expect("external");
        library.start(handle, &SETUP).expect("back to internal");
        library.start(handle, &SETUP).expect("internal again");
        let ports: Vec<bool> = library
            .adapter()
            .take_calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::SetUp(_, port) => Some(port),
                _ => None,
            })
            .collect();
        assert_eq!(ports, [true, true, false]);
    }

    #[test]
    fn a_refused_setup_names_what_was_refused() {
        let library = library(Family::Sp);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        library.adapter().refuse("setting the centre frequency");
        let error = library.start(handle, &SETUP).expect_err("refused");
        assert!(error.to_string().contains("setting the centre frequency"));
        assert!(library.read(handle, &mut [0.0; 8]).expect("idle").is_none());
    }

    #[test]
    fn a_read_reports_loss_and_overdrive_and_takes_warnings_as_data() {
        let library = library(Family::Sp);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        library.start(handle, &SETUP).expect("start");
        library
            .adapter()
            .push(vec![0.5; 8], ffi::SP_ADC_OVERFLOW, true);
        let mut out = [0.0; 8];
        let chunk = library
            .read(handle, &mut out)
            .expect("read")
            .expect("block");
        assert_eq!(
            chunk,
            Chunk {
                pairs: 4,
                lost: true,
                overdriven: true
            }
        );
        assert_eq!(out, [0.5; 8]);
    }

    #[test]
    fn closing_ends_the_stream_and_frees_the_serial() {
        let library = library(Family::Bb);
        let found = library.devices().expect("list").remove(0);
        let handle = library.open(&found).expect("open");
        library.start(handle, &SETUP).expect("start");
        library.adapter().take_calls();
        library.close(handle);
        assert_eq!(
            library.adapter().take_calls(),
            vec![Call::Abort, Call::Close]
        );
        library.open(&found).expect("open again");
    }

    #[test]
    fn a_library_is_looked_for_under_its_own_name() {
        let install = in_folder(Path::new("/somewhere"), Family::Sm);
        assert!(install.library.starts_with("/somewhere"));
        assert!(!install.searched);
        let name = install.library.file_name().expect("file name");
        assert!(name.to_string_lossy().contains("sm_api"));
    }

    #[test]
    fn a_failed_load_is_held_briefly_and_then_tried_again() {
        let attempts = std::cell::Cell::new(0);
        let mut slot: Option<u8> = None;
        let mut failure = None;
        let start = Instant::now();
        let mut attempt = |now| {
            let result = Loader::resolve_with(&mut slot, &mut failure, now, || {
                attempts.set(attempts.get() + 1);
                Err::<u8, _>("not installed".to_string())
            });
            assert!(result.is_err());
        };
        attempt(start);
        attempt(start + RETRY_AFTER / 2);
        assert_eq!(attempts.get(), 1);
        attempt(start + RETRY_AFTER);
        assert_eq!(attempts.get(), 2);
    }
}
