//! The VSG API: signal generators that play the IQ they are handed. A sample of magnitude one
//! leaves the output at the set level.

use std::{
    collections::BTreeMap,
    ffi::c_int,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use sdrmm_device::DeviceError;

use crate::{
    ffi,
    library::{self, Loader, Turns},
    model::{Reference, Source},
};

pub const LIBRARY: &str = "vsg_api";

/// The loaded VSG library and the generators it has open, so tests can stand in for it.
pub trait Generator: Send + Sync {
    fn version(&self) -> String;
    fn library_path(&self) -> &Path;
    fn devices(&self) -> Result<Vec<Source>, DeviceError>;
    fn open(&self, source: &Source) -> Result<i32, DeviceError>;
    fn close(&self, handle: i32);
    fn tune(&self, handle: i32, center_hz: f64) -> Result<(), DeviceError>;
    fn level(&self, handle: i32, level_dbm: f64) -> Result<(), DeviceError>;
    /// Returns the rate the generator took.
    fn rate(&self, handle: i32, rate: f64) -> Result<f64, DeviceError>;
    fn reference(&self, handle: i32, reference: Reference) -> Result<(), DeviceError>;
    /// Queues interleaved IQ and waits while the generator has no room for it.
    fn submit(&self, handle: i32, iq: &mut [f32]) -> Result<(), DeviceError>;
    /// Sends what is queued and returns at once. It takes `left` to leave the output, and the
    /// generator counts as sending that long.
    fn flush(&self, handle: i32, left: Duration) -> Result<(), DeviceError>;
    /// Returns once the output is idle. Called after the queue had its time to play, so the
    /// other generators are held up only for what is left of it.
    fn settle(&self, handle: i32) -> Result<(), DeviceError>;
    fn abort(&self, handle: i32) -> Result<(), DeviceError>;
}

/// The raw calls of the library. It is not thread safe, so [`Bench`] makes every one of them
/// under its lock.
pub trait Output: Send + Sync {
    fn version(&self) -> String;
    fn error_text(&self, status: ffi::Status) -> Option<String>;
    fn list(&self) -> Result<Vec<Source>, ffi::Status>;
    fn open(&self, serial: i32) -> Result<i32, ffi::Status>;
    fn close(&self, handle: i32) -> ffi::Status;
    fn abort(&self, handle: i32) -> ffi::Status;
    fn tune(&self, handle: i32, center_hz: f64) -> ffi::Status;
    fn level(&self, handle: i32, level_dbm: f64) -> ffi::Status;
    fn rate(&self, handle: i32, rate: f64) -> Result<f64, ffi::Status>;
    fn reference(&self, handle: i32, external: bool) -> ffi::Status;
    fn submit(&self, handle: i32, iq: &mut [f32]) -> ffi::Status;
    fn flush(&self, handle: i32, wait: bool) -> ffi::Status;
}

#[must_use]
pub fn classify(status: ffi::Status, message: String) -> DeviceError {
    if status == ffi::VSG_USB_TRANSFER_FAILED {
        DeviceError::Disconnected(message)
    } else {
        DeviceError::Io(message)
    }
}

/// How far a generator is into what it was handed.
#[derive(Clone, Copy)]
enum Sending {
    MidBurst,
    Until(Instant),
}

#[derive(Default)]
struct Session {
    open: BTreeMap<i32, (i32, Source)>,
    sending: BTreeMap<i32, Sending>,
    listed: Vec<Source>,
}

impl Session {
    fn quiet(&mut self, now: Instant) -> bool {
        self.sending.retain(|_, sending| match sending {
            Sending::MidBurst => true,
            Sending::Until(end) => *end > now,
        });
        self.sending.is_empty()
    }
}

pub struct Bench<O> {
    output: O,
    path: PathBuf,
    turns: Turns<Session>,
}

impl<O: Output> Bench<O> {
    #[must_use]
    pub fn new(output: O, path: PathBuf) -> Self {
        Self {
            output,
            path,
            turns: Turns::default(),
        }
    }

    #[cfg(test)]
    pub fn output(&self) -> &O {
        &self.output
    }

    fn describe(&self, status: ffi::Status) -> String {
        match self.output.error_text(status) {
            Some(text) => format!("{text} ({status})"),
            None => format!("status {status}"),
        }
    }

    fn fail(&self, status: ffi::Status, action: &str) -> DeviceError {
        classify(status, format!("{action}: {}", self.describe(status)))
    }

    fn check(&self, status: ffi::Status, action: &str) -> Result<(), DeviceError> {
        if status < 0 {
            return Err(self.fail(status, action));
        }
        Ok(())
    }
}

impl<O: Output> Generator for Bench<O> {
    fn version(&self) -> String {
        self.output.version()
    }

    fn library_path(&self) -> &Path {
        &self.path
    }

    /// A generator this process has open is listed whether the API still lists it or not. The
    /// bus is left alone while one sends.
    fn devices(&self) -> Result<Vec<Source>, DeviceError> {
        let mut session = self.turns.control();
        if session.quiet(Instant::now()) {
            session.listed = self
                .output
                .list()
                .map_err(|status| self.fail(status, "listing Signal Hound generators"))?;
        }
        let open = session.open.values().map(|(_, source)| source.clone());
        let idle = session
            .listed
            .iter()
            .filter(|source| !session.open.contains_key(&source.serial))
            .cloned();
        Ok(open.chain(idle).collect())
    }

    fn open(&self, source: &Source) -> Result<i32, DeviceError> {
        let mut session = self.turns.control();
        if session.open.contains_key(&source.serial) {
            return Err(DeviceError::InUse(format!(
                "{} {} is already open",
                source.model, source.serial
            )));
        }
        let handle = self.output.open(source.serial).map_err(|status| {
            let action = format!("opening {} {}", source.model, source.serial);
            self.fail(status, &action)
        })?;
        session.open.insert(source.serial, (handle, source.clone()));
        Ok(handle)
    }

    fn close(&self, handle: i32) {
        let mut session = self.turns.control();
        if session.sending.remove(&handle).is_some() {
            let status = self.output.abort(handle);
            if status < 0 {
                tracing::warn!("ending the output: {}", self.describe(status));
            }
        }
        let status = self.output.close(handle);
        if status < 0 {
            tracing::warn!("closing the generator: {}", self.describe(status));
        }
        session.open.retain(|_, (held, _)| *held != handle);
    }

    fn tune(&self, handle: i32, center_hz: f64) -> Result<(), DeviceError> {
        let _session = self.turns.control();
        self.check(
            self.output.tune(handle, center_hz),
            "setting the output frequency",
        )
    }

    fn level(&self, handle: i32, level_dbm: f64) -> Result<(), DeviceError> {
        let _session = self.turns.control();
        self.check(
            self.output.level(handle, level_dbm),
            "setting the output level",
        )
    }

    fn rate(&self, handle: i32, rate: f64) -> Result<f64, DeviceError> {
        let _session = self.turns.control();
        self.output
            .rate(handle, rate)
            .map_err(|status| self.fail(status, "setting the sample rate"))
    }

    fn reference(&self, handle: i32, reference: Reference) -> Result<(), DeviceError> {
        let _session = self.turns.control();
        self.check(
            self.output
                .reference(handle, reference == Reference::External),
            "switching the frequency reference",
        )
    }

    fn submit(&self, handle: i32, iq: &mut [f32]) -> Result<(), DeviceError> {
        let mut session = self.turns.stream();
        session.sending.insert(handle, Sending::MidBurst);
        self.check(self.output.submit(handle, iq), "sending IQ data")
    }

    fn flush(&self, handle: i32, left: Duration) -> Result<(), DeviceError> {
        let mut session = self.turns.control();
        if let Some(sending) = session.sending.get_mut(&handle) {
            *sending = Sending::Until(Instant::now() + left);
        }
        self.check(self.output.flush(handle, false), "sending what is queued")
    }

    fn settle(&self, handle: i32) -> Result<(), DeviceError> {
        let mut session = self.turns.control();
        session.sending.remove(&handle);
        self.check(
            self.output.flush(handle, true),
            "waiting for the output to end",
        )
    }

    fn abort(&self, handle: i32) -> Result<(), DeviceError> {
        let mut session = self.turns.control();
        session.sending.remove(&handle);
        self.check(self.output.abort(handle), "ending the output")
    }
}

/// The models the API names. One it names in a way this driver does not know is left out, so
/// nothing transmits outside a range that was never read from a manual.
fn model(kind: c_int) -> Option<&'static str> {
    match kind {
        ffi::VSG_TYPE_60 => Some("VSG60A"),
        ffi::VSG_TYPE_200 => Some("VSG200"),
        _ => None,
    }
}

