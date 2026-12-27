use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use crate::{
    api::{Adapter, Fetched, Library, Refused},
    caps::rate_for,
    ffi,
    model::{Family, Found, Reference, Setup, Source},
    vsg::{Bench, Output},
};

pub const HANDLE: i32 = 7;
pub const VERSION: &str = "5.0.9";
const QUIET: Duration = Duration::from_millis(2);
const POLL: Duration = Duration::from_millis(1);
const REFUSED: ffi::Status = -3;

pub const SETUP: Setup = Setup {
    center_hz: 100e6,
    halvings: 5,
    level_dbm: -20.0,
    reference: Reference::Internal,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Call {
    List,
    Open,
    Close,
    Abort,
    SetUp(Setup, bool),
    Initiate,
}

struct Queued {
    iq: Vec<f32>,
    status: ffi::Status,
    lost: bool,
}

#[derive(Default)]
struct State {
    open: bool,
    elsewhere: bool,
    streaming: bool,
    unplugged: bool,
    setup: Option<Setup>,
    refuse: Option<&'static str>,
    queue: VecDeque<Queued>,
    idle_status: ffi::Status,
    calls: Vec<Call>,
}

/// One family's API with a single analyser, behaving as the manuals and a measured BB60D do:
/// an open analyser leaves the list, a setting counts at the next start, and a read always
/// returns a full block.
pub struct FakeAdapter {
    found: Found,
    state: Mutex<State>,
}

pub type FakeLibrary = Library<FakeAdapter>;

#[must_use]
pub fn library(family: Family) -> Arc<FakeLibrary> {
    Arc::new(Library::new(
        FakeAdapter::new(family),
        PathBuf::from("C:/Program Files/Signal Hound/Spike").join(family.library()),
    ))
}

impl FakeAdapter {
    #[must_use]
    pub fn new(family: Family) -> Self {
        let (serial, model) = match family {
            Family::Bb => (23_275_015, "BB60D"),
            Family::Sp => (21_000_042, "SP145"),
            Family::Sm => (20_000_007, "SM200B"),
        };
        Self::with_model(family, serial, model)
    }

    #[must_use]
    pub fn with_model(family: Family, serial: i32, model: &str) -> Self {
        Self {
            found: Found {
                family,
                serial,
                model: model.to_string(),
            },
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, call: Call) {
        self.state().calls.push(call);
    }

    pub fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.state().calls)
    }

    pub fn is_open(&self) -> bool {
        self.state().open
    }

    pub fn is_streaming(&self) -> bool {
        self.state().streaming
    }

    pub fn running_setup(&self) -> Option<Setup> {
        let state = self.state();
        state.setup.filter(|_| state.streaming)
    }

    pub fn hold_elsewhere(&self) {
        self.state().elsewhere = true;
    }

    pub fn unplug(&self) {
        self.state().unplugged = true;
    }

    /// The next setup fails at the step named `what`.
    pub fn refuse(&self, what: &'static str) {
        self.state().refuse = Some(what);
    }

    pub fn push(&self, iq: Vec<f32>, status: ffi::Status, lost: bool) {
        self.state().queue.push_back(Queued { iq, status, lost });
    }

    /// Every read of an empty queue reports `status` until this is called again.
    pub fn hold(&self, status: ffi::Status) {
        self.state().idle_status = status;
    }

    pub fn wait_until_drained(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if self.state().queue.is_empty() {
                return true;
            }
            std::thread::sleep(POLL);
        }
        false
    }
}

impl Adapter for FakeAdapter {
    fn family(&self) -> Family {
        self.found.family
    }

    fn version(&self) -> String {
        VERSION.to_string()
    }

    fn error_text(&self, status: ffi::Status) -> Option<String> {
        (status == ffi::BB_CONNECTION_LOST).then(|| "Device connection issues detected".to_string())
    }

    fn list(&self) -> Result<Vec<Found>, ffi::Status> {
        self.record(Call::List);
        let state = self.state();
        let listed = !state.open && !state.unplugged;
        Ok(listed.then(|| self.found.clone()).into_iter().collect())
    }

    fn open(&self, serial: i32) -> Result<i32, ffi::Status> {
        self.record(Call::Open);
        let mut state = self.state();
        if state.elsewhere || state.open || serial != self.found.serial {
            return Err(ffi::BB_CONNECTION_LOST);
        }
        state.open = true;
        Ok(HANDLE)
    }

    fn close(&self, _handle: i32) -> ffi::Status {
        self.record(Call::Close);
        let mut state = self.state();
        state.open = false;
        state.streaming = false;
        0
    }

    fn abort(&self, _handle: i32) -> ffi::Status {
        self.record(Call::Abort);
        self.state().streaming = false;
        0
    }

    fn set_up(&self, _handle: i32, _model: &str, setup: &Setup, port: bool) -> Result<(), Refused> {
        self.record(Call::SetUp(*setup, port));
        let mut state = self.state();
        if let Some(what) = state.refuse.take() {
            return Err(Refused {
                status: REFUSED,
                what,
            });
        }
        state.setup = Some(*setup);
        Ok(())
    }

    fn initiate(&self, _handle: i32) -> ffi::Status {
        self.record(Call::Initiate);
        self.state().streaming = true;
        0
    }

    fn rate(&self, _handle: i32) -> Result<f64, ffi::Status> {
        let halvings = self.state().setup.map_or(0, |setup| setup.halvings);
        Ok(rate_for(self.found.family, halvings))
    }

