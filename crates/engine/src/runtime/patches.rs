use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicU64, Ordering},
};

use sdrmm_device::{DeviceError, lock};
use sdrmm_wire::DeviceSettings;

use super::CaptureRuntime;
use crate::array::TapPort;

/// A radio's runtime, shared by everything that drives the radio.
///
/// Its lock is held while the driver talks to the radio, which can take seconds on a stalled
/// link. Never take it under the engine lock, or one slow radio stops every other. What is read
/// under the engine lock is kept beside it.
///
/// Patches reach the radio one at a time and each is applied: a client that sends bursts merges
/// them itself.
pub(crate) struct DeviceRuntime {
    runtime: Mutex<CaptureRuntime>,
    patching: Mutex<()>,
    sweeping: bool,
    receiving: bool,
    tap_ports: Vec<Arc<TapPort>>,
    in_flight: AtomicU64,
}

impl DeviceRuntime {
    pub(crate) fn new(runtime: CaptureRuntime) -> Self {
        Self {
            sweeping: runtime.is_sweeping(),
            receiving: runtime.receiving(),
            tap_ports: runtime.tap_ports(),
            in_flight: AtomicU64::new(runtime.in_flight_samples()),
            runtime: Mutex::new(runtime),
            patching: Mutex::new(()),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, CaptureRuntime> {
        lock(&self.runtime)
    }

    pub(crate) const fn sweeping(&self) -> bool {
        self.sweeping
    }

    /// Whether it was started with its receiver on.
    pub(crate) const fn receiving(&self) -> bool {
        self.receiving
    }

    pub(crate) fn tap_port(&self, stream: u32) -> Option<Arc<TapPort>> {
        self.tap_ports.get(stream as usize).cloned()
    }

    /// The samples the radio holds in flight, as of its last patch.
    pub(crate) fn in_flight_samples(&self) -> u64 {
        self.in_flight.load(Ordering::Relaxed)
    }

    /// Held from reading what the radio is set to until the answer is written back, so a patch
    /// that takes milliseconds at the tuner cannot be overtaken by one built from the settings it
    /// is in the middle of replacing.
    pub(crate) fn patching(&self) -> MutexGuard<'_, ()> {
        lock(&self.patching)
    }

    /// Applies `hardware` and answers with the settings the radio is left holding.
    pub(crate) fn apply(
        &self,
        hardware: &DeviceSettings,
    ) -> Result<Option<DeviceSettings>, DeviceError> {
        let mut runtime = self.lock();
        let applied = runtime.apply(hardware);
        self.in_flight
            .store(runtime.in_flight_samples(), Ordering::Relaxed);
        applied.map(|()| runtime.device_settings())
    }
}