pub struct VsgOutput {
    error_string: ffi::ErrorStringFn,
    version: ffi::VersionFn,
    list: ffi::VsgListFn,
    open: ffi::OpenBySerialFn,
    close: ffi::DeviceFn,
    abort: ffi::DeviceFn,
    frequency: ffi::SetDoubleFn,
    level: ffi::SetDoubleFn,
    set_rate: ffi::SetDoubleFn,
    get_rate: ffi::GetDoubleFn,
    timebase: ffi::SetIntFn,
    submit: ffi::VsgSubmitFn,
    flush: ffi::DeviceFn,
    flush_and_wait: ffi::DeviceFn,
    _library: libloading::Library,
}

impl VsgOutput {
    pub fn bind(library: libloading::Library) -> Result<Self, String> {
        Ok(Self {
            error_string: ffi::entry(&library, "vsgGetErrorString")?,
            version: ffi::entry(&library, "vsgGetAPIVersion")?,
            list: ffi::entry(&library, "vsgGetDeviceList2")?,
            open: ffi::entry(&library, "vsgOpenDeviceBySerial")?,
            close: ffi::entry(&library, "vsgCloseDevice")?,
            abort: ffi::entry(&library, "vsgAbort")?,
            frequency: ffi::entry(&library, "vsgSetFrequency")?,
            level: ffi::entry(&library, "vsgSetLevel")?,
            set_rate: ffi::entry(&library, "vsgSetSampleRate")?,
            get_rate: ffi::entry(&library, "vsgGetSampleRate")?,
            timebase: ffi::entry(&library, "vsgSetTimebase")?,
            submit: ffi::entry(&library, "vsgSubmitIQ")?,
            flush: ffi::entry(&library, "vsgFlush")?,
            flush_and_wait: ffi::entry(&library, "vsgFlushAndWait")?,
            _library: library,
        })
    }
}