    fn fetch(&self, _handle: i32, out: &mut [f32]) -> Fetched {
        let (queued, idle_status) = {
            let mut state = self.state();
            if state.unplugged {
                return Fetched {
                    status: ffi::BB_CONNECTION_LOST,
                    lost: false,
                };
            }
            (state.queue.pop_front(), state.idle_status)
        };
        out.fill(0.0);
        let Some(queued) = queued else {
            std::thread::sleep(QUIET);
            return Fetched {
                status: idle_status,
                lost: false,
            };
        };
        let filled = queued.iq.len().min(out.len());
        out[..filled].copy_from_slice(&queued.iq[..filled]);
        Fetched {
            status: queued.status,
            lost: queued.lost,
        }
    }
}

pub const GENERATOR_HANDLE: i32 = 3;
const INVALID: ffi::Status = -4;
const CLAMPED: ffi::Status = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum Sent {
    Open,
    Close,
    Abort,
    Tune(f64),
    Level(f64),
    Rate(f64),
    Reference(bool),
    Iq { pairs: usize, silent: bool },
    Flush(bool),
}

impl Sent {
    pub fn silent_pairs(&self) -> usize {
        match self {
            Self::Iq {
                pairs,
                silent: true,
            } => *pairs,
            _ => 0,
        }
    }

    pub fn loud_pairs(&self) -> usize {
        match self {
            Self::Iq {
                pairs,
                silent: false,
            } => *pairs,
            _ => 0,
        }
    }
}

#[derive(Default)]
struct Bus {
    open: bool,
    unplugged: bool,
    sent: Vec<Sent>,
    lists: usize,
}

/// The VSG API with a single VSG60A, behaving as its manual says: a level out of range is
/// clamped with a warning, a frequency out of range is refused.
#[derive(Default)]
pub struct FakeOutput {
    bus: Mutex<Bus>,
}

pub type FakeBench = Bench<FakeOutput>;

#[must_use]
pub fn source() -> Source {
    Source {
        serial: 23_041_283,
        model: "VSG60A".to_string(),
    }
}

#[must_use]
pub fn generator() -> Arc<FakeBench> {
    Arc::new(Bench::new(
        FakeOutput::default(),
        PathBuf::from("C:/SDK/vsg_api"),
    ))
}

impl FakeOutput {
    fn bus(&self) -> MutexGuard<'_, Bus> {
        self.bus.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, sent: Sent) -> ffi::Status {
        let mut bus = self.bus();
        if bus.unplugged {
            return ffi::VSG_USB_TRANSFER_FAILED;
        }
        bus.sent.push(sent);
        0
    }

    pub fn take_sent(&self) -> Vec<Sent> {
        std::mem::take(&mut self.bus().sent)
    }

    pub fn unplug(&self) {
        self.bus().unplugged = true;
    }

    /// How often the bus was asked what is on it.
    pub fn lists(&self) -> usize {
        self.bus().lists
    }
}

impl Output for FakeOutput {
    fn version(&self) -> String {
        "1.2.1".to_string()
    }

    fn error_text(&self, status: ffi::Status) -> Option<String> {
        (status == ffi::VSG_USB_TRANSFER_FAILED).then(|| "USB transfer error".to_string())
    }

    fn list(&self) -> Result<Vec<Source>, ffi::Status> {
        let mut bus = self.bus();
        bus.lists += 1;
        let listed = !bus.open && !bus.unplugged;
        Ok(listed.then(source).into_iter().collect())
    }

    fn open(&self, serial: i32) -> Result<i32, ffi::Status> {
        let mut bus = self.bus();
        if bus.open || serial != source().serial {
            return Err(-1);
        }
        bus.open = true;
        bus.sent.push(Sent::Open);
        Ok(GENERATOR_HANDLE)
    }

    fn close(&self, _handle: i32) -> ffi::Status {
        let mut bus = self.bus();
        bus.open = false;
        bus.sent.push(Sent::Close);
        0
    }

    fn abort(&self, _handle: i32) -> ffi::Status {
        self.record(Sent::Abort)
    }

    fn tune(&self, _handle: i32, center_hz: f64) -> ffi::Status {
        if !(30e6..=6e9).contains(&center_hz) {
            return INVALID;
        }
        self.record(Sent::Tune(center_hz))
    }

    fn level(&self, _handle: i32, level_dbm: f64) -> ffi::Status {
        let status = self.record(Sent::Level(level_dbm.min(10.0)));
        if status == 0 && level_dbm > 10.0 {
            return CLAMPED;
        }
        status
    }

    fn rate(&self, _handle: i32, rate: f64) -> Result<f64, ffi::Status> {
        match self.record(Sent::Rate(rate)) {
            0 => Ok(rate),
            status => Err(status),
        }
    }

    fn reference(&self, _handle: i32, external: bool) -> ffi::Status {
        self.record(Sent::Reference(external))
    }

    fn submit(&self, _handle: i32, iq: &mut [f32]) -> ffi::Status {
        self.record(Sent::Iq {
            pairs: iq.len() / 2,
            silent: iq.iter().all(|part| *part == 0.0),
        })
    }

    fn flush(&self, _handle: i32, wait: bool) -> ffi::Status {
        self.record(Sent::Flush(wait))
    }
}
