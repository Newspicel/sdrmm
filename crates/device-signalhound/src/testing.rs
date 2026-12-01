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
    model::{Family, Found, Reference, Setup},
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
        let queued = {
            let mut state = self.state();
            if state.unplugged {
                return Fetched {
                    status: ffi::BB_CONNECTION_LOST,
                    lost: false,
                };
            }
            state.queue.pop_front()
        };
        out.fill(0.0);
        let Some(queued) = queued else {
            std::thread::sleep(QUIET);
            return Fetched {
                status: 0,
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
