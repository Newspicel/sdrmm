use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use sdrmm_device::{DeviceError, lock};

use crate::{
    api::Hound,
    model::{Chunk, Found, Setup},
};

struct State {
    streaming: bool,
    setup: Setup,
}

/// One open analyser, what its stream is set up with, and whether the stream is up.
pub struct Link {
    api: Arc<dyn Hound>,
    pub found: Found,
    handle: i32,
    state: Mutex<State>,
    resumed: AtomicBool,
}

impl Link {
    pub fn connect(api: Arc<dyn Hound>, found: &Found, setup: Setup) -> Result<Self, DeviceError> {
        let handle = api.open(found)?;
        Ok(Self {
            api,
            found: found.clone(),
            handle,
            state: Mutex::new(State {
                streaming: false,
                setup,
            }),
            resumed: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub fn setup(&self) -> Setup {
        lock(&self.state).setup
    }

    /// Starts the stream and returns the rate it runs at.
    pub fn start(&self) -> Result<f64, DeviceError> {
        let mut state = lock(&self.state);
        let rate = self.api.start(self.handle, &state.setup)?;
        state.streaming = true;
        self.resumed.store(false, Ordering::Release);
        Ok(rate)
    }

    pub fn halt(&self) {
        let mut state = lock(&self.state);
        if !state.streaming {
            return;
        }
        state.streaming = false;
        if let Err(error) = self.api.abort(self.handle) {
            tracing::warn!(%error, "ending the analyser's IQ stream");
        }
    }

    /// Takes `setup`. The APIs read a setting only when a stream starts, so a running stream is
    /// restarted with a new one, and one the analyser refuses is restarted with what it had.
    /// Returns the rate of a restarted stream.
    pub fn retune(&self, setup: Setup) -> Result<Option<f64>, DeviceError> {
        let mut state = lock(&self.state);
        if !state.streaming || state.setup == setup {
            state.setup = setup;
            return Ok(None);
        }
        self.resumed.store(true, Ordering::Release);
        match self.api.start(self.handle, &setup) {
            Ok(rate) => {
                state.setup = setup;
                Ok(Some(rate))
            }
            Err(error) => {
                if let Err(restart) = self.api.start(self.handle, &state.setup) {
                    tracing::warn!(%restart, "the analyser's IQ stream did not come back");
                }
                Err(error)
            }
        }
    }

    pub fn read(&self, out: &mut [f32]) -> Result<Option<Chunk>, DeviceError> {
        self.api.read(self.handle, out)
    }

    /// Whether the stream was restarted since the last call, which leaves a gap in it.
    pub fn take_resumed(&self) -> bool {
        self.resumed.swap(false, Ordering::AcqRel)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.api.close(self.handle);
    }
}