impl Output for VsgOutput {
    fn version(&self) -> String {
        ffi::text(unsafe { (self.version)() }).unwrap_or_default()
    }

    fn error_text(&self, status: ffi::Status) -> Option<String> {
        ffi::text(unsafe { (self.error_string)(status) })
    }

    fn list(&self) -> Result<Vec<Source>, ffi::Status> {
        let mut serials: [c_int; ffi::VSG_MAX_DEVICES] = [0; ffi::VSG_MAX_DEVICES];
        let mut kinds: [c_int; ffi::VSG_MAX_DEVICES] = [0; ffi::VSG_MAX_DEVICES];
        let mut count = ffi::VSG_MAX_DEVICES as c_int;
        let status =
            unsafe { (self.list)(serials.as_mut_ptr(), kinds.as_mut_ptr(), &raw mut count) };
        if status < 0 {
            return Err(status);
        }
        let count = usize::try_from(count)
            .unwrap_or(0)
            .min(ffi::VSG_MAX_DEVICES);
        Ok((0..count)
            .filter_map(|index| {
                model(kinds[index]).map(|model| Source {
                    serial: serials[index],
                    model: model.to_string(),
                })
            })
            .collect())
    }

    fn open(&self, serial: i32) -> Result<i32, ffi::Status> {
        let mut handle: c_int = -1;
        let status = unsafe { (self.open)(&raw mut handle, serial) };
        if status < 0 {
            return Err(status);
        }
        Ok(handle)
    }

    fn close(&self, handle: i32) -> ffi::Status {
        unsafe { (self.close)(handle) }
    }

    fn abort(&self, handle: i32) -> ffi::Status {
        unsafe { (self.abort)(handle) }
    }

    fn tune(&self, handle: i32, center_hz: f64) -> ffi::Status {
        unsafe { (self.frequency)(handle, center_hz) }
    }

    fn level(&self, handle: i32, level_dbm: f64) -> ffi::Status {
        unsafe { (self.level)(handle, level_dbm) }
    }

    fn rate(&self, handle: i32, rate: f64) -> Result<f64, ffi::Status> {
        let status = unsafe { (self.set_rate)(handle, rate) };
        if status < 0 {
            return Err(status);
        }
        let mut taken = rate;
        let status = unsafe { (self.get_rate)(handle, &raw mut taken) };
        if status < 0 {
            return Err(status);
        }
        Ok(taken)
    }

    fn reference(&self, handle: i32, external: bool) -> ffi::Status {
        let source = if external {
            ffi::REFERENCE_EXTERNAL
        } else {
            ffi::REFERENCE_INTERNAL
        };
        unsafe { (self.timebase)(handle, source) }
    }

    fn submit(&self, handle: i32, iq: &mut [f32]) -> ffi::Status {
        let pairs = c_int::try_from(iq.len() / 2).unwrap_or(c_int::MAX);
        unsafe { (self.submit)(handle, iq.as_mut_ptr(), pairs) }
    }

    fn flush(&self, handle: i32, wait: bool) -> ffi::Status {
        let flush = if wait {
            self.flush_and_wait
        } else {
            self.flush
        };
        unsafe { flush(handle) }
    }
}

fn load() -> Result<Arc<dyn Generator>, String> {
    let api: Arc<dyn Generator> = library::load(LIBRARY, |loaded, path| {
        Ok(Arc::new(Bench::new(VsgOutput::bind(loaded)?, path)) as Arc<dyn Generator>)
    })?;
    tracing::info!(
        path = %api.library_path().display(),
        version = %api.version(),
        "loaded the Signal Hound VSG API"
    );
    Ok(api)
}

static LOADER: Mutex<Loader<Arc<dyn Generator>>> = Mutex::new(Loader::EMPTY);

/// The VSG library, loaded once. A missing one only takes the generators out of the list.
pub fn shared() -> Result<Arc<dyn Generator>, String> {
    if !library::platform_supported() {
        return Err("Signal Hound ships no API for this platform".to_string());
    }
    let mut loader = LOADER.lock().unwrap_or_else(PoisonError::into_inner);
    loader.resolve(Instant::now(), load)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeOutput, Sent, source};

    fn bench() -> Bench<FakeOutput> {
        Bench::new(FakeOutput::default(), PathBuf::from("fake"))
    }

    #[test]
    fn only_the_models_read_from_a_manual_are_listed() {
        assert_eq!(model(ffi::VSG_TYPE_60), Some("VSG60A"));
        assert_eq!(model(ffi::VSG_TYPE_200), Some("VSG200"));
        assert_eq!(model(7), None);
    }

    #[test]
    fn an_open_generator_stays_listed_and_opens_once() {
        let bench = bench();
        let source = source();
        let handle = bench.open(&source).expect("opens");
        assert_eq!(bench.devices().expect("lists"), vec![source.clone()]);
        assert!(matches!(bench.open(&source), Err(DeviceError::InUse(_))));
        bench.close(handle);
        assert!(bench.open(&source).is_ok());
    }

    #[test]
    fn a_failed_transfer_reads_as_disconnected() {
        let bench = bench();
        let handle = bench.open(&source()).expect("opens");
        bench.output().unplug();
        let mut iq = [0.0; 8];
        assert!(matches!(
            bench.submit(handle, &mut iq),
            Err(DeviceError::Disconnected(_))
        ));
    }

    #[test]
    fn a_warning_is_a_call_carried_out() {
        let bench = bench();
        let handle = bench.open(&source()).expect("opens");
        assert!(bench.level(handle, 30.0).is_ok());
        assert!(bench.tune(handle, 1.0).is_err());
    }

    #[test]
    fn generators_are_listed_again_once_a_burst_has_played() {
        let bench = bench();
        let handle = bench.open(&source()).expect("opens");
        let lists = || {
            let before = bench.output().lists();
            bench.devices().expect("lists");
            bench.output().lists() > before
        };
        assert!(lists());
        let mut iq = [0.0; 8];
        bench.submit(handle, &mut iq).expect("sends");
        assert!(!lists());
        bench
            .flush(handle, Duration::from_secs(3600))
            .expect("flushes");
        assert!(!lists());
        bench.flush(handle, Duration::ZERO).expect("flushes");
        assert!(lists());
        bench.submit(handle, &mut iq).expect("sends");
        assert!(!lists());
        bench.settle(handle).expect("settles");
        assert!(lists());
    }

    #[test]
    fn a_flush_never_waits_and_settling_does() {
        let bench = bench();
        let handle = bench.open(&source()).expect("opens");
        bench.output().take_sent();
        bench
            .flush(handle, Duration::from_secs(1))
            .expect("flushes");
        bench.settle(handle).expect("settles");
        assert_eq!(
            bench.output().take_sent(),
            vec![Sent::Flush(false), Sent::Flush(true)]
        );
    }

    #[test]
    fn closing_a_sending_generator_ends_its_output_first() {
        let bench = bench();
        let handle = bench.open(&source()).expect("opens");
        let mut iq = [0.0; 8];
        bench.submit(handle, &mut iq).expect("sends");
        bench.output().take_sent();
        bench.close(handle);
        assert_eq!(bench.output().take_sent(), vec![Sent::Abort, Sent::Close]);
    }
}
